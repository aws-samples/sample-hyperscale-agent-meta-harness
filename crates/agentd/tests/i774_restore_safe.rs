//! Issue 774: what a worker restored from an AgentCore Runtime V2 snapshot may and may not share with the other sessions restored from the same snapshot.
//!
//! V2 starts `agentd serve` once, takes a snapshot of the machine at the first healthy `/ping`, and starts every session from that snapshot
//! (the AgentCore developer guide: "Any value that your agent creates before the snapshot is the same in every session"). Each test below is one item of
//! the audit of agentd's start-up (`crates/agentd/AGENTS.md`, "Runtime V2"): either a change (the ULID generator is seeded again at session start;
//! `/ping` answers 503 until start-up has finished; the ping's time reads the clock when it is asked) or a value that is made per session already, pinned.
//! None of these tests reaches AWS; the restore is modelled in process: a value made before the "snapshot" is held, and the session is started again.
#![allow(clippy::unwrap_used)]

use agentd::config::Config;
use agentd::creds::CredError;
use agentd::health::Health;
use agentd::logging::MemoryLog;
use agentd::server::{App, router};
use agentd::time::{UlidState, new_ulid, session_start, set_ulid_state, ulid_state};
use harness_protocol::runtime::{PingResponse, PingStatus};
use std::time::Duration;

/// A snapshot whose generator has handed out its newest id far in the future: every instance restored from it reads a clock behind that
/// millisecond, which is where a monotonic generator only counts up from what it holds.
const AHEAD: UlidState = UlidState::at((1 << 48) - 2, 41);

#[test]
fn i774_two_sessions_restored_from_one_snapshot_never_make_the_same_ulid() {
    // Before the snapshot: the generator remembers its newest id.
    set_ulid_state(AHEAD);
    let snapshot = ulid_state();
    // Session A, restored.
    set_ulid_state(snapshot);
    session_start();
    let a: Vec<String> = (0..50).map(|_| new_ulid()).collect();
    // Session B, restored from the same snapshot: the same memory, the same clock.
    set_ulid_state(snapshot);
    session_start();
    let b: Vec<String> = (0..50).map(|_| new_ulid()).collect();
    let shared: Vec<&String> = a.iter().filter(|id| b.contains(id)).collect();
    assert!(
        shared.is_empty(),
        "two restored sessions made the same ids: {shared:?}"
    );
    // Each session's ids still increase: the reseed keeps the order within a process.
    for ids in [&a, &b] {
        assert!(ids.windows(2).all(|w| w[0] < w[1]), "{ids:?}");
    }
}

#[test]
fn i774_without_the_reseed_two_restored_generators_would_repeat_each_other() {
    // The hazard the reseed removes, held so a later change that drops it is seen: the generator alone, restored twice, repeats itself.
    let mut x = AHEAD;
    let mut y = AHEAD;
    let mut never = || -> u128 { panic!("a clock behind the snapshot draws no randomness") };
    let a = agentd::time::ulid_from(1_700_000_000_000, &mut x, &mut never);
    let b = agentd::time::ulid_from(1_700_000_000_000, &mut y, &mut never);
    assert_eq!(a, b);
}

