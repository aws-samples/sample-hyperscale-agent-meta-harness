//! Issue 1362: a run that switched models names the model it ended on and how many switches it made in fields of both JSON views, so a
//! script never parses `detail` for them. `ham watch --json` (and `--once --json`) takes them from the run's `provider-switch` events:
//! `endedOnModelId` and `modelSwitches` once the run has ended, `modelInUseId` and `modelSwitches` while it goes on. `ham runs --json` takes
//! them from the run's search item (`endedOnModelId`, `modelSwitches`, written by run-session from the run's summary). `model` and
//! `modelId` stay the model the run was started with, and a run that recorded no switch carries none of the members.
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
use support::{Fake, MODEL, REGION, creds};

const SOL: &str = "us.openai.gpt-6.1-sol";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
/// The shape of the detail of a run that ended on another model: the harness's own sentence first, the `Ran on` sentence after it.
const ENDED_DETAIL: &str = "The harness ended the run: Cline called the goal-complete tool, but its round ended failed. Rule: unfinished-claim. Ran on us.anthropic.claude-opus-5-5 after 2 switches.";
const RUN: &str = "01K6A0000000000000000000E1";

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 4,
        base: Duration::from_millis(10),
    })
}

/// A run started on `MODEL` whose worker began the run's first session.
async fn started(fake: &Fake, name: &str) -> String {
    let run = home::new_run(fake, name).await;
    fake.mem.harness(
        &run,
        EventType::SessionStarted,
        json!({"agentId": "direct", "engine": "cline", "modelId": MODEL}),
    );
    fake.mem.harness(
        &run,
        EventType::GoalStatus,
        json!({"status": "active", "phase": "green"}),
    );
    turn_started(fake, &run, 1);
    run
}

/// The worker's `turn.started` of session (slice) `session` of the run.
fn turn_started(fake: &Fake, run: &str, session: u32) {
    fake.mem.agent(
        run,
        "direct",
        EventType::TurnStarted,
        json!({"turn": 1, "session": session}),
    );
}

/// The `provider-switch` event agentd's collector writes beside each switch it records.
fn switched(fake: &Fake, run: &str, n: u32, from: &str, to: &str) {
    fake.mem.agent(
        run,
        "direct",
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "provider-switch", "n": n, "from": from, "to": to, "switchKind": "model",
               "class": "transient", "detail": "ThrottlingException: Too many requests"}),
    );
}

/// agentd's `new-session` event: a fresh engine session of the same worker, which begins on the chosen model.
fn fresh_session(fake: &Fake, run: &str) {
    fake.mem.agent(
        run,
        "direct",
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "new-session", "text": "Restarted from the work tree: fresh session 2.", "requestId": null,
               "session": 2, "trigger": "harness", "reason": "engine_stop", "restartedProcess": false,
               "digestBytes": 1200, "promptBytes": 1400}),
    );
}

/// The harness's end of the run: the status and `run.completed` with `detail`.
fn ended(fake: &Fake, run: &str, detail: &str) {
    let label = "Cline stopped: the harness ended the run (Cline called the goal-complete tool, but its round ended failed)";
    fake.mem.harness(
        run,
        EventType::GoalStatus,
        json!({"status": "complete", "phase": "delivering"}),
    );
    fake.mem.harness(
        run,
        EventType::RunCompleted,
        json!({"status": "complete", "outcome": "stopped_other", "label": label, "detail": detail}),
    );
    fake.mem
        .inner
        .lock()
        .unwrap()
        .runs
        .get_mut(run)
        .unwrap()
        .status = GoalStatus::Complete;
}

/// The `run` object of `ham watch <run> --once --json`.
async fn view(fake: &Fake, run: &str) -> Value {
    let mut out = Vec::new();
    watch_once(&api(fake), run, true, &mut out).await.unwrap();
    let line: Value = serde_json::from_slice(&out).unwrap();
    line["run"].clone()
}

fn chosen_model_kept(v: &Value) {
    assert_eq!(v["model"], "Claude Sonnet 5.5", "{v}");
    assert_eq!(v["modelId"], MODEL, "{v}");
}

#[tokio::test]
async fn i1362_watch_json_of_a_run_ended_after_two_switches_names_the_last_model_and_2() {
    let fake = Fake::start().await;
    let run = started(&fake, "i1362-two").await;
    switched(&fake, &run, 1, MODEL, SOL);
    switched(&fake, &run, 2, SOL, OPUS);
    ended(&fake, &run, &format!("Ran on {OPUS} after 2 switches."));
    let v = view(&fake, &run).await;
    chosen_model_kept(&v);
    assert_eq!(
        v["endedOnModelId"], OPUS,
        "TRIGGER PRESENT: watch's JSON names no ended-on model: {v}"
    );
    assert_eq!(v["modelSwitches"], 2, "{v}");
    assert!(v.get("modelInUseId").is_none(), "{v}");
}

