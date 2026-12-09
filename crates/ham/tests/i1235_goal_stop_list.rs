//! Issue 1235: a queue that polls `ham runs --json` finds a stop of the goal loop from the list alone. Each row keeps the label in
//! `outcome` and adds the outcome word (`outcomeCode`, the `outcome` of `ham watch --json` and `ham pull --json`) and, when the service
//! recorded one, the stop (`goalStop` with `rule` and `workFiles`). `ham watch --json` and `ham pull --json` carry `goalStop` from
//! `run.completed`. The status, the phase, `statusReason` and the exit codes stay as they were: a stop that changed project files ends
//! `complete` (exit 0). The client shows what the service wrote and decides nothing.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::cli::run_json;
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::watch::watch_once;
use ham_core::run_index::{RunIndexItem, RunRow};
use harness_protocol::api::v1::RunSummary;
use harness_protocol::envelope::EventType;
use harness_protocol::goal::GoalStatus;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use support::{Fake, REGION, creds};

const W6C2: &str = "01M99SRRC8R7M7506J17B5ZWGV";
const INT2: &str = "01M9A3ZSAJXTZZ6F7DR4P273VW";
const DONE: &str = "01M9A46HSPQTYGGKG63RJ9RATW";
const W6C2_LABEL: &str =
    "Cline stopped: the harness ended the run (5 rounds in a row changed no file)";
const W6C2_DETAIL: &str =
    "The harness ended the run: 5 rounds in a row changed no file. Rule: no-progress.";
const INT2_LABEL: &str = "Cline stopped: the harness ended the run (Cline made no progress in 2 hours: a command was running, but only the records changed)";
const STALLED: &str = "no_progress: the harness ended the run because Cline made no progress (rule round-no-progress), and no file changed outside the run's records";

fn summary(run: &str, status: &str, reason: Option<&str>) -> RunSummary {
    let mut v = json!({
        "runId": run, "status": status, "phase": "delivering", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-08T07:20:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test", "resumeMode": "follow_up",
    });
    if let Some(r) = reason {
        v["statusReason"] = json!(r);
    }
    serde_json::from_value(v).unwrap()
}

/// A row of the list as `control-api` answers it: the summary and the search item, read from the item's stored attributes.
fn row(run: &str, status: &str, reason: Option<&str>, stored: Value) -> RunRow {
    let mut item = json!({"runId": run, "createdAt": "2026-12-08T07:20:00Z", "lastActivity": "2026-12-08T09:15:03Z"});
    for (k, v) in stored.as_object().unwrap() {
        item[k] = v.clone();
    }
    let item: RunIndexItem = serde_json::from_value(item).unwrap();
    RunRow::new(summary(run, status, reason), Some(&item))
}

fn rows() -> Vec<RunRow> {
    vec![
        // W6c2: the goal loop stopped it, and it had changed 60 files of the project.
        row(
            W6C2,
            "complete",
            None,
            json!({"outcome": W6C2_LABEL, "outcomeCode": "stopped_other", "goalStop": {"rule": "no-progress", "workFiles": 60}}),
        ),
        // A stop that left no project file changed: stalled, with the reason the service stores.
        row(
            INT2,
            "stalled",
            Some(STALLED),
            json!({"outcome": INT2_LABEL, "outcomeCode": "stopped_other", "goalStop": {"rule": "round-no-progress", "workFiles": 0}}),
        ),
        row(
            DONE,
            "complete",
            None,
            json!({"outcome": "Cline reported done", "outcomeCode": "reported_done"}),
        ),
    ]
}

/// What a queue does with the list: the runs the goal loop stopped, with the files of the project they changed.
fn goal_loop_stops(list: &[Value]) -> Vec<(String, Value)> {
    list.iter()
        .filter_map(|r| {
            let stop = r.get("goalStop")?;
            stop.get("rule")?.as_str()?;
            Some((
                r["runId"].as_str().unwrap().to_string(),
                stop["workFiles"].clone(),
            ))
        })
        .collect()
}

#[test]
fn i1235_a_queue_finds_the_goal_loop_stops_from_the_list_alone() {
    let list: Vec<Value> = rows().iter().map(run_json).collect();
    assert_eq!(
        goal_loop_stops(&list),
        vec![(W6C2.to_string(), json!(60)), (INT2.to_string(), json!(0))],
        "TRIGGER PRESENT: the list carries no goalStop: {list:?}"
    );
    // The label W6c2 shows does not say "made no progress": the stop, not the words, tells the queue.
    assert!(!W6C2_LABEL.contains("made no progress"));
    let codes: Vec<&Value> = list.iter().map(|r| &r["outcomeCode"]).collect();
    assert_eq!(
        codes,
        [
            &json!("stopped_other"),
            &json!("stopped_other"),
            &json!("reported_done")
        ]
    );
}

#[test]
fn i1235_the_list_keeps_the_label_the_status_the_phase_and_the_reason() {
    let list: Vec<Value> = rows().iter().map(run_json).collect();
    assert_eq!(list[0]["outcome"], W6C2_LABEL);
    assert_eq!(list[0]["status"], "complete");
    assert_eq!(list[0]["phase"], "delivered");
    assert!(list[0].get("statusReason").is_none());
    assert_eq!(list[1]["outcome"], INT2_LABEL);
    assert_eq!(list[1]["status"], "stalled");
    assert_eq!(list[1]["phase"], "delivered");
    assert_eq!(list[1]["statusReason"], STALLED);
    assert_eq!(list[2]["outcome"], "Cline reported done");
    assert!(list[2].get("goalStop").is_none(), "{}", list[2]);
    // The exit code of each status is the documented one.
    assert_eq!(ham_core::exit::exit_code(Some(GoalStatus::Complete)), 0);
    assert_eq!(ham_core::exit::exit_code(Some(GoalStatus::Stalled)), 16);
}

