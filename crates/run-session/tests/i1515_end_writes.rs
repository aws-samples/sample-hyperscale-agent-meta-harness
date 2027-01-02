//! Issue 1515: the writes of the end of a run as `DynamoStore` sends them, against the in-memory stand-in of DynamoDB that judges the
//! conditions (no network). The last event commits with an update of the Run item that holds the status and the version the caller read, so of
//! two callers that both found no last event one writes.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::i309_support;
#[allow(unused_imports)]
use crate::support;

use harness_protocol::common::Engine;
use harness_protocol::direct::DirectOutcome;
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::store::{RunItem, keys};
use i309_support::{Fake, Hook, n_of, s_of};
use run_session::aws::DynamoStore;
use run_session::events;
use run_session::ops::{Deps, Op, handle};
use run_session::ports::Store;
use serde_json::{Value, json};
use support::fakes::{MODEL, Mem};

const RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6B7";
const MS: u64 = 1_790_000_000_000;

fn store(fake: &Fake) -> DynamoStore {
    DynamoStore {
        client: fake.client(),
        table: "hamh-direct-harness".into(),
        research_table: None,
    }
}

/// The table with the Run item and the root Goal of a run in `status`, and the Run item as a caller reads it.
fn table(status: &str) -> (Fake, RunItem) {
    let fake = Fake::new();
    let pk = format!("RUN#{RUN}");
    fake.put(json!({"PK": {"S": pk}, "SK": {"S": "META"}, "runId": {"S": RUN}, "status": {"S": status}, "version": {"N": "3"}}));
    fake.put(json!({"PK": {"S": pk}, "SK": {"S": "GOAL#root"}, "runId": {"S": RUN}, "status": {"S": status}, "version": {"N": "2"}}));
    let run = json!({
        "runId": RUN,
        "ownerPrincipalArn": "arn:aws:sts::123456789012:assumed-role/Admin/someone",
        "promptSha256": "ab".repeat(32), "target": {"mode": "repo", "repo": "cc:hamh-e2e-python-calc"},
        "status": status, "phase": "delivering", "enginePolicyVersion": 0, "createdAt": "2026-10-13T18:00:00Z", "version": 3
    });
    (fake, serde_json::from_value(run).unwrap())
}

fn meta(fake: &Fake) -> serde_json::Map<String, Value> {
    fake.get(&format!("RUN#{RUN}"), "META").unwrap()
}

fn ids(fake: &Fake) -> Vec<String> {
    let events = fake.events(&keys::event_pk(RUN, 0));
    events.into_iter().map(|(id, _)| id).collect()
}

#[tokio::test]
async fn i1515_the_last_event_is_written_by_one_of_two_callers() {
    let (fake, run) = table("blocked");
    let s = store(&fake);
    let blocked = events::run_blocked(RUN, MS, Engine::or_default(None), None, None);
    let done = DirectOutcome::ReportedDone;
    let completed =
        events::run_completed(RUN, MS, Engine::or_default(None), done, None, Vec::new());
    assert!(s.put_last_event(&run, &blocked).await.unwrap());
    assert_eq!(n_of(meta(&fake).get("version")), Some(4));
    // The second one read the same Run item, before the first one wrote.
    assert!(!s.put_last_event(&run, &completed).await.unwrap());
    assert_eq!(ids(&fake), [blocked.event_id]);
    let found = s.run_completed(RUN).await.unwrap().unwrap();
    assert_eq!(found.status, Some(GoalStatus::Blocked));
    // The clearing of the clean-up holds the version it read too, so it is refused.
    let mut cleared = run.clone();
    cleared.status = GoalStatus::Cleared;
    cleared.version += 1;
    let word = events::goal_status(RUN, MS + 9, 5, GoalStatus::Cleared, GoalPhase::Delivering);
    assert!(!s.abort_run(&cleared, None, &[word]).await.unwrap());
    assert_eq!(s_of(meta(&fake).get("status")).as_deref(), Some("blocked"));
}

