use super::*;

fn configured(cpu: &str, fault: &'static str) -> Fixture {
    let mut f = fixture(fault);
    let config = &mut f.project.registers;
    config.cpu = cpu.into();
    config.catalogue = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("profiles/registers")
        .join(format!("{cpu}-fpscr.toml"));
    config.cp15_command = "aarch64 r52_read".into();
    config.selector_command = "aarch64 r52_select".into();
    config.vfp_command = "aarch64 vfp".into();
    config.vfp_control_write_command = "aarch64 vfp_control_write".into();
    f.state.lock().unwrap()["targets"]["cpu0"]["r52_dscr"] = json!("0x01000200");
    if cpu == "cortex-r52+" {
        f.state.lock().unwrap()["fixture_model"] = json!("plus");
    }
    f
}

fn field(name: &str) -> Value {
    json!({"kind":"field","name":name})
}

fn preview(
    engine: &session::EngineHandle,
    register: &str,
    selection: Value,
    kind: &str,
    text: &str,
) -> Result<Value, String> {
    let context = ok(engine, 2, "registers_list", json!({}))["context"].clone();
    request(
        engine,
        3,
        "write_preview",
        json!({"context":context,"target":{"kind":"register","id":register},
            "selection":selection,"input":{"kind":kind,"text":text}}),
    )
}

fn writes(f: &Fixture) -> Vec<Value> {
    f.state.lock().unwrap()["trace"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| matches!(row[1].as_str(), Some("vfp_control_write" | "vfp_write")))
        .cloned()
        .collect()
}

#[test]
fn fpscr_field_write_merges_the_backends_fresh_vmrs_on_both_models() {
    for (cpu, midr, sp_only, mvfr) in [
        (
            "cortex-r52",
            "0x411fd134",
            false,
            ["0x10110222", "0x12111111"],
        ),
        (
            "cortex-r52+",
            "0x410fd161",
            false,
            ["0x10110222", "0x12111111"],
        ),
        (
            "cortex-r52+",
            "0x410fd161",
            true,
            ["0x10110021", "0x11000011"],
        ),
    ] {
        let f = configured(cpu, "control_fresh");
        f.state.lock().unwrap()["targets"]["cpu0"]["vfp_sp_only"] = json!(sp_only);
        let engine = session::spawn(f.project.clone());
        ok(&engine, 1, "connect", json!({}));
        let draft = preview(&engine, "fpscr", field("RMode"), "unsigned", "2").unwrap();
        assert_eq!(draft["owner"], "default");
        assert_eq!(draft["target_name"], "cpu0");
        assert_eq!(draft["expected_midr"], midr);
        assert_eq!(draft["outcome"], "not_sent");
        assert_eq!(draft["observed_before"]["hex"], "0xa000009f");
        assert_eq!(draft["plan"]["selected_mask"]["hex"], "0x00c00000");
        assert_eq!(draft["field_bits"]["hex"], "0x00800000");
        assert!(writes(&f).is_empty());

        let result = ok(&engine, 4, "write_apply", json!({"draft":draft["draft"]}));
        assert_eq!(result["outcome"], "verified", "{result}");
        assert_eq!(result["observed_before"]["hex"], "0xb000009e");
        assert_eq!(result["command_value"]["hex"], "0xb080009e");
        assert_eq!(result["observed"], result["command_value"]);
        assert_eq!(result["verification_mask"]["hex"], "0x00c00000");
        assert_eq!(result["verification_basis"], "vfp_vmrs");
        assert_eq!(result["physical_storage_verified"], false);
        assert_eq!(result["neighbours_preserved"], true);
        assert_eq!(
            writes(&f),
            [json!([
                "cpu0",
                "vfp_control_write",
                "fpscr",
                "0x00c00000",
                "0x00800000",
                midr,
                "0x00000200",
                "0xa2000410",
                "0x81234568",
                "0x00000000",
                mvfr[0],
                mvfr[1],
                "0x40000700"
            ])]
        );
        assert_eq!(
            f.state.lock().unwrap()["targets"]["cpu0"]["control_writes"],
            1
        );
        let repeated = ok(&engine, 5, "write_apply", json!({"draft":draft["draft"]}));
        assert_eq!(repeated["code"], "draft_expired");
        assert_eq!(writes(&f).len(), 1);
        ok(&engine, 6, "quit", json!({}));
    }
}

