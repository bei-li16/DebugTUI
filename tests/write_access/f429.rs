use super::*;
use debugtui::registers::{Catalogue, Component, Writer};
use std::{
    path::Path,
    process::Command,
    sync::OnceLock,
    time::{SystemTime, UNIX_EPOCH},
};

fn nonce() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

fn automatic() -> PathBuf {
    let chip: toml::Value =
        toml::from_str(include_str!("../../tools/devices/stm32f429.toml")).unwrap();
    let reference = chip["chip"]["register_catalogue"].as_str().unwrap();
    assert_eq!(reference, "builtin:registers/stm32f429.toml");
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("profiles")
        .join(reference.strip_prefix("builtin:").unwrap())
}

fn opted_in() -> &'static Path {
    static FILE: OnceLock<PathBuf> = OnceLock::new();
    FILE.get_or_init(|| {
        let root = test_artifacts::root();
        fs::create_dir_all(&root).unwrap();
        let dir = root.join(format!(
            "write f429 catalogue {}-{}",
            std::process::id(),
            nonce()
        ));
        fs::create_dir(&dir).unwrap();
        // A valid sibling would inject an extra writer if the generated file
        // still inherited a named Cortex-M4 parent at load time.
        let mut shadow = Catalogue::builtin("cortex-m4").unwrap();
        let mut extra = shadow.register("r0").unwrap().clone();
        extra.id = "shadow".into();
        shadow.registers.push(extra);
        let sibling = dir.join("cortex-m4.toml");
        fs::write(&sibling, toml::to_string(&shadow).unwrap()).unwrap();
        assert!(
            Catalogue::load(&sibling)
                .unwrap()
                .register("shadow")
                .unwrap()
                .writer
                .is_some()
        );
        let generator = automatic().with_file_name("generate-stm32f429-d-writes.cjs");
        let mut command = Command::new("node");
        command.arg(generator).arg(&dir);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let file = dir.join("stm32f429-d-writes.toml");
        let original = fs::read(&file).unwrap();
        let repeated = command.output().unwrap();
        assert!(!repeated.status.success());
        assert!(String::from_utf8_lossy(&repeated.stderr).contains("EEXIST"));
        assert!(
            fs::read(&file).unwrap() == original,
            "existing output changed"
        );
        file
    })
}

#[test]
fn opt_in_changes_only_the_sixteen_raw_d_writers() {
    let default = Catalogue::load(&automatic()).unwrap();
    assert_eq!(default.registers.len(), 617);
    assert_eq!(
        default
            .registers
            .iter()
            .filter(|r| r.writer.is_some())
            .count(),
        16
    );
    assert!(default.register("fpscr").unwrap().read_side_effect);
    let mut enabled = Catalogue::load(opted_in()).unwrap();
    assert!(enabled.register("shadow").is_none());
    assert_eq!(
        enabled
            .registers
            .iter()
            .filter(|r| r.writer.is_some())
            .count(),
        32
    );
    for i in 0..16 {
        let id = format!("d{i}");
        let r = enabled.registers.iter_mut().find(|r| r.id == id).unwrap();
        assert!(matches!(r.writer.take(), Some(Writer::GdbInteger { name }) if name == id));
        assert_eq!(
            json!(r.write.take()),
            json!({
                "bits":64, "access":"read_write", "effect":"modify", "constraint":{"kind":"none"},
                "read_side_effect":false, "fields":[], "reserved":"unknown", "read_only_write":"unknown",
                "verification":{"kind":"modified"}
            })
        );
    }
    // Include all read conditions, manual sources, S aliases and controls without
    // dumping two entire catalogues on failure.
    assert!(json!(enabled) == json!(default), "unexpected F429 changes");
}

const CPUID: u32 = 0x410f_c241;
const MVFR0: u32 = 0x1011_0021;

fn set_ids(log: &Path, cpuid: u32, mvfr0: u32) {
    let memory = json!({"localhost:3333": {
        "0xe000ed00": format!("{:08x}", cpuid.swap_bytes()),
        "0xe000ef40": format!("{:08x}", mvfr0.swap_bytes()),
    }});
    fs::write(log.with_file_name("memory.json"), memory.to_string()).unwrap();
}

