//! Issue 309: worker-api's one append point of an agent shard. Every stored event carries a store-assigned per-shard `SEQ`, consecutive
//! from 1, and the order of the sort key (the event id) is the order of `SEQ` and of the commits. The tests drive `DynamoStore` against
//! the in-memory stand-in of DynamoDB in `i309_support` (no network).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::i309_support;

use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::store::{event_shard, keys};
use i309_support::{Fake, Hook, n_of, s_of};
use serde_json::{Value, json};
use worker_api::aws::DynamoStore;
use worker_api::handler::{Store, StoreError};

const RUN: &str = "01M9F0000000000000000000R1";
const AGENT: &str = "direct";
const MS: u64 = 1_790_000_000_000;

/// A canonical ULID at millisecond `ms` with random part `r`.
pub fn ulid(ms: u64, r: u128) -> String {
    const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let v = (u128::from(ms) << 80) | (r & ((1u128 << 80) - 1));
    (0..26)
        .map(|i| CROCKFORD[((v >> (125 - 5 * i)) & 31) as usize] as char)
        .collect()
}

fn pk() -> String {
    keys::event_pk(RUN, event_shard(Authority::Agent, Some(AGENT)))
}

fn envelope(id: &str, seq: u64) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: id.into(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: Some(AGENT.into()),
        seq,
        ts: "2026-12-18T04:00:00Z".into(),
        event_type: EventType::TurnProgress,
        authority: Authority::Agent,
        payload: Payload::Inline {
            value: json!({"i": seq}),
        },
    }
}

fn batch(range: std::ops::RangeInclusive<u128>) -> Vec<Envelope> {
    range.map(|i| envelope(&ulid(MS, i), i as u64)).collect()
}

fn store(fake: &Fake) -> DynamoStore {
    DynamoStore {
        client: fake.client(),
        table: "hamh-live-harness".into(),
    }
}

/// The events of a shard as (id, SEQ), in sort-key order.
type Events = Vec<(String, Option<u64>)>;

/// The events of the shard (ids and SEQ) and the head's SEQ and LAST.
fn shard(fake: &Fake) -> (Events, Option<u64>, Option<String>) {
    let head = fake.get(&pk(), keys::EVENT_HEAD_SK);
    (
        fake.events(&pk()),
        head.as_ref().and_then(|h| n_of(h.get("SEQ"))),
        head.as_ref().and_then(|h| s_of(h.get("LAST"))),
    )
}

/// SEQ runs 1..=n without a hole, and the order of the ids is the order of SEQ.
fn assert_consecutive(events: &[(String, Option<u64>)]) {
    let seqs: Vec<u64> = events.iter().map(|(_, s)| s.unwrap()).collect();
    assert_eq!(
        seqs,
        (1..=events.len() as u64).collect::<Vec<_>>(),
        "{events:?}"
    );
}

fn transactions(fake: &Fake) -> Vec<Value> {
    fake.log()
        .into_iter()
        .filter(|(op, _)| op == "TransactWriteItems")
        .map(|(_, b)| b)
        .collect()
}

#[tokio::test]
async fn i309_a_batch_gets_consecutive_seq_from_1_and_the_head_in_one_transaction() {
    let fake = Fake::new();
    let mut events = batch(1..=5);
    events.swap(0, 4);
    store(&fake).put_events(RUN, AGENT, &events).await.unwrap();
    let (stored, seq, last) = shard(&fake);
    assert_eq!(
        stored.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(),
        (1..=5).map(|i| ulid(MS, i)).collect::<Vec<_>>()
    );
    assert_consecutive(&stored);
    assert_eq!(seq, Some(5));
    assert_eq!(last.as_deref(), Some(ulid(MS, 5).as_str()));
    let tx = transactions(&fake);
    assert_eq!(
        tx.len(),
        1,
        "one transaction: the head update and five puts"
    );
    let items = tx[0]["TransactItems"].as_array().unwrap();
    assert_eq!(items.len(), 6);
    assert_eq!(items[0]["Update"]["Key"]["SK"]["S"], keys::EVENT_HEAD_SK);
    assert!(
        items[0]["Update"]["ConditionExpression"]
            .as_str()
            .unwrap()
            .contains("attribute_not_exists")
    );
    for put in &items[1..] {
        assert_eq!(
            put["Put"]["ConditionExpression"],
            "attribute_not_exists(PK)"
        );
    }
    assert!(
        !fake.ops().iter().any(|op| op == "BatchWriteItem"),
        "no parallel BatchWriteItem path"
    );
    // A second batch goes on from the head.
    store(&fake)
        .put_events(RUN, AGENT, &batch(6..=7))
        .await
        .unwrap();
    let (stored, seq, _) = shard(&fake);
    assert_consecutive(&stored);
    assert_eq!(seq, Some(7));
}

