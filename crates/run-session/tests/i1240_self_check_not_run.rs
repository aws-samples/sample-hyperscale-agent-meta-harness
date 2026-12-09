//! Issue 1240: the summary's `selfCheckNotRun` (a run that the time limit ended before the engine ran the lifecycle self-check) reaches
//! `run.completed` as one observation, after the files left out (issue 1148) and before the worker's own: that the self-check did not
//! run, with the number of red records. A summary without the member, and a summary of another end, give none.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectObservation, DirectOutcome, s3};
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// `run.completed` of a run whose summary has the outcome `outcome`, the member `selfCheckNotRun` when `red` is given, and a red last log
/// entry when `red_log`.
async fn completed_of(outcome: DirectOutcome, red: Option<u32>, red_log: bool) -> Value {
    let mem = Mem::default();
    mem.seed(repo_target(), "p", MODEL);
    mem.put_bundle();
    let mut s = summary(outcome, Some("m"), true);
    if red_log {
        s.observations = vec![DirectObservation::last_log_entry_red(
            "pytest -q",
            "1",
            Some("2"),
        )];
    }
    let mut v = serde_json::to_value(&s).unwrap();
    if let Some(n) = red {
        v["selfCheckNotRun"] = json!({"redRecords": n});
    }
    mem.put_blob(&s3::summary_key(RUN), serde_json::to_vec(&v).unwrap());
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    let p = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
            "session": {"turn": turn_output(true), "failure": {}}}),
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
    mem.events()
        .into_iter()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1
}

const NOT_RUN_NONE: &str = "The self-check did not run: the run reached its time limit before the run log had a row of lifecycle_check.py. The red record folder of the run's records holds no red record.";

#[tokio::test]
async fn i1240_a_clock_stop_without_the_self_check_says_so_in_run_completed() {
    let completed = completed_of(DirectOutcome::StoppedTimeout, Some(0), false).await;
    let list = completed["observations"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{completed}");
    assert_eq!(list[0]["kind"], "self_check_not_run");
    assert_eq!(list[0]["text"], NOT_RUN_NONE);
    assert_eq!(
        completed["label"], "Cline stopped: the run reached its time limit",
        "{completed}"
    );
}

#[tokio::test]
async fn i1240_the_observation_counts_the_red_records_and_comes_before_the_workers_own() {
    let completed = completed_of(DirectOutcome::StoppedTimeout, Some(2), true).await;
    let list = completed["observations"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{completed}");
    assert_eq!(list[0]["kind"], "self_check_not_run");
    assert_eq!(
        list[0]["text"],
        "The self-check did not run: the run reached its time limit before the run log had a row of lifecycle_check.py. The red record folder of the run's records holds 2 red records."
    );
    assert_eq!(list[1]["kind"], "last_log_entry_red");
    let one = completed_of(DirectOutcome::StoppedTimeout, Some(1), false).await;
    assert!(
        one["observations"][0]["text"]
            .as_str()
            .unwrap()
            .ends_with("holds 1 red record."),
        "{one}"
    );
}

#[tokio::test]
async fn i1240_no_member_or_another_end_gives_no_such_observation() {
    let completed = completed_of(DirectOutcome::StoppedTimeout, None, false).await;
    assert!(
        completed["observations"]
            .as_array()
            .is_none_or(|l| l.is_empty()),
        "{completed}"
    );
    let completed = completed_of(DirectOutcome::ReportedDone, Some(0), false).await;
    assert!(
        completed["observations"]
            .as_array()
            .is_none_or(|l| l.iter().all(|o| o["kind"] != "self_check_not_run")),
        "{completed}"
    );
}
