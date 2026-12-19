//! Issue 1354 (protocol 1.90.0): `checkWaitS` through `start-session`. A stored request that names it reaches the invocation with the same
//! value, as `inputWaitS` does; one that names none gives an invocation without the member, byte for byte as before. A worker of 1.89.0 does
//! not read the member: while `live` serves such an image the run waits for one that reads it (`Unavailable`, which the machine retries),
//! and on a pin to a `v<N>` of 1.89.0 the start is `Invalid`. Neither case invokes the session. That is the base's issue 1247 code, unchanged.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use dispatcher::endpoints::EndpointState;
use harness_protocol::common::parse_utc_unix;
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const NOW: &str = "2026-12-17T00:00:00Z";

/// `live` serves `version` with `v<version>` READY.
fn live_on(mem: &Mem, version: &str) {
    let mut eps = mem.0.endpoints.lock().unwrap();
    for name in ["live".to_string(), format!("v{version}")] {
        eps.insert(
            name.clone(),
            EndpointState {
                name,
                status: "READY".into(),
                live_version: Some(version.into()),
            },
        );
    }
}

/// A run whose stored request holds `extra`, on a stage whose version 1 is an image of 1.89.0 and version 2 one of 1.90.0.
fn seeded(extra: Value, live: &str) -> Mem {
    set_clock(u64::try_from(parse_utc_unix(NOW).unwrap()).unwrap() * 1_000);
    let mem = Mem::default();
    mem.seed_with_members(RunTarget::S3Only, "Add the parser with tests", MODEL, extra);
    mem.image_protocol("1", "1.89.0");
    mem.image_protocol("2", "1.90.0");
    live_on(&mem, live);
    mem
}

async fn start(mem: &Mem) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .unwrap();
    handle(&mem.deps(), &op).await
}

#[tokio::test]
async fn i1354_the_check_wait_of_the_stored_request_is_copied_into_the_invocation() {
    for s in [
        1u64,
        600,
        7_200,
        u64::from(harness_protocol::direct::MAX_INPUT_WAIT_S),
    ] {
        let mem = seeded(json!({ "checkWaitS": s }), "2");
        start(&mem).await.unwrap();
        let sent = mem.invocations();
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0]["checkWaitS"], s,
            "TRIGGER: the invocation carries the hold of the request"
        );
    }
}

/// Guard: a request without the member gives an invocation without it, on an image of 1.89.0 as on one of 1.90.0.
#[tokio::test]
async fn i1354_a_request_without_check_wait_s_starts_on_a_1_89_0_image_as_on_the_base() {
    for live in ["1", "2"] {
        let mem = seeded(json!({}), live);
        start(&mem).await.unwrap();
        let sent = mem.invocations();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].get("checkWaitS").is_none(), "{}", sent[0]);
    }
    // 0 in a request stored by another version is no hold, as 0 is for `inputWaitS`.
    let mem = seeded(json!({"checkWaitS": 0}), "2");
    start(&mem).await.unwrap();
    assert!(mem.invocations()[0].get("checkWaitS").is_none());
}

#[tokio::test]
async fn i1354_a_1_89_0_image_on_live_holds_a_request_with_check_wait_s() {
    let mem = seeded(json!({"checkWaitS": 600}), "1");
    let e = start(&mem).await.unwrap_err();
    assert!(matches!(e, RunSessionError::Unavailable(_)), "{e:?}");
    assert!(e.to_string().contains("checkWaitS"), "{e}");
    assert!(mem.invocations().is_empty(), "never invoked");
}