#[tokio::test]
async fn i1362_watch_json_names_them_when_ran_on_is_not_the_first_sentence_of_the_detail() {
    let fake = Fake::start().await;
    let run = started(&fake, "i1362-ended-on").await;
    switched(&fake, &run, 1, MODEL, SOL);
    switched(&fake, &run, 2, SOL, OPUS);
    ended(&fake, &run, ENDED_DETAIL);
    let v = view(&fake, &run).await;
    chosen_model_kept(&v);
    assert_eq!(v["detail"], ENDED_DETAIL, "{v}");
    assert_eq!(v["endedOnModelId"], OPUS, "TRIGGER PRESENT: {v}");
    assert_eq!(v["modelSwitches"], 2, "{v}");
}

#[tokio::test]
async fn i1362_watch_json_of_an_active_run_after_one_switch_names_the_model_in_use() {
    let fake = Fake::start().await;
    let run = started(&fake, "i1362-active").await;
    switched(&fake, &run, 1, MODEL, SOL);
    let v = view(&fake, &run).await;
    chosen_model_kept(&v);
    assert_eq!(v["modelInUseId"], SOL, "TRIGGER PRESENT: {v}");
    assert_eq!(v["modelSwitches"], 1, "{v}");
    assert!(v.get("endedOnModelId").is_none(), "{v}");
}

#[tokio::test]
async fn i1362_after_a_fresh_session_the_model_in_use_is_the_chosen_model_and_the_count_stays() {
    let fake = Fake::start().await;
    let run = started(&fake, "i1362-fresh").await;
    switched(&fake, &run, 1, MODEL, SOL);
    fresh_session(&fake, &run);
    let v = view(&fake, &run).await;
    assert_eq!(v["modelInUseId"], MODEL, "TRIGGER PRESENT: {v}");
    assert_eq!(v["modelSwitches"], 1, "{v}");
    // It ends there: the members stay, and a script compares `endedOnModelId` with `modelId`.
    ended(&fake, &run, &format!("Ran on {MODEL} after 1 switch."));
    let v = view(&fake, &run).await;
    assert_eq!(v["endedOnModelId"], MODEL, "{v}");
    assert_eq!(v["modelSwitches"], 1, "{v}");
}

/// A later session of the run (`turn.started` with a higher `session`: a new worker) starts on the chosen model and numbers its switches
/// from 1 again, and its summary lists only its own: the view counts as that summary does, by the `n` of the newest switch.
#[tokio::test]
async fn i1362_a_later_session_counts_its_own_switches_as_its_summary_does() {
    let fake = Fake::start().await;
    let run = started(&fake, "i1362-renewed").await;
    switched(&fake, &run, 1, MODEL, SOL);
    switched(&fake, &run, 2, SOL, OPUS);
    turn_started(&fake, &run, 2);
    let v = view(&fake, &run).await;
    assert!(
        v.get("modelInUseId").is_none() && v.get("modelSwitches").is_none(),
        "{v}"
    );
    switched(&fake, &run, 1, MODEL, SOL);
    ended(&fake, &run, &format!("Ran on {SOL} after 1 switch."));
    let v = view(&fake, &run).await;
    assert_eq!(v["endedOnModelId"], SOL, "TRIGGER PRESENT: {v}");
    assert_eq!(v["modelSwitches"], 1, "{v}");
}

#[tokio::test]
async fn i1362_a_run_with_no_switch_has_none_of_the_members() {
    let fake = Fake::start().await;
    let run = started(&fake, "i1362-none").await;
    let v = view(&fake, &run).await;
    chosen_model_kept(&v);
    ended(&fake, &run, "Cline ended its turn.");
    let w = view(&fake, &run).await;
    chosen_model_kept(&w);
    for v in [&v, &w] {
        for k in ["endedOnModelId", "modelInUseId", "modelSwitches"] {
            assert!(v.get(k).is_none(), "{k}: {v}");
        }
    }
}

fn list_summary() -> RunSummary {
    serde_json::from_value(json!({
        "runId": RUN, "status": "complete", "phase": "delivering", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-11T07:20:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test", "resumeMode": "follow_up",
    }))
    .unwrap()
}

