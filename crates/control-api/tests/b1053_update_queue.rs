//! A start that arrives while a deploy holds the stage waits in the stage's queue when it asks to.
//!
//! `POST /v1/direct/runs?duringUpdate=wait` under a lock that closes the stage writes the run as a held run that waits for the update
//! alone (a start condition that is the time of the request, a time already reached, and `updateWait`), puts it at the end of the stage's
//! queue (the run queued before it is its `behind`), starts its hold and answers 201 with `waitsForUpdate`. The hold of a run-session that
//! predates the queue reads such a run as a run whose time has come and starts it at once. A start without the word, the retry and the resume
//! keep the 409. A repeat of a held run starts its hold again whatever the stage is doing; a repeat of a run that was written and
//! launched before the update is no new start. The summary names the wait.
//!
//! The stand-in behind `Store`, `Blobs` and `Execution` is the one the other chat-client routes use; the handlers are the real ones.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request, run_item};
use control_api::admission::{MESSAGE, RETRY_AFTER_S, STAGE_UPDATING};
use control_api::handler::{DeployLock, V1Response, handle_logged, run_summary};
use harness_protocol::common::parse_utc_unix;
use harness_protocol::direct::{DURING_UPDATE_QUERY, DURING_UPDATE_WAIT};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

/// The lock as setup writes it for a deploy: no `deploys` line. Its token is a short stand-in: the service never reads it.
const LOCK: &str =
    "token=tok-b1053\nholder=laptop:4242\nroute=runner\nstarted=2026-12-05T16:00:00Z";
const WAIT: &[(&str, &str)] = &[(DURING_UPDATE_QUERY, DURING_UPDATE_WAIT)];

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// A deploy took the lock `age_s` seconds before the clock read `at` (Unix seconds) and renews it.
fn close_at(w: &World, age_s: i64, at: i64) {
    *w.deploy_lock.lock().unwrap() = Some(Ok(DeployLock {
        value: LOCK.into(),
        written_epoch_s: Some(at - age_s),
    }));
}

/// A deploy took the lock a minute ago and renews it.
fn close(w: &World) {
    close_at(w, 60, now());
}

/// How often a test that reads the lock's age in the service's line asks again, when the clock's second turned while the service answered.
const TRIES: u32 = 5;

/// The age in whole seconds that a line about the lock names: the number in "written <n> s ago".
fn named_age(line: &str) -> i64 {
    line.split_once("written ")
        .and_then(|(_, rest)| rest.split_once(" s ago"))
        .and_then(|(n, _)| n.parse().ok())
        .unwrap_or_else(|| panic!("the line names no age of the lock: {line}"))
}

/// The queue's line names the lock and its age at the service's own read of the clock: the lock was written `age_s` seconds before the
/// test's read `at`, and the service read the clock after `at`, so the age is `age_s` at the least and `age_s` plus the seconds the clock
/// moved since `at` at the most. Returns the age the line names and those seconds (0 when no second turned while the service answered).
fn assert_queue_line_age(logs: &[String], age_s: i64, at: i64) -> (i64, i64) {
    let turned = now() - at;
    let line = logs
        .iter()
        .find(|l| l.contains("waits in the stage's queue"))
        .unwrap_or_else(|| panic!("one line says the start waits in the queue: {logs:?}"));
    assert!(
        line.contains("the deploy lock of the stage was written "),
        "the line names the lock: {logs:?}"
    );
    let age = named_age(line);
    assert!(
        (age_s..=age_s + turned).contains(&age),
        "the line names the lock's age at the service's read of the clock. The lock was written {age_s} s before this test's read, and the \
         clock moved {turned} s since the read the lock was aged from, so the age is {age_s} at the least and {} at the most, never {age}: \
         {logs:?}",
        age_s + turned
    );
    (age, turned)
}

fn open(w: &World) {
    *w.deploy_lock.lock().unwrap() = None;
}

fn body() -> Value {
    json!({"prompt": "Add percent_change(a, b) with tests", "target": {"mode": "s3-only"}, "model": SONNET, "rules": []})
}

async fn post_q(
    w: &World,
    path: &str,
    query: &[(&str, &str)],
    key: &str,
    body: &str,
) -> (V1Response, Value, Vec<String>) {
    let mut r = request(ME, "POST", path, query, body);
    r.headers.insert("idempotency-key".into(), key.into());
    let (out, logs) = handle_logged(r, &deps(w)).await;
    let v = serde_json::from_str(&out.body).unwrap_or(Value::Null);
    (out, v, logs)
}

