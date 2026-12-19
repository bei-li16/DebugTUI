//! R52+ host protocol tests. The production worker runs against mock MI and Tcl.
use super::*;

fn configured(model: &str) -> Fixture {
    let mut f = r52_core_cases::configured("");
    let c = &mut f.project.registers;
    c.cpu = "cortex-r52+".into();
    c.selector_command = "aarch64 r52_select".into();
    c.banked_command = "aarch64 banked".into();
    c.vfp_command = "aarch64 vfp".into();
    c.timer_command = "aarch64 timer".into();
    c.pmu_command = "aarch64 pmu".into();
    c.gic_command = "aarch64 gic".into();
    assert!(c.vfp_write_command.is_empty());
    // Leave the identity and all supported native probes exclusively to Tcl.
    f.project.gdb.env.insert(
        "DEBUGTUI_TEST_REGISTERS".into(),
        json!(["cpsr", "id_pfr1", "id_dfr0"]).to_string(),
    );
    *f.state.lock().unwrap() = json!({"fixture_model":model,"current":"outside","trace":[],
        "targets":{"cpu0":{"pmselr":3,"el1_count":24,"el2_count":20}}});
    f
}

const READ_IDS: [&str; 6] = ["sctlr", "sp_irq", "q0", "cntpct", "pmccntr", "icc_pmr"];
const PROOFS: [&str; 6] = ["r52_core", "banked", "vfp", "timer", "pmu", "gic"];

fn read_all(e: &session::EngineHandle, id: u64) -> Value {
    ok(
        e,
        id,
        "registers_read",
        json!({"ids":READ_IDS,"manual":true}),
    )["samples"]
        .clone()
}

#[test]
fn r52_plus_probe_reads_six_native_routes_and_both_mpu_banks_with_exact_proof() {
    let f = configured("plus");
    let e = session::spawn(f.project.clone());
    ok(&e, 1, "connect", json!({}));
    let context = ok(&e, 2, "registers_list", json!({}))["context"].clone();
    let result = ok(&e, 3, "registers_probe", json!({"context":context}));
    let p = &result["probe"];
    assert_eq!(p["identity"]["model"], "Cortex-R52+");
    let fpsid = p["samples"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "fpsid")
        .unwrap();
    assert_eq!(fpsid["value"]["hex"], "0x41034021");
    assert_eq!(
        fpsid["provenance"]["access"]["vfp"]["midr"]["hex"],
        "0x410fd161"
    );
    for (key, value) in [
        ("cpu.mode", 0x10),
        ("mpu.el1.regions", 24),
        ("mpu.el2.regions", 20),
        ("vfp.d_registers", 32),
        ("vfp.neon", 1),
        ("pmu.counters", 4),
        ("icc.physical.prebits", 5),
        ("ich.list_registers", 4),
    ] {
        assert_eq!(p["facts"][key]["value"], value, "{key}");
    }
    let samples = read_all(&e, 4);
    for (index, proof) in PROOFS.into_iter().enumerate() {
        let s = &samples[index];
        assert_eq!(s["id"], READ_IDS[index]);
        assert_eq!(s["state"], "valid", "{s}");
        assert_eq!(s["owner"], "core:default");
        let access = &s["provenance"]["access"];
        assert_eq!(access["phase"], "responded");
        assert_eq!(access["context"], context);
        assert_eq!(access["route"]["target"], "cpu0");
        assert_eq!(access[proof]["midr"]["hex"], "0x410fd161");
    }
    assert_eq!(
        samples[2]["value"]["hex"],
        "0x7ff8000012345678800000003f800000"
    );
    assert_eq!(samples[3]["value"]["hex"], "0xfedcba9876543210");
    assert_eq!(
        samples[4]["provenance"]["access"]["pmu"]["pmcr"]["hex"],
        "0x41162048"
    );
    for (id, bank, kind, count) in [(5, "el1", "mpu_el1", 24), (7, "el2", "mpu_el2", 20)] {
        let direct = ok(
            &e,
            id,
            "registers_mpu",
            json!({"context":context,"bank":bank,"read":true}),
        );
        assert_eq!(direct["view"]["count"], count);
        let selected = ok(
            &e,
            id + 1,
            "registers_select",
            json!({"context":context,"kind":kind,"index":count-1}),
        );
        assert_eq!(
            selected["evidence"]["original"],
            selected["evidence"]["restored"]
        );
        assert_eq!(
            selected["region"]["base"],
            direct["view"]["regions"][count as usize - 1]["decoded"]["base"]
        );
        for sample in selected["samples"].as_array().unwrap() {
            assert_eq!(
                sample["provenance"]["access"]["r52_core"]["midr"]["hex"],
                "0x410fd161"
            );
        }
    }
    let state = f.state.lock().unwrap().clone();
    assert_eq!(state["current"], "outside");
    assert_eq!(state["targets"]["cpu0"]["native_selector_writes"], 4);
    assert_eq!(state["targets"]["cpu0"]["prselr"], 1);
    assert_eq!(state["targets"]["cpu0"]["hprselr"], 2);
    assert_eq!(state["targets"]["cpu0"]["pmselr"], 3);
    assert!(
        state["trace"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| !matches!(row[1].as_str(), Some("mrc" | "mcr" | "mrrc" | "vfp_write")))
    );
    ok(&e, 9, "quit", json!({}));
}

