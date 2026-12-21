//! Issue 309: control-api's writes of harness events (shard 0: `create_run`, the cancel write, the status update) put the event through
//! the shard's one append point, the head update in the same transaction, and the forward reader advances only along consecutive `SEQ`.
//! The tests drive `DynamoStore` against the in-memory stand-in of DynamoDB shared with worker-api's tests (no network).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::i309_support;

use control_api::aws::DynamoStore;
use control_api::handler::{CancelWrite, Store, StoreError};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::store::{GoalItem, RunItem, event_shard, keys};
use i309_support::{Fake, Hook, n_of, s_of};
use serde_json::{Value, json};

const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
const MS: u64 = 1_790_000_000_000;

fn owner() -> String {
    format!(
        "arn:aws:sts::{}:assumed-role/Admin/someone",
        harness_protocol::target::E2E_ACCOUNT
    )
}

/// A canonical ULID at millisecond `ms` with random part `r`.
fn ulid(ms: u64, r: u128) -> String {
    const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let v = (u128::from(ms) << 80) | (r & ((1u128 << 80) - 1));
    (0..26)
        .map(|i| CROCKFORD[((v >> (125 - 5 * i)) & 31) as usize] as char)
        .collect()
}

fn harness(id: &str, t: EventType) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: id.into(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: 0,
        ts: "2026-12-18T00:00:00Z".into(),
        event_type: t,
        authority: Authority::Harness,
        payload: Payload::Inline {
            value: json!({"status": "cleared", "phase": "green"}),
        },
    }
}

fn store(fake: &Fake) -> DynamoStore {
    DynamoStore {
        client: fake.client(),
        table: "hamh-live-harness".into(),
    }
}

fn run_item(status: &str, version: u64) -> RunItem {
    serde_json::from_value(json!({
        "runId": RUN, "ownerPrincipalArn": owner(), "promptSha256": "cd".repeat(32),
        "target": {"mode": "s3-only"}, "status": status, "phase": "green",
        "enginePolicyVersion": 1, "createdAt": "2026-12-18T00:00:00Z", "version": version
    }))
    .unwrap()
}

fn goal_item(status: &str, version: u64) -> GoalItem {
    serde_json::from_value(json!({
        "runId": RUN, "objective": "x", "requirements": [], "specSha256": "", "acceptanceSha256": "",
        "status": status, "phase": "green", "version": version
    }))
    .unwrap()
}

fn pk0() -> String {
    keys::event_pk(RUN, 0)
}

fn assert_consecutive(fake: &Fake, pk: &str) {
    let events = fake.events(pk);
    let seqs: Vec<u64> = events.iter().map(|(_, s)| s.unwrap()).collect();
    assert_eq!(
        seqs,
        (1..=events.len() as u64).collect::<Vec<_>>(),
        "{events:?}"
    );
}

#[tokio::test]
async fn i309_run_created_and_a_lower_goal_status_cleared_are_both_stored_in_seq_order() {
    // The note of 2026-10-23: control-api's two randomly identified shard-0 events. `run.created` commits with a higher id; then
    // `goal.status cleared` is offered with a lower one. The append point re-mints it above LAST with a #MINT# pointer, and a forward
    // reader whose cursor is at `run.created` returns it exactly once.
    let fake = Fake::new();
    let s = store(&fake);
    let created = harness(&ulid(MS, 900), EventType::RunCreated);
    s.create_run(&run_item("active", 1), &goal_item("active", 1), &created)
        .await
        .unwrap();
    let cleared = harness(&ulid(MS, 100), EventType::GoalStatus);
    s.update_run(
        &run_item("cleared", 2),
        Some(&goal_item("cleared", 2)),
        Some(&cleared),
    )
    .await
    .unwrap();
    let events = fake.events(&pk0());
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].0, created.event_id);
    assert!(events[1].0 > created.event_id, "re-minted above LAST");
    assert_consecutive(&fake, &pk0());
    let pointer = fake
        .get(&pk0(), &keys::event_mint_sk(&cleared.event_id))
        .unwrap();
    assert_eq!(s_of(pointer.get("ID")), Some(events[1].0.clone()));
    // A reader that already holds run.created as its cursor gets the cleared status once, and then nothing.
    let page = s.events(RUN, 0, Some(&created.event_id), 10).await.unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].event_type, EventType::GoalStatus);
    let again = s.events(RUN, 0, Some(&page[0].event_id), 10).await.unwrap();
    assert!(again.is_empty());
}

