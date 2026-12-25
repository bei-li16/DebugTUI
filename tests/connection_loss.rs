#![cfg(windows)]
//! Use the real worker/MI pipe and an owned, otherwise silent service.
#[path = "support/artifacts.rs"]
mod test_artifacts;

use debugtui::{
    config::{ControlScope, Core, Project, Service},
    coordinator,
    session::{EngineHandle, Event, Request, state},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};

fn fixture(case: &str, multi: bool) -> (Project, PathBuf) {
    let dir = test_artifacts::root().join(format!("loss-{case}-{multi}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("commands.txt"), "").unwrap();
    fs::write(dir.join("notify.json"), "{}").unwrap();
    let mut p = Project::default();
    p.gdb.executable = "node".into();
    p.gdb.args = vec![format!("{}/tests/mock-gdb.cjs", env!("CARGO_MANIFEST_DIR"))];
    p.gdb
        .env
        .insert("DEBUGTUI_TEST_REGISTERS".into(), "[]".into());
    p.gdb
        .env
        .insert("DEBUGTUI_TEST_PAUSE".into(), "hold".into());
    for (key, file) in [
        ("DEBUGTUI_TEST_TRANSCRIPT", "commands.txt"),
        ("DEBUGTUI_TEST_NOTIFY_FILE", "notify.json"),
    ] {
        p.gdb
            .env
            .insert(key.into(), dir.join(file).to_string_lossy().into_owned());
    }
    p.target.endpoint = "localhost:35211".into();
    p.session.on_exit = "detach".into();
    if multi {
        p.cores = (0..2)
            .map(|i| Core {
                name: format!("cpu{i}"),
                endpoint: format!("localhost:{}", 35211 + i),
                ..Core::default()
            })
            .collect();
    }
    (p, dir)
}

fn request(engine: &EngineHandle, id: u64, method: &str) -> Result<Value, String> {
    engine.send(Request::new(id, method, json!({}))).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Event::Response {
            id: found,
            ok,
            result,
            error,
        } = engine
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|e| panic!("{method}: {e}"))
            && found == id
        {
            return if ok {
                Ok(result)
            } else {
                Err(error.unwrap_or_default())
            };
        }
    }
}

fn wait_for_loss(engine: &EngineHandle, lost_endpoints: &[&str]) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Event::Snapshot { snapshot } = engine
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("no asynchronous FAULT notification")
        {
            if snapshot.cores.is_empty() {
                if snapshot.state != state::FAULT {
                    continue;
                }
            } else if !lost_endpoints.iter().all(|endpoint| {
                snapshot
                    .cores
                    .iter()
                    .any(|core| core.endpoint == *endpoint && core.state == state::FAULT)
            }) {
                continue;
            }
            if snapshot.state == state::FAULT {
                assert_eq!(snapshot.stop_reason, "connection-lost");
            }
            for core in &snapshot.cores {
                if !lost_endpoints.contains(&core.endpoint.as_str()) {
                    assert_eq!(core.state, state::STOPPED);
                }
            }
            return;
        }
    }
}

#[test]
fn silent_service_exit_faults_all_cores_without_status_requests_and_reconnects_once() {
    for multi in [false, true] {
        let (mut p, dir) = fixture("service", multi);
        let marker = dir.join("exit.flag");
        fs::write(&marker, "run").unwrap();
        p.service = Some(Service {
            command: "node".into(),
            args: vec![
                "-e".into(),
                "const fs=require('fs'); setInterval(()=>{if(fs.readFileSync(process.argv[1],'utf8')==='exit')process.exit(7)},25);console.log('ready')".into(),
                marker.to_string_lossy().into_owned(),
            ],
            ready: vec!["ready".into()],
            ..Service::default()
        });
        let engine = coordinator::spawn(p);
        request(&engine, 1, "connect").unwrap();
        request(&engine, 2, "continue").unwrap();
        assert_eq!(
            request(&engine, 3, "status").unwrap()["state"],
            state::RUNNING
        );
        fs::write(&marker, "exit").unwrap();
        let lost = if multi {
            &["localhost:35211", "localhost:35212"][..]
        } else {
            &["localhost:35211"][..]
        };
        wait_for_loss(&engine, lost);
        fs::write(&marker, "run").unwrap();
        request(&engine, 4, "reconnect").unwrap();
        let status = request(&engine, 5, "status").unwrap();
        assert_eq!(status["state"], state::STOPPED);
        if multi {
            let cores = status["cores"].as_array().unwrap();
            assert_eq!(cores.len(), 2);
            assert!(cores.iter().all(|core| core["state"] == state::STOPPED));
        }
        let commands = fs::read_to_string(dir.join("commands.txt")).unwrap();
        assert!(!commands.contains("-target-detach"), "{commands}");
        assert!(!commands.contains("-exec-interrupt"), "{commands}");
        assert!(commands.contains("-gdb-exit"), "{commands}");
        fs::write(&marker, "exit").unwrap();
        wait_for_loss(&engine, lost);
        request(&engine, 6, "quit").unwrap();
    }
}