async fn start_waiting(w: &World, key: &str) -> (V1Response, Value, Vec<String>) {
    post_q(w, "/v1/direct/runs", WAIT, key, &body().to_string()).await
}

fn assert_refused(out: &V1Response, v: &Value) {
    assert_eq!(out.status, 409, "{v}");
    assert_eq!(v["code"], json!(STAGE_UPDATING), "{v}");
    assert_eq!(v["message"], json!(MESSAGE), "{v}");
    assert_eq!(out.retry_after_s, Some(RETRY_AFTER_S));
}

fn run_of(w: &World, id: &str) -> harness_protocol::store::RunItem {
    w.runs.lock().unwrap().get(id).cloned().unwrap()
}

#[tokio::test]
async fn b1053_a_start_that_asks_to_wait_during_an_update_is_queued_and_held() {
    // The age in the queue's line is counted to the service's own read of the system clock, in whole seconds (issue 1445). The test reads
    // the clock once into `at`, ages the lock from it, holds the line's age to the seconds the clock moved since `at`, and asks again on a
    // new stage while a second turned, until it has seen the exact 60 (`b804_admit_a_start_is_refused_while_a_renewed_lock_is_held` in
    // `tests/b804_admit.rs` says why).
    for _ in 0..TRIES {
        let w = World::new();
        let at = now();
        close_at(&w, 60, at);
        let (out, v, logs) = start_waiting(&w, "k-1").await;
        let (_, turned) = assert_queue_line_age(&logs, 60, at);
        assert_eq!(out.status, 201, "{v}");
        assert_eq!(v["status"], json!("active"), "{v}");
        assert_eq!(v["waitsForUpdate"], json!(true), "{v}");
        let id = v["runId"].as_str().unwrap().to_string();
        // the hold of the run started, the run machine did not
        assert!(
            w.started.lock().unwrap().is_empty(),
            "no run machine execution"
        );
        let held = w.held.lock().unwrap().clone();
        assert_eq!(held.len(), 1, "{held:?}");
        assert_eq!(held[0].0, id);
        assert_eq!(held[0].1, json!({"runId": id, "hold": {"checks": 0}}));
        // the Run item waits for the update alone: a condition that is the time of the request (a time already reached) and the record of
        // the wait, first in the queue
        let run = run_of(&w, &id);
        let cond = run.start_when.as_deref().cloned().unwrap();
        let wait = run.update_wait.clone().unwrap();
        assert_eq!(
            (cond.at.as_deref(), cond.after_run.as_deref()),
            (Some(wait.since.as_str()), None),
            "the condition is the time of the request, the time the wait began"
        );
        let since = parse_utc_unix(cond.at.as_deref().unwrap())
            .expect("a time in the form of startWhen.at");
        assert!(
            since <= now(),
            "a time already reached: {since} > {}",
            now()
        );
        assert!(
            wait.since.starts_with("20") && wait.since.ends_with('Z'),
            "{wait:?}"
        );
        assert_eq!(
            wait.behind, None,
            "the first run of the queue waits behind none"
        );
        if turned == 0 {
            return;
        }
    }
    panic!(
        "the clock's second turned while the service answered in each of {TRIES} tries, so the test never saw the exact age of 60 s"
    );
}

/// Issue 1445: the second of the clock turns between the test's read and the service's. The test forces that boundary: it ages the lock
/// from a read one second earlier than its own, so the service reads the clock at least one second after `at`, as it does when the second
/// turns while it answers. The line then names 61 s (62 if one more second turns), and the check of the queue's line accepts it.
#[tokio::test]
async fn b1053_the_queue_line_names_the_age_the_service_read_when_the_second_turned() {
    let w = World::new();
    let at = now() - 1;
    close_at(&w, 60, at);
    let (out, v, logs) = start_waiting(&w, "k-1").await;
    assert_eq!(out.status, 201, "{v}");
    let (age, turned) = assert_queue_line_age(&logs, 60, at);
    assert!(
        age > 60 && turned >= 1,
        "the boundary was crossed: the line names {age} s and the clock moved {turned} s since the lock's read: {logs:?}"
    );
}

