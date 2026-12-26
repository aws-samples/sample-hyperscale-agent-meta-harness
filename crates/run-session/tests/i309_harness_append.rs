//! Issue 309: run-session's writes of harness events (shard 0) go through the shard's one append point. The head update joins each
//! existing transaction that puts an event (`event_put`, the status moves, the abort, the series run) and `put_event` becomes one. A
//! behind harness event that is not stored is re-minted above `LAST` with a `#MINT#` pointer in the same transaction, so a retry with the
//! first id is a duplicate. A failed status condition commits neither the head nor the event. The tests drive `DynamoStore` against the
//! in-memory stand-in of DynamoDB shared with worker-api's tests (no network).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::i309_support;

use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::store::{RunItem, keys};
use i309_support::{Fake, Hook, n_of, s_of};
use run_session::aws::DynamoStore;
use run_session::events;
use run_session::ports::Store;
use serde_json::json;

const RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6B7";
const MS: u64 = 1_790_000_000_000;

fn pk() -> String {
    keys::event_pk(RUN, 0)
}

fn store(fake: &Fake) -> DynamoStore {
    DynamoStore {
        client: fake.client(),
        table: "hamh-direct-harness".into(),
        research_table: None,
    }
}

fn run_item(version: u64) -> RunItem {
    serde_json::from_value(json!({
        "runId": RUN,
        "ownerPrincipalArn": format!("arn:aws:sts::{}:assumed-role/Admin/someone", harness_protocol::target::E2E_ACCOUNT),
        "promptSha256": "ab".repeat(32), "target": {"mode": "repo", "repo": "cc:hamh-e2e-python-calc"},
        "status": "active", "phase": "planning", "enginePolicyVersion": 0, "createdAt": "2026-10-13T18:00:00Z", "version": version
    }))
    .unwrap()
}

/// The Run item and the root Goal as the status moves expect them.
fn seed_run(fake: &Fake) {
    fake.put(json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "META"}, "runId": {"S": RUN}, "status": {"S": "active"}, "version": {"N": "3"}}));
    fake.put(json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "GOAL#root"}, "runId": {"S": RUN}, "status": {"S": "active"}, "version": {"N": "2"}}));
}

fn head(fake: &Fake) -> (Option<u64>, Option<String>) {
    let h = fake.get(&pk(), keys::EVENT_HEAD_SK);
    (
        h.as_ref().and_then(|h| n_of(h.get("SEQ"))),
        h.as_ref().and_then(|h| s_of(h.get("LAST"))),
    )
}

fn assert_consecutive(fake: &Fake) {
    let events = fake.events(&pk());
    let seqs: Vec<u64> = events.iter().map(|(_, s)| s.unwrap()).collect();
    assert_eq!(
        seqs,
        (1..=events.len() as u64).collect::<Vec<_>>(),
        "{events:?}"
    );
}

fn ids(fake: &Fake) -> Vec<String> {
    fake.events(&pk()).into_iter().map(|(id, _)| id).collect()
}

#[tokio::test]
async fn i309_put_event_appends_with_seq_and_a_retry_with_the_same_id_is_a_duplicate() {
    let fake = Fake::new();
    let a = events::goal_active(RUN, MS);
    let b = events::goal_active(RUN, MS + 10);
    store(&fake).put_event(&a).await.unwrap();
    store(&fake).put_event(&b).await.unwrap();
    store(&fake).put_event(&a).await.unwrap();
    assert_eq!(ids(&fake), vec![a.event_id.clone(), b.event_id.clone()]);
    assert_consecutive(&fake);
    assert_eq!(head(&fake), (Some(2), Some(b.event_id.clone())));
    assert!(
        fake.ops().iter().all(|op| op != "PutItem"),
        "no plain put of an event"
    );
}

#[tokio::test]
async fn i309_a_behind_harness_event_is_re_minted_above_last_with_a_pointer_and_a_retry_is_a_duplicate()
 {
    let fake = Fake::new();
    let later = events::goal_active(RUN, MS + 1_000);
    let earlier = events::goal_active(RUN, MS);
    store(&fake).put_event(&later).await.unwrap();
    // A lower id offered after a higher one committed: re-minted above LAST, never refused.
    store(&fake).put_event(&earlier).await.unwrap();
    let stored = ids(&fake);
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0], later.event_id);
    assert!(
        stored[1] > later.event_id,
        "the re-minted id sorts after LAST"
    );
    let pointer = fake
        .get(&pk(), &keys::event_mint_sk(&earlier.event_id))
        .expect("a #MINT# pointer");
    assert_eq!(s_of(pointer.get("ID")).as_deref(), Some(stored[1].as_str()));
    assert_consecutive(&fake);
    // The retry of the first id is a duplicate: nothing more is written.
    let before = fake.partition(&pk());
    store(&fake).put_event(&earlier).await.unwrap();
    assert_eq!(fake.partition(&pk()), before);
}