#[tokio::test]
async fn i1515_the_last_event_is_not_written_for_another_status() {
    let (fake, mut run) = table("cleared");
    run.status = GoalStatus::Paused;
    let event = events::run_blocked(RUN, MS, Engine::or_default(None), None, None);
    let written = store(&fake).put_last_event(&run, &event).await.unwrap();
    assert!(!written && ids(&fake).is_empty());
}

#[tokio::test]
async fn i1515_a_run_is_blocked_with_both_words_or_not_at_all() {
    let words = [
        events::goal_blocked(RUN, MS, "boom"),
        events::goal_status(RUN, MS, 4, GoalStatus::Blocked, GoalPhase::Delivering),
    ];
    for reason in [Some("blocked: boom"), None] {
        let (fake, run) = table("active");
        assert!(store(&fake).block_run(&run, &words, reason).await.unwrap());
        let m = meta(&fake);
        assert_eq!(s_of(m.get("status")).as_deref(), Some("blocked"));
        assert_eq!(s_of(m.get("statusReason")).as_deref(), reason);
        assert_eq!(ids(&fake).len(), 2);
        let told = store(&fake).blocked_reason(RUN).await.unwrap();
        assert_eq!(told.as_deref(), Some("boom"));
    }
    let (fake, mut run) = table("complete");
    run.status = GoalStatus::Active;
    let blocked = store(&fake).block_run(&run, &words, None).await.unwrap();
    assert!(!blocked && ids(&fake).is_empty());
    assert_eq!(s_of(meta(&fake).get("status")).as_deref(), Some("complete"));
}

/// Issue 1504: the phase of the end is in the write that blocks the run, so no reader sees `blocked` with the phase of before.
#[tokio::test]
async fn i1504_the_write_that_blocks_a_run_stores_its_phase() {
    let (fake, mut run) = table("active");
    run.phase = GoalPhase::Planning;
    let words = [events::goal_blocked(RUN, MS, "boom")];
    assert!(store(&fake).block_run(&run, &words, None).await.unwrap());
    let stored = s_of(meta(&fake).get("phase"));
    assert_eq!(stored.as_deref(), Some("planning"), "TRIGGER PRESENT");
}

#[tokio::test]
async fn i1515_a_run_that_is_over_is_not_told_to_be_delivering() {
    let word = [events::goal_delivering(RUN, MS)];
    let (fake, _) = table("active");
    let (phase, table_store) = (GoalPhase::Delivering, store(&fake));
    let set = table_store.set_active_run_phase(RUN, phase, None, &word);
    assert!(set.await.unwrap());
    let m = meta(&fake);
    assert_eq!(s_of(m.get("phase")).as_deref(), Some("delivering"));
    assert_eq!(n_of(m.get("version")), Some(3), "no version moves");
    assert_eq!(ids(&fake).len(), 1);
    let (fake, _) = table("blocked");
    let table_store = store(&fake);
    let set = table_store.set_active_run_phase(RUN, phase, None, &word);
    assert!(!set.await.unwrap());
    assert!(ids(&fake).is_empty());
}