#[test]
fn r52_plus_ordinary_reads_reject_an_alien_or_a_different_valid_model() {
    for model in ["alien", "plus"] {
        let f = configured(model);
        let e = session::spawn(f.project.clone());
        ok(&e, 1, "connect", json!({}));
        if model == "alien" {
            probe(&e, 2);
            let reads = f.state.lock().unwrap().clone();
            assert_eq!(r52_core_cases::native_reads(&reads).len(), 1);
            assert_eq!(r52_core_cases::native_reads(&reads)[0][2], "midr");
        }
        for (index, id) in READ_IDS.iter().enumerate() {
            let start = 4 + index as u64 * 3;
            if model == "plus" {
                // Each independent mismatch must expire the preceding D16 probe.
                f.state.lock().unwrap()["fixture_model"] = json!("plus");
                probe(&e, start);
                f.state.lock().unwrap()["fixture_model"] = Value::Null;
            }
            let result = ok(
                &e,
                start + 2,
                "registers_read",
                json!({"ids":[id],"manual":true}),
            );
            let sample = &result["samples"][0];
            assert_eq!(sample["id"], *id);
            assert_eq!(sample["reason"], "reader_unsupported", "{sample}");
            assert!(sample["value"].is_null());
            assert_eq!(sample["provenance"]["access"]["phase"], "responded");
            if model == "plus" {
                assert!(
                    sample["detail"].as_str().unwrap().contains("MIDR mismatch"),
                    "{sample}"
                );
            }
        }
        ok(&e, 22, "quit", json!({}));
    }
}

#[test]
fn r52_plus_conflicting_header_vetoes_an_incomplete_receipt() {
    for id in ["sp_irq", "icc_pmr"] {
        let f = configured("plus");
        let e = session::spawn(f.project.clone());
        ok(&e, 1, "connect", json!({}));
        let context = probe(&e, 2);
        f.state.lock().unwrap()["fixture_model"] = json!("truncated");
        let read = ok(
            &e,
            4,
            "registers_read",
            json!({"ids":[id,"sctlr"],"manual":true,"context":context}),
        );
        assert_eq!(read["samples"].as_array().unwrap().len(), 1);
        assert!(
            read["samples"][0]["detail"]
                .as_str()
                .unwrap()
                .contains("MIDR mismatch"),
            "{read}"
        );
        let status = ok(&e, 5, "status", json!({}));
        assert!(status["register_probe"].is_null());
        assert!(
            status["register_samples"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["state"] != "valid")
        );
        ok(&e, 6, "quit", json!({}));
    }
}