#[test]
fn i1235_a_row_whose_item_holds_neither_leaves_both_out_and_a_bad_value_is_left_out() {
    let bare = run_json(&row(
        DONE,
        "complete",
        None,
        json!({"outcome": "Cline reported done"}),
    ));
    assert!(bare.get("outcomeCode").is_none(), "{bare}");
    assert!(bare.get("goalStop").is_none(), "{bare}");
    // A stored stop or word of another form is left out; the item is still read and its label shown.
    let bad = row(
        DONE,
        "complete",
        None,
        json!({"outcome": "Cline reported done", "outcomeCode": 7, "goalStop": "no-progress"}),
    );
    let v = run_json(&bad);
    assert_eq!(v["outcome"], "Cline reported done");
    assert!(v.get("outcomeCode").is_none(), "{v}");
    assert!(v.get("goalStop").is_none(), "{v}");
}

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 4,
        base: Duration::from_millis(10),
    })
}

/// W6c2 on the stand-in service: delivered and complete, its `run.completed` with the stop run-session writes.
async fn stopped_run(fake: &Fake) -> String {
    let run = home::new_run(fake, "i1235-queue").await;
    fake.mem.harness(
        &run,
        EventType::SessionStarted,
        json!({"agentId": "direct", "engine": "cline", "modelId": support::MODEL}),
    );
    fake.mem.harness(
        &run,
        EventType::GoalStatus,
        json!({"status": "complete", "phase": "delivering"}),
    );
    let bytes = support::zip_bytes(3000);
    let size = bytes.len();
    let (id, sha) = fake.mem.deliverable(&run, bytes);
    fake.mem.harness(
        &run,
        EventType::DeliveryReady,
        json!({"artifactId": id, "sha256": sha, "sizeBytes": size}),
    );
    fake.mem.harness(
        &run,
        EventType::RunCompleted,
        json!({"status": "complete", "outcome": "stopped_other", "label": W6C2_LABEL, "detail": W6C2_DETAIL,
               "goalStop": {"rule": "no-progress", "workFiles": 60}}),
    );
    fake.mem
        .inner
        .lock()
        .unwrap()
        .runs
        .get_mut(&run)
        .unwrap()
        .status = GoalStatus::Complete;
    run
}

#[tokio::test]
async fn i1235_watch_json_carries_the_goal_stop_beside_the_outcome() {
    let fake = Fake::start().await;
    let run = stopped_run(&fake).await;
    let mut out = Vec::new();
    watch_once(&api(&fake), &run, true, &mut out).await.unwrap();
    let line: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(line["run"]["outcome"], "stopped_other", "{line}");
    assert_eq!(line["run"]["label"], W6C2_LABEL, "{line}");
    assert_eq!(line["run"]["status"], "complete", "{line}");
    assert_eq!(
        line["run"]["goalStop"],
        json!({"rule": "no-progress", "workFiles": 60}),
        "TRIGGER PRESENT: watch's JSON carries no goalStop: {line}"
    );
    // The list's outcome word is the one watch shows.
    assert_eq!(run_json(&rows()[0])["outcomeCode"], line["run"]["outcome"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1235_pull_json_carries_the_goal_stop_and_exits_0() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1235-pull");
    let run = stopped_run(&fake).await;
    let o = home::ham(&h, &["pull", &run, "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", home::text(&o.stderr));
    let lines = home::json_lines(&o);
    assert_eq!(lines.len(), 1, "{}", home::text(&o.stdout));
    let v = &lines[0];
    assert_eq!(v["outcome"], "stopped_other", "{v}");
    assert_eq!(
        v["goalStop"],
        json!({"rule": "no-progress", "workFiles": 60}),
        "{v}"
    );
}

/// A row as the service sends it, read by the client: the client cleans the outcome word like every API string and shows only a stop whose
/// rule is a plain word, and a stop of another form never fails the row (the rest of the list stays readable).
fn served_row(extra: Value) -> RunRow {
    let mut v = json!({
        "runId": DONE, "status": "complete", "phase": "delivering", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-08T07:20:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test",
        "outcome": "Cline reported done",
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn i1235_the_client_cleans_the_outcome_word_it_was_sent() {
    let v = run_json(&served_row(
        json!({"outcomeCode": "stopped_other\u{1b}[2J"}),
    ));
    let code = v["outcomeCode"].as_str().unwrap();
    assert!(!code.contains('\u{1b}'), "{v}");
    assert!(code.starts_with("stopped_other"), "{v}");
}

#[test]
fn i1235_the_client_shows_no_stop_whose_rule_is_no_plain_word() {
    let v = run_json(&served_row(
        json!({"goalStop": {"rule": "no progress\u{1b}[2J", "workFiles": 1}}),
    ));
    assert!(v.get("goalStop").is_none(), "{v}");
}

#[test]
fn i1235_a_stop_of_another_form_leaves_the_row_readable() {
    let row = served_row(json!({"goalStop": "no-progress", "outcomeCode": 7}));
    let v = run_json(&row);
    assert_eq!(v["outcome"], "Cline reported done");
    assert!(
        v.get("goalStop").is_none() && v.get("outcomeCode").is_none(),
        "{v}"
    );
}