#[tokio::test]
async fn i309_a_2000_event_backlog_is_about_21_transactions_with_every_event_once() {
    let fake = Fake::new();
    store(&fake)
        .put_events(RUN, AGENT, &batch(1..=2000))
        .await
        .unwrap();
    let (stored, seq, _) = shard(&fake);
    assert_eq!(stored.len(), 2000);
    assert_consecutive(&stored);
    assert_eq!(seq, Some(2000));
    assert_eq!(transactions(&fake).len(), 21);
}

#[tokio::test]
async fn i309_a_lower_id_after_a_higher_one_is_refused_409_event_behind_shard_with_nothing_written()
{
    let fake = Fake::new();
    store(&fake)
        .put_events(RUN, AGENT, &batch(10..=10))
        .await
        .unwrap();
    let before = fake.partition(&pk());
    let r = store(&fake)
        .put_events(
            RUN,
            AGENT,
            &[envelope(&ulid(MS, 5), 1), envelope(&ulid(MS, 11), 2)],
        )
        .await;
    assert_eq!(r, Err(StoreError::Behind));
    assert_eq!(
        fake.partition(&pk()),
        before,
        "nothing of the batch is stored"
    );
}

#[tokio::test]
async fn i309_a_duplicate_batch_writes_nothing_and_answers_as_today() {
    let fake = Fake::new();
    let events = batch(1..=3);
    store(&fake).put_events(RUN, AGENT, &events).await.unwrap();
    let before = fake.partition(&pk());
    store(&fake).put_events(RUN, AGENT, &events).await.unwrap();
    assert_eq!(fake.partition(&pk()), before);
}

#[tokio::test]
async fn i309_a_retry_after_a_lost_answer_drops_the_stored_prefix_and_writes_the_rest() {
    let fake = Fake::new();
    // 150 events are two transactions; the answer of the first is lost after it committed.
    let events = batch(1..=150);
    let mut first = true;
    fake.hook(move |op, _, _| {
        if op == "TransactWriteItems" && first {
            first = false;
            return Hook::LoseAnswer;
        }
        Hook::Pass
    });
    assert!(matches!(
        store(&fake).put_events(RUN, AGENT, &events).await,
        Err(StoreError::Unavailable(_))
    ));
    let (stored, _, _) = shard(&fake);
    assert_eq!(stored.len(), 99, "the first transaction committed whole");
    fake.clear_hook();
    store(&fake).put_events(RUN, AGENT, &events).await.unwrap();
    let (stored, seq, _) = shard(&fake);
    assert_eq!(stored.len(), 150, "each event stored once");
    assert_eq!(
        stored.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(),
        (1..=150).map(|i| ulid(MS, i)).collect::<Vec<_>>()
    );
    assert_consecutive(&stored);
    assert_eq!(seq, Some(150));
}

/// Another writer of the shard: one event `id` appended through the head, as an append point does.
fn append_other(table: &mut i309_support::Table, id: &str) {
    let pk = pk();
    let head_key = (pk.clone(), keys::EVENT_HEAD_SK.to_string());
    let seq = table
        .items
        .get(&head_key)
        .and_then(|h| n_of(h.get("SEQ")))
        .unwrap_or(0)
        + 1;
    let mut head = table.items.get(&head_key).cloned().unwrap_or_default();
    head.insert("PK".into(), json!({"S": pk}));
    head.insert("SK".into(), json!({"S": keys::EVENT_HEAD_SK}));
    head.insert("SEQ".into(), json!({"N": seq.to_string()}));
    head.insert("LAST".into(), json!({"S": id}));
    table.items.insert(head_key, head);
    let item = json!({"PK": {"S": pk}, "SK": {"S": id}, "SEQ": {"N": seq.to_string()}, "envelope": {"M": {}}});
    table.items.insert(
        (pk.clone(), id.to_string()),
        item.as_object().cloned().unwrap(),
    );
}

#[tokio::test]
async fn i309_two_writers_race_on_one_shard_and_seq_stays_consecutive_in_id_order() {
    let fake = Fake::new();
    store(&fake)
        .put_events(RUN, AGENT, &batch(1..=2))
        .await
        .unwrap();
    // The other writer appends id 50 just before this writer's transaction: the head condition fails, the writer re-reads and plans again.
    let mut done = false;
    fake.hook(move |op, _, table| {
        if op == "TransactWriteItems" && !done {
            done = true;
            append_other(table, &ulid(MS, 50));
        }
        Hook::Pass
    });
    store(&fake)
        .put_events(RUN, AGENT, &batch(60..=62))
        .await
        .unwrap();
    let (stored, seq, last) = shard(&fake);
    let ids: Vec<String> = stored.iter().map(|(id, _)| id.clone()).collect();
    let mut want: Vec<String> = [1, 2, 50, 60, 61, 62]
        .iter()
        .map(|i| ulid(MS, *i))
        .collect();
    want.sort();
    assert_eq!(ids, want);
    assert_consecutive(&stored);
    assert_eq!(seq, Some(6));
    assert_eq!(last.as_deref(), Some(ulid(MS, 62).as_str()));
}

