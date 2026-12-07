//! Issue 1107: a blocked run keeps its reason on the Run item, so the run listings can show it. The move to `blocked` stores
//! `statusReason` as `blocked: <reason>` (the words of the `goal.blocked` event) and `resumeMode` as `none` (the service resumes no
//! blocked run), in the same write as the status.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::DirectOutcome;
use harness_protocol::goal::{GoalStatus, ResumeMode};
use harness_protocol::target::RunTarget;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

fn seeded() -> Mem {
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, "Build a market terminal", MODEL);
    mem.put_bundle();
    mem.put_summary(&summary(
        DirectOutcome::ReportedDone,
        Some("Built it."),
        true,
    ));
    mem
}

async fn mark_blocked(mem: &Mem, state: Value) -> String {
    let op: Op =
        serde_json::from_value(json!({"op": "mark-blocked", "runId": RUN, "state": state}))
            .unwrap();
    let out = handle(&mem.deps(), &op).await.unwrap();
    out["reason"].as_str().unwrap().to_string()
}

fn refused() -> Value {
    json!({"runId": RUN, "validated": {"result": {"pass": false, "violations": [
        {"rule": "bundle-size", "detail": "the bundle is 3 bytes; the limit is 2 bytes"}
    ]}}})
}

#[tokio::test]
async fn i1107_the_blocked_move_stores_the_reason_of_the_event_on_the_run_item() {
    let mem = seeded();
    let reason = mark_blocked(&mem, refused()).await;
    let event = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "goal.blocked")
        .unwrap()
        .1;
    assert_eq!(event["reason"], reason);
    let run = mem.run();
    assert_eq!(run.status, GoalStatus::Blocked);
    assert_eq!(
        run.status_reason.as_deref(),
        Some(format!("blocked: {reason}").as_str()),
        "the Run item carries the event's words behind the code `blocked`"
    );
    assert_eq!(
        run.resume_mode,
        Some(ResumeMode::None),
        "a blocked run is not resumed"
    );
}

#[tokio::test]
async fn i1107_a_long_reason_is_stored_as_the_answer_of_the_step_carries_it() {
    let mem = seeded();
    let detail = "a".repeat(3_000);
    let state = json!({"runId": RUN, "validated": {"result": {"pass": false, "violations": [
        {"rule": "bundle-size", "detail": detail}
    ]}}});
    let answered = mark_blocked(&mem, state).await;
    assert_eq!(
        answered.chars().count(),
        1_000,
        "the step answers 1,000 characters"
    );
    let event = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "goal.blocked")
        .unwrap()
        .1;
    assert!(
        event["reason"].as_str().unwrap().chars().count() > 3_000,
        "the event keeps the whole reason"
    );
    assert_eq!(
        mem.run().status_reason.as_deref(),
        Some(format!("blocked: {answered}").as_str())
    );
}

#[tokio::test]
async fn i1107_a_second_mark_of_a_blocked_run_keeps_the_reason_it_stored() {
    let mem = seeded();
    let first = mark_blocked(&mem, refused()).await;
    let _ = mark_blocked(&mem, refused()).await;
    assert_eq!(
        mem.run().status_reason.as_deref(),
        Some(format!("blocked: {first}").as_str())
    );
}