fn start(
    label: &str,
    catalogue: &Path,
    names: Value,
    mvfr0: u32,
    flags: &[(&str, &str)],
) -> (session::EngineHandle, PathBuf) {
    let (mut project, transcript) = fixture(&format!("{label} {}", nonce()), flags);
    project.registers.cpu = "cortex-m4".into();
    project.registers.catalogue = catalogue.to_owned();
    // The mock supplies raw PPB bytes through the worker's GDB memory reader.
    project
        .registers
        .component_owners
        .entry("ppb".into())
        .or_default()
        .insert(
            "core:default".into(),
            Component {
                base: 0,
                channel: String::new(),
                little_endian: true,
            },
        );
    // Configuration alone must never supply the current CPUID or MVFR0 evidence.
    project.registers.facts.insert("vfp.present".into(), 1);
    project.registers.facts.insert("vfp.d_registers".into(), 16);
    set_ids(&transcript, CPUID, mvfr0);
    fs::write(transcript.with_file_name("context.json"), "{}").unwrap();
    for (key, file) in [
        ("DEBUGTUI_TEST_OWNER_MEMORY_FILE", "memory.json"),
        ("DEBUGTUI_TEST_CONTEXT_FILE", "context.json"),
    ] {
        project.gdb.env.insert(
            key.into(),
            transcript
                .with_file_name(file)
                .to_string_lossy()
                .into_owned(),
        );
    }
    project
        .gdb
        .env
        .insert("DEBUGTUI_TEST_REGISTERS".into(), names.to_string());
    let engine = session::spawn(project);
    ok(&engine, 1, "connect", json!({}));
    (engine, transcript)
}

fn observe_ids(engine: &session::EngineHandle, id: u64) -> Value {
    let read = ok(
        engine,
        id,
        "registers_read",
        json!({"ids":["scb.cpuid","fpu.mvfr0"],"manual":true}),
    );
    for index in 0..2 {
        assert_eq!(read["samples"][index]["state"], "valid", "{read}");
        assert_eq!(read["samples"][index]["view"], "physical_core");
    }
    read["context"].clone()
}

fn edit(context: &Value, register: &str, text: &str) -> Value {
    json!({"target":{"kind":"register","id":register},"context":context,
        "selection":{"kind":"register"},"input":{"kind":"unsigned","text":text}})
}

fn refused(engine: &session::EngineHandle, id: u64, context: &Value, register: &str, reason: &str) {
    let (success, _, error) = request(engine, id, "write_preview", edit(context, register, "1"));
    assert!(
        !success && error.as_deref().is_some_and(|e| e.contains(reason)),
        "{register}: {error:?}"
    );
}

#[test]
fn automatic_and_opt_in_both_protect_aliases_status_and_control() {
    let default = automatic();
    for (label, path) in [
        ("f429 default", default.as_path()),
        ("f429 opt in", opted_in()),
    ] {
        let (engine, log) = start(
            label,
            path,
            json!(["d0", "s0", "s31", "d15", "fpscr"]),
            MVFR0,
            &[],
        );
        let context = observe_ids(&engine, 2);
        let auto = ok(&engine, 3, "registers_read", json!({"ids":["fpscr"]}));
        assert_eq!(auto["samples"][0]["state"], "not_read");
        let mut denied = vec![
            "s0",
            "s31",
            "fpscr",
            "scb.cpacr",
            "fpu.fpccr",
            "fpu.fpcar",
            "fpu.fpdscr",
            "fpu.mvfr0",
        ];
        if path == default.as_path() {
            denied.extend(["d0", "d15"]);
        }
        for (index, name) in denied.into_iter().enumerate() {
            refused(
                &engine,
                4 + index as u64,
                &context,
                name,
                "No independent writer",
            );
        }
        ok(&engine, 20, "quit", json!({}));
        assert!(writes(&log).is_empty() && memory_writes(&log).is_empty());
        assert!(
            !fs::read_to_string(log)
                .unwrap()
                .contains("-data-list-register-values r ")
        );
    }
}