#[tokio::test]
async fn i309_a_retry_with_a_stored_prefix_after_another_writer_moved_the_shard_re_mints_the_rest()
{
    let fake = Fake::new();
    // 150 events: the first transaction commits and its answer is lost; then another writer appends a larger id.
    let events = batch(1..=150);
    let mut first = true;
    fake.hook(move |op, _, _| {
        if op == "TransactWriteItems" && first {
            first = false;
            return Hook::LoseAnswer;
        }
        Hook::Pass
    });
    assert!(store(&fake).put_events(RUN, AGENT, &events).await.is_err());
    fake.clear_hook();
    let other = ulid(MS + 1, 7);
    fake.hook({
        let other = other.clone();
        let mut done = false;
        move |_, _, table| {
            if !done {
                done = true;
                append_other(table, &other);
            }
            Hook::Pass
        }
    });
    store(&fake).put_events(RUN, AGENT, &events).await.unwrap();
    let (stored, seq, _) = shard(&fake);
    assert_eq!(
        stored.len(),
        151,
        "99 stored, the other writer's one and 51 re-minted: none twice"
    );
    assert_consecutive(&stored);
    assert_eq!(seq, Some(151));
    // The 51 behind events carry pointers from the ids they were offered under.
    for i in 100..=150 {
        let p = fake
            .get(&pk(), &keys::event_mint_sk(&ulid(MS, i)))
            .expect("a pointer");
        let id = s_of(p.get("ID")).unwrap();
        assert!(id > other);
    }
    // A second retry of the same batch writes nothing.
    fake.clear_hook();
    let before = fake.partition(&pk());
    store(&fake).put_events(RUN, AGENT, &events).await.unwrap();
    assert_eq!(fake.partition(&pk()), before);
}

#[tokio::test]
async fn i309_a_later_chunk_of_one_request_after_a_race_is_re_minted_not_refused() {
    let fake = Fake::new();
    let events = batch(1..=150);
    // After the first chunk commits, another writer moves the shard past the rest of the batch.
    let mut n = 0;
    fake.hook(move |op, _, table| {
        if op == "TransactWriteItems" {
            n += 1;
            if n == 2 {
                append_other(table, &ulid(MS + 1, 7));
            }
        }
        Hook::Pass
    });
    store(&fake).put_events(RUN, AGENT, &events).await.unwrap();
    let (stored, seq, _) = shard(&fake);
    assert_eq!(stored.len(), 151);
    assert_consecutive(&stored);
    assert_eq!(seq, Some(151));
    assert!(
        fake.get(&pk(), &keys::event_mint_sk(&ulid(MS, 150)))
            .is_some()
    );
    assert!(
        fake.get(&pk(), &keys::event_mint_sk(&ulid(MS, 99)))
            .is_none(),
        "the first chunk kept its ids"
    );
}

#[tokio::test]
async fn i309_an_absent_head_on_a_shard_with_events_takes_last_and_base_from_the_newest_key() {
    let fake = Fake::new();
    // Two events of an earlier release: no SEQ, no head.
    for i in [3u128, 4] {
        fake.put(json!({"PK": {"S": pk()}, "SK": {"S": ulid(MS, i)}, "envelope": {"M": {}}}));
    }
    let r = store(&fake).put_events(RUN, AGENT, &batch(2..=2)).await;
    assert_eq!(
        r,
        Err(StoreError::Behind),
        "an id below the newest stored one is behind"
    );
    store(&fake)
        .put_events(RUN, AGENT, &batch(5..=6))
        .await
        .unwrap();
    let head = fake.get(&pk(), keys::EVENT_HEAD_SK).unwrap();
    assert_eq!(
        s_of(head.get("BASE")).as_deref(),
        Some(ulid(MS, 4).as_str())
    );
    assert_eq!(
        s_of(head.get("LAST")).as_deref(),
        Some(ulid(MS, 6).as_str())
    );
    assert_eq!(n_of(head.get("SEQ")), Some(2));
    let (stored, _, _) = shard(&fake);
    assert_eq!(
        stored.iter().map(|(_, s)| *s).collect::<Vec<_>>(),
        vec![None, None, Some(1), Some(2)]
    );
}

