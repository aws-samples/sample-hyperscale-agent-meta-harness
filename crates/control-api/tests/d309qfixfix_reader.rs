//! Issue 309: the lookup below a cursor without `SEQ` (`seq_gap_persists`) is bounded at the head's `BASE`. No item at or below `BASE`
//! holds a `SEQ`, so a long history stored before the head existed is never read, and a range that needs more pages than the reader
//! reads does not re-base: the page ends at the gap, as for any gap, and the read does not fail. The tests drive `DynamoStore` against the
//! in-memory stand-in of DynamoDB shared with worker-api's tests (no network).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::i309_support;

use control_api::aws::DynamoStore;
use control_api::handler::Store;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::store::{EventItem, keys};
use i309_support::{Fake, Hook};
use serde_json::{Value, json};

const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X5A";
const MS: u64 = 1_790_000_000_000;
const SHARD: u8 = 9;

fn ulid(ms: u64, r: u128) -> String {
    const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let v = (u128::from(ms) << 80) | (r & ((1u128 << 80) - 1));
    (0..26)
        .map(|i| CROCKFORD[((v >> (125 - 5 * i)) & 31) as usize] as char)
        .collect()
}

fn spk() -> String {
    keys::event_pk(RUN, SHARD)
}

fn store(fake: &Fake) -> DynamoStore {
    DynamoStore {
        client: fake.client(),
        table: "hamh-live-harness".into(),
    }
}

/// A plain JSON value in DynamoDB's attribute-value JSON form, as serde_dynamo stores it.
fn av(v: &Value) -> Value {
    match v {
        Value::String(s) => json!({"S": s}),
        Value::Number(n) => json!({"N": n.to_string()}),
        Value::Bool(b) => json!({"BOOL": b}),
        Value::Null => json!({"NULL": true}),
        Value::Array(a) => json!({"L": a.iter().map(av).collect::<Vec<_>>()}),
        Value::Object(o) => {
            json!({"M": o.iter().map(|(k, v)| (k.clone(), av(v))).collect::<serde_json::Map<_, _>>()})
        }
    }
}

/// An agent event of shard SHARD at millisecond `ms`, stored with its SEQ when given (`None`: an event stored before the head existed,
/// or one an older writer's plain put left without it).
fn stored(fake: &Fake, ms: u64, r: u128, seq: Option<u64>) -> String {
    let id = ulid(ms, r);
    let e = Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: id.clone(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: Some("a9".into()),
        seq: 0,
        ts: "2026-12-19T00:00:00Z".into(),
        event_type: EventType::TurnProgress,
        authority: Authority::Agent,
        payload: Payload::Inline {
            value: json!({"r": r as u64}),
        },
    };
    let mut item = av(&serde_json::to_value(EventItem { envelope: e }).unwrap())["M"].clone();
    item["PK"] = json!({"S": spk()});
    item["SK"] = json!({"S": id});
    if let Some(n) = seq {
        item["SEQ"] = json!({"N": n.to_string()});
    }
    fake.put(item);
    id
}

fn head(fake: &Fake, seq: u64, last: &str, base: Option<&str>) {
    let mut h = json!({"PK": {"S": spk()}, "SK": {"S": keys::EVENT_HEAD_SK}, "SEQ": {"N": seq.to_string()}, "LAST": {"S": last}});
    if let Some(b) = base {
        h["BASE"] = json!({"S": b});
    }
    fake.put(h);
}

fn ids(page: &[Envelope]) -> Vec<String> {
    page.iter().map(|e| e.event_id.clone()).collect()
}

/// The events of a run that started before the deploy: 2,100 events of one shard stored before the head existed, more than the
/// reader's lookup reads (20 pages of 100 items), the newest of them the head's `BASE`. Returns that id.
fn history(fake: &Fake) -> String {
    let mut base = String::new();
    for r in 1..=2_100u128 {
        base = stored(fake, MS, r, None);
    }
    base
}

#[tokio::test]
async fn d309qfixfix_a_long_history_below_base_never_fails_the_read_of_a_stripped_first_seq() {
    let fake = Fake::new();
    let base = history(&fake);
    // SEQ 1 was stored after the deploy, then an older writer's plain put of the same event removed the attribute; SEQ 2 follows.
    let x = stored(&fake, MS + 1, 1, None);
    let two = stored(&fake, MS + 1, 2, Some(2));
    head(&fake, 2, &two, Some(&base));
    let s = store(&fake);
    // From the cursor BASE (at or below it the next SEQ is 1): X passes, SEQ 2 breaks the run, and the gap persists (the head shows SEQ 2
    // and X is the one item without SEQ above BASE), so the run re-bases on SEQ 2. The lookup reads nothing below BASE.
    let p = s.events_page(RUN, SHARD, Some(&base), 500).await;
    let p = p.unwrap_or_else(|e| panic!("the read from BASE failed: {e:?}"));
    assert_eq!(ids(&p.events), vec![x.clone(), two.clone()], "{:?}", p.logs);
    assert_eq!(p.next_after.as_deref(), Some(two.as_str()));
    assert_eq!(
        p.logs,
        vec![format!(
            r#"{{"event":"event-seq-rebase","shard":{SHARD},"expected":1,"found":2}}"#
        )]
    );
    // From X (no SEQ, above BASE) the read re-bases the same way.
    let p = s.events_page(RUN, SHARD, Some(&x), 500).await.unwrap();
    assert_eq!(ids(&p.events), vec![two]);
}