#[test]
fn mixed_batch_expires_prior_samples_and_stops_before_the_next_access() {
    let f = configured("plus");
    let e = session::spawn(f.project.clone());
    ok(&e, 1, "connect", json!({}));
    let context = probe(&e, 2);
    {
        let mut state = f.state.lock().unwrap();
        state["fixture_model"] = json!("switch_mid_probe");
        state["trace"] = json!([]);
    }
    let result = ok(
        &e,
        4,
        "registers_read",
        json!({"ids":["sctlr", "mpuir", "cpacr"], "manual":true, "context":context}),
    );
    let samples = result["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 2);
    assert_eq!(samples[0]["state"], "stale");
    assert_eq!(samples[1]["reason"], "reader_unsupported");
    assert!(samples[1]["value"].is_null());
    let status = ok(&e, 5, "status", json!({}));
    assert!(status["register_probe"].is_null());
    assert!(
        status["register_samples"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["state"] != "valid")
    );
    assert!(
        request(
            &e,
            6,
            "registers_read",
            json!({"context":context,"ids":["sctlr"]})
        )
        .is_err()
    );
    let trace = f.state.lock().unwrap().clone();
    assert_eq!(r52_core_cases::native_reads(&trace).len(), 2);
    ok(&e, 7, "quit", json!({}));
}

#[test]
fn r52_plus_probe_discards_a_batch_when_a_native_receipt_switches_to_d13() {
    let f = configured("drift");
    let e = session::spawn(f.project.clone());
    ok(&e, 1, "connect", json!({}));
    let context = ok(&e, 2, "registers_list", json!({}))["context"].clone();
    let error = request(&e, 3, "registers_probe", json!({"context":context})).unwrap_err();
    assert!(error.contains("MIDR changed"), "{error}");
    assert!(ok(&e, 4, "status", json!({}))["register_probe"].is_null());
    let state = f.state.lock().unwrap().clone();
    let reads = r52_core_cases::native_reads(&state);
    assert_eq!(reads.len(), 2);
    assert_eq!(reads[0][2], "midr");
    assert_eq!(reads[1][2], "mpuir");
    ok(&e, 5, "quit", json!({}));
}

#[test]
fn a_probe_that_changes_model_must_not_publish_partial_capabilities() {
    let f = configured("plus");
    let e = session::spawn(f.project.clone());
    ok(&e, 1, "connect", json!({}));
    let context = probe(&e, 2);
    {
        let mut state = f.state.lock().unwrap();
        state["fixture_model"] = json!("switch_mid_probe");
        state["trace"] = json!([]);
    }
    let result = request(&e, 4, "registers_probe", json!({"context":context}));
    assert!(result.is_err(), "changed MIDR must invalidate the probe");
    let status = ok(&e, 5, "status", json!({}));
    assert!(status["register_probe"].is_null());
    let trace = f.state.lock().unwrap().clone();
    let reads = r52_core_cases::native_reads(&trace);
    assert_eq!(reads.last().unwrap()[2], "mpuir");
    assert!(
        status["register_samples"]
            .as_array()
            .unwrap()
            .iter()
            .all(|sample| sample["state"] != "valid")
    );
    ok(&e, 6, "quit", json!({}));
}

#[test]
fn r52_plus_native_id_proofs_can_bootstrap_but_cannot_override_absence_or_chip_policy() {
    for mode in ["native", "absent", "restricted"] {
        let mut f = configured("plus");
        f.project.gdb.env.insert(
            "DEBUGTUI_TEST_REGISTERS".into(),
            json!(["cpsr"]).to_string(),
        );
        if mode == "absent" {
            f.project.gdb.env.insert(
                "DEBUGTUI_TEST_REGISTERS".into(),
                json!(["cpsr", "id_pfr1", "id_dfr0"]).to_string(),
            );
            f.project.gdb.env.insert(
                "DEBUGTUI_TEST_REGISTER_VALUES".into(),
                json!({"cpsr":"0x10", "id_pfr1":"0", "id_dfr0":"0"}).to_string(),
            );
        } else if mode == "restricted" {
            let mut catalogue = debugtui::registers::Catalogue::builtin("cortex-r52+").unwrap();
            for r in &mut catalogue.registers {
                match r.id.as_str() {
                    "pmcr" => r.read_side_effect = true,
                    "icc_ctlr" => r.access_rule.deny = Some("disabled by chip".into()),
                    "ich_vtr" => r.conditions[0].fact = "chip.private".into(),
                    _ => {}
                }
            }
            let path = f.transcript.with_extension("toml");
            fs::write(&path, toml::to_string(&catalogue).unwrap()).unwrap();
            f.project.registers.catalogue = path;
        }
        let e = session::spawn(f.project.clone());
        ok(&e, 1, "connect", json!({}));
        probe(&e, 2);
        let status = ok(&e, 4, "status", json!({}));
        let facts = &status["register_probe"]["facts"];
        let state = f.state.lock().unwrap().clone();
        let calls: Vec<_> = state["trace"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r[1] == "gic" || r[1] == "pmu")
            .collect();
        if mode == "native" {
            for id in ["id_pfr1", "id_dfr0"] {
                let sample = status["register_probe"]["samples"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| s["id"] == id)
                    .unwrap();
                assert_eq!(
                    sample["provenance"]["access"]["r52_core"]["midr"]["hex"], "0x410fd161",
                    "{sample}"
                );
            }
            assert_eq!(calls.len(), 3, "{calls:?}");
            assert_eq!(facts["pmu.counters"]["value"], 4);
            assert_eq!(facts["pmu.present"]["register"], "pmcr");
            assert_eq!(facts["gic.system_interface"]["register"], "icc_ctlr");
            assert_eq!(facts["icc.physical.prebits"]["value"], 5);
            assert_eq!(facts["ich.list_registers"]["value"], 4);
        } else {
            assert!(calls.is_empty(), "{mode}: {calls:?}");
            assert!(facts["pmu.counters"].is_null() && facts["ich.list_registers"].is_null());
        }
        ok(&e, 5, "quit", json!({}));
    }
}

#[test]
fn r52_plus_reprobe_at_same_stop_expires_old_regions_even_at_equal_capacity() {
    for replacement in [Value::Null, json!("revision")] {
        let f = configured("plus");
        let e = session::spawn(f.project.clone());
        ok(&e, 1, "connect", json!({}));
        let old = probe(&e, 2);
        ok(
            &e,
            4,
            "registers_mpu",
            json!({"context":old,"bank":"el2","read":true}),
        );
        f.state.lock().unwrap()["fixture_model"] = replacement;
        let error = request(&e, 5, "registers_probe", json!({"context":old})).unwrap_err();
        assert!(error.contains("MIDR changed"), "{error}");
        let fresh = probe(&e, 6);
        assert_ne!(old["generation"], fresh["generation"]);
        let status = ok(&e, 8, "status", json!({}));
        assert_eq!(
            status["register_probe"]["facts"]["mpu.el2.regions"]["value"],
            20
        );
        for id in ["hprbar19", "hprlar19", "hmair0"] {
            let sample = status["register_samples"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == id)
                .unwrap();
            assert_eq!(sample["state"], "stale", "{id}");
        }
        let cached = ok(
            &e,
            9,
            "registers_mpu",
            json!({"context":fresh,"bank":"el2","read":false}),
        );
        assert!(cached["view"]["regions"][19]["decoded"].is_null());
        ok(&e, 10, "quit", json!({}));
    }
}

#[test]
fn r52_plus_conflict_stops_legacy_cp15_in_this_and_subsequent_requests() {
    for (id, changed) in [("sp_irq", false), ("midr", true)] {
        let mut f = fixture("");
        f.project.registers.banked_command = "aarch64 banked".into();
        f.project.registers.cp15_64_command = "aarch64 mrrc".into();
        let e = session::spawn(f.project.clone());
        ok(&e, 1, "connect", json!({}));
        let context = probe(&e, 2);
        {
            let mut s = f.state.lock().unwrap();
            s["trace"] = json!([]);
            if changed {
                s["fault"] = json!("identity_changed");
            } else {
                s["fixture_model"] = json!("plus");
            }
        }
        let read = ok(
            &e,
            4,
            "registers_read",
            json!({"context":context,"ids":[id,"sctlr","cntpct"],"manual":true}),
        );
        assert_eq!(read["samples"].as_array().unwrap().len(), 1, "{id}");
        assert_eq!(read["samples"][0]["reason"], "reader_unsupported");
        let later = request(
            &e,
            5,
            "registers_read",
            json!({"ids":["sctlr","cntpct"],"manual":true}),
        )
        .unwrap_err();
        assert!(later.contains("MIDR changed"));
        let s = f.state.lock().unwrap().clone();
        let cp = s["trace"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| matches!(r[1].as_str(), Some("mrc" | "mrrc")))
            .count();
        assert_eq!(cp, usize::from(changed), "{id}");
        ok(&e, 6, "quit", json!({}));
    }
}

#[test]
fn r52_plus_coordinator_publishes_invalidated_ui_snapshot_on_failed_refresh() {
    let mut f = configured("plus");
    f.project.cores = (0..2)
        .map(|i| Core {
            name: format!("core{i}"),
            endpoint: format!("localhost:{}", 28970 + i),
            ..Default::default()
        })
        .collect();
    f.project.registers.targets = [
        ("core0".into(), "cpu0".into()),
        ("core1".into(), "cpu1".into()),
    ]
    .into();
    let e = debugtui::coordinator::spawn(f.project.clone());
    ok(&e, 1, "connect", json!({}));
    ok(&e, 2, "control_scope", json!({"scope":"all"}));
    let context = probe(&e, 3);
    assert_eq!(
        ok(&e, 5, "status", json!({}))["register_probe"]["identity"]["model"],
        "Cortex-R52+"
    );
    f.state.lock().unwrap()["fixture_model"] = json!("switch_mid_probe");
    e.send(Request::new(
        6,
        "registers_probe",
        json!({"context":context}),
    ))
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut failed = false;
    let mut invalidated = false;
    while !(failed && invalidated) {
        match e
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            Event::Snapshot { snapshot }
                if snapshot.generation > context["generation"].as_u64().unwrap() =>
            {
                assert!(snapshot.register_probe.is_none());
                assert!(
                    snapshot
                        .register_samples
                        .iter()
                        .all(|s| s.state != debugtui::registers::State::Valid)
                );
                invalidated = true;
            }
            Event::Response {
                id: 6, ok, error, ..
            } => {
                assert!(!ok && error.unwrap().contains("MIDR changed"));
                failed = true;
            }
            _ => {}
        }
    }
    let status = ok(&e, 7, "status", json!({}));
    assert!(status["register_probe"].is_null());
    assert!(
        status["register_samples"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["state"] != "valid")
    );
    ok(&e, 8, "quit", json!({}));
}