mod route {
    //! The 409 answer of `/internal/events` when the store refuses a behind batch.
    use super::*;
    use harness_protocol::api::ApiError;
    use harness_protocol::api::internal::EventsBatchRequest;
    use harness_protocol::common::Usage;
    use harness_protocol::goal::GoalStatus;
    use harness_protocol::store::{AgentItem, TurnItem};
    use harness_protocol::transcript::TranscriptSummary;
    use worker_api::creds::MintPlan;
    use worker_api::handler::{
        CallbackError, Callbacks, Deps, InternalRequest, MintError, Minter, TokenContext, handle,
    };

    /// The DynamoDB store for the events; nothing else of the route reads the table.
    struct Events(DynamoStore);

    impl Store for Events {
        async fn get_agent(&self, _: &str, _: &str) -> Result<Option<AgentItem>, StoreError> {
            Ok(None)
        }
        async fn get_goal_status(&self, _: &str) -> Result<Option<GoalStatus>, StoreError> {
            Ok(Some(GoalStatus::Active))
        }
        async fn rotate_nonce(&self, _: &str, _: &str, _: &str, _: &str) -> Result<(), StoreError> {
            Ok(())
        }
        async fn put_events(
            &self,
            run: &str,
            agent: &str,
            events: &[Envelope],
        ) -> Result<(), StoreError> {
            self.0.put_events(run, agent, events).await
        }
        async fn record_heartbeat(&self, _: &str, _: &str, _: u32) -> Result<(), StoreError> {
            Ok(())
        }
        async fn record_turn_complete(&self, _: &str, _: &str, _: u32) -> Result<(), StoreError> {
            Ok(())
        }
        async fn record_turn_usage(
            &self,
            _: &str,
            _: &str,
            _: u32,
            _: &Usage,
        ) -> Result<(), StoreError> {
            Ok(())
        }
        async fn record_turn_transcript(
            &self,
            _: &str,
            _: &str,
            _: u32,
            _: &TranscriptSummary,
        ) -> Result<(), StoreError> {
            Ok(())
        }
        async fn get_turn(&self, _: &str, _: &str, _: u32) -> Result<Option<TurnItem>, StoreError> {
            Ok(None)
        }
        async fn mark_turn_ended(&self, _: &str, _: &str, _: u32) -> Result<(), StoreError> {
            Ok(())
        }
        async fn take_controls(
            &self,
            _: &str,
            _: &str,
        ) -> Result<Vec<harness_protocol::api::internal::PendingControl>, StoreError> {
            Ok(vec![])
        }
    }

    struct NoMint;
    impl Minter for NoMint {
        async fn mint(
            &self,
            _: &MintPlan,
        ) -> Result<harness_protocol::api::internal::ProcessCredentials, MintError> {
            Err(MintError("unused".into()))
        }
    }
    struct NoCallbacks;
    impl Callbacks for NoCallbacks {
        async fn turn_done(&self, _: &str, _: &TokenContext, _: &str) -> Result<(), CallbackError> {
            Ok(())
        }
        async fn turn_alive(&self, _: &str, _: &TokenContext) -> Result<(), CallbackError> {
            Ok(())
        }
    }

    const ROLE: &str = "hamh-live-harness-worker-session";

    async fn post(d: &Deps<Events, NoMint, NoCallbacks>, events: Vec<Envelope>) -> (u16, String) {
        let req = InternalRequest {
            method: "POST".into(),
            path: "/internal/events".into(),
            caller_arn: Some(format!(
                "arn:aws:sts::{}:assumed-role/{ROLE}/{RUN}.{AGENT}",
                harness_protocol::target::E2E_ACCOUNT
            )),
            completion_key: None,
            body: serde_json::to_string(&EventsBatchRequest {
                run_id: RUN.into(),
                agent_id: AGENT.into(),
                events,
                take_controls: Some(false),
            })
            .unwrap(),
        };
        let resp = handle(req, d).await;
        (resp.status, resp.body)
    }

    #[tokio::test]
    async fn i309_a_behind_batch_is_answered_409_event_behind_shard_and_a_later_one_200() {
        let fake = Fake::new();
        let d = Deps {
            store: Events(store(&fake)),
            minter: NoMint,
            callbacks: NoCallbacks,
            role_name: ROLE.into(),
            bucket: "b".into(),
        };
        assert_eq!(post(&d, batch(10..=10)).await.0, 200);
        let before = fake.partition(&pk());
        let (status, body) = post(&d, batch(5..=6)).await;
        assert_eq!(status, 409, "{body}");
        let err: ApiError = serde_json::from_str(&body).unwrap();
        assert_eq!(err.code, "event-behind-shard");
        assert_eq!(
            err.code,
            harness_protocol::store::append::EVENT_BEHIND_SHARD
        );
        assert_eq!(fake.partition(&pk()), before, "nothing written");
        assert_eq!(post(&d, batch(11..=12)).await.0, 200);
        assert_consecutive(&fake.events(&pk()));
    }
}
