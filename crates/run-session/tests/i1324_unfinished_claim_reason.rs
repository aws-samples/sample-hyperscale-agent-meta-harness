//! Issue 1324: a run whose goal loop the harness ended under the rule `unfinished-claim` delivered its work and stays `complete`, and its
//! Run item keeps why the harness ended the loop as `statusReason`, through the write that stores every other stop's reason
//! (`set_run_stop`): the code `unfinished_claim` and the stop text of the summary, which names the rule and what the last round did (its
//! own error, its status, or that it ended with no message). The typed `goalStop` of the summary decides, never the words of the detail;
//! the other rules that keep `complete` store no reason, as before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectOutcome, s3};
use harness_protocol::goal::{GoalStatus, ResumeMode};
use run_session::error::RunSessionError;
use run_session::finalize::run_stop;
use run_session::ops::{Op, handle};
use run_session::plan_delivery::PlannedDelivery;
use serde_json::{Value, json};
use support::fakes::*;

const PR: &str = "https://us-east-1.console.aws.amazon.com/codesuite/codecommit/repositories/hamh-e2e-python-calc/pull-requests/1/details";
/// The stop of a round that ended `failed` with an error, as agentd writes it (`goal/machine.rs`).
const FAILED_STOP: &str = "The harness ended the run: Cline called the goal-complete tool, but its round ended failed with the error \"Bedrock answered 503: the model is overloaded\". Rule: unfinished-claim.";
/// The stop of a round that ended `completed` with no message, the text of before.
const NO_MESSAGE_STOP: &str = "The harness ended the run: Cline called the goal-complete tool, but its round ended with no message. Rule: unfinished-claim.";

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// A session the goal loop stopped with `detail`, its label and the typed stop `goal_stop`.
fn stopped_summary(detail: &str, goal_stop: Value) -> Vec<u8> {
    let s = summary(
        DirectOutcome::StoppedOther,
        Some("I fixed the parser."),
        true,
    );
    let mut v = serde_json::to_value(&s).unwrap();
    v["detail"] = json!(detail);
    v["label"] = json!(DirectOutcome::StoppedOther.label_for(Some(detail)));
    v["goalStop"] = goal_stop;
    serde_json::to_vec(&v).unwrap()
}

/// A run that ended with this summary, planned and finalized as the machine does, with a pull request.
async fn delivered(detail: &str, goal_stop: Value) -> (Mem, Value) {
    let mem = Mem::default();
    mem.seed(repo_target(), "Repair the parser and its tests", MODEL);
    mem.put_bundle();
    mem.put_blob(&s3::summary_key(RUN), stopped_summary(detail, goal_stop));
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
    call(
        &mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": {"pass": true},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096, "prUrl": PR},
            "prLink": {"prUrl": PR}, "prFailure": {}}),
    )
    .await
    .unwrap();
    (mem, p)
}

#[tokio::test]
async fn i1324_the_status_reason_of_an_unfinished_claim_holds_the_rule_and_the_stop() {
    let (mem, p) = delivered(
        FAILED_STOP,
        json!({"rule": "unfinished-claim", "workFiles": 2}),
    )
    .await;
    let run = mem.run();
    // Decision (a) of the issue: the run delivered, so it stays complete.
    assert_eq!(run.status, GoalStatus::Complete);
    let reason = run.status_reason.clone().expect(
        "TRIGGER PRESENT: a run the harness ended under unfinished-claim stores no statusReason",
    );
    assert_eq!(reason, format!("unfinished_claim: {FAILED_STOP}"));
    assert!(reason.contains("unfinished-claim"), "{reason}");
    assert!(reason.contains("Bedrock answered 503"), "{reason}");
    // A complete run is no run `ham resume` continues.
    assert_eq!(run.resume_mode, Some(ResumeMode::None));
    // The label and the delivery stay as they were.
    assert_eq!(
        p["label"],
        json!(DirectOutcome::StoppedOther.label_for(Some(FAILED_STOP)))
    );
    let completed = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "run.completed")
        .map(|(_, v)| v)
        .unwrap();
    assert_eq!(completed["status"], json!("complete"), "{completed}");
    assert_eq!(
        mem.event_types()
            .iter()
            .filter(|t| *t == "delivery.ready")
            .count(),
        1
    );
}

#[tokio::test]
async fn i1324_a_round_with_no_message_stores_its_own_stop_text() {
    for work in [json!(0), json!(3)] {
        let (mem, _) = delivered(
            NO_MESSAGE_STOP,
            json!({"rule": "unfinished-claim", "workFiles": work}),
        )
        .await;
        let run = mem.run();
        assert_eq!(run.status, GoalStatus::Complete, "{work}");
        assert_eq!(
            run.status_reason.as_deref(),
            Some(format!("unfinished_claim: {NO_MESSAGE_STOP}").as_str()),
            "{work}"
        );
    }
}

#[tokio::test]
async fn i1324_the_other_rules_that_keep_complete_store_no_reason() {
    for stop in [
        json!({"rule": "blocked-twice", "workFiles": 0}),
        json!({"rule": "goal-cleared", "workFiles": 0}),
        // Issue 1390: a stop of a no-progress rule ends `stalled` with its reason whatever files it changed (`i1390_goal_open_stalled.rs`).
    ] {
        let (mem, _) = delivered(FAILED_STOP, stop.clone()).await;
        let run = mem.run();
        assert_eq!(run.status, GoalStatus::Complete, "{stop}");
        assert!(
            run.status_reason.is_none(),
            "{stop}: {:?}",
            run.status_reason
        );
    }
}

/// A plan of a run the goal loop stopped under `unfinished-claim`, with `detail`.
fn planned(detail: &str) -> PlannedDelivery {
    serde_json::from_value(json!({
        "deliver": true, "outcome": "stopped_other", "label": DirectOutcome::StoppedOther.label_for(Some(detail)), "detail": detail,
        "plannedAtMs": 1, "goalStop": {"rule": "unfinished-claim", "workFiles": 1},
    }))
    .unwrap()
}

#[test]
fn i1324_the_reason_is_the_stop_on_one_line_or_the_harness_sentence() {
    // The stop of the detail, its line breaks joined.
    let stop = run_stop(&planned("The harness ended the run: Cline called the goal-complete tool, but its round ended failed.\n Rule: unfinished-claim."), "Cline")
        .unwrap();
    assert_eq!(stop.status, GoalStatus::Complete);
    assert_eq!(stop.mode, ResumeMode::None);
    assert_eq!(
        stop.reason,
        "unfinished_claim: The harness ended the run: Cline called the goal-complete tool, but its round ended failed. Rule: unfinished-claim."
    );
    // A detail that is not a stop of the harness is never quoted: the reason is the harness's own sentence with the rule word.
    let stop = run_stop(&planned("engine error -32603: Internal error"), "Cline").unwrap();
    assert_eq!(
        stop.reason,
        "unfinished_claim: The harness ended the run: the goal-complete tool was called, but its round did not end completed with a message. Rule: unfinished-claim."
    );
}
