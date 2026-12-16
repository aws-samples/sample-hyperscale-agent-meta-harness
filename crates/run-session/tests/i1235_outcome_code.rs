//! Issue 1235: the end of a run writes the outcome word (`outcomeCode`) and the goal loop's stop (`goalStop`, the shape of `DirectGoalStop`)
//! on the run's search item beside the label (`outcome`), and `run.completed` carries the stop beside `outcome`, `label` and `detail`. A
//! queue that polls the run list then finds a goal-loop stop without matching the words of the label and without reading each run. An
//! end without a stop takes an earlier one off, as it does the provider's text; the status, the phase and the label stay as they were.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectOutcome, s3};
use harness_protocol::goal::GoalStatus;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const PR: &str = "https://us-east-1.console.aws.amazon.com/codesuite/codecommit/repositories/hamh-e2e-python-calc/pull-requests/1/details";
/// The detail of the goal loop's stop of W6c2, as its summary recorded it.
const W6C2_DETAIL: &str =
    "The harness ended the run: 5 rounds in a row changed no file. Rule: no-progress.";

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// The summary of a session: `outcome` with the harness's words for a stop of the goal loop, and the typed stop when given.
fn summary_of(outcome: DirectOutcome, goal_stop: Option<Value>) -> Vec<u8> {
    let s = summary(outcome, Some("I ran the suite."), true);
    let mut v = serde_json::to_value(&s).unwrap();
    if outcome == DirectOutcome::StoppedOther {
        v["detail"] = json!(W6C2_DETAIL);
        v["label"] = json!(outcome.label_for(Some(W6C2_DETAIL)));
    }
    if let Some(g) = goal_stop {
        v["goalStop"] = g;
    }
    serde_json::to_vec(&v).unwrap()
}

/// A run planned and finalized with this summary as the machine does it, on `mem`.
async fn deliver_on(mem: &Mem, outcome: DirectOutcome, goal_stop: Option<Value>) -> Value {
    mem.put_bundle();
    mem.put_blob(&s3::summary_key(RUN), summary_of(outcome, goal_stop));
    call(
        mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    let p = call(
        mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .await
    .unwrap();
    call(
        mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": {"pass": true},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096, "prUrl": PR},
            "prLink": {"prUrl": PR}, "prFailure": {}}),
    )
    .await
    .unwrap();
    p
}

async fn delivered(outcome: DirectOutcome, goal_stop: Option<Value>) -> Mem {
    let mem = Mem::default();
    mem.seed(repo_target(), "Repair the parser and its tests", MODEL);
    deliver_on(&mem, outcome, goal_stop).await;
    mem
}

fn completed(mem: &Mem) -> Value {
    mem.events()
        .into_iter()
        .rev()
        .find(|(t, _)| t == "run.completed")
        .map(|(_, v)| v)
        .expect("run.completed")
}

/// The stop as the search item holds it: the fake keeps a map attribute as its JSON text.
fn stored_stop(item: &std::collections::BTreeMap<String, String>) -> Option<Value> {
    item.get("goalStop")
        .map(|t| serde_json::from_str(t).unwrap())
}

#[tokio::test]
async fn i1235_a_goal_stop_that_changed_project_files_is_on_the_search_item_and_on_run_completed() {
    // A goal-loop stop of a run that had changed 60 files of the project. Issue 1390: a stop of a no-progress rule (W6c2's `no-progress`)
    // ends stalled now whatever it changed, and `i1390_goal_open_stalled.rs` holds that case with the stop on the item and on run.completed;
    // this test keeps a rule that ends complete, so the stop is on both with the status complete.
    let stop = json!({"rule": "goal-cleared", "workFiles": 60});
    let mem = delivered(DirectOutcome::StoppedOther, Some(stop.clone())).await;
    // A stop of a rule that is no stop for no progress ends complete.
    assert_eq!(mem.run().status, GoalStatus::Complete);
    let item = mem.search_item().unwrap();
    assert_eq!(
        item.get("outcome").map(String::as_str),
        Some("Cline stopped: the harness ended the run (5 rounds in a row changed no file)"),
        "the label stays the label"
    );
    assert_eq!(
        item.get("outcomeCode").map(String::as_str),
        Some("stopped_other"),
        "TRIGGER PRESENT: the search item holds no outcome word: {item:?}"
    );
    assert_eq!(stored_stop(&item), Some(stop.clone()), "{item:?}");
    let done = completed(&mem);
    assert_eq!(done["outcome"], "stopped_other");
    assert_eq!(done["goalStop"], stop, "run.completed: {done}");
    assert_eq!(done["status"], "complete");
}

