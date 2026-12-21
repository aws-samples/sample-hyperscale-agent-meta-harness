//! Issue 309: the forward reader never stalls a shard on an event that an older writer overwrote without
//! `SEQ` (a plain put of the earlier release removes the attribute). When the item at the cursor has no `SEQ` and the gap persists (the
//! numbers it misses are as many as the items present without `SEQ` between the last sequenced item at or below the cursor and the next
//! sequenced item, so no item that is still to come can fill it), the reader re-bases the run on the next `SEQ`, as it handles an
//! unsequenced cursor above `BASE`. A gap that those items do not explain still ends the page. The tests drive `DynamoStore` against the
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

const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X4Z";
const MS: u64 = 1_790_000_000_000;
const SHARD: u8 = 6;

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

/// An agent event of shard SHARD as stored, with its SEQ when given (`None`: as an older writer's plain put leaves it).
fn stored(fake: &Fake, r: u128, seq: Option<u64>) -> String {
    let (id, item) = item_of(r, seq);
    fake.put(item);
    id
}

/// The id and the stored item of [`stored`].
fn item_of(r: u128, seq: Option<u64>) -> (String, Value) {
    let id = ulid(MS, r);
    let e = Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: id.clone(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: Some("a6".into()),
        seq: 0,
        ts: "2026-12-18T00:00:00Z".into(),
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
    (id, item)
}

fn head(fake: &Fake, seq: u64, last: &str) {
    fake.put(json!({"PK": {"S": spk()}, "SK": {"S": keys::EVENT_HEAD_SK}, "SEQ": {"N": seq.to_string()}, "LAST": {"S": last}}));
}

fn ids(page: &[Envelope]) -> Vec<String> {
    page.iter().map(|e| e.event_id.clone()).collect()
}

/// Reads the shard forward from `after` as a client does, `rounds` pages of at most `limit`: the ids it saw, in order.
async fn read_all(
    s: &DynamoStore,
    after: Option<String>,
    limit: usize,
    rounds: usize,
) -> Vec<String> {
    let mut cursor = after;
    let mut seen = Vec::new();
    for _ in 0..rounds {
        let p = s
            .events_page(RUN, SHARD, cursor.as_deref(), limit)
            .await
            .unwrap();
        seen.extend(ids(&p.events));
        cursor = p.next_after;
    }
    seen
}

#[tokio::test]
async fn d309qfix_an_event_stripped_of_its_seq_never_stalls_the_shard() {
    let fake = Fake::new();
    let one = stored(&fake, 1, Some(1));
    let two = stored(&fake, 2, Some(2));
    // SEQ 3 was stored, then an older writer's plain put of the same event removed the attribute.
    let x = stored(&fake, 3, None);
    let four = stored(&fake, 4, Some(4));
    head(&fake, 4, &four);
    let s = store(&fake);
    // From the start: 1, 2 and X, then the gap ends the page, as before.
    let p = s.events_page(RUN, SHARD, None, 500).await.unwrap();
    assert_eq!(ids(&p.events), vec![one.clone(), two.clone(), x.clone()]);
    assert_eq!(p.next_after.as_deref(), Some(x.as_str()));
    // From X: the item at the cursor has no SEQ and the gap persists, so the run re-bases on SEQ 4.
    let p = s.events_page(RUN, SHARD, Some(&x), 500).await.unwrap();
    assert_eq!(ids(&p.events), vec![four.clone()], "{:?}", p.logs);
    assert_eq!(p.next_after.as_deref(), Some(four.as_str()));
    assert_eq!(
        p.logs,
        vec![format!(
            r#"{{"event":"event-seq-rebase","shard":{SHARD},"expected":3,"found":4}}"#
        )]
    );
    // A client that reads on sees every event once: no endless empty page with the cursor unchanged.
    let five = stored(&fake, 5, Some(5));
    head(&fake, 5, &five);
    let all = vec![
        one.clone(),
        two.clone(),
        x.clone(),
        four.clone(),
        five.clone(),
    ];
    assert_eq!(read_all(&s, None, 500, 4).await, all);
    assert_eq!(read_all(&s, None, 1, 8).await, all);
    assert_eq!(read_all(&s, Some(x.clone()), 1, 4).await, vec![four, five]);
}

#[tokio::test]
async fn d309qfix_a_stripped_first_event_never_stalls_the_shard() {
    let fake = Fake::new();
    let x = stored(&fake, 1, None);
    let two = stored(&fake, 2, Some(2));
    head(&fake, 2, &two);
    let s = store(&fake);
    assert_eq!(read_all(&s, None, 500, 3).await, vec![x, two]);
}

#[tokio::test]
async fn d309qfix_a_gap_that_a_second_read_fills_still_ends_the_page() {
    let fake = Fake::new();
    stored(&fake, 1, Some(1));
    // An event of the earlier release at the cursor: no SEQ (the head has no BASE, so it is above it).
    let old = stored(&fake, 2, None);
    // SEQ 2 is in flight, SEQ 3 is visible; the transaction of SEQ 2 commits before the reader's second look.
    let three = stored(&fake, 4, Some(3));
    head(&fake, 3, &three);
    let (two, item) = item_of(3, Some(2));
    let mut item = Some(item);
    let mut queries = 0;
    let at = two.clone();
    // SEQ 2 commits after the page's own Query has seen SEQ 3: from the read's second Query on, it is stored.
    fake.hook(move |op, _, table| {
        if op == "Query" {
            queries += 1;
            if queries == 2
                && let Some(i) = item.take()
            {
                table
                    .items
                    .insert((spk(), at.clone()), i.as_object().cloned().unwrap());
            }
        }
        Hook::Pass
    });
    let s = store(&fake);
    let p = s.events_page(RUN, SHARD, Some(&old), 500).await.unwrap();
    assert!(
        p.events.is_empty(),
        "the reader waits for SEQ 2: {:?}",
        ids(&p.events)
    );
    assert_eq!(p.next_after.as_deref(), Some(old.as_str()));
    assert_eq!(
        p.logs,
        vec![format!(
            r#"{{"event":"event-seq-gap","shard":{SHARD},"expected":2,"found":3}}"#
        )]
    );
    fake.clear_hook();
    // The next read goes on in order.
    let p = s.events_page(RUN, SHARD, Some(&old), 500).await.unwrap();
    assert_eq!(ids(&p.events), vec![two, three]);
}

#[tokio::test]
async fn d309qfix_no_rebase_while_the_head_does_not_show_the_found_seq() {
    let fake = Fake::new();
    stored(&fake, 1, Some(1));
    // An event of the earlier release at the cursor (no SEQ; the head has no BASE, so it is above it).
    let old = stored(&fake, 2, None);
    // The transaction of SEQ 2 and 3 is committing: the Query sees SEQ 3 and not yet SEQ 2, and the head still reads SEQ 1.
    let three = stored(&fake, 4, Some(3));
    head(&fake, 1, &ulid(MS, 1));
    let s = store(&fake);
    let p = s.events_page(RUN, SHARD, Some(&old), 500).await.unwrap();
    assert!(
        p.events.is_empty(),
        "no re-base past SEQ 2: {:?}",
        ids(&p.events)
    );
    assert_eq!(p.next_after.as_deref(), Some(old.as_str()));
    assert_eq!(
        p.logs,
        vec![format!(
            r#"{{"event":"event-seq-gap","shard":{SHARD},"expected":2,"found":3}}"#
        )]
    );
    let _ = three;
}

#[tokio::test]
async fn d309qfix_no_rebase_when_no_item_without_seq_holds_the_missing_numbers() {
    let fake = Fake::new();
    stored(&fake, 1, Some(1));
    // A cursor that names no stored item, and SEQ 2 not visible: nothing in the range lost its SEQ, so nothing is re-based.
    let cursor = ulid(MS, 2);
    let three = stored(&fake, 4, Some(3));
    head(&fake, 3, &three);
    let s = store(&fake);
    let p = s.events_page(RUN, SHARD, Some(&cursor), 500).await.unwrap();
    assert!(
        p.events.is_empty(),
        "no re-base past SEQ 2: {:?}",
        ids(&p.events)
    );
    assert_eq!(p.next_after.as_deref(), Some(cursor.as_str()));
    assert_eq!(
        p.logs,
        vec![format!(
            r#"{{"event":"event-seq-gap","shard":{SHARD},"expected":2,"found":3}}"#
        )]
    );
}

#[tokio::test]
async fn d309qfix_two_events_stripped_of_their_seq_in_a_row_never_stall_the_shard() {
    let fake = Fake::new();
    let one = stored(&fake, 1, Some(1));
    // SEQ 2 and SEQ 3 were stored, then an older writer's plain puts removed both attributes.
    let y = stored(&fake, 2, None);
    let x = stored(&fake, 3, None);
    let four = stored(&fake, 4, Some(4));
    head(&fake, 4, &four);
    let s = store(&fake);
    let p = s.events_page(RUN, SHARD, None, 500).await.unwrap();
    assert_eq!(ids(&p.events), vec![one.clone(), y.clone(), x.clone()]);
    let p = s.events_page(RUN, SHARD, Some(&x), 500).await.unwrap();
    assert_eq!(ids(&p.events), vec![four.clone()], "{:?}", p.logs);
    assert_eq!(read_all(&s, None, 1, 6).await, vec![one, y, x, four]);
}

#[tokio::test]
async fn d309qfix_no_rebase_past_a_commit_the_head_does_not_show_yet() {
    let fake = Fake::new();
    let one = stored(&fake, 1, Some(1));
    // X lost its SEQ 2 to an older writer's plain put, so the count of items without SEQ matches the one missing number. SEQ 3 is the
    // second event of a transaction that is still committing: the Query sees it, and the head still reads SEQ 2. Re-basing on SEQ 3 is
    // safe only once the head shows it, so this read waits.
    let x = stored(&fake, 2, None);
    let three = stored(&fake, 4, Some(3));
    head(&fake, 2, &one);
    let s = store(&fake);
    let p = s.events_page(RUN, SHARD, Some(&x), 500).await.unwrap();
    assert!(
        p.events.is_empty(),
        "no re-base before the head shows SEQ 3: {:?}",
        ids(&p.events)
    );
    assert_eq!(p.next_after.as_deref(), Some(x.as_str()));
    // Once the transaction has committed, the head shows SEQ 3 and the read re-bases.
    head(&fake, 3, &three);
    let p = s.events_page(RUN, SHARD, Some(&x), 500).await.unwrap();
    assert_eq!(ids(&p.events), vec![three]);
}
