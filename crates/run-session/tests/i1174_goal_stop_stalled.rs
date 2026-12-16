//! Issue 1174: a run that the goal loop stopped for no progress is not shown as finished work. It ends `stalled` with a reason that names
//! the stop. run-session reads the typed stop of `summary.json` (`goalStop`, protocol 1.78.0), never the words of the detail and never
//! `git.filesChanged`, which counts the records too. Issue 1390: such a stop ends `stalled` whatever files it changed (a count of changed
//! files and a tree that could not be counted too; `i1390_goal_open_stalled.rs`); a stop with no file changed outside the run's records
//! keeps the sentence below. The refusal of the run's final files and a cancel that no session answered keep the status they had; the
//! zip, the pull request and the saved copies stay as they are.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectOutcome, s3};
use harness_protocol::goal::{GoalStatus, ResumeMode};
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

/// The detail the in-round brake writes (`agentd` `goal/watch.rs`), as the pilot run of issue 1151 showed it.
const BRAKE_DETAIL: &str = "The harness ended the run: Cline made no progress in 20 minutes: no file changed and 31 of 40 tool calls counted as no progress. Rule: round-no-progress.";
const PR: &str = "https://us-east-1.console.aws.amazon.com/codesuite/codecommit/repositories/hamh-e2e-python-calc/pull-requests/1/details";

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// The summary of a session the goal loop stopped: `stopped_other` with the harness's words, `git.filesChanged` 3 (the records), and the
/// typed stop `goal_stop` when given.
fn stopped_summary(goal_stop: Option<Value>) -> Vec<u8> {
    let s = summary(
        DirectOutcome::StoppedOther,
        Some("I read the parser."),
        true,
    );
    let mut v = serde_json::to_value(&s).unwrap();
    v["detail"] = json!(BRAKE_DETAIL);
    v["label"] = json!(DirectOutcome::StoppedOther.label_for(Some(BRAKE_DETAIL)));
    if let Some(g) = goal_stop {
        v["goalStop"] = g;
    }
    serde_json::to_vec(&v).unwrap()
}

