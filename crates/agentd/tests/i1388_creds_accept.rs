//! Issue 1388: the accept loop of the credential socket keeps serving after an accept error. Before the fix the loop of
//! `creds_socket::serve_credentials_for` ended on the first `Err` of `accept`, the task dropped the listener, and every later
//! credential request of the session was refused. These tests drive the loop itself (`creds_socket::serve_accepted`) from an iterator
//! of `io::Result` values: the accepted streams are the server ends of `UnixStream::pair()`, so no test needs a socket file.
//! - after one accept error of each kind EMFILE, ENFILE, ENOBUFS, ENOMEM and ECONNABORTED, the next connection is answered with the
//!   store's credentials;
//! - an accept error writes one log line that names its kind and error number and holds no credential;
//! - a run of the same error writes its first line and one line with the count, not one line per error, when a connection is
//!   accepted or the source ends;
//! - the loop waits at least 10 ms after an error (paused clock) and returns when its source ends.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::BoxFuture;
use agentd::creds::{CredStore, RefreshContext, Refresher};
use agentd::creds_socket::{Callers, serve_accepted};
use agentd::logging::{LogSink, MemoryLog};
use agentd::time::{ManualClock, format_rfc3339};
use common::{CANARY_NONCE, CANARY_SECRET, CANARY_TOKEN, canary_key_id, creds};
use harness_protocol::api::internal::{CredsRequest, CredsResponse, ProcessCredentials};
use rustix::io::Errno;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

/// A refresher that is never due: the credentials of these tests are an hour from their expiry.
struct NoRefresh;

impl Refresher for NoRefresh {
    fn refresh<'a>(
        &'a self,
        _ctx: &'a RefreshContext,
        _current: &'a ProcessCredentials,
        _req: CredsRequest,
    ) -> BoxFuture<'a, Result<CredsResponse, String>> {
        Box::pin(async { Err("no refresh is due in this test".to_string()) })
    }
}

fn ctx() -> RefreshContext {
    RefreshContext {
        run_id: "01J0000000000000000000RUN1".into(),
        agent_id: "a1".into(),
        runtime_session_id: "01J0000000000000000000RUN1-a1-session-0000000001".into(),
        internal_api_url: "https://internal.example/live".into(),
        region: "us-west-2".into(),
    }
}

/// A store that holds the canary credentials an hour from their expiry, and the credentials it holds.
async fn store() -> (Arc<CredStore>, ProcessCredentials) {
    let now = agentd::time::now_unix();
    let store = CredStore::new(Arc::new(NoRefresh), ManualClock::new(now));
    let held = creds(&format_rfc3339(now + 3600));
    store
        .install(ctx(), held.clone(), CANARY_NONCE.into())
        .await;
    (store, held)
}

/// The accept errors the issue names, as the OS reports them.
fn accept_errors() -> Vec<(&'static str, std::io::Error)> {
    vec![
        ("EMFILE", std::io::Error::from(Errno::MFILE)),
        ("ENFILE", std::io::Error::from(Errno::NFILE)),
        ("ENOBUFS", std::io::Error::from(Errno::NOBUFS)),
        ("ENOMEM", std::io::Error::from(Errno::NOMEM)),
        ("ECONNABORTED", std::io::Error::from(Errno::CONNABORTED)),
    ]
}

/// A connected pair whose client end has already sent its request line; the server end goes through the loop.
async fn caller() -> (UnixStream, UnixStream) {
    let (mut client, server) = UnixStream::pair().unwrap();
    client.write_all(b"credentials\n").await.unwrap();
    (client, server)
}

/// Runs the loop over the given accepted results until the source ends.
async fn drive(
    results: Vec<std::io::Result<UnixStream>>,
    store: Arc<CredStore>,
    log: Arc<dyn LogSink>,
) {
    let mut results = results.into_iter();
    serve_accepted(
        move || {
            let next = results.next();
            async move { next }
        },
        store,
        Callers::Anyone,
        log,
    )
    .await;
}

/// What the socket wrote to the client end before it closed it.
async fn reply(mut client: UnixStream) -> String {
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), client.read_to_end(&mut buf))
        .await
        .expect("the socket closed the connection")
        .unwrap_or_else(|e| panic!("the connection got no answer: {e}"));
    String::from_utf8(buf).unwrap()
}

fn holds_no_credential(line: &str) {
    for canary in [CANARY_SECRET, CANARY_TOKEN, CANARY_NONCE] {
        assert!(!line.contains(canary), "a credential in the log: {line}");
    }
    assert!(
        !line.contains(&canary_key_id()),
        "the key id in the log: {line}"
    );
}

#[tokio::test(start_paused = true)]
async fn i1388_after_each_accept_error_the_next_connection_gets_the_credentials() {
    for (name, error) in accept_errors() {
        let (store, held) = store().await;
        let log = MemoryLog::new();
        let (client, server) = caller().await;
        drive(vec![Err(error), Ok(server)], store, log.clone()).await;
        let text = reply(client).await;
        let got: ProcessCredentials = serde_json::from_str(text.trim())
            .unwrap_or_else(|e| panic!("after {name} the reply is no credentials ({e}): {text:?}"));
        assert_eq!(got, held, "after {name}");
    }
}