#[tokio::test]
async fn i309_a_failed_status_condition_commits_neither_the_head_nor_the_event() {
    let fake = Fake::new();
    let s = store(&fake);
    s.create_run(
        &run_item("active", 1),
        &goal_item("active", 1),
        &harness(&ulid(MS, 1), EventType::RunCreated),
    )
    .await
    .unwrap();
    let before = fake.partition(&pk0());
    // The run is at version 1: an update from a stale read (version 5, condition `version = 4`) fails.
    let r = s
        .update_run(
            &run_item("paused", 5),
            None,
            Some(&harness(&ulid(MS, 2), EventType::GoalStatus)),
        )
        .await;
    assert_eq!(r, Err(StoreError::Conflict));
    assert_eq!(fake.partition(&pk0()), before, "no head, no event");
    // The cancel of a run that is not active writes neither the time nor the event, and no head.
    s.update_run(&run_item("paused", 2), None, None)
        .await
        .unwrap();
    let before = fake.partition(&pk0());
    assert_eq!(
        s.record_cancel(
            RUN,
            "2026-12-18T00:01:00Z",
            &harness(&ulid(MS, 3), EventType::RunWaiting)
        )
        .await
        .unwrap(),
        CancelWrite::NotActive
    );
    assert_eq!(fake.partition(&pk0()), before);
}

#[tokio::test]
async fn i309_the_cancel_write_appends_its_event_with_the_head() {
    let fake = Fake::new();
    let s = store(&fake);
    s.create_run(
        &run_item("active", 1),
        &goal_item("active", 1),
        &harness(&ulid(MS, 1), EventType::RunCreated),
    )
    .await
    .unwrap();
    let waiting = harness(&ulid(MS, 2), EventType::RunWaiting);
    assert_eq!(
        s.record_cancel(RUN, "2026-12-18T00:01:00Z", &waiting)
            .await
            .unwrap(),
        CancelWrite::Recorded
    );
    assert_eq!(fake.events(&pk0()).last().unwrap().0, waiting.event_id);
    assert_consecutive(&fake, &pk0());
    let h = fake.get(&pk0(), keys::EVENT_HEAD_SK).unwrap();
    assert_eq!(n_of(h.get("SEQ")), Some(2));
}

#[tokio::test]
async fn i309_two_writers_race_on_shard_0_and_the_create_plans_again() {
    let fake = Fake::new();
    // Another writer appends to shard 0 just before the create commits: the head condition fails alone, the create reads the head again.
    let other = ulid(MS, 999);
    let mut done = false;
    let o = other.clone();
    fake.hook(move |op, _, table| {
        if op == "TransactWriteItems" && !done {
            done = true;
            let pk = keys::event_pk(RUN, 0);
            let head = json!({"PK": {"S": pk}, "SK": {"S": keys::EVENT_HEAD_SK}, "SEQ": {"N": "1"}, "LAST": {"S": o}});
            table.items.insert((pk.clone(), keys::EVENT_HEAD_SK.into()), head.as_object().cloned().unwrap());
            let item = json!({"PK": {"S": pk}, "SK": {"S": o}, "SEQ": {"N": "1"}, "envelope": {"M": {}}});
            table.items.insert((pk, o.clone()), item.as_object().cloned().unwrap());
        }
        Hook::Pass
    });
    let s = store(&fake);
    s.create_run(
        &run_item("active", 1),
        &goal_item("active", 1),
        &harness(&ulid(MS, 1), EventType::RunCreated),
    )
    .await
    .unwrap();
    assert_consecutive(&fake, &pk0());
    let events = fake.events(&pk0());
    assert_eq!(events[0].0, other);
    assert!(events[1].0 > other);
    assert!(
        fake.get(&format!("RUN#{RUN}"), "META").is_some(),
        "the run was created once"
    );
}

// ---- the forward reader ---------------------------------------------------------------------------------------------------------

const SHARD: u8 = 5;

fn spk() -> String {
    keys::event_pk(RUN, SHARD)
}

/// A plain JSON value in DynamoDB's attribute-value JSON form, as serde_dynamo stores it (strings, numbers, Booleans, null, lists, maps).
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

