//! Issue 925: the credential helper of the second engine under a burst of starts. OpenCode 2.2 starts the profile's
//! `credential_process` for every Bedrock request (four requests, four starts), so a helper that waited would add its wait to every
//! model call. `agentd creds --socket` is that helper: it connects to the socket agentd serves (`creds_socket::fetch_credentials`) and
//! prints one line; the socket answers each connection on a task of its own (`creds_socket::serve_credentials`).
//!
//! These tests hold no wall-clock time. The bounds of the test they replace timed the machine's start of the 65 MB test build of
//! `agentd` (exec and page-in), which a crowded build host made take seconds while the helper's own answer took milliseconds.
//! What those bounds were there to catch is held here as counts, an order and the paused clock of a tokio runtime,
//! which moves only when every task waits on a timer:
//! - the real helper, started eight times one after the other and eight times at once, answers every start with the store's
//!   credentials, makes one connection with one request per start, and the store refreshes nothing;
//! - the helper's exchange and the socket's answer wait on no timer: a burst moves the paused clock by nothing;
//! - the socket answers each caller on its own: sixteen callers beside one that sends nothing are answered while that one waits, and
//!   it is answered at the socket's own read limit of 5 s by the paused clock, after them.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::BoxFuture;
use agentd::creds::{CredStore, RefreshContext, Refresher};
use agentd::creds_socket::{fetch_credentials, serve_credentials};
use agentd::time::{ManualClock, format_rfc3339};
use common::{CANARY_NONCE, creds, scratch};
use harness_protocol::api::internal::{CredsRequest, CredsResponse, ProcessCredentials};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::io::AsyncReadExt;

/// A refresher that counts its calls and refreshes nothing: the credentials of these tests are an hour from their expiry, so a
/// store that asks it at all asks for a refresh that is not due.
#[derive(Default)]
struct CountingRefresher {
    calls: AtomicU32,
}

impl Refresher for CountingRefresher {
    fn refresh<'a>(
        &'a self,
        _ctx: &'a RefreshContext,
        _current: &'a ProcessCredentials,
        _req: CredsRequest,
    ) -> BoxFuture<'a, Result<CredsResponse, String>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err("no refresh is due in this test".to_string()) })
    }
}

fn ctx() -> RefreshContext {
    RefreshContext {
        run_id: "run1".into(),
        agent_id: "a1".into(),
        runtime_session_id: "run1-a1-session-000000000000000000001".into(),
        internal_api_url: "https://internal.example/live".into(),
        region: "us-west-2".into(),
    }
}

/// A store that holds credentials an hour from their expiry, its refresher, and the credentials it holds.
async fn store() -> (Arc<CredStore>, Arc<CountingRefresher>, ProcessCredentials) {
    let refresher = Arc::new(CountingRefresher::default());
    let store = CredStore::new(
        refresher.clone(),
        ManualClock::new(agentd::time::now_unix()),
    );
    let held = creds(&format_rfc3339(agentd::time::now_unix() + 3600));
    store
        .install(ctx(), held.clone(), CANARY_NONCE.into())
        .await;
    (store, refresher, held)
}

/// One start of the real helper: it succeeded, wrote nothing to standard error and printed one line, the credentials it was given.
async fn start_helper(sock: &Path) -> ProcessCredentials {
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_agentd"))
        .args(["creds", "--socket"])
        .arg(sock)
        .output()
        .await
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.is_empty(), "the helper said: {stderr}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "one line: {stdout:?}");
    let parsed: ProcessCredentials = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed.version, 1);
    parsed
}

#[tokio::test]
async fn i925_the_real_helper_answers_every_start_of_a_burst_with_the_stores_credentials_and_no_refresh()
 {
    let dir = scratch("i925-real");
    let sock = dir.join("c.sock");
    let (store, refresher, held) = store().await;
    let _server = serve_credentials(&sock, store).await.unwrap();
    // Eight starts one after the other, as the engine makes them for the requests of a turn.
    for start in 1..=8 {
        assert_eq!(start_helper(&sock).await, held, "start {start}");
    }
    // Eight at once, as parallel requests make them.
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let sock = sock.clone();
            tokio::spawn(async move { start_helper(&sock).await })
        })
        .collect();
    for h in handles {
        assert_eq!(h.await.unwrap(), held);
    }
    assert_eq!(
        refresher.calls.load(Ordering::SeqCst),
        0,
        "sixteen starts are answered from the held credentials: no refresh"
    );
}

/// What one connection of the stand-in socket sent: its request line, and whether the caller closed its side after the reply with
/// nothing more sent.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    request: Vec<u8>,
    closed_after_reply: bool,
}

