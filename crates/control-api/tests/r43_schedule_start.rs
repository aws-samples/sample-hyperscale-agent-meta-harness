//! Row R43: control-api serves the start member `schedule` (protocol 1.84.0). A start with a schedule is a held run of issue 1145: the Run
//! item holds the schedule and the condition `startWhen.at` of its first start (`firstAt`), and the hold execution named after the run is
//! started in place of the run machine's. The stored request object holds neither `startWhen` nor `schedule`, so the worker reads the
//! bytes of the same run started at once and the stage can copy it for the next run of the series. The run is the first of its series:
//! it names no `scheduledFrom`. The member's own check (`planned::schedule_refusal`) refuses a bad value with 400 `invalid-request`,
//! the schedule beside `startWhen` included (the client's `--every` beside `--after`), and an interval outside the protocol's range.
//! A cancel of a run that carries a schedule from a client that does not say it knows schedules (no `schedule=1`) is 409
//! `schedule-needs-update` with the sentence that names `ham update`, and nothing changes; with the word, the cancel ends the waiting
//! run, which stops the series.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::goal::GoalStatus;
use harness_protocol::planned::{
    MAX_SCHEDULE_EVERY_S, MIN_SCHEDULE_EVERY_S, SCHEDULE_NEEDS_UPDATE, SCHEDULE_NEEDS_UPDATE_CODE,
};
use harness_protocol::store::s3;
use serde_json::{Value, json};

fn body() -> Value {
    json!({
        "prompt": "Run the nightly dependency audit",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": []
    })
}

/// A UTC time `days` from now on a whole minute, in the Wait state's form.
fn in_days(days: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    harness_protocol::common::rfc3339_of_unix(i64::try_from(now / 60 * 60).unwrap() + days * 86_400)
}

fn with_schedule(schedule: Value) -> Value {
    let mut b = body();
    b["schedule"] = schedule;
    b
}

async fn post(w: &World, path: &str, query: &[(&str, &str)], key: &str, b: &str) -> (u16, Value) {
    let mut r = request(ME, "POST", path, query, b);
    r.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

async fn start(w: &World, key: &str, b: &Value) -> (u16, Value) {
    post(w, "/v1/direct/runs", &[], key, &b.to_string()).await
}

fn untouched(w: &World) {
    assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
    assert!(w.started.lock().unwrap().is_empty(), "no execution started");
    assert!(w.held.lock().unwrap().is_empty(), "no hold started");
    assert_eq!(w.count("blob_put"), 0, "no blob was written");
}

#[tokio::test]
async fn r43_a_start_with_a_schedule_is_held_until_its_first_start() {
    let w = World::new();
    let first = in_days(1);
    let until = in_days(30);
    let schedule = json!({"firstAt": first, "everyS": 86_400, "until": until});
    let (status, v) = start(&w, "k-r43", &with_schedule(schedule.clone())).await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(v["status"], "active", "{v}");
    let run = v["runId"].as_str().unwrap().to_string();
    assert!(
        w.started.lock().unwrap().is_empty(),
        "the run machine waits for the first start"
    );
    assert_eq!(
        *w.held.lock().unwrap(),
        vec![(run.clone(), json!({"runId": run, "hold": {"checks": 0}}))]
    );
    let item = w.runs.lock().unwrap()[&run].clone();
    assert_eq!(
        item.start_when.as_ref().and_then(|c| c.at.as_deref()),
        Some(first.as_str()),
        "the first run waits for firstAt"
    );
    assert_eq!(
        serde_json::to_value(item.schedule.as_deref()).unwrap(),
        schedule
    );
    assert_eq!(item.scheduled_from, None, "the first run of its series");
    let stored =
        String::from_utf8(w.objects.lock().unwrap()[&s3::request_key(&run)].clone()).unwrap();
    assert!(!stored.contains("schedule"), "{stored}");
    assert!(!stored.contains("startWhen"), "{stored}");
    let parsed: StartDirectRunRequest = serde_json::from_str(&stored).unwrap();
    assert_eq!(parsed.schedule, None);
    // The summary carries the schedule, so `ham runs` and its `--json` can show the series.
    let summary = serde_json::to_value(control_api::handler::run_summary(item)).unwrap();
    assert_eq!(summary["schedule"], schedule, "{summary}");
    assert_eq!(summary["startWhen"], json!({"at": first}), "{summary}");
}

#[tokio::test]
async fn r43_the_same_key_returns_the_same_series_and_another_schedule_is_another_request() {
    let w = World::new();
    let b = with_schedule(json!({"firstAt": in_days(1), "everyS": 43_200}));
    let (s1, v1) = start(&w, "k-1", &b).await;
    let (s2, v2) = start(&w, "k-1", &b).await;
    assert_eq!((s1, s2), (201, 201), "{v1} {v2}");
    assert_eq!(v1["runId"], v2["runId"]);
    assert_eq!(w.runs.lock().unwrap().len(), 1);
    let other = with_schedule(json!({"firstAt": in_days(1), "everyS": 86_400}));
    let (s3, v3) = start(&w, "k-1", &other).await;
    assert_eq!(
        (s3, v3["code"].as_str()),
        (422, Some("idempotency-key-reused")),
        "{v3}"
    );
}

#[tokio::test]
async fn r43_a_schedule_beside_start_when_is_refused_and_writes_nothing() {
    let w = World::new();
    let mut b = with_schedule(json!({"firstAt": in_days(1), "everyS": 86_400}));
    b["startWhen"] = json!({"afterRun": "01K6A0000000000000000000S7"});
    let (status, v) = start(&w, "k-2", &b).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (400, Some("invalid-request")),
        "{v}"
    );
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("leave startWhen out"),
        "{v}"
    );
    untouched(&w);
}

