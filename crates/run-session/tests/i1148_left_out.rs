//! Issue 1148: the files the end commit left out reach `run.completed` as an observation, first in the list, so the card shows them under
//! the label: how many, why, the rule, the first name and where the files are.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectLeftOut, DirectObservation, DirectOutcome, s3};
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

async fn plan_with(mem: &Mem, session: Value) -> Result<Value, RunSessionError> {
    call(
        mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": session}),
    )
    .await
}

async fn finalize(mem: &Mem, plan: &Value) -> Result<Value, RunSessionError> {
    call(
        mem,
        json!({"op": "finalize", "runId": RUN, "plan": plan, "validated": {"pass": true},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
            "prLink": {}, "prFailure": {}}),
    )
    .await
}

fn left() -> DirectLeftOut {
    DirectLeftOut {
        files: 26,
        first: "records/sessions/session-0001.json".to_string(),
        rules: vec!["generic-api-key".to_string()],
        copied: true,
    }
}

/// The plan and `run.completed` of a run whose summary carries `observations` and, when given, `leftOut`.
async fn completed_of(left_out: Option<DirectLeftOut>, red_log: bool) -> (Value, Value) {
    let mem = Mem::default();
    mem.seed(repo_target(), "p", MODEL);
    mem.put_bundle();
    let mut s = summary(DirectOutcome::ReportedDone, Some("m"), true);
    if red_log {
        s.observations = vec![DirectObservation::last_log_entry_red(
            "pytest -q",
            "1",
            Some("2"),
        )];
    }
    s.left_out = left_out;
    mem.put_summary(&s);
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    let p = plan_with(&mem, json!({"turn": turn_output(true), "failure": {}}))
        .await
        .unwrap();
    mem.clear_events();
    finalize(&mem, &p).await.unwrap();
    let completed = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1;
    (p, completed)
}

#[tokio::test]
async fn i1148_the_files_left_out_come_first_in_run_completed() {
    let (p, completed) = completed_of(Some(left()), true).await;
    let text = format!(
        "The harness did not commit 26 files that the engine never added to git, because the secret scan flags them as possible secrets (generic-api-key): records/sessions/session-0001.json and 25 more. The copy of the run's end holds them: `ham pull {RUN} --snapshot`."
    );
    assert_eq!(p["observations"][0]["kind"], "untracked_files_left_out");
    assert_eq!(
        completed["observations"][0]["kind"],
        "untracked_files_left_out"
    );
    assert_eq!(completed["observations"][0]["text"], text.as_str());
    assert_eq!(completed["observations"][1]["kind"], "last_log_entry_red");
    assert_eq!(completed["label"], "Cline reported done");
}

#[tokio::test]
async fn i1148_a_summary_without_files_left_out_keeps_its_observations() {
    let (p, completed) = completed_of(None, true).await;
    assert_eq!(p["observations"].as_array().unwrap().len(), 1);
    assert_eq!(completed["observations"][0]["kind"], "last_log_entry_red");
}

/// The check's m4: after a hand-over the card comes from the last slice's summary. The files the last slice's end left out
/// come first in `run.completed`.
#[tokio::test]
async fn i1148_the_files_the_last_slice_left_out_come_first_in_run_completed() {
    let mem = Mem::default();
    mem.seed(repo_target(), "p", MODEL);
    mem.put_bundle_t(1);
    let mut s1 = summary(DirectOutcome::StoppedTimeout, Some("m"), true);
    s1.left_out = Some(left());
    mem.put_summary_t(1, &s1);
    let bundle2 = format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, 2));
    mem.put_bundle_t(2);
    let mut s2 = summary(DirectOutcome::ReportedDone, Some("m"), true);
    s2.turn = 2;
    s2.git.bundle_uri = Some(bundle2.clone());
    s2.left_out = Some(DirectLeftOut { files: 2, ..left() });
    mem.put_summary_t(2, &s2);
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    let mut turn = turn_output(true);
    turn["turn"] = json!(2);
    turn["bundleUri"] = json!(bundle2);
    let p = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
            "session": {"turn": turn, "failure": {}}, "loop": {"slice": 2}}),
    )
    .await
    .unwrap();
    mem.clear_events();
    finalize(&mem, &p).await.unwrap();
    let completed = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1;
    assert_eq!(
        completed["observations"][0]["kind"], "untracked_files_left_out",
        "{completed}"
    );
    let text = completed["observations"][0]["text"].as_str().unwrap();
    assert!(
        text.starts_with("The harness did not commit 2 files that the engine never added to git"),
        "the card names the last slice's files: {text}"
    );
}

#[tokio::test]
async fn i1148_a_record_that_breaks_its_rules_is_not_shown() {
    let mut bad = left();
    bad.files = 0;
    let (_, completed) = completed_of(Some(bad), false).await;
    assert!(
        completed.get("observations").is_none()
            || completed["observations"].as_array().unwrap().is_empty(),
        "{completed}"
    );
}
