//! Issue 1387: a loopback stand-in of agentd's tests keeps listening after an accept error. The accept loops of the tokio stand-ins take
//! their next connection from `common::accept_retrying`, which waits `common::ACCEPT_RETRY_AFTER` (10 ms) after an accept error and
//! accepts again; the base's loops gave up at the first error (or panicked on it), so every later connection of the code under test was
//! refused and its test failed with a count or a timeout that did not name the cause.
//!
//! The tests feed the helper scripted accept errors of the kinds a loaded machine returns, then the real accept of a loopback listener,
//! and check that the client's own connection is returned and that the stand-in's answer reaches it. The std loop of the credential
//! stand-in has its own test in `i925_credential_burst.rs`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::{ACCEPT_RETRY_AFTER, accept_retrying, reachable_tokio_listener};
use rustix::io::Errno;
use std::cell::Cell;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// How long a test waits for the helper to return a connection before it fails.
const WAIT: Duration = Duration::from_secs(10);

/// The accept errors issue 1381 feeds its loop, with their names for the failure messages.
pub(crate) fn accept_errors() -> Vec<(&'static str, std::io::Error)> {
    [
        ("EMFILE", Errno::MFILE),
        ("ENFILE", Errno::NFILE),
        ("ENOBUFS", Errno::NOBUFS),
        ("ENOMEM", Errno::NOMEM),
        ("ECONNABORTED", Errno::CONNABORTED),
    ]
    .into_iter()
    .map(|(name, errno)| {
        (
            name,
            std::io::Error::from_raw_os_error(errno.raw_os_error()),
        )
    })
    .collect()
}

/// One accept error, then the real accept of a loopback listener that a client has connected to: the helper returns that client's
/// connection, and an answer written on it reaches the client.
async fn one_error_then_a_connection(name: &str, error: std::io::Error) {
    let listener = reachable_tokio_listener();
    let addr = listener.local_addr().unwrap();
    let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
    let client_side = client.local_addr().unwrap();
    let mut errors = VecDeque::from([error]);
    let calls = Cell::new(0usize);
    let accepted = tokio::time::timeout(
        WAIT,
        accept_retrying(|| {
            calls.set(calls.get() + 1);
            let scripted = errors.pop_front();
            let listener = &listener;
            async move {
                match scripted {
                    Some(e) => Err(e),
                    None => listener.accept().await,
                }
            }
        }),
    )
    .await;
    let Ok((mut server_side, peer)) = accepted else {
        panic!(
            "after one {name} the helper returned no connection within {WAIT:?}: it accepted {} time(s)",
            calls.get()
        );
    };
    assert_eq!(peer, client_side, "{name}: the client's own connection");
    assert_eq!(
        calls.get(),
        2,
        "{name}: one failed accept, then one that worked"
    );
    server_side
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
        .await
        .unwrap();
    drop(server_side);
    let mut answer = String::new();
    tokio::time::timeout(WAIT, client.read_to_string(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert!(
        answer.starts_with("HTTP/1.1 200 OK") && answer.ends_with("ok"),
        "{name}: the client got the stand-in's answer: {answer:?}"
    );
}

#[tokio::test]
async fn i1387_one_accept_error_of_each_kind_then_the_next_connection_is_served() {
    for (name, error) in accept_errors() {
        one_error_then_a_connection(name, error).await;
    }
}

#[tokio::test]
async fn i1387_the_helper_waits_after_each_accept_error_before_it_accepts_again() {
    // Three errors, then a value: three waits of at least `ACCEPT_RETRY_AFTER` each, so a shortage of descriptors does not spin a
    // processor.
    let mut script: VecDeque<std::io::Result<u32>> = accept_errors()
        .into_iter()
        .take(3)
        .map(|(_, e)| Err(e))
        .collect();
    script.push_back(Ok(7));
    let calls = Cell::new(0usize);
    let started = Instant::now();
    let got = tokio::time::timeout(
        WAIT,
        accept_retrying(|| {
            calls.set(calls.get() + 1);
            let next = script.pop_front().unwrap();
            async move { next }
        }),
    )
    .await;
    let elapsed = started.elapsed();
    assert_eq!(
        got.ok(),
        Some(7),
        "after three accept errors the helper returned the fourth accept's value (it accepted {} time(s))",
        calls.get()
    );
    assert_eq!(calls.get(), 4, "three failed accepts, then one that worked");
    assert!(
        elapsed >= ACCEPT_RETRY_AFTER * 3,
        "three waits of {ACCEPT_RETRY_AFTER:?} after the three errors: {elapsed:?}"
    );
}