/// An agent event of shard SHARD as stored: its envelope and keys, and its SEQ when given.
fn stored(fake: &Fake, r: u128, seq: Option<u64>) -> String {
    let id = ulid(MS, r);
    let e = Envelope {
        agent_id: Some("a5".into()),
        authority: Authority::Agent,
        ..harness(&id, EventType::TurnProgress)
    };
    let plain = serde_json::to_value(harness_protocol::store::EventItem { envelope: e }).unwrap();
    let Value::Object(m) = av(&plain)["M"].clone() else {
        unreachable!()
    };
    let mut item = m;
    item.insert("PK".into(), json!({"S": spk()}));
    item.insert("SK".into(), json!({"S": id}));
    if let Some(n) = seq {
        item.insert("SEQ".into(), json!({"N": n.to_string()}));
    }
    fake.put(Value::Object(item));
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

#[tokio::test]
async fn i309_a_cursor_at_seq_9_reads_10_then_11_with_a_page_of_1() {
    let fake = Fake::new();
    let all: Vec<String> = (1..=11).map(|i| stored(&fake, i, Some(i as u64))).collect();
    head(&fake, 11, &all[10], None);
    let s = store(&fake);
    let p = s.events_page(RUN, SHARD, Some(&all[8]), 1).await.unwrap();
    assert_eq!(ids(&p.events), vec![all[9].clone()]);
    assert_eq!(p.next_after.as_deref(), Some(all[9].as_str()));
    assert!(p.logs.is_empty());
    let p = s
        .events_page(RUN, SHARD, p.next_after.as_deref(), 1)
        .await
        .unwrap();
    assert_eq!(ids(&p.events), vec![all[10].clone()]);
    let p = s
        .events_page(RUN, SHARD, p.next_after.as_deref(), 1)
        .await
        .unwrap();
    assert!(p.events.is_empty());
    assert_eq!(
        p.next_after.as_deref(),
        Some(all[10].as_str()),
        "an empty run keeps the cursor"
    );
    // From the start, with a page of 500.
    let p = s.events_page(RUN, SHARD, None, 500).await.unwrap();
    assert_eq!(ids(&p.events), all);
    // The Store method the handler's tests use reads the same page.
    assert_eq!(
        ids(&s.events(RUN, SHARD, Some(&all[8]), 1).await.unwrap()),
        vec![all[9].clone()]
    );
}

#[tokio::test]
async fn i309_a_gap_ends_the_page_before_it_and_logs_event_seq_gap() {
    let fake = Fake::new();
    let a: Vec<String> = (1..=9).map(|i| stored(&fake, i, Some(i as u64))).collect();
    // SEQ 10 is not visible yet (its transaction is in flight); 11 is.
    let eleven = stored(&fake, 11, Some(11));
    head(&fake, 11, &eleven, None);
    let s = store(&fake);
    let p = s.events_page(RUN, SHARD, Some(&a[7]), 500).await.unwrap();
    assert_eq!(
        ids(&p.events),
        vec![a[8].clone()],
        "the page ends before SEQ 11"
    );
    assert_eq!(p.next_after.as_deref(), Some(a[8].as_str()));
    assert_eq!(
        p.logs,
        vec![format!(
            r#"{{"event":"event-seq-gap","shard":{SHARD},"expected":10,"found":11}}"#
        )]
    );
    // Once SEQ 10 is stored, the reader goes on.
    let ten = stored(&fake, 10, Some(10));
    let p = s.events_page(RUN, SHARD, Some(&a[8]), 500).await.unwrap();
    assert_eq!(ids(&p.events), vec![ten, eleven]);
    assert!(p.logs.is_empty());
}

#[tokio::test]
async fn i309_a_malformed_item_with_a_seq_counts_and_the_cursor_moves_past_it() {
    let fake = Fake::new();
    let one = stored(&fake, 1, Some(1));
    let bad = ulid(MS, 2);
    fake.put(json!({"PK": {"S": spk()}, "SK": {"S": bad}, "SEQ": {"N": "2"}, "envelope": {"S": "not an envelope"}}));
    head(&fake, 2, &bad, None);
    let s = store(&fake);
    let p = s.events_page(RUN, SHARD, Some(&one), 500).await.unwrap();
    assert!(p.events.is_empty(), "nothing to show");
    assert_eq!(
        p.next_after.as_deref(),
        Some(bad.as_str()),
        "the cursor moves past it"
    );
    let three = stored(&fake, 3, Some(3));
    let p = s
        .events_page(RUN, SHARD, p.next_after.as_deref(), 500)
        .await
        .unwrap();
    assert_eq!(ids(&p.events), vec![three]);
}

#[tokio::test]
async fn i309_cursors_without_seq_at_or_below_base_and_above_it_and_items_without_seq_pass() {
    let fake = Fake::new();
    // Two events of the earlier release (no SEQ), then the head is made with BASE at the second.
    let old1 = stored(&fake, 1, None);
    let old2 = stored(&fake, 2, None);
    let n1 = stored(&fake, 3, Some(1));
    // An event an earlier-release Lambda wrote during the deploy: no SEQ, above BASE.
    let deploy = stored(&fake, 4, None);
    let n2 = stored(&fake, 5, Some(2));
    head(&fake, 2, &n2, Some(&old2));
    let s = store(&fake);
    // From the start: everything, items without SEQ pass and neither start nor break the run.
    let p = s.events_page(RUN, SHARD, None, 500).await.unwrap();
    assert_eq!(
        ids(&p.events),
        vec![
            old1.clone(),
            old2.clone(),
            n1.clone(),
            deploy.clone(),
            n2.clone()
        ]
    );
    assert!(p.logs.is_empty());
    // A cursor without SEQ at or below BASE: the next expected SEQ is 1.
    let p = s.events_page(RUN, SHARD, Some(&old1), 500).await.unwrap();
    assert_eq!(
        ids(&p.events),
        vec![old2.clone(), n1.clone(), deploy.clone(), n2.clone()]
    );
    let p = s.events_page(RUN, SHARD, Some(&old2), 500).await.unwrap();
    assert_eq!(ids(&p.events), vec![n1.clone(), deploy.clone(), n2.clone()]);
    // A cursor without SEQ above BASE: the newest SEQ at or below it (1), so 2 comes next.
    let p = s.events_page(RUN, SHARD, Some(&deploy), 500).await.unwrap();
    assert_eq!(ids(&p.events), vec![n2.clone()]);
    assert!(p.logs.is_empty());
    let lookups: Vec<Value> = fake
        .log()
        .into_iter()
        .filter(|(op, b)| op == "Query" && b["ScanIndexForward"] == json!(false))
        .map(|(_, b)| b)
        .collect();
    assert!(
        lookups.iter().any(|b| b["KeyConditionExpression"]
            .as_str()
            .unwrap()
            .contains("BETWEEN")),
        "one newest-first lookup bounded to BASE and the cursor"
    );
}

#[tokio::test]
async fn i309_the_head_and_the_pointers_never_fill_a_page() {
    let fake = Fake::new();
    for i in 0..20 {
        fake.put(json!({"PK": {"S": spk()}, "SK": {"S": keys::event_mint_sk(&ulid(MS - 1, i))}, "ID": {"S": "x"}}));
    }
    let a = stored(&fake, 1, Some(1));
    let b = stored(&fake, 2, Some(2));
    head(&fake, 2, &b, None);
    let s = store(&fake);
    let p = s.events_page(RUN, SHARD, None, 1).await.unwrap();
    assert_eq!(ids(&p.events), vec![a.clone()]);
    // The tail read (newest first) is bounded too, and gets no gap check.
    let tail = s.events_before(RUN, SHARD, None, 5).await.unwrap();
    assert_eq!(ids(&tail), vec![a.clone(), b.clone()]);
    let before = s.events_before(RUN, SHARD, Some(&b), 5).await.unwrap();
    assert_eq!(ids(&before), vec![a]);
    let _ = event_shard(Authority::Agent, Some("a5"));
}

mod route {
    //! The events route takes the store's page: `nextAfter` is the store's cursor (the last item of the consecutive SEQ run, a malformed
    //! item included), and the store's log line reaches the Lambda's diagnostics.
    use crate::chat_support::{self, ME, World, get_logged, message, run_item};
    use control_api::handler::EventsPage;
    use harness_protocol::envelope::Authority;
    use harness_protocol::store::event_shard;
    use serde_json::json;

    const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";

    #[tokio::test]
    async fn i309_the_route_answers_the_stores_cursor_and_logs_its_seq_gap_line() {
        let w = World::new();
        w.add_run(run_item(
            RUN,
            ME,
            "active",
            "2026-10-15T13:00:00Z",
            json!({"mode": "s3-only"}),
        ));
        let shown = message(RUN, &chat_support::ulid(1), "2026-10-15T13:01:00Z", "one");
        // The store's page: one event shown, the cursor past a malformed item after it, and the gap line.
        let gap = r#"{"event":"event-seq-gap","shard":5,"expected":3,"found":4}"#.to_string();
        *w.events_page.lock().unwrap() = Some(EventsPage {
            events: vec![shown.clone()],
            next_after: Some(chat_support::ulid(2)),
            logs: vec![gap.clone()],
        });
        let shard = event_shard(Authority::Agent, Some("direct")).to_string();
        let (status, body, logs) = get_logged(
            &w,
            ME,
            &format!("/v1/runs/{RUN}/events"),
            &[("shard", &shard)],
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["nextAfter"], json!(chat_support::ulid(2)));
        assert_eq!(body["events"].as_array().unwrap().len(), 1);
        assert_eq!(body["events"][0]["eventId"], json!(shown.event_id));
        assert!(logs.contains(&gap), "{logs:?}");
    }
}
