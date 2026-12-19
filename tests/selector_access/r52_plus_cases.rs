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
        json!(["cpsr"]).to_string(),
    );
    *f.state.lock().unwrap() = json!({"fixture_model":model,"current":"outside","trace":[],
        "targets":{"cpu0":{"pmselr":3,"el1_count":24,"el2_count":20}}});
    f
}

#[test]
fn older_backend_retains_named_gdb_id_probe_without_native_id_dispatch() {
    let mut f = configured("plus");
    f.state.lock().unwrap()["fault"] = json!("r52_core_legacy_abi");
    f.project.gdb.env.insert(
        "DEBUGTUI_TEST_REGISTERS".into(),
        json!(["cpsr", "id_pfr1", "id_dfr0"]).to_string(),
    );
    let engine = session::spawn(f.project.clone());
    ok(&engine, 1, "connect", json!({}));
    let context = ok(&engine, 2, "registers_list", json!({}))["context"].clone();
    let result = ok(&engine, 3, "registers_probe", json!({"context":context}));
    for id in ["id_pfr1", "id_dfr0"] {
        let sample = result["probe"]["samples"]
            .as_array()
            .unwrap()
            .iter()
            .find(|sample| sample["id"] == id)
            .unwrap();
        assert_eq!(sample["source"], format!("gdb:{id}"));
        assert_eq!(sample["state"], "valid");
    }
    let read = ok(
        &engine,
        4,
        "registers_read",
        json!({"ids":["id_pfr1"],"manual":true}),
    );
    assert_eq!(read["samples"][0]["reason"], "reader_unsupported");
    assert!(
        !f.state.lock().unwrap()["trace"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| {
                r[1] == "r52_read" && matches!(r[2].as_str(), Some("id_pfr1" | "id_dfr0"))
            })
    );
    assert_eq!(ok(&engine, 5, "status", json!({}))["state"], "STOPPED");
    ok(&engine, 6, "quit", json!({}));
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
        ("el2.present", 1),
        ("timer.present", 1),
        ("gic.system_interface", 1),
        ("pmu.version", 3),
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
    for (id, raw) in [("id_pfr1", "0x10111011"), ("id_dfr0", "0x03010066")] {
        let sample = p["samples"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .unwrap();
        assert_eq!(sample["value"]["hex"], raw);
        assert_eq!(sample["source"], "openocd:aarch64 r52_read");
        assert_eq!(
            sample["provenance"]["access"]["r52_core"]["midr"]["hex"],
            "0x410fd161"
        );
    }
    assert_eq!(p["gdb_names"], json!(["cpsr"]));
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
    for row in state["trace"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r[1] == "r52_select")
    {
        assert_eq!(row[5], "0x410fd161");
    }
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
        probe(&e, 2);
        if model == "plus" {
            // A self-consistent D13 receipt still conflicts with the current D16 probe.
            f.state.lock().unwrap()["fixture_model"] = Value::Null;
        } else {
            let reads = f.state.lock().unwrap().clone();
            assert_eq!(r52_core_cases::native_reads(&reads).len(), 1);
            assert_eq!(r52_core_cases::native_reads(&reads)[0][2], "midr");
        }
        let samples = read_all(&e, 4);
        assert_eq!(
            samples.as_array().unwrap().len(),
            if model == "plus" { 1 } else { READ_IDS.len() }
        );
        for (index, id) in READ_IDS
            .iter()
            .take(samples.as_array().unwrap().len())
            .enumerate()
        {
            let sample = &samples[index];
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
        ok(&e, 5, "quit", json!({}));
    }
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
    assert_eq!(reads[1][2], "id_pfr1");
    ok(&e, 5, "quit", json!({}));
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
fn r52_plus_selector_refuses_target_drift_before_writes_and_quarantines_bad_restoration() {
    for model in [json!("plus"), json!("alien"), Value::Null] {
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
        if model == "plus" {
            assert!(err.contains("Selector outcome unknown"), "{err}");
            assert_eq!(status["state"], "FAULT");
        } else {
            assert!(err.contains("identity-changed"), "{err}");
            assert_eq!(status["state"], "STOPPED");
            assert!(f.state.lock().unwrap()["targets"]["cpu0"]["native_selector_writes"].is_null());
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
fn named_gdb_d13_midr_does_not_authorize_a_separate_legacy_tcl_target() {
    for (discard, duplicate) in [(false, false), (true, false), (false, true)] {
        let mut f = fixture("");
        f.project.registers.cp15_64_command = "aarch64 mrrc".into();
        if duplicate {
            f.project.gdb.env.insert(
                "DEBUGTUI_TEST_REGISTERS".into(),
                json!(["cpsr", "midr", "midr"]).to_string(),
            );
        }
        f.project.registers.catalogue = f.transcript.with_file_name("child.toml");
        fs::write(
            &f.project.registers.catalogue,
            "version=1\ncpu='cortex-r52'\narchitecture='armv8-r-aarch32'\nextends=['cortex-r52']\n",
        )
        .unwrap();
        f.state.lock().unwrap()["fixture_model"] = json!("plus");
        if discard {
            f.project
                .gdb
                .env
                .insert("DEBUGTUI_TEST_CAPABILITY_THREAD_CHANGE".into(), "1".into());
        }
        let engine = session::spawn(f.project.clone());
        ok(&engine, 1, "connect", json!({}));
        let context = ok(&engine, 2, "registers_list", json!({}))["context"].clone();
        let observed = request(&engine, 3, "registers_probe", json!({"context":context}));
        if discard {
            assert!(observed.unwrap_err().contains("discarded capability probe"));
        } else {
            let probe = observed.unwrap();
            if duplicate {
                assert!(probe["probe"]["identity"].is_null());
            } else {
                assert_eq!(probe["probe"]["identity"]["model"], "Cortex-R52");
            }
        }
        let reads = ok(
            &engine,
            4,
            "registers_read",
            json!({"ids":["sctlr","cntpct"],"manual":true}),
        );
        for sample in reads["samples"].as_array().unwrap() {
            assert_eq!(sample["reason"], "reader_unsupported", "{sample}");
            assert!(sample["provenance"]["access"].is_null());
        }
        assert!(f.state.lock().unwrap()["trace"].is_null());
        ok(&engine, 5, "quit", json!({}));
    }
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