#[tokio::test]
async fn i925_each_start_of_the_real_helper_makes_one_connection_with_one_request() {
    let dir = scratch("i925-stand-in");
    let sock = dir.join("c.sock");
    let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let reply = format!(
        "{}\n",
        serde_json::to_string(&creds("2099-01-01T00:00:00Z")).unwrap()
    );
    // The stand-in answers the connections one after the other, in the order they came, on a thread of its own, and sends what
    // each one sent to the test.
    let (noted, mut seen) = tokio::sync::mpsc::unbounded_channel::<Seen>();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while stream.read(&mut byte).unwrap() == 1 {
                request.push(byte[0]);
                if byte[0] == b'\n' {
                    break;
                }
            }
            stream.write_all(reply.as_bytes()).unwrap();
            stream.shutdown(std::net::Shutdown::Write).unwrap();
            let mut rest = Vec::new();
            let closed_after_reply = stream.read_to_end(&mut rest).is_ok() && rest.is_empty();
            if noted
                .send(Seen {
                    request,
                    closed_after_reply,
                })
                .is_err()
            {
                return;
            }
        }
    });
    for _ in 0..8 {
        start_helper(&sock).await;
    }
    // A last connection of the test's own: every connection the eight starts made came before it, so the stand-in has sent them
    // all when it sends this one.
    let mut last = std::os::unix::net::UnixStream::connect(&sock).unwrap();
    last.write_all(b"last\n").unwrap();
    let mut answer = Vec::new();
    last.read_to_end(&mut answer).unwrap();
    drop(last);
    let mut connections = Vec::new();
    loop {
        let s = seen.recv().await.expect("the stand-in runs");
        if s.request == b"last\n" {
            break;
        }
        connections.push(s);
    }
    let expected: Vec<Seen> = (0..8)
        .map(|_| Seen {
            request: b"credentials\n".to_vec(),
            closed_after_reply: true,
        })
        .collect();
    assert_eq!(
        connections, expected,
        "eight starts: eight connections, each with one request"
    );
}

#[tokio::test(start_paused = true)]
async fn i925_a_burst_of_the_helpers_exchange_moves_the_paused_clock_by_nothing() {
    let dir = scratch("i925-paused");
    let sock = dir.join("c.sock");
    let (store, refresher, held) = store().await;
    let _server = serve_credentials(&sock, store).await.unwrap();
    let held_json = serde_json::to_string(&held).unwrap();
    // The exchange of `agentd creds` (its `main` runs `fetch_credentials` on a runtime of its own), eight times one after the other.
    let t = tokio::time::Instant::now();
    for start in 1..=8 {
        assert_eq!(
            fetch_credentials(&sock).await.unwrap(),
            held_json,
            "start {start}"
        );
    }
    assert_eq!(
        t.elapsed(),
        Duration::ZERO,
        "one after the other, the helper or the socket waited on a timer"
    );
    // Eight at once.
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let sock = sock.clone();
            tokio::spawn(async move { fetch_credentials(&sock).await })
        })
        .collect();
    for h in handles {
        assert_eq!(h.await.unwrap().unwrap(), held_json);
    }
    assert_eq!(
        t.elapsed(),
        Duration::ZERO,
        "eight at once, the helper or the socket waited on a timer"
    );
    assert_eq!(refresher.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn i925_a_caller_that_sends_nothing_holds_no_other_caller_and_is_answered_at_the_sockets_read_limit()
 {
    let dir = scratch("i925-silent");
    let sock = dir.join("c.sock");
    let (store, _refresher, held) = store().await;
    let _server = serve_credentials(&sock, store).await.unwrap();
    let held_json = serde_json::to_string(&held).unwrap();
    let t = tokio::time::Instant::now();
    // A caller that connects and sends nothing: the socket waits for its request.
    let mut silent = tokio::net::UnixStream::connect(&sock).await.unwrap();
    // Sixteen callers after it, eight one after the other and eight at once, are answered while it waits.
    for start in 1..=8 {
        assert_eq!(
            fetch_credentials(&sock).await.unwrap(),
            held_json,
            "start {start}"
        );
    }
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let sock = sock.clone();
            tokio::spawn(async move { fetch_credentials(&sock).await })
        })
        .collect();
    for h in handles {
        assert_eq!(h.await.unwrap().unwrap(), held_json);
    }
    assert_eq!(
        t.elapsed(),
        Duration::ZERO,
        "the sixteen were answered before the clock moved"
    );
    let mut first = [0u8; 1];
    assert!(
        matches!(silent.try_read(&mut first), Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "the silent caller had no answer while the sixteen were answered"
    );
    // The socket waits at most 5 s for a request, then answers: by the paused clock at that limit, after the sixteen.
    let mut reply = String::new();
    silent.read_to_string(&mut reply).await.unwrap();
    assert_eq!(
        t.elapsed(),
        Duration::from_secs(5),
        "the silent caller is answered at the socket's read limit"
    );
    assert_eq!(reply.trim(), held_json);
}