#[test]
fn fpscr_writer_needs_both_opt_ins_and_only_allows_arithmetic_fields() {
    for (overlay, writer) in [(false, true), (true, false), (true, true)] {
        let mut f = configured("cortex-r52", "");
        // The storage-pair writer never enables the controls.
        f.project.registers.vfp_write_command = "aarch64 vfp_write".into();
        if !overlay {
            f.project.registers.catalogue = f
                .project
                .registers
                .catalogue
                .with_file_name("cortex-r52.toml");
        }
        if !writer {
            f.project.registers.vfp_control_write_command.clear();
        }
        let engine = session::spawn(f.project.clone());
        ok(&engine, 1, "connect", json!({}));
        if !overlay || !writer {
            assert!(preview(&engine, "fpscr", field("AHP"), "unsigned", "1").is_err());
        } else {
            for (register, selection, kind, input) in [
                ("fpscr", json!({"kind":"register"}), "unsigned", "0"),
                ("fpscr", field("IDC"), "unsigned", "0"),
                ("fpscr", field("RMode"), "unsigned", "4"),
                ("fpscr", field("DN"), "signed", "-1"),
                ("fpexc", field("EN"), "unsigned", "1"),
                ("cpacr", field("cp10"), "unsigned", "3"),
            ] {
                assert!(
                    preview(&engine, register, selection, kind, input).is_err(),
                    "{register}/{input}"
                );
            }
        }
        assert!(writes(&f).is_empty());
        assert!(f.state.lock().unwrap()["trace"].is_null());
        ok(&engine, 4, "quit", json!({}));
    }
}

#[test]
fn fpscr_requires_the_matching_writer_and_fresh_physical_control_proof() {
    for (fault, reason) in [
        ("control_protocol", "protocol unsupported"),
        ("vfp_el1", "permissions unproven"),
        ("vfp_disabled", "feature-disabled"),
        ("vfp_forged_trap", "trap evidence"),
    ] {
        let f = configured("cortex-r52", fault);
        let engine = session::spawn(f.project.clone());
        ok(&engine, 1, "connect", json!({}));
        let error = preview(&engine, "fpscr", field("FZ"), "unsigned", "1").unwrap_err();
        assert!(error.contains(reason), "{fault}: {error}");
        assert!(writes(&f).is_empty());
        ok(&engine, 4, "quit", json!({}));
    }
    let f = configured("cortex-r52+", "");
    f.state.lock().unwrap()["targets"]["cpu0"]["r52_midr"] = json!("0x410fd162");
    let engine = session::spawn(f.project.clone());
    ok(&engine, 1, "connect", json!({}));
    let error = preview(&engine, "fpscr", field("FZ"), "unsigned", "1").unwrap_err();
    assert!(error.contains("audited R52+ r0p1"), "{error}");
    assert!(writes(&f).is_empty());
    ok(&engine, 4, "quit", json!({}));
}

#[test]
fn fpscr_apply_rechecks_context_and_identity_and_consumes_the_draft() {
    for (proof, wire, expected_code) in [
        ("vfp_dspsr", "0xa2010410", "precondition_failed"),
        ("writer_midr", "0x411fd135", "writer_refused"),
        ("writer_dlr", "0x8123456c", "writer_refused"),
    ] {
        let f = configured("cortex-r52", "");
        let engine = session::spawn(f.project.clone());
        ok(&engine, 1, "connect", json!({}));
        let draft = preview(&engine, "fpscr", field("DN"), "unsigned", "1").unwrap();
        let sibling = preview(&engine, "fpscr", field("FZ"), "unsigned", "1").unwrap();
        f.state.lock().unwrap()["targets"]["cpu0"][proof] = json!(wire);
        let result = ok(&engine, 4, "write_apply", json!({"draft":draft["draft"]}));
        assert_eq!(result["outcome"], "not_sent", "{result}");
        assert_eq!(result["code"], expected_code, "{result}");
        assert_eq!(writes(&f).len(), usize::from(proof.starts_with("writer_")));
        if proof == "writer_dlr" {
            assert_eq!(result["error"], "context-changed");
            assert_eq!(ok(&engine, 9, "status", json!({}))["state"], "STOPPED");
        }
        assert!(f.state.lock().unwrap()["targets"]["cpu0"]["control_writes"].is_null());
        let repeated = ok(&engine, 5, "write_apply", json!({"draft":draft["draft"]}));
        assert_eq!(repeated["code"], "draft_expired");
        let before = writes(&f).len();
        f.state.lock().unwrap()["targets"]["cpu0"]
            .as_object_mut()
            .unwrap()
            .remove(proof);
        let stale = ok(&engine, 6, "write_apply", json!({"draft":sibling["draft"]}));
        assert_eq!(stale["code"], "draft_expired");
        assert_eq!(writes(&f).len(), before);
        ok(&engine, 7, "quit", json!({}));
    }
}

