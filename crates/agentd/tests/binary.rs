//! The agentd binary: `agentd serve` answers /ping on the configured address; usage errors exit 2.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::scratch;
use std::process::Command;
use std::time::{Duration, Instant};

const EXE: &str = env!("CARGO_BIN_EXE_agentd");

/// Issue 1322: a port that was free a moment ago and that this process may connect to (`common::reachable_listener`), for a worker
/// that a test starts on it and reaches there.
fn free_port() -> u16 {
    common::reachable_listener().local_addr().unwrap().port()
}

#[test]
fn serve_answers_ping_until_killed() {
    let d = scratch("bin-serve");
    let port = free_port();
    let mut child = Command::new(EXE)
        .arg("serve")
        .env("AGENTD_LISTEN", format!("127.0.0.1:{port}"))
        .env("AGENTD_WORKSPACE_ROOT", d.join("ws"))
        .env("AGENTD_DATA_ROOT", d.join("data"))
        .env("AGENTD_RUNTIME_DIR", d.join("run"))
        .env_remove("AGENTD_EXE")
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let body = loop {
        let out = Command::new("curl")
            .args(["-s", &format!("http://127.0.0.1:{port}/ping")])
            .output()
            .unwrap();
        if out.status.success() && !out.stdout.is_empty() {
            break String::from_utf8(out.stdout).unwrap();
        }
        assert!(
            Instant::now() < deadline,
            "agentd serve never answered /ping"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    child.kill().unwrap();
    let _ = child.wait();
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["status"], "Healthy");
    assert!(v["time_of_last_update"].as_u64().unwrap() > 0);
}

/// `agentd serve --listen 127.0.0.1:0` takes a free port of its own and its listening line names the port it got, so a caller that
/// starts it never picks a port, lets it go and hands it over. The worker answers `/ping` at the address of that line.
#[test]
fn serve_on_port_0_takes_its_own_port_and_names_it() {
    let d = scratch("bin-serve-port-0");
    let log_file = d.join("agentd.log");
    let mut child = Command::new(EXE)
        .args(["serve", "--listen", "127.0.0.1:0"])
        .env("AGENTD_WORKSPACE_ROOT", d.join("ws"))
        .env("AGENTD_DATA_ROOT", d.join("data"))
        .env("AGENTD_RUNTIME_DIR", d.join("run"))
        .env_remove("AGENTD_EXE")
        .stderr(std::fs::File::create(&log_file).unwrap())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let addr = loop {
        let log = std::fs::read_to_string(&log_file).unwrap_or_default();
        if let Some(addr) = log
            .lines()
            .find_map(|l| l.strip_prefix("agentd: listening on "))
        {
            break addr.to_string();
        }
        if Instant::now() >= deadline || child.try_wait().unwrap().is_some() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("agentd serve never said where it listens:\n{log}");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let out = Command::new("curl")
        .args(["-s", &format!("http://{addr}/ping")])
        .output()
        .unwrap();
    child.kill().unwrap();
    let _ = child.wait();
    let port: u16 = addr.rsplit_once(':').unwrap().1.parse().unwrap();
    assert_ne!(
        port, 0,
        "the listening line names the port the worker got, not the 0 it was given: {addr}"
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    assert_eq!(v["status"], "Healthy", "/ping at {addr}");
}

#[test]
fn a_taken_port_exits_1_and_usage_errors_exit_2() {
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = busy.local_addr().unwrap().to_string();
    let out = Command::new(EXE)
        .args(["serve", "--listen", &addr])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for args in [
        vec!["serve", "--listen", "not-an-address"],
        vec!["frobnicate"],
        vec![],
    ] {
        assert_eq!(
            Command::new(EXE)
                .args(&args)
                .output()
                .unwrap()
                .status
                .code(),
            Some(2),
            "{args:?}"
        );
    }
    let v = Command::new(EXE).arg("--version").output().unwrap();
    assert!(v.status.success());
    assert!(String::from_utf8_lossy(&v.stdout).starts_with("agentd "));
}
