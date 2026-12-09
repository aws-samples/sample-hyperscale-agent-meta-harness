//! Issue 1233: a message the run's end rejected before it went out reaches `run.completed` as the observation `message_not_delivered` that
//! the summary carries, with the message's id, the state and the reason the control plane stored, so the card and `ham watch` show it.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectObservation, DirectOutcome};
use harness_protocol::messages::{MessageState, RejectReason};
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const MID: &str = "01M9AWGV9P6RPC7Y1PF66S6JJQ";

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

#[tokio::test]
async fn i1233_the_message_not_delivered_reaches_run_completed_with_its_id_state_and_reason() {
    let mem = Mem::default();
    mem.seed(repo_target(), "p", MODEL);
    mem.put_bundle();
    let mut s = summary(DirectOutcome::StoppedTimeout, Some("m"), true);
    s.observations = vec![DirectObservation::message_not_delivered(
        MID,
        MessageState::Rejected,
        Some(RejectReason::RunSealed),
    )];
    mem.put_summary(&s);
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    let p = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .await
    .unwrap();
    mem.clear_events();
    call(
        &mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": {"pass": true},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
            "prLink": {}, "prFailure": {}}),
    )
    .await
    .unwrap();
    let completed = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1;
    let o = &completed["observations"][0];
    assert_eq!(o["kind"], "message_not_delivered", "{completed}");
    assert_eq!(o["messageId"], MID);
    assert_eq!(o["messageState"], "rejected");
    assert_eq!(o["messageReason"], "run-sealed");
    assert!(o["text"].as_str().unwrap().contains(MID));
}
