//! Issue 1323: the fallback bind of agentd's tool server and research server. When the fixed port is taken, a server binds port 0 and the kernel
//! picks a port of the ephemeral range; the engine's sandbox closes some ports to connect (`Policy::deny_connect`), and the self-check connects
//! from agentd, which no sandbox confines. So the bind (`direct::loopback::bind`, one function for both servers) binds again while the port the
//! kernel gave is closed to the engine, and a closed set that every try hits ends in an error that says so.
//!
//! A test cannot choose the port the kernel gives, so the closed set here holds "the first port the kernel gives": the first port other than
//! the fixed one that the bind asks about is closed from then on.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;
#[allow(unused_imports)]
use crate::hook_support;
#[allow(unused_imports)]
use crate::research_support;
#[allow(unused_imports)]
use crate::tools_support;

use agentd::config::Config;
use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::loopback::{self, ClosedPorts};
use agentd::direct::research::settings::Settings as ResearchSettings;
use agentd::direct::research::{Parts, ResearchHook};
use agentd::direct::tools::ToolsHook;
use agentd::direct::tools::settings::Settings as ToolsSettings;
use agentd::sandbox::Policy;
use direct_support::{Direct, Opts};
use harness_protocol::research::route as paths;
use harness_protocol::research::{LimitsResponse, ResearchLimits, ResearchProvider, ResearchUsage};
use hook_support::Rig;
use research_support::{FakeRoute, FakeStore};
use serde_json::json;
use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tools_support::echo::Echo;
use tools_support::{request, rpc};

/// A port that something holds for the length of the test, so a bind of it fails with "address in use". Issue 1322: the port comes from
/// the rig's helper, so a port the session closes is never the one held.
fn taken() -> (std::net::TcpListener, u16) {
    let l = common::reachable_listener();
    let port = l.local_addr().unwrap().port();
    (l, port)
}

/// A closed set that holds the first port the kernel gives: the first port other than `fixed` it is asked about, and that port only. The
/// second value reads which port that was.
fn first_kernel_port_closed(fixed: u16) -> (ClosedPorts, Arc<Mutex<Option<u16>>>) {
    let first: Arc<Mutex<Option<u16>>> = Arc::new(Mutex::new(None));
    let seen = first.clone();
    let closed = ClosedPorts::check(move |p| {
        if p == fixed {
            return false;
        }
        let mut f = seen.lock().unwrap();
        *f.get_or_insert(p) == p
    });
    (closed, first)
}

/// The first port the kernel gave, which the closed set holds. On a bind that never asked (the base), the port the server got was never checked:
/// it is the first port the kernel gave, so the set is asked about it now.
fn first_of(first: &Mutex<Option<u16>>, closed: &ClosedPorts, got: u16) -> u16 {
    let asked = *first.lock().unwrap();
    asked.unwrap_or_else(|| {
        let _ = closed.closes(got);
        got
    })
}