#[tokio::test]
async fn i774_ping_reports_not_healthy_until_start_up_has_finished() {
    let app = App::starting(Config::from_env(), MemoryLog::new());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, router(app.clone())).into_future());
    let ping = || async move {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        stream
            .write_all(b"GET /ping HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).await.unwrap();
        text
    };
    let before = ping().await;
    assert!(
        before.starts_with("HTTP/1.1 503"),
        "a ping before start-up has finished is not healthy: {before}"
    );
    assert!(!before.contains("\"Healthy\""), "{before}");
    app.health.mark_ready();
    let after = ping().await;
    assert!(after.starts_with("HTTP/1.1 200"), "{after}");
    let body: PingResponse = serde_json::from_str(after.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(body.status, PingStatus::Healthy);
}

#[test]
fn i774_an_app_built_for_a_test_or_a_tool_is_ready_at_once_as_before() {
    // Every rig of this crate builds its App with `App::new` and pings it at once; that stays healthy.
    let app = App::new(Config::from_env(), MemoryLog::new());
    assert_eq!(app.health.ping().status, PingStatus::Healthy);
    assert!(Health::new().is_ready());
    assert!(!Health::starting().is_ready());
}

#[test]
fn i774_the_ping_time_is_read_when_it_is_asked_not_when_the_process_started() {
    // A restored instance answers its first ping minutes or days after the snapshot; `timeOfLastUpdate` must not be the snapshot's time.
    let h = Health::starting();
    std::thread::sleep(Duration::from_millis(1_100));
    h.mark_ready();
    let now = agentd::time::now_unix() as u64;
    assert!(
        h.ping().time_of_last_update + 1 >= now,
        "{} is the time before the restore, not {now}",
        h.ping().time_of_last_update
    );
}

// ---- the values a session owns: made when its run starts, never when the process starts (safe, pinned) --------------------------------------------

#[tokio::test]
async fn i774_the_process_holds_no_session_credentials_nonce_or_secret_before_an_invocation() {
    // `App::new` runs before the snapshot. The credential store is empty there; the credentials, the refresh nonce and the run's secret set arrive with
    // the invocation (`direct::run_with` installs them), so no two restored sessions share one.
    let app = App::new(Config::from_env(), MemoryLog::new());
    assert_eq!(
        app.creds.current().await.unwrap_err(),
        CredError::NotInstalled
    );
    assert!(app.creds.context().await.is_none());
    assert!(
        !app.direct_seen() && !app.recover_seen(),
        "the process has taken no invocation"
    );
}

#[test]
fn i774_the_run_ids_a_session_makes_are_fresh_for_every_run_of_one_process() {
    // The message generation (`messages::http::new_generation`), the goal loop's claim nonce (`goal::harness::new_nonce`) and the reap tag
    // (`messages::reap::Reaper::new_tag`) are made when a run's modules are built, which is inside the invocation; the transcript writer's
    // incarnation is made the same way (`transcript::hook_with`). Two runs of one process, as two sessions of one restored process, get two of each.
    use agentd::direct::goal::harness::new_nonce;
    use agentd::direct::messages::http::new_generation;
    use agentd::direct::messages::reap::Reaper;
    for make in [
        new_generation as fn() -> String,
        new_nonce,
        Reaper::new_tag,
        new_ulid,
    ] {
        session_start();
        let first = make();
        session_start();
        let second = make();
        assert_ne!(first, second);
    }
}

#[test]
fn i774_the_transcript_writer_takes_its_incarnation_when_the_run_builds_its_module() {
    // The incarnation is a ULID made in `transcript::hook_with`, which the run's module set calls (`Hooks::standard`); nothing of the transcript is made
    // when the process starts. The source holds the one place.
    let src = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/direct/transcript/mod.rs"
    ))
    .unwrap();
    assert_eq!(src.matches("incarnation: new_ulid()").count(), 1);
    let main =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs")).unwrap();
    assert!(
        !main.contains("transcript") && !main.contains("new_ulid"),
        "agentd serve makes no transcript value at its start"
    );
}

#[test]
fn i774_per_request_random_values_come_from_the_operating_system() {
    // Every random value of agentd is read from the kernel's generator (`/dev/urandom`): the ULID tail (`time::random_80`) and the test write's name
    // (`direct::disk`). No user-space generator is seeded once per process, so a restored process does not replay a sequence.
    let mut found = Vec::new();
    let mut stack = vec![std::path::PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src"
    ))];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let text = std::fs::read_to_string(&p).unwrap();
                for word in [
                    "rand::",
                    "thread_rng",
                    "SmallRng",
                    "StdRng",
                    "from_entropy",
                    "fastrand",
                    "gethostname",
                    "/etc/hostname",
                    "\"HOSTNAME\"",
                ] {
                    if text.contains(word) {
                        found.push(format!("{}: {word}", p.display()));
                    }
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "a user-space generator or the hostname as an identity: {found:?}"
    );
    let time =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/time.rs")).unwrap();
    assert!(time.contains("File::open(\"/dev/urandom\")"));
}

#[test]
fn i774_the_process_id_decides_the_role_of_the_first_process_and_names_scratch_files_and_nothing_else()
 {
    // Every restored instance is process 1 of its machine with the same worker id. The id decides only whether agentd ends after the copy of a stop
    // (`server::ends_after_the_copy`: process 1 runs on) and is part of the name of a scratch file beside a counter; no session is named by it.
    assert!(!agentd::server::ends_after_the_copy(1, false));
    assert!(!agentd::server::ends_after_the_copy(4242, true));
    assert!(agentd::server::ends_after_the_copy(4242, false));
}

#[tokio::test]
async fn i774_the_credential_socket_listens_again_for_a_second_session_of_the_same_process() {
    // The socket is bound when a run starts (`direct::run_with`, step 10) and removed and bound again by the next run; a listener of the process
    // start would not survive a restore, and there is none.
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("creds.sock");
    for _session in 0..2 {
        let store = agentd::creds::CredStore::new(
            std::sync::Arc::new(agentd::creds::HttpRefresher::new()),
            std::sync::Arc::new(agentd::time::SystemClock),
        );
        let served = agentd::creds_socket::serve_credentials(&socket, store)
            .await
            .unwrap();
        let answer = agentd::creds_socket::fetch_credentials(&socket).await;
        assert!(
            answer.is_err(),
            "an empty store answers no credentials (fail closed): {answer:?}"
        );
        served.abort();
    }
}