#[test]
fn fpscr_binds_readback_to_the_thread_epoch_and_audited_features() {
    for (phase, outcome) in [("4:1", "not_sent"), ("4:2", "accepted")] {
        let mut f = configured("cortex-r52", "");
        f.project
            .gdb
            .env
            .insert("DEBUGTUI_TEST_THREAD_NOTICE_AT_FRAME".into(), phase.into());
        let engine = session::spawn(f.project.clone());
        ok(&engine, 1, "connect", json!({}));
        let draft = preview(&engine, "fpscr", field("FZ"), "unsigned", "1").unwrap();
        let result = ok(&engine, 4, "write_apply", json!({"draft":draft["draft"]}));
        assert_eq!(result["outcome"], outcome, "{phase}: {result}");
        assert_eq!(writes(&f).len(), usize::from(outcome == "accepted"));
        ok(&engine, 5, "quit", json!({}));
    }
    let f = configured("cortex-r52+", "control_no_half");
    let engine = session::spawn(f.project.clone());
    ok(&engine, 1, "connect", json!({}));
    assert!(
        preview(&engine, "fpscr", field("AHP"), "unsigned", "1")
            .unwrap_err()
            .contains("half-precision")
    );
    assert!(writes(&f).is_empty());
    ok(&engine, 2, "quit", json!({}));
}

#[test]
fn fpscr_fault_receipts_are_quarantined_and_never_retried() {
    for fault in [
        "control_unknown",
        "control_truncated",
        "control_forged_mask",
        "control_forged_expected",
        "control_forged_dlr",
        "control_forged_enable",
    ] {
        let f = configured("cortex-r52", fault);
        let engine = session::spawn(f.project.clone());
        ok(&engine, 1, "connect", json!({}));
        let draft = preview(&engine, "fpscr", field("DN"), "unsigned", "1").unwrap();
        let result = ok(&engine, 4, "write_apply", json!({"draft":draft["draft"]}));
        assert_eq!(result["outcome"], "unknown", "{fault}: {result}");
        assert_eq!(result["code"], "write_result_unknown");
        assert_eq!(ok(&engine, 5, "status", json!({}))["state"], "FAULT");
        let repeated = ok(&engine, 6, "write_apply", json!({"draft":draft["draft"]}));
        assert_eq!(repeated["code"], "draft_expired");
        assert!(preview(&engine, "fpscr", field("DN"), "unsigned", "1").is_err());
        assert_eq!(
            f.state.lock().unwrap()["targets"]["cpu0"]["control_writes"],
            1
        );
        assert_eq!(writes(&f).len(), 1);
        ok(&engine, 7, "quit", json!({}));
    }
}

#[test]
fn fpscr_readback_reports_field_and_neighbour_mismatches_separately_from_refusal() {
    for fault in ["control_mismatch", "control_neighbour", "control_refused"] {
        let f = configured("cortex-r52", fault);
        let engine = session::spawn(f.project.clone());
        ok(&engine, 1, "connect", json!({}));
        let draft = preview(&engine, "fpscr", field("AHP"), "unsigned", "1").unwrap();
        let result = ok(&engine, 4, "write_apply", json!({"draft":draft["draft"]}));
        if fault == "control_refused" {
            assert_eq!(result["outcome"], "not_sent", "{result}");
            assert_eq!(result["code"], "writer_refused");
            assert_eq!(result["error"], "pending-register-write");
            assert!(f.state.lock().unwrap()["targets"]["cpu0"]["control_writes"].is_null());
        } else {
            assert_eq!(result["outcome"], "mismatch", "{result}");
            assert_eq!(result["observed_before"]["hex"], "0xa000009f");
            assert_eq!(result["command_value"]["hex"], "0xa400009f");
            assert_eq!(result["neighbours_preserved"], fault == "control_mismatch");
            assert_eq!(
                f.state.lock().unwrap()["targets"]["cpu0"]["control_writes"],
                1
            );
        }
        assert_eq!(ok(&engine, 5, "status", json!({}))["state"], "STOPPED");
        assert_eq!(writes(&f).len(), 1);
        ok(&engine, 6, "quit", json!({}));
    }
}