#[tokio::test]
async fn i1235_a_goal_stop_that_left_no_work_is_stalled_and_holds_the_stop_with_0_work_files() {
    let stop = json!({"rule": "round-no-progress", "workFiles": 0});
    let mem = delivered(DirectOutcome::StoppedOther, Some(stop.clone())).await;
    assert_eq!(mem.run().status, GoalStatus::Stalled);
    let item = mem.search_item().unwrap();
    assert_eq!(
        item.get("outcomeCode").map(String::as_str),
        Some("stopped_other"),
        "{item:?}"
    );
    assert_eq!(stored_stop(&item), Some(stop.clone()), "{item:?}");
    assert_eq!(completed(&mem)["goalStop"], stop);
}

#[tokio::test]
async fn i1235_a_run_that_reported_done_has_its_outcome_word_and_no_stop() {
    let mem = delivered(DirectOutcome::ReportedDone, None).await;
    let item = mem.search_item().unwrap();
    assert_eq!(
        item.get("outcome").map(String::as_str),
        Some(DirectOutcome::ReportedDone.label())
    );
    assert_eq!(
        item.get("outcomeCode").map(String::as_str),
        Some("reported_done"),
        "{item:?}"
    );
    assert!(!item.contains_key("goalStop"), "{item:?}");
    let done = completed(&mem);
    assert!(done.get("goalStop").is_none(), "{done}");
}

#[tokio::test]
async fn i1235_a_later_end_without_a_stop_takes_the_earlier_stop_off() {
    // An earlier end recorded a stop on the item; the run is then finished again, later, without one.
    let mem = Mem::default();
    mem.seed(repo_target(), "Repair the parser and its tests", MODEL);
    {
        let mut items = mem.0.search_items.lock().unwrap();
        let item = items.entry(search_key(&mem.run())).or_default();
        // Before the fake clock's plan time (2026-09-21T14:13:20Z), so the end below is the later one.
        item.insert("lastActivity".into(), "2026-09-01T00:00:00Z".into());
        item.insert(
            "outcome".into(),
            "Cline stopped: the harness ended the run".into(),
        );
        item.insert("outcomeCode".into(), "stopped_other".into());
        item.insert(
            "goalStop".into(),
            json!({"rule": "no-progress", "workFiles": 60}).to_string(),
        );
    }
    deliver_on(&mem, DirectOutcome::ReportedDone, None).await;
    let item = mem.search_item().unwrap();
    assert_eq!(
        item.get("outcomeCode").map(String::as_str),
        Some("reported_done"),
        "{item:?}"
    );
    assert!(
        !item.contains_key("goalStop"),
        "the later end left the earlier stop: {item:?}"
    );
}

#[tokio::test]
async fn i1235_a_blocked_run_records_its_outcome_word_beside_its_label() {
    // A run whose final files were refused: mark-blocked writes the label of the plan's outcome, now its word too, and no stop.
    let mem = Mem::default();
    mem.seed(repo_target(), "Repair the parser and its tests", MODEL);
    let plan =
        json!({"outcome": "stopped_silence", "detail": "no output for 900 s", "deliver": false});
    call(
        &mem,
        json!({"op": "mark-blocked", "runId": RUN, "state": {"plan": {"result": plan}}}),
    )
    .await
    .unwrap();
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    let item = mem.search_item().unwrap();
    assert!(item.contains_key("outcome"), "{item:?}");
    assert_eq!(
        item.get("outcomeCode").map(String::as_str),
        Some("stopped_silence"),
        "{item:?}"
    );
    assert!(!item.contains_key("goalStop"), "{item:?}");
}