#[tokio::test]
async fn i1323_the_shared_bind_binds_again_when_the_first_port_the_kernel_gives_is_closed() {
    let (_hold, fixed) = taken();
    let (closed, first) = first_kernel_port_closed(fixed);
    let l = loopback::bind(fixed, &closed, "tools").await.unwrap();
    let got = l.local_addr().unwrap();
    assert!(got.ip().is_loopback(), "{got}");
    assert_ne!(got.port(), fixed);
    let first = first_of(&first, &closed, got.port());
    assert_ne!(
        got.port(),
        first,
        "the bind handed out port {first}, the first port the kernel gave, which the engine may not connect to"
    );
    assert!(!closed.closes(got.port()));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1323_the_tool_server_binds_again_when_the_first_port_the_kernel_gives_is_closed() {
    let (_hold, fixed) = taken();
    let (closed, first) = first_kernel_port_closed(fixed);
    let mut rig = Rig::new().await;
    let hook = ToolsHook::new(ToolsSettings {
        port: fixed,
        ..ToolsSettings::default()
    })
    .with_closed_ports(closed.clone());
    let (echo, _) = Echo::new();
    rig.start(&hook, vec![echo]).await;
    let note = hook.note().unwrap();
    assert!(note.enabled, "{note:?} {:?}", rig.tools_log());
    // The port written into the engine's settings is the port the server bound (guard), and the engine may connect to it.
    let port = rig.file_port();
    assert_eq!(hook.port(), Some(port));
    assert_ne!(port, fixed);
    let first = first_of(&first, &closed, port);
    assert_ne!(
        port, first,
        "the engine's settings name port {first}, the first port the kernel gave, which the engine may not connect to"
    );
    assert_eq!(
        rig.engine_env.get("HAMH_TOOLS_URL").map(String::as_str),
        Some(format!("http://127.0.0.1:{port}/mcp").as_str())
    );
    let ping = rpc(rig.addr(), &request(json!(1), "ping", json!({}))).await;
    assert_eq!(ping.status, 200);
    hook.stop_for_tests().await;
}

fn limits_answer() -> LimitsResponse {
    LimitsResponse {
        enabled: true,
        provider: Some(ResearchProvider::Fixture),
        limits: ResearchLimits::default(),
        usage: ResearchUsage::default(),
        expires_at: None,
    }
}

/// Starts a whole run with the research module on `port` and `closed`, and reads the address the engine got.
async fn research_address(port: u16, closed: ClosedPorts) -> (Direct, SocketAddr) {
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_SILENCE_S", "2".to_string())],
        ..Opts::default()
    })
    .await;
    let route = Arc::new(FakeRoute::default());
    route.always(paths::LIMITS, &limits_answer());
    let hook = ResearchHook::with_parts(
        ResearchSettings {
            port,
            retry_pause: Duration::from_millis(5),
            ..ResearchSettings::default()
        },
        Parts {
            route,
            store: Arc::new(FakeStore::default()),
        },
    )
    .with_closed_ports(closed);
    let deps = Deps {
        hooks: Some(Hooks::new(vec![Arc::new(hook) as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let (app, req) = (d.app.clone(), d.req.clone());
    let run = tokio::spawn(async move {
        agentd::direct::run_with(&app, req, &deps).await;
    });
    let started = Instant::now();
    let url = loop {
        if let Some(u) = d
            .engine_probe()
            .lines()
            .find_map(|l| l.strip_prefix("HAMH_RESEARCH_URL="))
            .map(str::to_string)
        {
            break u;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "no research address: {:?}",
            d.log.lines()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    run.await.unwrap();
    let addr: SocketAddr = url.strip_prefix("http://").unwrap().parse().unwrap();
    (d, addr)
}

#[tokio::test(flavor = "multi_thread")]
async fn i1323_the_research_server_binds_again_when_the_first_port_the_kernel_gives_is_closed() {
    let (_hold, fixed) = taken();
    let (closed, first) = first_kernel_port_closed(fixed);
    let (_d, addr) = research_address(fixed, closed.clone()).await;
    assert!(addr.ip().is_loopback(), "{addr}");
    assert_ne!(addr.port(), fixed);
    let first = first_of(&first, &closed, addr.port());
    assert_ne!(
        addr.port(),
        first,
        "the engine was given port {first}, the first port the kernel gave, which the engine may not connect to"
    );
}

#[tokio::test]
async fn i1323_a_free_fixed_port_is_used_as_before() {
    // Guard: the fixed port, free and open to the engine, is the port the server gets.
    let port = {
        let l = common::reachable_listener();
        l.local_addr().unwrap().port()
    };
    let l = loopback::bind(port, &ClosedPorts::none(), "research")
        .await
        .unwrap();
    assert_eq!(l.local_addr().unwrap().port(), port);
    drop(l);
    let (closed, _) = first_kernel_port_closed(port);
    let l = loopback::bind(port, &closed, "tools").await.unwrap();
    assert_eq!(l.local_addr().unwrap().port(), port);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1323_a_closed_set_that_every_try_hits_ends_in_an_error_that_says_so() {
    let (_hold, fixed) = taken();
    let asked: Arc<Mutex<BTreeSet<u16>>> = Arc::new(Mutex::new(BTreeSet::new()));
    // A closed port the kernel gave earlier that the bind let go while it was still trying (it must keep each one bound).
    let let_go: Arc<Mutex<Option<u16>>> = Arc::new(Mutex::new(None));
    let seen = asked.clone();
    let released = let_go.clone();
    let closed = ClosedPorts::check(move |p| {
        if p != fixed {
            let mut s = seen.lock().unwrap();
            for earlier in s.iter() {
                if std::net::TcpListener::bind(("127.0.0.1", *earlier)).is_ok() {
                    released.lock().unwrap().get_or_insert(*earlier);
                }
            }
            s.insert(p);
        }
        true
    });
    // The bind runs on a thread of its own with its own runtime, and the test waits on a channel with a time limit: the limit holds even if
    // the bind never yields to a runtime (a task of the test's runtime that never yields would keep the timer from firing).
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _ = tx.send(rt.block_on(loopback::bind(fixed, &closed, "research")));
    });
    let out = rx
        .recv_timeout(Duration::from_secs(20))
        .expect("the bind ends within its tries");
    let err = match out {
        Ok(l) => panic!(
            "the bind returned port {}, which every port of the set closes to the engine",
            l.local_addr().unwrap().port()
        ),
        Err(e) => e,
    };
    assert!(err.starts_with("research: "), "{err}");
    assert!(err.contains("closed to the engine"), "{err}");
    // Bounded, and every try a port of its own: a closed port stays held while the next one is asked.
    assert_eq!(
        *let_go.lock().unwrap(),
        None,
        "the bind let a closed port go while it was still asking: the kernel could hand it back"
    );
    assert_eq!(
        asked.lock().unwrap().len(),
        loopback::FALLBACK_TRIES,
        "{err}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1323_the_tool_server_is_down_when_every_port_is_closed_and_names_no_port() {
    let (_hold, fixed) = taken();
    let mut rig = Rig::new().await;
    let hook = ToolsHook::new(ToolsSettings {
        port: fixed,
        ..ToolsSettings::default()
    })
    .with_closed_ports(ClosedPorts::check(|_| true));
    let (echo, _) = Echo::new();
    rig.start(&hook, vec![echo]).await;
    let note = hook.note().unwrap();
    assert!(!note.enabled, "{note:?}");
    assert_eq!(note.reason.as_deref(), Some("bind-failed"));
    assert!(!rig.engine_env.contains_key("HAMH_TOOLS_URL"));
    assert!(!rig.file().exists());
    hook.stop_for_tests().await;
}

#[test]
fn i1323_the_closed_ports_are_the_engine_policy_s_own() {
    // Guard: the set comes from `Policy::deny_connect` and from nothing else.
    let policy = Policy::for_config(
        &Config::from_vars(|k| match k {
            "AGENTD_LISTEN" => Some("0.0.0.0:8080".to_string()),
            "AGENTD_ENGINE_PATH" => Some("/usr/bin:/bin".to_string()),
            "AGENTD_EXE" => Some("/opt/harness/bin/agentd".to_string()),
            _ => None,
        }),
        Some("http://169.254.170.2:36407"),
    );
    let closed = ClosedPorts::of_policy(&policy);
    for p in [0u16, 80, 3128, 3129, 3130, 8080, 36407, 40000, 60999] {
        assert_eq!(closed.closes(p), policy.deny_connect.contains(&p), "{p}");
    }
    assert!(closed.closes(8080) && closed.closes(36407) && closed.closes(80));
    assert!(!ClosedPorts::none().closes(8080));
}

#[tokio::test]
async fn i1323_a_free_fixed_port_the_engine_may_not_connect_to_is_left_for_an_open_one() {
    // Decision (a) of issue 1323: a fixed port that the engine's policy closes is not used even when it is free.
    let port = {
        let l = common::reachable_listener();
        l.local_addr().unwrap().port()
    };
    let closed = ClosedPorts::check(move |p| p == port);
    let l = loopback::bind(port, &closed, "tools").await.unwrap();
    let got = l.local_addr().unwrap().port();
    assert_ne!(
        got, port,
        "the server took a fixed port the engine may not connect to"
    );
    assert!(!closed.closes(got));
}