/// A row of the list as `control-api` answers it: the summary and the search item, read from the item's stored attributes.
fn row(stored: Value) -> RunRow {
    let mut item = json!({"runId": RUN, "createdAt": "2026-12-11T07:20:00Z", "lastActivity": "2026-12-11T09:15:03Z",
                          "model": OPUS, "outcome": "Cline reported done", "outcomeCode": "reported_done"});
    for (k, v) in stored.as_object().unwrap() {
        item[k] = v.clone();
    }
    let item: RunIndexItem = serde_json::from_value(item).unwrap();
    RunRow::new(list_summary(), Some(&item))
}

#[test]
fn i1362_runs_json_writes_the_stored_ended_on_model_and_count() {
    // The case of the issue: chosen Opus 5.5, ended on Sonnet 5.5 after 3 switches.
    let v = run_json(&row(
        json!({"endedOnModelId": "global.anthropic.claude-sonnet-5-5", "modelSwitches": 3}),
    ));
    assert_eq!(v["model"], OPUS, "the chosen model stays: {v}");
    assert_eq!(
        v["endedOnModelId"], "global.anthropic.claude-sonnet-5-5",
        "TRIGGER PRESENT: the list names no ended-on model: {v}"
    );
    assert_eq!(v["modelSwitches"], 3, "{v}");
}

/// Issue 1362: a route id that `ham_core::run_index::is_plain_model_id` refuses (here one with an escape sequence) gives the same members in
/// both views: `ham runs --json` writes neither `endedOnModelId` nor `modelSwitches` for it, and neither does `ham watch --once --json`.
#[tokio::test]
async fn i1362_a_route_id_that_is_no_plain_model_id_gives_the_same_members_in_both_views() {
    let odd = "us.openai.gpt-6.1-sol\u{1b}[2J";
    assert!(!ham_core::run_index::is_plain_model_id(odd));
    let fake = Fake::start().await;
    let run = started(&fake, "i1362-odd-route").await;
    switched(&fake, &run, 1, MODEL, odd);
    ended(&fake, &run, "Ran on a route after 1 switch.");
    let watched = view(&fake, &run).await;
    let listed = run_json(&row(json!({"endedOnModelId": odd, "modelSwitches": 1})));
    for m in ["endedOnModelId", "modelSwitches"] {
        assert!(listed.get(m).is_none(), "{listed}");
        assert_eq!(
            watched.get(m),
            listed.get(m),
            "TRIGGER PRESENT: {m} differs between watch and runs: {watched}"
        );
    }
}

#[test]
fn i1362_runs_json_writes_neither_without_them_or_for_a_value_of_another_type() {
    for stored in [
        json!({}),
        json!({"endedOnModelId": 7, "modelSwitches": "5"}),
        json!({"endedOnModelId": [SOL], "modelSwitches": {"n": 5}}),
        json!({"endedOnModelId": "us.openai.gpt-6.1-sol\u{1b}[2J", "modelSwitches": 5}),
        json!({"endedOnModelId": SOL, "modelSwitches": 0}),
    ] {
        let v = run_json(&row(stored.clone()));
        assert_eq!(v["outcome"], "Cline reported done", "the row is read: {v}");
        assert!(
            v.get("endedOnModelId").is_none() && v.get("modelSwitches").is_none(),
            "{stored}: {v}"
        );
    }
}

/// A row as the service sends it, read by the client: the client checks both members again, and a value of another type never fails the row.
#[test]
fn i1362_the_client_checks_the_members_it_was_sent() {
    let served = |extra: Value| -> RunRow {
        let mut v = json!({
            "runId": RUN, "status": "complete", "phase": "delivering", "target": {"mode": "s3-only"},
            "createdAt": "2026-12-11T07:20:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test",
            "outcome": "Cline reported done",
        });
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        serde_json::from_value(v).unwrap()
    };
    let good = run_json(&served(json!({"endedOnModelId": SOL, "modelSwitches": 5})));
    assert_eq!(good["endedOnModelId"], SOL, "TRIGGER PRESENT: {good}");
    assert_eq!(good["modelSwitches"], 5, "{good}");
    for extra in [
        json!({"endedOnModelId": "us.openai.gpt-6.1-sol\u{1b}[2J", "modelSwitches": 5}),
        json!({"endedOnModelId": SOL, "modelSwitches": 0}),
        json!({"endedOnModelId": [SOL], "modelSwitches": {"n": 5}}),
    ] {
        let v = run_json(&served(extra.clone()));
        assert_eq!(v["outcome"], "Cline reported done", "{v}");
        assert!(
            v.get("endedOnModelId").is_none() && v.get("modelSwitches").is_none(),
            "{extra}: {v}"
        );
    }
}