#[test]
fn d_writes_require_valid_observations_and_unique_target_names() {
    // Bundled GDB 14.2.90.20240526-git, 2026-12-19, --nx --nh -iex 'set auto-load off'.
    // SHA256 79ea63ed5aae5b13b5282f0729ddd99d705e01bb87ea2f5989def38518cf9be9.
    // -data-list-register-names without an ELF or a target. This is a negative
    // fixture only. The connected F429 name set still needs hardware evidence.
    let mut offline: Vec<_> = (0..13).map(|i| format!("r{i}")).collect();
    offline.extend(["sp", "lr", "pc"].map(String::from));
    offline.extend((0..8).map(|i| format!("f{i}")));
    offline.extend(["fps", "cpsr"].map(String::from));
    offline.resize(91, String::new());
    for (label, names, mvfr0, reason) in [
        (
            "f429 invalid MVFR0",
            json!(["d0"]),
            0x1011_0121,
            "implementation is not confirmed",
        ),
        (
            "f429 offline",
            json!(offline),
            MVFR0,
            "missing or ambiguous",
        ),
        (
            "f429 duplicate",
            json!(["d0", "", "d0"]),
            MVFR0,
            "missing or ambiguous",
        ),
    ] {
        let (engine, log) = start(label, opted_in(), names, mvfr0, &[]);
        let unconfirmed = ok(
            &engine,
            2,
            "registers_read",
            json!({"ids":["fpu.mvfr0"],"manual":true}),
        );
        refused(
            &engine,
            3,
            &unconfirmed["context"],
            "d0",
            "implementation is not confirmed",
        );
        let context = observe_ids(&engine, 4);
        refused(&engine, 5, &context, "d0", reason);
        ok(&engine, 6, "quit", json!({}));
        assert!(writes(&log).is_empty() && memory_writes(&log).is_empty());
    }
}

#[test]
fn d_draft_rechecks_current_id_observations_within_the_same_stop() {
    let (engine, log) = start("f429 changed IDs", opted_in(), json!(["d0"]), MVFR0, &[]);
    for (id, register, cpuid, mvfr0) in [
        (2, "fpu.mvfr0", CPUID, 0x1011_0121),
        (6, "scb.cpuid", 0x410f_c271, MVFR0),
    ] {
        set_ids(&log, CPUID, MVFR0);
        let context = observe_ids(&engine, id);
        let draft = ok(&engine, id + 1, "write_preview", edit(&context, "d0", "1"));
        set_ids(&log, cpuid, mvfr0);
        let read = ok(
            &engine,
            id + 2,
            "registers_read",
            json!({"ids":[register],"manual":true}),
        );
        assert_eq!(read["context"], context);
        assert_eq!(read["samples"][0]["state"], "valid");
        let word = if register == "fpu.mvfr0" {
            mvfr0
        } else {
            cpuid
        };
        assert_eq!(read["samples"][0]["value"]["hex"], format!("0x{word:08x}"));
        let result = ok(
            &engine,
            id + 3,
            "write_apply",
            json!({"draft":draft["draft"]}),
        );
        assert_eq!(result["outcome"], "not_sent", "{result}");
        assert_eq!(result["code"], "precondition_failed");
        assert!(
            result["error"]
                .as_str()
                .unwrap()
                .contains("implementation is not confirmed")
        );
    }
    ok(&engine, 10, "quit", json!({}));
    assert!(writes(&log).is_empty() && memory_writes(&log).is_empty());
}

#[test]
fn d_preview_and_send_require_the_actual_gdb_frame_and_thread() {
    let (engine, log) = start("f429 selection", opted_in(), json!(["d0"]), MVFR0, &[]);
    let context = observe_ids(&engine, 2);
    let file = log.with_file_name("context.json");
    fs::write(&file, json!({"thread":"1","frame":1}).to_string()).unwrap();
    refused(&engine, 3, &context, "d0", "frame 0");
    for (id, changed) in [
        (4, json!({"thread":"1","frame":1})),
        (6, json!({"thread":"2","frame":0})),
    ] {
        fs::write(&file, json!({"thread":"1","frame":0}).to_string()).unwrap();
        let draft = ok(&engine, id, "write_preview", edit(&context, "d0", "1"));
        assert_eq!(draft["thread"], "1");
        fs::write(&file, changed.to_string()).unwrap();
        let result = ok(
            &engine,
            id + 1,
            "write_apply",
            json!({"draft":draft["draft"]}),
        );
        assert_eq!(result["outcome"], "not_sent", "{result}");
        assert_eq!(result["code"], "precondition_failed");
    }
    ok(&engine, 8, "quit", json!({}));
    assert!(writes(&log).is_empty() && memory_writes(&log).is_empty());
}