#[tokio::test]
async fn i774_the_package_proxy_takes_a_listener_for_each_run_and_another_port_when_3128_is_held() {
    // pkgproxy listens on 127.0.0.1:3128, else on a free port (`direct::PkgProxyLauncher`), and it is started when a run starts, with the run's
    // token; the environment it hands the engine names the port it got. Two runs of one process get two working listeners.
    use agentd::direct::{PkgProxyLauncher, ProxyLauncher, ProxyStart};
    let start = || ProxyStart {
        host: "example-000000000000.d.codeartifact.us-east-1.amazonaws.com".into(),
        repository: "packages".into(),
        token: harness_protocol::runtime::PackagesToken::new("stand-in".into()),
        expires_at: None,
        goproxy: None,
        log: MemoryLog::new(),
    };
    let first = PkgProxyLauncher.start(start()).await.unwrap();
    let second = PkgProxyLauncher.start(start()).await.unwrap();
    let url = |r: &dyn agentd::direct::ProxyRun| {
        r.env().get("PIP_INDEX_URL").cloned().unwrap_or_default()
    };
    assert_ne!(
        url(&*first),
        url(&*second),
        "the second run gets a port of its own while the first holds one"
    );
    for run in [first, second] {
        run.stop().await;
    }
}

#[test]
fn i774_the_watchdogs_measure_from_a_clock_read_when_the_session_starts() {
    // A restored instance's monotonic clock does not count the time the snapshot was stored, and its wall clock does: a time measured from a point
    // read before the snapshot is wrong either way. agentd reads no clock at its start that a turn uses: the start of a session (`direct::run_with`),
    // the stall watch of the engine, the no-progress brake and the copy timer all read `Instant::now()` inside the invocation. The process start reads
    // none: neither `main.rs`, the server, the settings nor the health keeps an `Instant` or a wall-clock time made there.
    for file in ["main.rs", "server.rs", "config.rs", "health.rs", "first.rs"] {
        let src =
            std::fs::read_to_string(format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        for word in [
            "Instant::now()",
            "SystemTime::now()",
            "AtomicU64::new(now_unix",
        ] {
            assert!(
                !src.contains(word),
                "{file} reads a clock at the start of the process: {word}"
            );
        }
    }
    // No `Instant` is kept in a static anywhere in agentd: a value made before the snapshot would be measured from in every restored session.
    let mut statics = Vec::new();
    let mut stack = vec![std::path::PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src"
    ))];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                for line in std::fs::read_to_string(&p).unwrap().lines() {
                    let l = line.trim_start();
                    if (l.starts_with("static ")
                        || l.starts_with("pub static ")
                        || l.starts_with("pub(crate) static "))
                        && l.contains("Instant")
                    {
                        statics.push(format!("{}: {l}", p.display()));
                    }
                }
            }
        }
    }
    assert!(
        statics.is_empty(),
        "an Instant kept in a static: {statics:?}"
    );
    let direct =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/direct/mod.rs")).unwrap();
    let body = &direct[direct.find("pub async fn run_with(").unwrap()..];
    let first_clock = body.find("Instant::now()").unwrap();
    assert!(
        body[..first_clock].contains("crate::time::session_start();"),
        "the session's ids are seeded before its first clock is read"
    );
    assert!(
        body[..first_clock].lines().count() < 6,
        "the session reads its clock first thing: {}",
        &body[..first_clock]
    );
}

#[tokio::test]
async fn i774_agentd_serve_answers_healthy_well_within_the_120_seconds_of_a_v2_start() {
    // AgentCore Runtime V2 needs the first healthy `/ping` within 120 s of the start, or the create or update fails. The real binary, started as
    // the image starts it (`agentd serve`), with the settings of a test: its first healthy answer comes within 10 s, and every answer before it is not healthy.
    let dir = tempfile::tempdir().unwrap();
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    let began = std::time::Instant::now();
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_agentd"))
        .args(["serve", "--listen", &format!("127.0.0.1:{port}")])
        .env("AGENTD_DATA_ROOT", dir.path().join("data"))
        .env("AGENTD_WORKSPACE_ROOT", dir.path().join("ws"))
        .env("AGENTD_RUNTIME_DIR", dir.path().join("run"))
        .env("AGENTD_ENGINE_SANDBOX", "uid")
        .kill_on_drop(true)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut healthy = None;
    while began.elapsed() < Duration::from_secs(10) {
        if let Ok(mut s) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            s.write_all(b"GET /ping HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            let mut text = String::new();
            let _ = s.read_to_string(&mut text).await;
            if text.starts_with("HTTP/1.1 200") && text.contains("\"Healthy\"") {
                healthy = Some(began.elapsed());
                break;
            }
            assert!(
                text.starts_with("HTTP/1.1 503") || text.is_empty(),
                "an answer before healthy is not healthy: {text}"
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = child.kill().await;
    let took = healthy.expect("agentd serve answered no healthy /ping within 10 s");
    eprintln!(
        "i774: agentd serve answered its first healthy /ping after {} ms",
        took.as_millis()
    );
    assert!(took < Duration::from_secs(10));
}