/// Issue 1550: the phase `green` and the words of the start are one write of the real store too. On a run that is over neither stands.
#[tokio::test]
async fn i1550_a_run_that_is_over_is_not_told_to_be_at_work() {
    let model = run_session::prepare::model_spec(MODEL).unwrap();
    let words = [
        events::goal_active(RUN, MS),
        events::session_started(RUN, MS, Engine::CLINE, &model, false),
    ];
    // With and without a phase that stays: the first session's start names one, a later session's does not.
    for keep in [None, Some(GoalPhase::Delivering)] {
        for status in ["blocked", "complete", "paused", "stalled", "cleared"] {
            let (fake, _) = table(status);
            let before = s_of(meta(&fake).get("phase"));
            let table_store = store(&fake);
            let set = table_store.set_active_run_phase(RUN, GoalPhase::Green, keep, &words);
            assert!(!set.await.unwrap(), "{status}, {keep:?}");
            assert!(ids(&fake).is_empty(), "{status}: {:?}", ids(&fake));
            assert_eq!(s_of(meta(&fake).get("phase")), before, "{status}");
        }
    }
    let (fake, _) = table("active");
    let table_store = store(&fake);
    // The retry of a start writes the same words again: they stand once.
    for _ in 0..2 {
        let set = table_store.set_active_run_phase(RUN, GoalPhase::Green, None, &words);
        assert!(set.await.unwrap());
        assert_eq!(s_of(meta(&fake).get("phase")).as_deref(), Some("green"));
        assert_eq!(ids(&fake), words.each_ref().map(|w| w.event_id.clone()));
        assert_eq!(n_of(meta(&fake).get("version")), Some(3));
    }
}

/// Issue 1550: the first session's write of `green` leaves a stored `delivering`. It still stores the words that are not there and answers that
/// the run is active.
#[tokio::test]
async fn i1550_the_write_of_green_keeps_a_stored_delivering() {
    let model = run_session::prepare::model_spec(MODEL).unwrap();
    let words = [
        events::goal_active(RUN, MS),
        events::session_started(RUN, MS, Engine::CLINE, &model, false),
    ];
    let keep = Some(GoalPhase::Delivering);
    let with_phase = |status: &str, phase: &str| {
        let (fake, _) = table(status);
        let mut item = meta(&fake);
        item.insert("phase".into(), json!({"S": phase}));
        fake.put(Value::Object(item));
        fake
    };
    for (stored, want) in [
        ("planning", "green"),
        ("green", "green"),
        ("delivering", "delivering"),
    ] {
        let fake = with_phase("active", stored);
        let table_store = store(&fake);
        // One word is stored already: the write adds the other one.
        table_store.put_event(&words[0]).await.unwrap();
        for _ in 0..2 {
            let set = table_store.set_active_run_phase(RUN, GoalPhase::Green, keep, &words);
            assert!(set.await.unwrap(), "{stored}: the run is active");
            assert_eq!(s_of(meta(&fake).get("phase")).as_deref(), Some(want));
            assert_eq!(s_of(meta(&fake).get("status")).as_deref(), Some("active"));
            assert_eq!(n_of(meta(&fake).get("version")), Some(3));
            assert_eq!(ids(&fake), words.each_ref().map(|w| w.event_id.clone()));
        }
    }
    // A run that is over in the phase `delivering` gets neither.
    let fake = with_phase("blocked", "delivering");
    let table_store = store(&fake);
    let set = table_store.set_active_run_phase(RUN, GoalPhase::Green, keep, &words);
    assert!(!set.await.unwrap());
    assert!(ids(&fake).is_empty());
}

/// The table of [`table`] with every member of the Run item, as `finalize` reads it.
fn whole_table() -> Fake {
    let (fake, run) = table("active");
    let mut item = json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "META"}});
    for (name, v) in serde_json::to_value(run).unwrap().as_object().unwrap() {
        let text = |v: &Value| v.as_str().unwrap().to_string();
        item[name] = match v {
            Value::String(s) => json!({"S": s}),
            Value::Number(n) => json!({"N": n.to_string()}),
            Value::Object(m) => {
                let of = m.iter().map(|(k, v)| (k.clone(), json!({"S": text(v)})));
                json!({"M": of.collect::<serde_json::Map<_, _>>()})
            }
            other => panic!("{name}: {other}"),
        };
    }
    fake.put(item);
    fake
}