/// A run that ended with this summary, planned and finalized as the machine does: the plan, then `finalize` with a pull request.
async fn delivered(goal_stop: Option<Value>) -> (Mem, Value) {
    let mem = Mem::default();
    mem.seed(repo_target(), "Repair the parser and its tests", MODEL);
    mem.put_bundle();
    mem.put_blob(&s3::summary_key(RUN), stopped_summary(goal_stop));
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

fn completed(mem: &Mem) -> Value {
    mem.events()
        .into_iter()
        .find(|(t, _)| t == "run.completed")
        .map(|(_, v)| v)
        .expect("run.completed")
}

#[tokio::test]
async fn i1174_a_run_the_in_round_brake_stopped_with_no_change_outside_the_records_ends_stalled() {
    let (mem, p) = delivered(Some(json!({"rule": "round-no-progress", "workFiles": 0}))).await;
    let run = mem.run();
    assert_eq!(
        run.status,
        GoalStatus::Stalled,
        "TRIGGER PRESENT: the run the goal loop stopped for no progress ends {:?}",
        run.status
    );
    assert_eq!(run.resume_mode, Some(ResumeMode::FollowUp));
    let reason = run.status_reason.clone().unwrap();
    assert_eq!(
        reason,
        "no_progress: the harness ended the run because Cline made no progress (rule round-no-progress), and no file changed outside the run's records"
    );
    let card = completed(&mem);
    assert_eq!(card["status"], json!("stalled"), "{card}");
    assert_eq!(
        card["label"], p["label"],
        "the label stays the harness's stop: {card}"
    );
    // The work is still delivered: the pull request and the zip are in the card.
    assert_eq!(p["deliver"], json!(true));
    assert!(p["pushPr"].is_object(), "{p}");
    assert_eq!(
        mem.event_types()
            .iter()
            .filter(|t| *t == "delivery.ready")
            .count(),
        1
    );
}

#[tokio::test]
async fn i1174_every_no_progress_rule_of_the_goal_loop_ends_stalled() {
    for rule in ["no-progress", "text-only-stall", "dead-loop"] {
        let (mem, _) = delivered(Some(json!({"rule": rule, "workFiles": 0}))).await;
        let run = mem.run();
        assert_eq!(run.status, GoalStatus::Stalled, "{rule}");
        assert!(
            run.status_reason
                .as_deref()
                .unwrap()
                .contains(&format!("(rule {rule})")),
            "{rule}: {:?}",
            run.status_reason
        );
    }
}

#[tokio::test]
async fn i1174_a_goal_stop_that_left_work_or_was_no_stall_keeps_complete() {
    // Issue 1390: a stop of a no-progress rule that changed files, or whose tree could not be counted, ends `stalled` now
    // (`i1390_goal_open_stalled.rs`).
    for stop in [
        // The engine said it is blocked, or claimed the goal: no stop for no progress.
        json!({"rule": "blocked-twice", "workFiles": 0}),
        json!({"rule": "unfinished-claim", "workFiles": 0}),
        json!({"rule": "goal-cleared", "workFiles": 0}),
    ] {
        let (mem, _) = delivered(Some(stop.clone())).await;
        assert_eq!(mem.run().status, GoalStatus::Complete, "{stop}");
    }
    // A summary of a worker before the member: the words of the detail decide nothing.
    let (mem, _) = delivered(None).await;
    assert_eq!(mem.run().status, GoalStatus::Complete);
}

// ---- what keeps its status, and what stays delivered -------------------------------------------------------------------------------

#[tokio::test]
async fn i1174_a_refusal_of_the_final_files_keeps_its_status() {
    // The summary agentd recorded is gone, so the final files are refused. The summary at the key names a goal-loop stop for no
    // progress; it is not read, and the run keeps the end of a refusal: blocked, nothing delivered, never stalled.
    let mem = Mem::default();
    mem.seed(repo_target(), "Repair the parser and its tests", MODEL);
    mem.put_pinned_agent();
    let bundle = mem.agentd_writes(&s3::bundle_key(RUN), b"BUNDLE".to_vec());
    let mut summary_pin = mem.agentd_writes(
        &s3::summary_key(RUN),
        stopped_summary(Some(json!({"rule": "round-no-progress", "workFiles": 0}))),
    );
    summary_pin.version_id = Some("version-that-expired".into());
    let mut turn = turn_output(true);
    turn["outputPins"] = json!({"bundle": bundle, "summary": summary_pin});
    let p = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": turn, "failure": {}}}),
    )
    .await
    .unwrap();
    assert_eq!(p["deliver"], json!(false), "{p}");
    assert!(
        p.get("goalStop").is_none(),
        "the refused summary is not read: {p}"
    );
    call(
        &mem,
        json!({"op": "mark-blocked", "runId": RUN, "state": {"plan": {"result": p}}}),
    )
    .await
    .unwrap();
    assert_eq!(mem.run().status, GoalStatus::Blocked);
}

#[tokio::test]
async fn i1174_a_cancel_that_no_session_answered_keeps_its_status() {
    // The user's cancel is recorded and the session left no summary; the last saved copy is delivered. The detail begins with the
    // harness's own words, as a goal-loop stop does, and the run ends complete as before.
    let mem = Mem::default();
    mem.seed(repo_target(), "Repair the parser and its tests", MODEL);
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    mem.put_snapshot(HEAD);
    mem.set_cancel("2026-10-13T18:55:22Z");
    let p = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
            "session": {"failure": {"Error": "States.HeartbeatTimeout"}}}),
    )
    .await
    .unwrap();
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(p["outcome"], json!("stopped_other"));
    assert!(
        p["detail"]
            .as_str()
            .unwrap()
            .starts_with("The harness ended the run: you stopped it at"),
        "{p}"
    );
    call(
        &mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": {"pass": true},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096, "prUrl": PR},
            "prLink": {"prUrl": PR}, "prFailure": {}}),
    )
    .await
    .unwrap();
    assert_eq!(mem.run().status, GoalStatus::Complete);
}