#[test]
fn r52_plus_wrong_pmcr_leaves_physical_count_unknown_without_gdb_fallback() {
    let mut f = configured("wrong_pmcr");
    // Make the alternate named register visible so an accidental retry is detectable.
    f.project.gdb.env.insert(
        "DEBUGTUI_TEST_REGISTERS".into(),
        json!(["cpsr", "id_pfr1", "id_dfr0", "pmcr"]).to_string(),
    );
    let e = session::spawn(f.project.clone());
    ok(&e, 1, "connect", json!({}));
    let context = ok(&e, 2, "registers_list", json!({}))["context"].clone();
    let r = ok(&e, 3, "registers_probe", json!({"context":context}));
    assert!(r["probe"]["facts"]["pmu.counters"].is_null());
    let pmcr = r["probe"]["samples"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "pmcr")
        .unwrap();
    assert_eq!(pmcr["reason"], "reader_unsupported");
    assert!(pmcr["value"].is_null());
    assert_eq!(
        pmcr["provenance"]["access"]["route"]["operation"],
        "PMU read pmcr"
    );
    assert!(
        !fs::read_to_string(&f.transcript)
            .unwrap()
            .lines()
            .any(|line| line == "-data-list-register-values r 3")
    );
    ok(&e, 4, "quit", json!({}));
}

