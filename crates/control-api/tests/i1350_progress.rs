//! Issue 1350 (protocol 1.90.0): the summary of an active run carries `progress`, the newest event the run's session recorded (the tail
//! read of the direct agent's shard that also finds `needsInput`) and its age in whole seconds by the service's clock. `GET /v1/runs/{runId}`
//! and `GET /v1/runs` fill it. It is set only for a run that is `active`, is no probe, is not delivering and does not wait for an answer,
//! and only when the tail read found an event; a time in the future reads 0, and a `ts` that is no UTC time sets nothing. It stands beside
//! `sessionSilentSince`: the two are separate observations, and neither is a loss.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, agent_item, get, message, question, run_item, ulid};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn utc(unix: u64) -> String {
    control_api::ids::rfc3339(unix)
}

/// A run id in the form of the fixture's other ids.
fn run_id(n: u64) -> String {
    ulid(9_000 + n)
}

/// An active run of the caller with one event of its session, `age_s` seconds old.
fn active_run(w: &World, n: u64, age_s: u64) -> (String, String) {
    let id = run_id(n);
    w.add_run(run_item(
        &id,
        ME,
        "active",
        &utc(now_s() - 7_200),
        json!({"mode": "s3-only"}),
    ));
    let event = ulid(100 + n);
    w.add_events([message(&id, &event, &utc(now_s() - age_s), "working")]);
    (id, event)
}

async fn one(w: &World, run: &str) -> Value {
    let (status, v) = get(w, ME, &format!("/v1/runs/{run}"), &[]).await;
    assert_eq!(status, 200, "{v}");
    v["summary"].clone()
}

async fn rows(w: &World) -> Vec<Value> {
    let (status, v) = get(w, ME, "/v1/runs", &[]).await;
    assert_eq!(status, 200, "{v}");
    v["runs"].as_array().unwrap().clone()
}

fn row_of<'a>(rows: &'a [Value], run: &str) -> &'a Value {
    rows.iter().find(|r| r["runId"] == run).unwrap()
}

/// The age a read gives, within the few seconds a test takes.
fn near(v: &Value, want: u64) {
    let age = v["progress"]["ageS"]
        .as_u64()
        .unwrap_or_else(|| panic!("TRIGGER: no progress: {v}"));
    assert!(
        age >= want && age <= want + 30,
        "ageS {age}, want about {want}: {v}"
    );
}

#[tokio::test]
async fn i1350_the_run_and_the_list_carry_the_newest_event_and_its_age() {
    let w = World::new();
    let (id, event) = active_run(&w, 1, 600);
    let s = one(&w, &id).await;
    assert_eq!(s["progress"]["eventId"], json!(event), "TRIGGER: {s}");
    near(&s, 600);
    let all = rows(&w).await;
    let r = row_of(&all, &id);
    assert_eq!(r["progress"]["eventId"], json!(event), "{r}");
    near(r, 600);
    // The member has the two fields and no other.
    assert_eq!(s["progress"].as_object().unwrap().len(), 2, "{s}");
}

#[tokio::test]
async fn i1350_the_newest_of_several_events_is_the_one_named() {
    let w = World::new();
    let id = run_id(2);
    w.add_run(run_item(
        &id,
        ME,
        "active",
        &utc(now_s() - 7_200),
        json!({"mode": "s3-only"}),
    ));
    w.add_events([
        message(&id, &ulid(201), &utc(now_s() - 900), "a"),
        message(&id, &ulid(202), &utc(now_s() - 120), "b"),
    ]);
    let s = one(&w, &id).await;
    assert_eq!(s["progress"]["eventId"], json!(ulid(202)), "{s}");
    near(&s, 120);
}

#[tokio::test]
async fn i1350_no_progress_for_a_run_with_no_event_a_waiting_run_or_an_ended_run() {
    let w = World::new();
    // No event of the session: no member.
    let quiet = run_id(3);
    w.add_run(run_item(
        &quiet,
        ME,
        "active",
        &utc(now_s() - 60),
        json!({"mode": "s3-only"}),
    ));
    assert!(one(&w, &quiet).await.get("progress").is_none());
    // A run that waits for the user's answer: its session waits, and the question is the record.
    let asking = run_id(4);
    w.add_run(run_item(
        &asking,
        ME,
        "active",
        &utc(now_s() - 60),
        json!({"mode": "s3-only"}),
    ));
    w.add_events([question(&asking, &ulid(401), &utc(now_s() - 300))]);
    let s = one(&w, &asking).await;
    assert!(s["needsInput"].is_object(), "{s}");
    assert!(s.get("progress").is_none(), "{s}");
    // An ended run.
    let ended = run_id(5);
    w.add_run(run_item(
        &ended,
        ME,
        "complete",
        &utc(now_s() - 60),
        json!({"mode": "s3-only"}),
    ));
    w.add_events([message(&ended, &ulid(501), &utc(now_s() - 300), "done")]);
    assert!(one(&w, &ended).await.get("progress").is_none());
    let all = rows(&w).await;
    for r in [&quiet, &asking, &ended] {
        assert!(row_of(&all, r).get("progress").is_none(), "{all:?}");
    }
}