/// `finalize` over the real store: the plan of a delivered run, a pull request and a zip.
async fn finalize(fake: &Fake, end_reason: &str) {
    let mem = Mem::default().deps();
    let deps = Deps {
        store: store(fake),
        tokens: mem.tokens,
        minter: mem.minter,
        sessions: mem.sessions,
        blobs: mem.blobs,
        packages: mem.packages,
        namer: mem.namer,
        cfg: mem.cfg,
    };
    let ask = json!({"op": "finalize", "runId": RUN,
        "plan": {"deliver": true, "hasPr": true, "outcome": "reported_done", "label": "Cline reported done", "plannedAtMs": MS, "endReason": end_reason},
        "validated": {"pass": true},
        "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
        "prLink": {"prUrl": "https://example.invalid/pr/7"}, "prFailure": {}});
    let op: Op = serde_json::from_value(ask).unwrap();
    // The stand-in serves no message ledger, so the op can fail behind the move of the status; these tests read what the move wrote.
    println!("finalize: {:?}", handle(&deps, &op).await);
}

/// The transactions the store was sent that hold an event of the delivery, as the number of their actions.
fn deliveries(fake: &Fake) -> Vec<usize> {
    let mut sizes = Vec::new();
    for (op, body) in fake.log() {
        let text = body.to_string();
        if op == "TransactWriteItems" && text.contains("delivery.") {
            assert!(text.contains("delivery.pr") && text.contains("delivery.ready"));
            assert!(text.contains("\"SK\":{\"S\":\"META\"}"), "{text}");
            sizes.push(body["TransactItems"].as_array().unwrap().len());
        }
    }
    sizes
}

/// The two events of the delivery commit with the move of the status: one transaction of the Run item, the Goal, the head and three events.
#[tokio::test]
async fn i1515_the_delivery_is_told_in_the_write_that_moves_the_run() {
    for (end_reason, status) in [("run_ended", "complete"), ("total_time", "paused")] {
        let fake = whole_table();
        finalize(&fake, end_reason).await;
        assert_eq!(s_of(meta(&fake).get("status")).as_deref(), Some(status));
        assert_eq!(deliveries(&fake), [6]);
        let want = [
            events::delivery_pr(RUN, MS, "https://example.invalid/pr/7").event_id,
            events::goal_complete(RUN, MS).event_id,
        ];
        let stored = ids(&fake);
        assert!(want.iter().all(|id| stored.contains(id)), "{stored:?}");
    }
}

/// `mark-blocked` moves the run between the read of `finalize` and its write: the store holds no event of a delivery.
#[tokio::test]
async fn i1515_a_move_that_is_lost_tells_no_delivery() {
    let fake = whole_table();
    fake.hook(|op, _, table| {
        if op == "TransactWriteItems" {
            let key = (format!("RUN#{RUN}"), "META".to_string());
            let item = table.items.get_mut(&key).unwrap();
            item.insert("status".into(), json!({"S": "blocked"}));
        }
        Hook::Pass
    });
    finalize(&fake, "run_ended").await;
    assert_eq!(s_of(meta(&fake).get("status")).as_deref(), Some("blocked"));
    assert!(ids(&fake).is_empty(), "{:?}", ids(&fake));
}

/// Another writer of the shard wrote an event after the time of the plan, so the ids of the delivery are made anew above it: a reader still gets the
/// pull request, the zip and the status in this order.
#[tokio::test]
async fn i1515_the_events_of_a_delivery_keep_their_order_behind_a_later_event() {
    let fake = whole_table();
    let later = events::goal_delivering(RUN, MS + 60_000);
    store(&fake).put_event(&later).await.unwrap();
    finalize(&fake, "run_ended").await;
    let mut rows = fake.partition(&keys::event_pk(RUN, 0));
    rows.retain(|r| s_of(r.get("SK")).is_some_and(|sk| !sk.starts_with('#')));
    let of = |r: &serde_json::Map<String, Value>| s_of(r["envelope"]["M"].get("type"));
    let types: Vec<_> = rows.iter().map(of).collect();
    let types: Vec<&str> = types.iter().flatten().map(String::as_str).collect();
    let want = [
        "goal.status",
        "delivery.pr",
        "delivery.ready",
        "goal.status",
    ];
    assert_eq!(types[..4], want, "{types:?}");
}