#[test]
fn r52_plus_selector_refuses_wrong_identity_before_writing_and_quarantines_bad_restore() {
    for model in [
        json!("plus"),
        json!("alien"),
        json!("revision"),
        Value::Null,
    ] {
        let f = configured("plus");
        let e = session::spawn(f.project.clone());
        ok(&e, 1, "connect", json!({}));
        let context = probe(&e, 2);
        let mut params = json!({"context":context,"kind":"mpu_el2","index":19});
        params["context"]["generation"] = json!(context["generation"].as_u64().unwrap() + 1);
        f.state.lock().unwrap()["trace"] = json!([]);
        assert!(request(&e, 4, "registers_select", params.clone()).is_err());
        assert_eq!(f.state.lock().unwrap()["trace"], json!([]));
        params["context"] = context;
        if model == "plus" {
            f.state.lock().unwrap()["fault"] = json!("r52_selector_forged_restore");
        } else {
            f.state.lock().unwrap()["fixture_model"] = model.clone();
        }
        let err = request(&e, 5, "registers_select", params.clone()).unwrap_err();
        let status = ok(&e, 6, "status", json!({}));
        let cpu = f.state.lock().unwrap()["targets"]["cpu0"].clone();
        if model == "plus" {
            assert!(err.contains("Selector outcome unknown"), "{err}");
            assert_eq!(status["state"], "FAULT");
            assert_eq!(cpu["native_selector_writes"], 2);
        } else {
            assert!(err.contains("midr-changed"), "{err}");
            assert_eq!(status["state"], "STOPPED");
            assert_eq!(
                cpu["native_selector_writes"].as_u64().unwrap_or_default(),
                0
            );
            assert_eq!(cpu["hprselr"], 2);
        }
        assert!(status["register_probe"].is_null());
        let trace = f.state.lock().unwrap()["trace"].clone();
        assert!(request(&e, 7, "registers_select", params).is_err());
        assert_eq!(f.state.lock().unwrap()["trace"], trace);
        ok(&e, 8, "quit", json!({}));
    }
}