// ---- the count describes the tree the user receives, and the end the run kept -------------------------------------------------------

/// The plan and the end of a run whose summary names a goal-loop stop for no progress with no work file, delivered with `turn` from what
/// the bucket holds: `bundle` is the final bundle, `snapshot` the head of a saved copy.
async fn ended_with(
    summary: Vec<u8>,
    turn: Value,
    bundle: bool,
    snapshot: Option<&str>,
) -> (Mem, Value) {
    let mem = Mem::default();
    mem.seed(repo_target(), "Repair the parser and its tests", MODEL);
    if bundle {
        mem.put_bundle();
    }
    if let Some(head) = snapshot {
        mem.put_snapshot(head);
    }
    mem.put_blob(&s3::summary_key(RUN), summary);
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    let p = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": turn, "failure": {}}}),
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

/// [`stopped_summary`] of a session whose final bundle could not be uploaded: its `git` names no head and no bundle.
fn stopped_summary_without_bundle() -> Vec<u8> {
    let mut v: Value = serde_json::from_slice(&stopped_summary(Some(
        json!({"rule": "round-no-progress", "workFiles": 0}),
    )))
    .unwrap();
    v["git"] = json!({"baseSha": BASE, "committedByHarness": true, "filesChanged": 3});
    serde_json::to_vec(&v).unwrap()
}

const OLDER_COPY: &str = "3333333333333333333333333333333333333333";

#[tokio::test]
async fn i1174_a_delivery_from_a_saved_copy_is_not_stalled_on_the_count_of_another_tree() {
    // The final copy and the bundle could not be uploaded; the delivery falls back to the last saved copy, an older tree than the one
    // the summary counted. The count says nothing of what the user receives, so the run ends as before: complete with its label.
    let (mem, p) = ended_with(
        stopped_summary_without_bundle(),
        turn_output(false),
        false,
        Some(OLDER_COPY),
    )
    .await;
    assert_eq!(p["headSource"], json!("snapshot"), "{p}");
    assert_eq!(p["headSha"], json!(OLDER_COPY), "{p}");
    let run = mem.run();
    assert_eq!(
        run.status,
        GoalStatus::Complete,
        "TRIGGER PRESENT: a delivery of a saved copy ends {:?} on the count of another tree ({:?})",
        run.status,
        run.status_reason
    );
    assert!(p.get("goalStop").is_none(), "{p}");
}

#[tokio::test]
async fn i1174_a_saved_copy_at_another_head_than_the_summary_counted_is_not_stalled() {
    // The summary names its head and bundle, but the bundle is not in the bucket: the delivered head is a saved copy at another commit.
    let (mem, p) = ended_with(
        stopped_summary(Some(json!({"rule": "round-no-progress", "workFiles": 0}))),
        turn_output(false),
        false,
        Some(OLDER_COPY),
    )
    .await;
    assert_eq!(p["headSource"], json!("snapshot"), "{p}");
    assert_eq!(mem.run().status, GoalStatus::Complete);
}

#[tokio::test]
async fn i1174_an_end_that_replaced_the_stop_after_the_summary_is_not_stalled() {
    // The summary was written with the goal loop's stop; then the clean-checkout report's create-only write met another writer's object
    // and the end sequence made that conflict the hard end of the run (turn-complete `failed` with the conflict in its error). The summary
    // cannot be written again, so the turn carries the replacing end, and the run ends as before.
    let mut turn = turn_output(true);
    turn["outcome"] = json!("failed");
    turn["finishReason"] = json!("cancelled");
    turn["error"] = json!(
        "The harness ended the run: the object test-report.json already existed before agentd wrote it. This process did not write it."
    );
    let (mem, p) = ended_with(
        stopped_summary(Some(json!({"rule": "round-no-progress", "workFiles": 0}))),
        turn,
        true,
        None,
    )
    .await;
    assert_eq!(p["headSource"], json!("final"), "{p}");
    let run = mem.run();
    assert_eq!(
        run.status,
        GoalStatus::Complete,
        "TRIGGER PRESENT: an end that replaced the stop ends {:?} ({:?})",
        run.status,
        run.status_reason
    );
}

#[tokio::test]
async fn i1174_the_final_bundle_at_the_counted_head_still_ends_stalled() {
    // The guard of the two cases above: the final bundle at the head the summary counted, a turn that completed.
    let (mem, p) = ended_with(
        stopped_summary(Some(json!({"rule": "round-no-progress", "workFiles": 0}))),
        turn_output(true),
        true,
        Some(OLDER_COPY),
    )
    .await;
    assert_eq!(p["headSource"], json!("final"), "{p}");
    assert_eq!(p["headSha"], json!(HEAD), "{p}");
    assert_eq!(mem.run().status, GoalStatus::Stalled);
}

#[tokio::test]
async fn i1174_the_zip_the_pull_request_and_the_saved_copies_stay() {
    let (mem, p) = delivered(Some(json!({"rule": "round-no-progress", "workFiles": 0}))).await;
    assert_eq!(mem.run().status, GoalStatus::Stalled);
    // The pull request and the zip are planned and announced as for any delivered run.
    assert_eq!(p["pushPr"]["operation"], json!("push-pr"), "{p}");
    assert!(p["package"].is_object(), "{p}");
    // The delivery events of the end, after the start's own, in the order of the table.
    let types = mem.event_types();
    let from = types.iter().position(|t| t == "delivery.pr").unwrap();
    assert_eq!(
        types[from..],
        [
            "delivery.pr",
            "delivery.ready",
            "goal.status",
            "run.completed"
        ],
        "{types:?}"
    );
    let events = mem.events();
    let of = |t: &str| {
        events
            .iter()
            .find(|(k, _)| k == t)
            .map(|(_, v)| v.clone())
            .unwrap()
    };
    assert_eq!(of("delivery.pr"), json!({"url": PR}));
    let ready = of("delivery.ready");
    assert_eq!(ready["prUrl"], json!(PR), "{ready}");
    assert_eq!(
        ready["artifactId"],
        json!("zip-0123456789abcdef0123"),
        "the zip: {ready}"
    );
    // The final bundle and the saved copy stay in the bucket: `ham pull <run> --snapshot` reads the copy as before.
    assert!(mem.blob(&s3::bundle_key(RUN)).is_some());
    let mem2 = Mem::default();
    mem2.seed(repo_target(), "Repair the parser and its tests", MODEL);
    mem2.put_snapshot(HEAD);
    mem2.put_bundle();
    mem2.put_blob(
        &s3::summary_key(RUN),
        stopped_summary(Some(json!({"rule": "round-no-progress", "workFiles": 0}))),
    );
    call(
        &mem2,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    let p2 = call(
        &mem2,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .await
    .unwrap();
    call(
        &mem2,
        json!({"op": "finalize", "runId": RUN, "plan": p2, "validated": {"pass": true},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096, "prUrl": PR},
            "prLink": {"prUrl": PR}, "prFailure": {}}),
    )
    .await
    .unwrap();
    assert_eq!(mem2.run().status, GoalStatus::Stalled);
    assert!(
        mem2.blob(&s3::snapshot_bundle_key(RUN)).is_some(),
        "the saved copy stays"
    );
    assert!(
        mem2.blob(&s3::snapshot_json_key(RUN)).is_some(),
        "its record stays"
    );
}