#[test]
fn d_readback_drops_matching_bits_if_the_frame_or_thread_changes() {
    // These switches change the selection on the first raw GDB register read.
    // The two ID observations use memory, so that first read is verification.
    for flag in [
        "DEBUGTUI_TEST_CAPABILITY_FRAME_CHANGE",
        "DEBUGTUI_TEST_CAPABILITY_THREAD_CHANGE",
    ] {
        let (engine, log) = start(flag, opted_in(), json!(["d0"]), MVFR0, &[(flag, "1")]);
        let context = observe_ids(&engine, 2);
        let draft = ok(&engine, 3, "write_preview", edit(&context, "d0", "1"));
        let result = ok(&engine, 4, "write_apply", json!({"draft":draft["draft"]}));
        assert_eq!(result["outcome"], "accepted", "{flag}: {result}");
        assert_eq!(result["code"], "verification_context_changed");
        assert!(result.get("observed").is_none());
        ok(&engine, 5, "quit", json!({}));
        assert_eq!(writes(&log).len(), 1);
        assert!(memory_writes(&log).is_empty());
        let commands = fs::read_to_string(log).unwrap();
        let (_, sent) = commands.split_once("-data-write-register-values ").unwrap();
        let (before, _) = sent.split_once("-data-list-register-values r 0").unwrap();
        assert!(before.contains("-thread-info") && before.contains("-stack-info-frame"));
    }
}

#[test]
fn opted_in_d_writes_invalidate_and_refresh_both_s_halves() {
    let (engine, log) = start(
        "f429 data",
        opted_in(),
        json!(["", "d15", "s0", "", "d0", "s1"]),
        MVFR0,
        &[],
    );
    for (id, views, raw, low, high) in [
        (
            2,
            ["d0", "s0", "s1"],
            "0x7fc01234bf800000",
            "0xbf800000",
            "0x7fc01234",
        ),
        (
            12,
            ["d15", "s30", "s31"],
            "0xff80000000000001",
            "0x00000001",
            "0xff800000",
        ),
    ] {
        let context = observe_ids(&engine, id);
        let read = |n| {
            ok(
                &engine,
                n,
                "registers_read",
                json!({"ids":views,"manual":true}),
            )
        };
        let before = read(id + 1);
        let draft = ok(
            &engine,
            id + 2,
            "write_preview",
            edit(&context, views[0], raw),
        );
        let result = ok(
            &engine,
            id + 3,
            "write_apply",
            json!({"draft":draft["draft"]}),
        );
        assert_eq!(result["outcome"], "verified", "{result}");
        assert_eq!(result["verification_basis"], "gdb_register_view");
        assert_eq!(result["physical_storage_verified"], false);
        assert_eq!(result["verification_mask"]["hex"], "0xffffffffffffffff");
        assert_eq!(result["observed"]["hex"], raw);
        let status = ok(&engine, id + 4, "status", json!({}));
        for (index, name) in views.iter().enumerate() {
            let cached = status["register_samples"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == *name)
                .unwrap();
            assert_eq!(before["samples"][index]["state"], "valid");
            assert_eq!(cached["state"], "stale", "{name}");
            assert_eq!(cached["value"], before["samples"][index]["value"]);
        }
        refused(
            &engine,
            id + 5,
            &result["context_after"],
            views[0],
            "implementation is not confirmed",
        );
        observe_ids(&engine, id + 6);
        let after = read(id + 7);
        for (index, hex) in [raw, low, high].iter().enumerate() {
            assert_eq!(after["samples"][index]["state"], "valid");
            assert_eq!(after["samples"][index]["value"]["hex"], *hex);
        }
    }
    ok(&engine, 22, "quit", json!({}));
    assert_eq!(
        writes(&log),
        [
            "-data-write-register-values x 4 0x7fc01234bf800000",
            "-data-write-register-values x 1 0xff80000000000001",
        ]
    );
    assert!(memory_writes(&log).is_empty());
}