#[tokio::test]
async fn i1350_no_progress_while_the_run_delivers() {
    let w = World::new();
    let (id, _) = active_run(&w, 6, 300);
    w.runs.lock().unwrap().get_mut(&id).unwrap().phase =
        harness_protocol::goal::GoalPhase::Delivering;
    let s = one(&w, &id).await;
    assert_eq!(s["phase"], json!("delivering"), "{s}");
    assert!(s.get("progress").is_none(), "{s}");
    assert!(row_of(&rows(&w).await, &id).get("progress").is_none());
}

#[tokio::test]
async fn i1350_an_event_from_the_future_reads_zero_and_a_bad_time_sets_nothing() {
    let w = World::new();
    let ahead = run_id(7);
    w.add_run(run_item(
        &ahead,
        ME,
        "active",
        &utc(now_s() - 60),
        json!({"mode": "s3-only"}),
    ));
    w.add_events([message(&ahead, &ulid(701), &utc(now_s() + 3_600), "ahead")]);
    let s = one(&w, &ahead).await;
    assert_eq!(
        s["progress"],
        json!({"eventId": ulid(701), "ageS": 0}),
        "TRIGGER: {s}"
    );
    let bad = run_id(8);
    w.add_run(run_item(
        &bad,
        ME,
        "active",
        &utc(now_s() - 60),
        json!({"mode": "s3-only"}),
    ));
    w.add_events([message(&bad, &ulid(801), "yesterday", "no time")]);
    assert!(one(&w, &bad).await.get("progress").is_none());
}

#[tokio::test]
async fn i1350_progress_stands_beside_session_silent_since() {
    let w = World::new();
    let (id, event) = active_run(&w, 9, 1_200);
    let mut agent = agent_item(&id, SONNET, "running");
    let heard = utc(now_s() - 1_000);
    agent.heartbeat_at = Some(heard.clone());
    w.agents.lock().unwrap().push(agent);
    let s = one(&w, &id).await;
    assert_eq!(s["sessionSilentSince"], json!(heard), "{s}");
    assert_eq!(s["progress"]["eventId"], json!(event), "TRIGGER: {s}");
    near(&s, 1_200);
    let all = rows(&w).await;
    let r = row_of(&all, &id);
    assert_eq!(r["sessionSilentSince"], json!(heard), "{r}");
    assert_eq!(r["progress"]["eventId"], json!(event), "{r}");
}

/// Review of issue 1350: a probe run gets no `progress`. control-api never answers a probe summary itself (`run_summary` writes no `kind`,
/// and the Run item holds none), so the rule is pinned where both routes apply it: `progress_of`, which `GET /v1/runs/{runId}` and
/// `GET /v1/runs` call with the newest event of the tail read. The same active run with that event and no `kind` gets the member, so the
/// probe alone is the reason.
#[test]
fn i1350_a_probe_run_gets_no_progress_on_either_route() {
    let id = run_id(10);
    let event = ulid(1_001);
    let now = i64::try_from(now_s()).unwrap();
    let ts = utc(now_s() - 600);
    let mut row = control_api::handler::run_summary(run_item(
        &id,
        ME,
        "active",
        &utc(now_s() - 7_200),
        json!({"mode": "s3-only"}),
    ));
    let worker = control_api::run_index::progress_of(&row, Some((&event, &ts)), now);
    assert_eq!(
        worker.as_deref().map(|p| (p.event_id.as_str(), p.age_s)),
        Some((event.as_str(), 600)),
        "the run without a kind carries progress"
    );
    row.kind = Some(harness_protocol::common::RunKind::Probe);
    assert!(row.is_probe());
    assert_eq!(
        control_api::run_index::progress_of(&row, Some((&event, &ts)), now),
        None,
        "a probe run carries no progress"
    );
}