#[test]
fn gdb_eof_reconnects_once_and_still_detaches_healthy_peers() {
    for multi in [false, true] {
        let (p, dir) = fixture("gdb", multi);
        let engine = coordinator::spawn(p);
        request(&engine, 1, "connect").unwrap();
        fs::write(
            dir.join("notify.json"),
            r#"{"localhost:35211":"disconnect"}"#,
        )
        .unwrap();
        wait_for_loss(&engine, &["localhost:35211"]);
        fs::write(dir.join("notify.json"), "{}").unwrap();
        request(&engine, 2, "reconnect").unwrap();
        let status = request(&engine, 3, "status").unwrap();
        assert_eq!(status["state"], state::STOPPED);
        if multi {
            let cores = status["cores"].as_array().unwrap();
            assert_eq!(cores.len(), 2);
            assert!(cores.iter().all(|core| core["state"] == state::STOPPED));
        }
        let commands = fs::read_to_string(dir.join("commands.txt")).unwrap();
        assert_eq!(
            commands.matches("-target-detach").count(),
            usize::from(multi)
        );
        request(&engine, 4, "quit").unwrap();
    }
}

#[test]
fn group_wait_reports_a_lost_core_instead_of_timing_out_or_claiming_stopped() {
    for running in [false, true] {
        let (mut p, dir) = fixture(
            if running {
                "group-running"
            } else {
                "group-stopped"
            },
            true,
        );
        p.multicore.scope = ControlScope::All;
        let engine = coordinator::spawn(p);
        request(&engine, 1, "connect").unwrap();
        if running {
            request(&engine, 2, "continue").unwrap();
        }
        let status = request(&engine, 3, "status").unwrap();
        let active = status["core"]["endpoint"].as_str().unwrap();
        // Lose the active core while waiting, or a peer of an already stopped core.
        let lost = status["cores"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| (c["endpoint"] == active) == running)
            .unwrap();
        let endpoint = lost["endpoint"].as_str().unwrap();
        let notice = || {
            fs::write(
                dir.join("notify.json"),
                json!({(endpoint):"disconnect"}).to_string(),
            )
            .unwrap()
        };
        if !running {
            notice();
            wait_for_loss(&engine, &[endpoint]);
        }
        engine
            .send(Request::new(
                4,
                "wait_stopped",
                json!({"scope":"all","timeout_ms":15000}),
            ))
            .unwrap();
        if running {
            notice();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Event::Response {
                id: 4, ok, error, ..
            } = engine
                .events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("wait_stopped blocked after connection loss")
            {
                assert!(!ok, "a faulted core cannot confirm a group stop");
                let error = error.unwrap();
                assert!(
                    error.contains("Group wait failed")
                        && error.contains(lost["name"].as_str().unwrap()),
                    "{error}"
                );
                break;
            }
        }
        fs::write(dir.join("notify.json"), "{}").unwrap();
        request(&engine, 5, "reconnect").unwrap();
        request(&engine, 6, "quit").unwrap();
    }
}

#[test]
fn reconnect_propagates_real_release_and_gdb_exit_failures() {
    for (failure, expected) in [
        ("release", "Fixture release failed"),
        ("exit", "Fixture exit failed"),
    ] {
        let (mut p, dir) = fixture(failure, false);
        p.gdb
            .env
            .insert("DEBUGTUI_TEST_EXIT_FAILURE".into(), failure.into());
        let engine = coordinator::spawn(p);
        request(&engine, 1, "connect").unwrap();
        let error = request(&engine, 2, "reconnect").unwrap_err();
        assert!(error.contains(expected), "{error}");
        let commands = fs::read_to_string(dir.join("commands.txt")).unwrap();
        assert_eq!(commands.matches("-target-select").count(), 1);
        request(&engine, 3, "quit").unwrap();
    }
}