#[test]
fn r52_plus_named_identity_never_enables_legacy_mrc_or_selector_writes() {
    let mut f = fixture("");
    f.project.registers.cpu = "cortex-r52+".into();
    f.project.registers.cp15_64_command = "aarch64 mrrc".into();
    f.project.gdb.env.insert(
        "DEBUGTUI_TEST_REGISTERS".into(),
        json!(["cpsr", "midr", "mpuir", "hmpuir"]).to_string(),
    );
    f.project.gdb.env.insert(
        "DEBUGTUI_TEST_REGISTER_VALUES".into(),
        json!({"cpsr":"0x1a","midr":"0x410fd161","mpuir":"0x1800","hmpuir":"0x14"}).to_string(),
    );
    let e = session::spawn(f.project.clone());
    ok(&e, 1, "connect", json!({}));
    let check_closed = |id| {
        let read = ok(
            &e,
            id,
            "registers_read",
            json!({"ids":["sctlr", "cntpct"],"manual":true}),
        );
        for sample in read["samples"].as_array().unwrap() {
            assert_eq!(sample["reason"], "reader_unsupported", "{sample}");
            assert!(sample["provenance"]["access"].is_null());
        }
    };
    check_closed(2);
    let context = probe(&e, 3);
    check_closed(5);
    assert!(
        request(
            &e,
            6,
            "registers_mpu",
            json!({"context":context,"bank":"el1","read":true})
        )
        .unwrap_err()
        .contains("native")
    );
    assert!(
        request(
            &e,
            7,
            "registers_select",
            json!({"context":context,"kind":"mpu_el1","index":2})
        )
        .unwrap_err()
        .contains("native")
    );
    assert_eq!(*f.state.lock().unwrap(), json!({}));
    ok(&e, 8, "quit", json!({}));
}

#[test]
fn mixed_child_and_unknown_catalogues_need_observed_d13_before_mrc_or_mrrc() {
    for (configured_cpu, selected) in [
        ("cortex-r52+", "cortex-r52"),
        ("cortex-r52", "cortex-r52+"),
        ("cortex-r52", "child"),
        ("cortex-r52", "unknown"),
        ("unknown", "cortex-r52"),
    ] {
        let mut f = fixture("");
        f.project.registers.cpu = configured_cpu.into();
        f.project.registers.catalogue = match selected {
            "child" | "unknown" => {
                let path = f.transcript.parent().unwrap().join("selected.toml");
                let definition = if selected == "child" {
                    // A D13 label cannot hide the D16 ancestry of the resolved registers.
                    "version = 1\ncpu = 'cortex-r52'\narchitecture = 'armv8-r-aarch32'\nextends = ['cortex-r52+']\n".to_owned()
                } else {
                    let mut c = debugtui::registers::Catalogue::builtin("cortex-r52").unwrap();
                    c.cpu = "unreviewed-core".into();
                    c.registers
                        .retain(|r| matches!(r.id.as_str(), "sctlr" | "cntpct" | "sp_irq"));
                    toml::to_string(&c).unwrap()
                };
                fs::write(&path, definition).unwrap();
                path
            }
            name => PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join(format!("profiles/registers/{name}.toml")),
        };
        f.project.registers.cp15_64_command = "aarch64 mrrc".into();
        f.project.registers.banked_command = "aarch64 banked".into();
        let e = session::spawn(f.project.clone());
        ok(&e, 1, "connect", json!({}));
        let params = json!({"ids":["sctlr", "cntpct"], "manual":true});
        let closed = ok(&e, 2, "registers_read", params.clone());
        for sample in closed["samples"].as_array().unwrap() {
            assert_eq!(
                sample["reason"], "reader_unsupported",
                "{configured_cpu}/{selected}: {sample}"
            );
            assert!(sample["provenance"]["access"].is_null());
        }
        assert_eq!(*f.state.lock().unwrap(), json!({}));
        let proof = ok(
            &e,
            3,
            "registers_read",
            json!({"ids":["sp_irq"],"manual":true}),
        );
        assert_eq!(
            proof["samples"][0]["provenance"]["access"]["banked"]["midr"]["hex"],
            "0x411fd134"
        );
        let allowed = ok(&e, 4, "registers_read", params.clone());
        for sample in allowed["samples"].as_array().unwrap() {
            assert_eq!(sample["state"], "valid", "{sample}");
        }
        ok(&e, 5, "step", json!({}));
        ok(&e, 6, "wait_stopped", json!({}));
        f.state.lock().unwrap()["trace"] = json!([]);
        let expired = ok(&e, 7, "registers_read", params);
        assert!(
            expired["samples"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["reason"] == "reader_unsupported")
        );
        assert_eq!(f.state.lock().unwrap()["trace"], json!([]));
        ok(&e, 8, "quit", json!({}));
    }
}