#[tokio::test]
async fn d309qfixfix_no_item_at_or_below_base_counts_as_one_that_lost_its_seq() {
    let fake = Fake::new();
    let base = history(&fake);
    // SEQ 1 and SEQ 2 are a transaction that is still committing: the Query sees SEQ 2, not yet SEQ 1, and the head already shows SEQ 2.
    // No item above BASE lacks a SEQ, so the gap is no older writer's: the page ends before SEQ 2 and the read waits for SEQ 1.
    let two = stored(&fake, MS + 1, 2, Some(2));
    head(&fake, 2, &two, Some(&base));
    let s = store(&fake);
    let p = s.events_page(RUN, SHARD, Some(&base), 500).await.unwrap();
    assert!(p.events.is_empty(), "no re-base: {:?}", ids(&p.events));
    assert_eq!(p.next_after.as_deref(), Some(base.as_str()));
    assert_eq!(
        p.logs,
        vec![format!(
            r#"{{"event":"event-seq-gap","shard":{SHARD},"expected":1,"found":2}}"#
        )]
    );
}

#[tokio::test]
async fn d309qfixfix_a_lookup_below_the_cursor_that_runs_out_of_pages_does_not_rebase_and_does_not_fail()
 {
    let fake = Fake::new();
    stored(&fake, MS, 1, Some(1));
    stored(&fake, MS, 2, Some(2));
    // SEQ 3 lost its SEQ to an older writer's plain put; SEQ 4 follows.
    let x = stored(&fake, MS, 3, None);
    let four = stored(&fake, MS, 4, Some(4));
    head(&fake, 4, &four, None);
    // The lookup of the newest sequenced key at or below the cursor needs more pages than the reader reads: every page of it comes back
    // empty with a key to go on from.
    fake.hook(move |op, body, _| {
        let lookup = op == "Query"
            && body.pointer("/ExpressionAttributeValues/:at").is_some()
            && body.get("FilterExpression").is_some();
        if lookup {
            return Hook::Answer(
                200,
                json!({"Count": 0, "ScannedCount": 100, "Items": [],
                       "LastEvaluatedKey": {"PK": {"S": spk()}, "SK": {"S": ulid(MS, 2)}}}),
            );
        }
        Hook::Pass
    });
    let s = store(&fake);
    let p = s.events_page(RUN, SHARD, Some(&x), 500).await;
    let p = p.unwrap_or_else(|e| panic!("the read from X failed: {e:?}"));
    assert!(p.events.is_empty(), "no re-base: {:?}", ids(&p.events));
    assert_eq!(p.next_after.as_deref(), Some(x.as_str()));
    assert_eq!(
        p.logs,
        vec![format!(
            r#"{{"event":"event-seq-gap","shard":{SHARD},"expected":3,"found":4}}"#
        )]
    );
    // Once the lookup reads through, the read re-bases as before.
    fake.clear_hook();
    let p = s.events_page(RUN, SHARD, Some(&x), 500).await.unwrap();
    assert_eq!(ids(&p.events), vec![four]);
}

#[tokio::test]
async fn d309qfixfix_a_cursor_below_base_never_asks_for_a_range_that_ends_below_its_start() {
    let fake = Fake::new();
    // A short history stored before the head existed; the read starts at its first event, below BASE.
    let first = stored(&fake, MS, 1, None);
    stored(&fake, MS, 2, None);
    let base = stored(&fake, MS, 3, None);
    let x = stored(&fake, MS + 1, 1, None);
    let two = stored(&fake, MS + 1, 2, Some(2));
    head(&fake, 2, &two, Some(&base));
    let s = store(&fake);
    // Expected SEQ 1 and found 2: the lookup below the cursor starts above BASE, so a cursor below it reads nothing (the store refuses a
    // range whose upper bound is below its lower bound).
    let p = s.events_page(RUN, SHARD, Some(&first), 500).await;
    let p = p.unwrap_or_else(|e| panic!("the read from below BASE failed: {e:?}"));
    assert_eq!(ids(&p.events).last(), Some(&two), "{:?}", p.logs);
    assert!(ids(&p.events).contains(&x));
}