#[tokio::test(start_paused = true)]
async fn i1388_an_accept_error_is_one_log_line_with_its_kind_and_no_credential() {
    for (name, error) in accept_errors() {
        let kind = format!("{:?}", error.kind());
        let number = error.raw_os_error().unwrap();
        let (store, _) = store().await;
        let log = MemoryLog::new();
        let (client, server) = caller().await;
        drive(vec![Err(error), Ok(server)], store, log.clone()).await;
        let _ = reply(client).await;
        let lines = log.lines();
        assert_eq!(lines.len(), 1, "{name}: {lines:?}");
        let line = &lines[0];
        assert!(line.contains("credential socket"), "{name}: {line}");
        assert!(line.contains(&format!("kind={kind}")), "{name}: {line}");
        assert!(
            line.contains(&format!("os_error={number}")),
            "{name}: {line}"
        );
        holds_no_credential(line);
    }
}

#[tokio::test(start_paused = true)]
async fn i1388_a_run_of_one_error_is_its_first_line_and_one_count_line() {
    let (store, held) = store().await;
    let log = MemoryLog::new();
    let (client, server) = caller().await;
    let mut results: Vec<std::io::Result<UnixStream>> = (0..5)
        .map(|_| Err(std::io::Error::from(Errno::MFILE)))
        .collect();
    results.push(Ok(server));
    drive(results, store, log.clone()).await;
    let got: ProcessCredentials = serde_json::from_str(reply(client).await.trim()).unwrap();
    assert_eq!(got, held);
    let lines = log.lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    let number = Errno::MFILE.raw_os_error();
    assert!(
        lines[0].contains(&format!("os_error={number}")),
        "{lines:?}"
    );
    assert!(lines[1].contains("5 accept errors"), "{lines:?}");
    for line in &lines {
        holds_no_credential(line);
    }
}

#[tokio::test(start_paused = true)]
async fn i1388_the_loop_waits_10_ms_after_an_error_and_returns_when_its_source_ends() {
    let (store, _) = store().await;
    let log = MemoryLog::new();
    let start = tokio::time::Instant::now();
    drive(
        vec![Err(std::io::Error::from(Errno::CONNABORTED))],
        store.clone(),
        log.clone(),
    )
    .await;
    assert!(
        start.elapsed() >= Duration::from_millis(10),
        "the loop accepted again after {:?}",
        start.elapsed()
    );

    // A source that ends at once ends the loop at once, with nothing logged.
    let quiet = MemoryLog::new();
    let start = tokio::time::Instant::now();
    drive(Vec::new(), store, quiet.clone()).await;
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert!(quiet.lines().is_empty(), "{:?}", quiet.lines());
}

#[tokio::test(start_paused = true)]
async fn i1388_an_accepted_connection_ends_a_run_of_errors_with_its_count() {
    // Three errors, a connection, two more of the same error: the connection ends the first run, so each run writes its own first
    // line and its own count.
    let (store, held) = store().await;
    let log = MemoryLog::new();
    let (client, server) = caller().await;
    let mut results: Vec<std::io::Result<UnixStream>> = (0..3)
        .map(|_| Err(std::io::Error::from(Errno::MFILE)))
        .collect();
    results.push(Ok(server));
    results.extend((0..2).map(|_| Err(std::io::Error::from(Errno::MFILE))));
    drive(results, store, log.clone()).await;
    let got: ProcessCredentials = serde_json::from_str(reply(client).await.trim()).unwrap();
    assert_eq!(got, held);
    let lines = log.lines();
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert!(lines[0].contains("accept failed"), "{lines:?}");
    assert!(lines[1].contains("3 accept errors"), "{lines:?}");
    assert!(lines[2].contains("accept failed"), "{lines:?}");
    assert!(lines[3].contains("2 accept errors"), "{lines:?}");
}

#[tokio::test(start_paused = true)]
async fn i1388_the_end_of_the_source_ends_a_run_of_errors_with_its_count() {
    let (store, _) = store().await;
    let log = MemoryLog::new();
    let results: Vec<std::io::Result<UnixStream>> = (0..3)
        .map(|_| Err(std::io::Error::from(Errno::NOBUFS)))
        .collect();
    drive(results, store, log.clone()).await;
    let lines = log.lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[1].contains("3 accept errors"), "{lines:?}");
    let number = Errno::NOBUFS.raw_os_error();
    assert!(
        lines[1].contains(&format!("os_error={number}")),
        "{lines:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn i1388_a_change_of_error_number_starts_a_new_run() {
    // EMFILE and ENFILE may share an `io::ErrorKind`; the OS error number tells them apart.
    let (store, held) = store().await;
    let log = MemoryLog::new();
    let (client, server) = caller().await;
    let results: Vec<std::io::Result<UnixStream>> = vec![
        Err(std::io::Error::from(Errno::MFILE)),
        Err(std::io::Error::from(Errno::MFILE)),
        Err(std::io::Error::from(Errno::NFILE)),
        Ok(server),
    ];
    drive(results, store, log.clone()).await;
    let got: ProcessCredentials = serde_json::from_str(reply(client).await.trim()).unwrap();
    assert_eq!(got, held);
    let lines = log.lines();
    let (mfile, nfile) = (Errno::MFILE.raw_os_error(), Errno::NFILE.raw_os_error());
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[0].contains(&format!("os_error={mfile}")), "{lines:?}");
    assert!(lines[1].contains("2 accept errors"), "{lines:?}");
    assert!(lines[2].contains(&format!("os_error={nfile}")), "{lines:?}");
}
