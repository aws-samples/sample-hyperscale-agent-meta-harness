//! Issue 1384: agentd restarted a dead engine and the restarted engine loaded the saved conversation on a route of the run that no switch
//! named. agentd records that load as one switch of class `session_loaded` (a `provider-switch` event after the `session_loaded` notice),
//! so `ham watch --once --json` names the loaded route in `endedOnModelId` with `modelSwitches` 1, from the event stream alone, while
//! `model` and `modelId` stay the chosen model. A load on the chosen model with no switch before it writes the notice and no switch: no member, as before. And
//! `ham runs --json` names what run-session stores on the search item from the summary of such a run. The event this file feeds is the one
//! the worker writes: its class word and detail sentence are read from the worker's source.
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

/// The route the restarted engine loaded its saved conversation on: a route of the run, not the chosen `MODEL`.
const SOL: &str = "us.openai.gpt-6.1-sol";
const RUN: &str = "01M9TQ0000000000000000AB86";
const LOADED: &str = "Cline stopped and was started again; it loaded its saved conversation and goes on with the task.";
/// The class of the switch a load records and the start of its detail sentence, as the worker writes them (`fresh.rs`).
const CLASS: &str = "session_loaded";
const DETAIL_HEAD: &str = "The engine stopped and was started again; the restarted engine loaded its saved conversation on ";

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 4,
        base: Duration::from_millis(10),
    })
}

/// A run started on `MODEL` whose worker began its first session, its engine died, and agentd's restarted engine loaded the session.
async fn loaded(fake: &Fake, name: &str) -> String {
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
    fake.mem.agent(
        &run,
        "direct",
        EventType::TurnStarted,
        json!({"turn": 1, "session": 1}),
    );
    fake.mem.agent(
        &run,
        "direct",
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "notify", "reason": "session_loaded", "outageMinutes": null, "detail": LOADED}),
    );
    run
}

/// The `provider-switch` event agentd writes for a load on `to`.
fn load_switch(fake: &Fake, run: &str, to: &str) {
    fake.mem.agent(
        run,
        "direct",
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "provider-switch", "n": 1, "from": MODEL, "to": to, "switchKind": "model",
               "class": CLASS, "detail": format!("{DETAIL_HEAD}{to}.")}),
    );
}

fn ended(fake: &Fake, run: &str, detail: &str) {
    fake.mem.harness(
        run,
        EventType::GoalStatus,
        json!({"status": "complete", "phase": "delivering"}),
    );
    fake.mem.harness(
        run,
        EventType::RunCompleted,
        json!({"status": "complete", "outcome": "reported_done", "label": "Cline reported done", "detail": detail}),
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

/// The class word and the detail sentence this file feeds are the worker's own.
#[test]
fn i1384_the_event_fed_here_is_the_one_the_worker_writes() {
    let src = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../agentd/src/direct/fresh.rs"),
    )
    .unwrap();
    assert!(
        src.contains(&format!(
            "pub const SESSION_LOADED_CLASS: &str = \"{CLASS}\";"
        )),
        "TRIGGER PRESENT: the worker records no switch of class {CLASS}"
    );
    assert!(
        src.contains(&format!("\"{DETAIL_HEAD}{{on}}.\"")),
        "the worker's detail sentence"
    );
}

#[tokio::test]
async fn i1384_watch_json_of_a_run_that_loaded_its_session_on_another_route_names_that_route() {
    let fake = Fake::start().await;
    let run = loaded(&fake, "i1384-loaded").await;
    load_switch(&fake, &run, SOL);
    let v = view(&fake, &run).await;
    assert_eq!(v["modelInUseId"], SOL, "{v}");
    assert_eq!(v["modelSwitches"], 1, "{v}");
    ended(&fake, &run, &format!("Ran on {SOL} after 1 switch."));
    let v = view(&fake, &run).await;
    assert_eq!(
        v["model"], "Claude Sonnet 5.5",
        "the chosen model stays: {v}"
    );
    assert_eq!(v["modelId"], MODEL, "{v}");
    assert_eq!(v["endedOnModelId"], SOL, "{v}");
    assert_eq!(v["modelSwitches"], 1, "{v}");
    assert!(v.get("modelInUseId").is_none(), "{v}");
}

#[tokio::test]
async fn i1384_watch_json_of_a_load_on_the_chosen_model_has_none_of_the_members() {
    let fake = Fake::start().await;
    let run = loaded(&fake, "i1384-same").await;
    ended(&fake, &run, "Cline ended its turn.");
    let v = view(&fake, &run).await;
    assert_eq!(v["modelId"], MODEL, "{v}");
    for k in ["endedOnModelId", "modelInUseId", "modelSwitches"] {
        assert!(v.get(k).is_none(), "{k}: {v}");
    }
}

fn list_summary() -> RunSummary {
    serde_json::from_value(json!({
        "runId": RUN, "status": "complete", "phase": "delivering", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-14T07:20:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test", "resumeMode": "follow_up",
    }))
    .unwrap()
}

/// `ham runs --json` of such a run: run-session stores the summary's `finalModel` and switch count on the search item (issue 1362;
/// run-session's `i1384_` test plans the delivery of that summary), and the list writes them.
#[test]
fn i1384_runs_json_names_the_loaded_route_stored_for_the_run() {
    let item: RunIndexItem = serde_json::from_value(json!({
        "runId": RUN, "createdAt": "2026-12-14T07:20:00Z", "lastActivity": "2026-12-14T09:15:03Z",
        "model": MODEL, "outcome": "Cline reported done", "outcomeCode": "reported_done",
        "endedOnModelId": SOL, "modelSwitches": 1,
    }))
    .unwrap();
    let v = run_json(&RunRow::new(list_summary(), Some(&item)));
    assert_eq!(v["model"], MODEL, "{v}");
    assert_eq!(v["endedOnModelId"], SOL, "{v}");
    assert_eq!(v["modelSwitches"], 1, "{v}");
}