#[tokio::test]
async fn r43_an_interval_outside_the_range_is_refused_and_writes_nothing() {
    for every_s in [0, MIN_SCHEDULE_EVERY_S - 1, MAX_SCHEDULE_EVERY_S + 1] {
        let w = World::new();
        let b = with_schedule(json!({"firstAt": in_days(1), "everyS": every_s}));
        let (status, v) = start(&w, "k-3", &b).await;
        assert_eq!(
            (status, v["code"].as_str()),
            (400, Some("invalid-request")),
            "{every_s}: {v}"
        );
        assert!(
            v["message"].as_str().unwrap().contains("schedule.everyS"),
            "{every_s}: {v}"
        );
        untouched(&w);
    }
    // Both ends of the range are taken.
    for every_s in [MIN_SCHEDULE_EVERY_S, MAX_SCHEDULE_EVERY_S] {
        let w = World::new();
        let b = with_schedule(json!({"firstAt": in_days(1), "everyS": every_s}));
        let (status, v) = start(&w, "k-4", &b).await;
        assert_eq!(status, 201, "{every_s}: {v}");
    }
}

#[tokio::test]
async fn r43_the_check_of_a_start_with_a_schedule_answers_like_the_start() {
    let w = World::new();
    let b = with_schedule(json!({"firstAt": in_days(1), "everyS": 86_400}));
    let (status, v) = post(&w, "/v1/direct/runs/check", &[], "k-5", &b.to_string()).await;
    assert_eq!(status, 200, "{v}");
    untouched(&w);
    let mut bad = b.clone();
    bad["schedule"]["everyS"] = json!(5);
    let (status, v) = post(&w, "/v1/direct/runs/check", &[], "k-6", &bad.to_string()).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (400, Some("invalid-request")),
        "{v}"
    );
}

#[tokio::test]
async fn r43_a_cancel_of_a_series_run_without_the_query_word_is_409_needs_update() {
    let w = World::new();
    let b = with_schedule(json!({"firstAt": in_days(1), "everyS": 86_400}));
    let (_, v) = start(&w, "k-7", &b).await;
    let run = v["runId"].as_str().unwrap().to_string();
    let path = format!("/v1/runs/{run}/cancel");
    let (status, v) = post(&w, &path, &[], "c-1", "{}").await;
    assert_eq!(status, 409, "{v}");
    assert_eq!(v["code"], SCHEDULE_NEEDS_UPDATE_CODE, "{v}");
    assert_eq!(v["message"], SCHEDULE_NEEDS_UPDATE, "{v}");
    assert!(
        v["message"].as_str().unwrap().contains("run ham update"),
        "{v}"
    );
    assert_eq!(
        w.runs.lock().unwrap()[&run].status,
        GoalStatus::Active,
        "nothing changed"
    );
    // With the word the cancel ends the waiting run: nothing of the series waits any more.
    let (status, v) = post(&w, &path, &[("schedule", "1")], "c-2", "{}").await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["status"], "cleared", "{v}");
    let item = w.runs.lock().unwrap()[&run].clone();
    assert_eq!(item.status, GoalStatus::Cleared);
}

#[tokio::test]
async fn r43_a_cancel_of_a_run_without_a_schedule_needs_no_query_word() {
    let w = World::new();
    let mut b = body();
    b["startWhen"] = json!({"at": in_days(1)});
    let (_, v) = start(&w, "k-8", &b).await;
    let run = v["runId"].as_str().unwrap().to_string();
    let (status, v) = post(&w, &format!("/v1/runs/{run}/cancel"), &[], "c-3", "{}").await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["status"], "cleared", "{v}");
}