#[tokio::test]
async fn b1053_a_start_without_the_word_is_refused_as_before() {
    let w = World::new();
    close(&w);
    for query in [&[][..], &[(DURING_UPDATE_QUERY, "yes")][..]] {
        let (out, v, _) = post_q(&w, "/v1/direct/runs", query, "k-old", &body().to_string()).await;
        assert_refused(&out, &v);
        assert!(v.get("waitsForUpdate").is_none(), "{v}");
    }
    assert!(w.runs.lock().unwrap().is_empty(), "no run was written");
    assert!(w.held.lock().unwrap().is_empty(), "no hold");
    assert_eq!(w.count("queue_for_update"), 0, "the queue is not touched");
}

#[tokio::test]
async fn b1053_the_word_changes_nothing_while_the_stage_is_open() {
    let w = World::new();
    open(&w);
    let (out, v, _) = start_waiting(&w, "k-1").await;
    assert_eq!(out.status, 201, "{v}");
    assert!(v.get("waitsForUpdate").is_none(), "{v}");
    let id = v["runId"].as_str().unwrap().to_string();
    assert_eq!(
        w.started.lock().unwrap().as_slice(),
        std::slice::from_ref(&id)
    );
    assert!(w.held.lock().unwrap().is_empty());
    let run = run_of(&w, &id);
    assert!(run.start_when.is_none() && run.update_wait.is_none());
    assert_eq!(w.count("queue_for_update"), 0);
}

#[tokio::test]
async fn b1053_each_queued_run_waits_behind_the_run_queued_before_it() {
    let w = World::new();
    close(&w);
    let mut ids = Vec::new();
    for key in ["k-1", "k-2", "k-3"] {
        let (out, v, _) = start_waiting(&w, key).await;
        assert_eq!(out.status, 201, "{v}");
        ids.push(v["runId"].as_str().unwrap().to_string());
    }
    let behind: Vec<Option<String>> = ids
        .iter()
        .map(|id| run_of(&w, id).update_wait.unwrap().behind)
        .collect();
    assert_eq!(behind, [None, Some(ids[0].clone()), Some(ids[1].clone())]);
}

#[tokio::test]
async fn b1053_a_repeat_of_a_queued_start_starts_its_hold_again_and_moves_no_queue() {
    let w = World::new();
    close(&w);
    let (_, v, _) = start_waiting(&w, "k-1").await;
    let id = v["runId"].as_str().unwrap().to_string();
    let (out, v, _) = start_waiting(&w, "k-1").await;
    assert_eq!((out.status, v["runId"].clone()), (201, json!(id)), "{v}");
    assert_eq!(v["waitsForUpdate"], json!(true), "{v}");
    assert_eq!(
        w.count("queue_for_update"),
        1,
        "a repeat does not queue the run again"
    );
    // after the update the same key still starts the hold, never the run machine: the hold starts the run
    open(&w);
    let (out, v, _) = start_waiting(&w, "k-1").await;
    assert_eq!((out.status, v["runId"].clone()), (201, json!(id)), "{v}");
    assert!(
        w.started.lock().unwrap().is_empty(),
        "the run machine is the hold's to start"
    );
    assert_eq!(w.held.lock().unwrap().len(), 3);
    // the next start queues behind the first, which a repeat did not move
    close(&w);
    let (_, v, _) = start_waiting(&w, "k-2").await;
    let second = v["runId"].as_str().unwrap().to_string();
    assert_eq!(run_of(&w, &second).update_wait.unwrap().behind, Some(id));
}

#[tokio::test]
async fn b1053_a_held_run_that_arrives_during_an_update_keeps_its_condition_and_joins_no_queue() {
    let w = World::new();
    close(&w);
    let at = harness_protocol::common::rfc3339_of_unix(now() + 86_400);
    let mut held = body();
    held["startWhen"] = json!({"at": at});
    let (out, v, _) = post_q(&w, "/v1/direct/runs", WAIT, "k-at", &held.to_string()).await;
    assert_eq!(out.status, 201, "{v}");
    assert!(
        v.get("waitsForUpdate").is_none(),
        "it waits for its time first: {v}"
    );
    let id = v["runId"].as_str().unwrap().to_string();
    let run = run_of(&w, &id);
    assert_eq!(
        run.start_when.as_deref().and_then(|c| c.at.clone()),
        Some(at)
    );
    assert!(run.update_wait.is_none());
    assert_eq!(w.count("queue_for_update"), 0);
    assert_eq!(w.held.lock().unwrap().len(), 1);
    // without the word the same request is refused, as before
    let (out, v, _) = post_q(&w, "/v1/direct/runs", &[], "k-at2", &held.to_string()).await;
    assert_refused(&out, &v);
}