#[tokio::test]
async fn i309_a_status_move_puts_its_event_with_the_head_and_a_failed_condition_commits_neither() {
    let fake = Fake::new();
    seed_run(&fake);
    let e = events::goal_complete(RUN, MS);
    assert!(
        store(&fake)
            .set_run_status(&run_item(4), GoalStatus::Complete, std::slice::from_ref(&e))
            .await
            .unwrap()
    );
    assert_eq!(ids(&fake), vec![e.event_id.clone()]);
    assert_eq!(head(&fake), (Some(1), Some(e.event_id.clone())));
    // The Run item moved on: the status condition fails, and neither the head nor the event is written.
    let before = fake.partition(&pk());
    let e2 = events::goal_status(RUN, MS + 5, 2, GoalStatus::Paused, GoalPhase::Green);
    assert!(
        !store(&fake)
            .set_run_status(&run_item(4), GoalStatus::Paused, std::slice::from_ref(&e2))
            .await
            .unwrap(),
        "a lost race"
    );
    assert_eq!(fake.partition(&pk()), before, "no head, no event");
    let tx: Vec<_> = fake
        .log()
        .into_iter()
        .filter(|(op, _)| op == "TransactWriteItems")
        .collect();
    let items = tx[0].1["TransactItems"].as_array().unwrap();
    assert_eq!(items.len(), 4, "run, goal, head, event");
    assert_eq!(items[2]["Update"]["Key"]["SK"]["S"], keys::EVENT_HEAD_SK);
    assert_eq!(items[3]["Put"]["Item"]["SEQ"]["N"], "1");
}

/// Another writer's append of one event `id` through the head, as an append point does.
fn append_other(table: &mut i309_support::Table, id: &str) {
    let pk = pk();
    let head_key = (pk.clone(), keys::EVENT_HEAD_SK.to_string());
    let seq = table
        .items
        .get(&head_key)
        .and_then(|h| n_of(h.get("SEQ")))
        .unwrap_or(0)
        + 1;
    let head = json!({"PK": {"S": pk}, "SK": {"S": keys::EVENT_HEAD_SK}, "SEQ": {"N": seq.to_string()}, "LAST": {"S": id}});
    table
        .items
        .insert(head_key, head.as_object().cloned().unwrap());
    let item = json!({"PK": {"S": pk}, "SK": {"S": id}, "SEQ": {"N": seq.to_string()}, "envelope": {"M": {}}});
    table
        .items
        .insert((pk, id.to_string()), item.as_object().cloned().unwrap());
}

#[tokio::test]
async fn i309_two_writers_race_and_the_status_write_plans_again_with_seq_consecutive() {
    let fake = Fake::new();
    seed_run(&fake);
    // Just before this writer's transaction, another writer appends a larger id: the head condition fails, the writer reads the head
    // again, finds its own event behind, re-mints it and commits.
    let other = events::goal_active(RUN, MS + 2_000).event_id;
    let mut done = false;
    let o = other.clone();
    fake.hook(move |op, _, table| {
        if op == "TransactWriteItems" && !done {
            done = true;
            append_other(table, &o);
        }
        Hook::Pass
    });
    let e = events::goal_complete(RUN, MS);
    assert!(
        store(&fake)
            .set_run_status(&run_item(4), GoalStatus::Complete, std::slice::from_ref(&e))
            .await
            .unwrap()
    );
    let stored = ids(&fake);
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0], other);
    assert!(stored[1] > other, "the behind status event is re-minted");
    assert!(fake.get(&pk(), &keys::event_mint_sk(&e.event_id)).is_some());
    assert_consecutive(&fake);
    let run = fake.get(&format!("RUN#{RUN}"), "META").unwrap();
    assert_eq!(
        s_of(run.get("status")).as_deref(),
        Some("complete"),
        "the status moved once"
    );
}

#[tokio::test]
async fn i309_a_shard_with_events_and_no_head_takes_last_and_base_from_its_newest_key() {
    let fake = Fake::new();
    let old = events::goal_active(RUN, MS);
    // An event of an earlier release: no SEQ and no head.
    fake.put(json!({"PK": {"S": pk()}, "SK": {"S": old.event_id}, "envelope": {"M": {}}}));
    let e = events::goal_active(RUN, MS + 10);
    store(&fake).put_event(&e).await.unwrap();
    let h = fake.get(&pk(), keys::EVENT_HEAD_SK).unwrap();
    assert_eq!(s_of(h.get("BASE")).as_deref(), Some(old.event_id.as_str()));
    assert_eq!(n_of(h.get("SEQ")), Some(1));
    assert_eq!(
        fake.events(&pk())
            .into_iter()
            .map(|(_, s)| s)
            .collect::<Vec<_>>(),
        vec![None, Some(1)]
    );
}

#[tokio::test]
async fn i309_the_shard_0_reads_never_count_the_head_or_the_pointers() {
    let fake = Fake::new();
    let created = events::harness_event(
        RUN,
        MS,
        1,
        harness_protocol::envelope::EventType::RunCreated,
        None,
        &json!({"requestSha256": "ab".repeat(32), "mode": "direct"}),
    );
    store(&fake).put_event(&created).await.unwrap();
    // Pointers sort below every event and would fill a page that is not bounded at SK >= "0".
    for i in 0..30 {
        fake.put(
            json!({"PK": {"S": pk()}, "SK": {"S": format!("#MINT#{i:02}")}, "ID": {"S": "x"}}),
        );
    }
    assert_eq!(
        store(&fake).run_created_request_sha256(RUN).await.unwrap(),
        Some("ab".repeat(32))
    );
    for (op, b) in fake.log() {
        if op == "Query" && b["ScanIndexForward"] != json!(false) {
            assert!(
                b["KeyConditionExpression"]
                    .as_str()
                    .unwrap()
                    .contains("SK >= :floor"),
                "{b}"
            );
        }
    }
}