#[test]
fn banked_midr_drift_stops_before_legacy_mrc_or_even_a_final_mi_query() {
    let mut f = fixture("");
    f.project.registers.banked_command = "aarch64 banked".into();
    let e = session::spawn(f.project.clone());
    ok(&e, 1, "connect", json!({}));
    let context = probe(&e, 2);
    ok(
        &e,
        4,
        "registers_mpu",
        json!({"context":context,"bank":"el1","read":true}),
    );
    let before = fs::read_to_string(&f.transcript).unwrap();
    {
        let mut state = f.state.lock().unwrap();
        state["fixture_model"] = json!("plus");
        state["trace"] = json!([]);
    }
    let read = ok(
        &e,
        5,
        "registers_read",
        json!({"ids":["sp_irq", "sctlr", "cpsr"],"manual":true}),
    );
    assert_eq!(read["samples"].as_array().unwrap().len(), 1);
    assert_eq!(read["samples"][0]["reason"], "reader_unsupported");
    let transcript = fs::read_to_string(&f.transcript).unwrap();
    assert_eq!(
        transcript[before.len()..].lines().collect::<Vec<_>>(),
        ["-thread-info", "-stack-info-frame"]
    );
    let trace = f.state.lock().unwrap()["trace"].clone();
    assert_eq!(
        trace
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r[1].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["cpu0", "debugtui_banked_protocol", "banked", "outside"]
    );
    let status = ok(&e, 6, "status", json!({}));
    assert!(status["register_probe"].is_null());
    let old = status["register_samples"].as_array().unwrap();
    for id in ["midr", "mpuir", "prbar0", "prlar0"] {
        assert_eq!(
            old.iter().find(|s| s["id"] == id).unwrap()["state"],
            "stale"
        );
    }
    assert!(
        request(
            &e,
            7,
            "registers_mpu",
            json!({"context":context,"bank":"el1"})
        )
        .is_err()
    );
    assert!(request(&e, 8, "registers_read", json!({"ids":["sctlr"]})).is_err());
    assert_eq!(f.state.lock().unwrap()["trace"], trace);
    ok(&e, 9, "quit", json!({}));
}