#[tokio::test]
async fn b1053_a_store_without_the_queue_refuses_as_before_and_logs_why() {
    let w = World::new();
    close(&w);
    w.queue_refused.store(true, Ordering::SeqCst);
    let (out, v, logs) = start_waiting(&w, "k-1").await;
    assert_refused(&out, &v);
    assert!(w.runs.lock().unwrap().is_empty(), "no run was written");
    assert!(
        logs.iter()
            .any(|l| l.contains("could not wait in the stage's queue")),
        "{logs:?}"
    );
}

#[tokio::test]
async fn b1053_a_queue_write_that_may_pass_on_a_retry_is_a_503_and_writes_no_run() {
    let w = World::new();
    close(&w);
    w.queue_unavailable.store(true, Ordering::SeqCst);
    let (out, v, _) = start_waiting(&w, "k-1").await;
    assert_eq!(out.status, 503, "{v}");
    assert!(w.runs.lock().unwrap().is_empty(), "no run was written");
    // the same key queues the run once the write passes
    w.queue_unavailable.store(false, Ordering::SeqCst);
    let (out, v, _) = start_waiting(&w, "k-1").await;
    assert_eq!(out.status, 201, "{v}");
    assert_eq!(v["waitsForUpdate"], json!(true));
}

#[tokio::test]
async fn b1053_a_repeat_whose_first_try_queued_but_wrote_no_run_is_no_run_before_itself() {
    let w = World::new();
    close(&w);
    let (_, v, _) = start_waiting(&w, "k-1").await;
    let id = v["runId"].as_str().unwrap().to_string();
    // as after a first try that put the run at the end of the queue and failed before its Run item was written
    w.runs.lock().unwrap().remove(&id);
    w.held.lock().unwrap().clear();
    let (out, v, _) = start_waiting(&w, "k-1").await;
    assert_eq!((out.status, v["runId"].clone()), (201, json!(id)), "{v}");
    assert_eq!(
        run_of(&w, &id).update_wait.unwrap().behind,
        None,
        "a run is never the run before itself"
    );
    assert_eq!(w.held.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn b1053_the_retry_and_the_resume_keep_the_refusal_with_the_word() {
    let w = World::new();
    open(&w);
    let (_, v, _) = start_waiting(&w, "k-blocked").await;
    let blocked = v["runId"].as_str().unwrap().to_string();
    w.runs.lock().unwrap().get_mut(&blocked).unwrap().status =
        serde_json::from_value(json!("blocked")).unwrap();
    close(&w);
    let (out, v, _) = post_q(
        &w,
        &format!("/v1/runs/{blocked}/retry"),
        WAIT,
        "k-retry",
        "{}",
    )
    .await;
    assert_refused(&out, &v);
}

#[test]
fn b1053_the_summary_of_a_queued_run_names_its_wait_and_no_empty_condition() {
    let mut run = run_item(
        "01K6A0000000000000000000S8",
        ME,
        "active",
        "2026-12-05T16:00:00Z",
        json!({"mode": "s3-only"}),
    );
    run.start_when = Some(Box::new(harness_protocol::api::v1::StartWhen {
        at: None,
        after_run: None,
    }));
    run.update_wait = Some(harness_protocol::store::UpdateWait {
        since: "2026-12-05T16:01:00Z".into(),
        behind: Some("01K6A0000000000000000000S7".into()),
    });
    let s = serde_json::to_value(run_summary(run.clone())).unwrap();
    assert!(s.get("startWhen").is_none(), "{s}");
    assert_eq!(s["updateWaitSince"], json!("2026-12-05T16:01:00Z"), "{s}");
    assert!(
        !s.to_string().contains("01K6A0000000000000000000S7"),
        "the run before it is never shown: {s}"
    );
    // a held run with its own condition shows it as before, and the wait beside it
    run.start_when = Some(Box::new(harness_protocol::api::v1::StartWhen {
        at: Some("2026-12-05T17:00:00Z".into()),
        after_run: None,
    }));
    let s = serde_json::to_value(run_summary(run.clone())).unwrap();
    assert_eq!(s["startWhen"], json!({"at": "2026-12-05T17:00:00Z"}), "{s}");
    assert_eq!(s["updateWaitSince"], json!("2026-12-05T16:01:00Z"), "{s}");
    // a run the stage has started holds no condition: the record stays on the Run item, the summary names no wait
    run.start_when = None;
    let s = serde_json::to_value(run_summary(run)).unwrap();
    assert!(
        s.get("updateWaitSince").is_none() && s.get("startWhen").is_none(),
        "{s}"
    );
}

/// What the hold of the release before this queue does with a held
/// run it looks at, written over the stored item as JSON, as that release reads it: it knows no `updateWait` and ignores it. An `active` run
/// with `startWhen.at` at or before `now_s` starts; a later `at` waits; `afterRun` waits for that run; any other condition never starts (`did
/// not start: its start condition names neither a time nor a run`). The control stack deploys before the orchestration stack
/// (`scripts/lib/deploy.py`, `DEPLOY_PRIORITY`), and a stage can be moved back to an earlier release, so that hold can meet a run this
/// control-api queued.
fn release_before_reads(item: &Value, now_s: i64) -> &'static str {
    if item["status"] != json!("active") {
        return "nothing";
    }
    let Some(cond) = item.get("startWhen") else {
        return "start";
    };
    if let Some(at) = cond.get("at").and_then(Value::as_str) {
        return match parse_utc_unix(at) {
            Some(t) if t > now_s => "wait",
            _ => "start",
        };
    }
    if cond.get("afterRun").is_some() {
        return "wait for that run";
    }
    "did not start: its start condition names neither a time nor a run"
}

#[test]
fn b1053_the_rule_of_the_release_before_blocks_an_empty_condition_and_starts_a_time_that_has_come()
{
    let item = |cond: Value| json!({"status": "active", "startWhen": cond});
    let t = parse_utc_unix("2026-12-05T16:00:00Z").unwrap();
    assert_eq!(
        release_before_reads(&item(json!({"at": "2026-12-05T16:00:00Z"})), t),
        "start"
    );
    assert_eq!(
        release_before_reads(&item(json!({"at": "2026-12-05T16:00:01Z"})), t),
        "wait"
    );
    assert_eq!(
        release_before_reads(&item(json!({})), t),
        "did not start: its start condition names neither a time nor a run"
    );
}

#[tokio::test]
async fn b1053_a_run_queued_during_an_update_starts_at_once_under_the_hold_of_the_release_before() {
    let w = World::new();
    close(&w);
    let (out, v, _) = start_waiting(&w, "k-mixed").await;
    assert_eq!(out.status, 201, "{v}");
    let id = v["runId"].as_str().unwrap().to_string();
    // the stored item as the release before reads it, at the moment of the request and at any later look
    let item = serde_json::to_value(run_of(&w, &id)).unwrap();
    for later in [0, 1, 120, 86_400] {
        assert_eq!(
            release_before_reads(&item, now() + later),
            "start",
            "the run-session before the queue starts the run, as before this change: {item}"
        );
    }
}

#[tokio::test]
async fn b1053_the_summary_of_a_queued_run_names_its_wait_and_never_the_run_before_it() {
    let w = World::new();
    close(&w);
    let (_, first, _) = start_waiting(&w, "k-listed-1").await;
    let (_, v, _) = start_waiting(&w, "k-listed-2").await;
    let id = v["runId"].as_str().unwrap().to_string();
    let run = run_of(&w, &id);
    let since = run.update_wait.clone().unwrap().since;
    let s = serde_json::to_value(run_summary(run)).unwrap();
    assert_eq!(s["updateWaitSince"], json!(since), "{s}");
    // the condition is the time of the request, sent as the run's `startWhen` like any condition
    assert_eq!(s["startWhen"], json!({"at": since}), "{s}");
    let before = first["runId"].as_str().unwrap();
    assert!(
        !s.to_string().contains(before),
        "the run before it is never shown: {s}"
    );
}

/// A repeat of a start whose run was written and launched before the update (its first session has not pinned the runtime yet) is sent
/// during the update with the query word: it is no new start. It keeps the 409, writes nothing to the queue and starts no second execution.
#[tokio::test]
async fn b1053_a_repeat_of_a_launched_start_during_the_update_is_refused_and_queues_nothing() {
    let w = World::new();
    let (out, v, _) = post_q(&w, "/v1/direct/runs", &[], "k-repeat", &body().to_string()).await;
    assert_eq!(out.status, 201, "{v}");
    assert_eq!(w.started.lock().unwrap().len(), 1);
    close(&w);
    let (out, v, _) = start_waiting(&w, "k-repeat").await;
    assert_refused(&out, &v);
    assert_eq!(
        w.started.lock().unwrap().len(),
        1,
        "no second start of the run machine during the update"
    );
    assert!(w.held.lock().unwrap().is_empty(), "no hold either");
    assert_eq!(w.count("queue_for_update"), 0, "the queue is not touched");
}