#[test]
fn receipt_identity_survives_ordinary_requests_and_cache_is_discarded_on_drift() {
    for separate in [true, false] {
        let f = configured("plus");
        let e = session::spawn(f.project.clone());
        ok(&e, 1, "connect", json!({}));
        let first = ok(&e, 2, "registers_read", json!({"ids":["q0"],"manual":true}));
        assert_eq!(first["samples"][0]["state"], "valid");
        {
            let mut state = f.state.lock().unwrap();
            state["trace"] = json!([]);
            let cpu = &mut state["targets"]["cpu0"];
            if separate {
                cpu["r52_midr"] = json!("0x411fd134");
            } else {
                cpu["r52_mutate_on"] = json!("sctlr");
                cpu["r52_mutations"] = json!({"r52_midr":"0x410fd162"});
            }
        }
        let read = ok(
            &e,
            3,
            "registers_read",
            json!({"ids":["sctlr","sp_irq","sctlr","q0"],"manual":true}),
        );
        let samples = read["samples"].as_array().unwrap();
        assert_eq!(samples.len(), if separate { 1 } else { 2 });
        assert!(samples.iter().all(|s| s["state"] != "valid"));
        if !separate {
            assert_eq!(samples[0]["state"], "stale");
        }
        assert!(
            samples.last().unwrap()["detail"]
                .as_str()
                .unwrap()
                .contains("MIDR mismatch")
        );
        let status = ok(&e, 4, "status", json!({}));
        assert!(
            status["register_samples"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["state"] != "valid")
        );
        let state = f.state.lock().unwrap().clone();
        assert_eq!(r52_core_cases::native_reads(&state).len(), 1);
        assert!(
            !state["trace"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r[1] == "vfp")
        );
        ok(&e, 5, "quit", json!({}));
    }
}

#[test]
fn first_native_midr_must_agree_with_its_own_external_word() {
    let f = configured("plus");
    f.state.lock().unwrap()["targets"]["cpu0"]["r52_values"] = json!({"midr":"0x410fd162"});
    let e = session::spawn(f.project.clone());
    ok(&e, 1, "connect", json!({}));
    let result = ok(&e, 2, "registers_read", json!({"ids":["midr","sctlr"]}));
    assert_eq!(result["samples"].as_array().unwrap().len(), 1);
    assert_eq!(result["samples"][0]["reason"], "reader_unsupported");
    assert_eq!(
        r52_core_cases::native_reads(&f.state.lock().unwrap()).len(),
        1
    );
    ok(&e, 3, "quit", json!({}));
}

#[test]
fn same_stop_fresh_probe_cannot_replace_a_prior_d16_identity() {
    let f = configured("plus");
    let e = session::spawn(f.project.clone());
    ok(&e, 1, "connect", json!({}));
    let context = probe(&e, 2);
    {
        let mut state = f.state.lock().unwrap();
        state["fixture_model"] = Value::Null;
        state["trace"] = json!([]);
    }
    let error = request(&e, 4, "registers_probe", json!({"context":context})).unwrap_err();
    assert!(error.contains("MIDR changed"));
    let status = ok(&e, 5, "status", json!({}));
    assert!(status["register_probe"].is_null());
    assert!(
        status["register_samples"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["state"] != "valid")
    );
    assert_eq!(
        r52_core_cases::native_reads(&f.state.lock().unwrap()).len(),
        1
    );
    ok(&e, 6, "quit", json!({}));
}

#[test]
fn seven_adapters_respect_explicit_id_denials_without_gdb_or_tcl_fallback() {
    let mut f = configured("plus");
    let mut catalogue = debugtui::registers::Catalogue::builtin("cortex-r52+").unwrap();
    for id in ["id_pfr1", "id_dfr0"] {
        catalogue
            .registers
            .iter_mut()
            .find(|r| r.id == id)
            .unwrap()
            .access_rule
            .deny = Some("fixture denied ID".into());
    }
    let path = f.transcript.parent().unwrap().join("denied-ids.toml");
    fs::write(&path, toml::to_string(&catalogue).unwrap()).unwrap();
    f.project.registers.catalogue = path;
    let e = session::spawn(f.project.clone());
    ok(&e, 1, "connect", json!({}));
    probe(&e, 2);
    let status = ok(&e, 4, "status", json!({}));
    let read = ok(
        &e,
        5,
        "registers_read",
        json!({"ids":["id_pfr1","id_dfr0"],"manual":true}),
    );
    for samples in [&status["register_probe"]["samples"], &read["samples"]] {
        for id in ["id_pfr1", "id_dfr0"] {
            let s = samples
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == id)
                .unwrap();
            assert_eq!(s["reason"], "access_restricted");
            assert!(s["provenance"]["access"].is_null());
        }
    }
    assert!(status["register_probe"]["facts"]["timer.present"].is_null());
    assert!(
        r52_core_cases::native_reads(&f.state.lock().unwrap())
            .iter()
            .all(|r| r[2] != "id_pfr1" && r[2] != "id_dfr0")
    );
    ok(&e, 6, "quit", json!({}));
}
