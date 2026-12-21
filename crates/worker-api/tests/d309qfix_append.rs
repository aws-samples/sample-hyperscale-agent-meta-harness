//! Issue 309: worker-api's append point of an agent shard.
//!
//! Re-minted questions: when worker-api re-mints a behind event on its success path (the batch holds a stored event, so it is not refused), an inline
//! payload whose `requestId` equals the offered id names the new id, the rule of agentd's own re-mint: a question's event id IS its request
//! id, and control-api admits an answer only while they are equal (run-session's `d309qfix_question` test reads it through that admission).
//!
//! Older worker images: a session whose run is pinned to a worker image older than the refusal (the Run item's `imageProtocol`, issue 1247) has its
//! behind events stored without `SEQ`, as a writer of the earlier release stored them, and the rest of the batch appended; a run on an image
//! that handles the refusal gets the 409 with nothing written. The tests drive `DynamoStore` against the in-memory stand-in of DynamoDB in
//! `i309_support` (no network).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::i309_support;

use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::store::{event_shard, keys};
use i309_support::{Fake, Hook, n_of, s_of};
use serde_json::{Value, json};
use worker_api::aws::DynamoStore;
use worker_api::handler::{Store, StoreError};

const RUN: &str = "01M9F0000000000000000000R2";
const AGENT: &str = "direct";
const MS: u64 = 1_790_000_000_000;
/// The protocol of the images whose agentd handles the 409, above the newest protocol of a release without that handling
/// (`REFUSAL_AFTER_PROTOCOL`, 1.90.0, release 5.75's images).
const NEWER_IMAGE: &str = "1.91.0";

/// A canonical ULID at millisecond `ms` with random part `r`.
fn ulid(ms: u64, r: u128) -> String {
    const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let v = (u128::from(ms) << 80) | (r & ((1u128 << 80) - 1));
    (0..26)
        .map(|i| CROCKFORD[((v >> (125 - 5 * i)) & 31) as usize] as char)
        .collect()
}

fn pk() -> String {
    keys::event_pk(RUN, event_shard(Authority::Agent, Some(AGENT)))
}

fn envelope(id: &str, value: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: id.into(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: Some(AGENT.into()),
        seq: 1,
        ts: "2026-12-18T04:00:00Z".into(),
        event_type: EventType::TurnProgress,
        authority: Authority::Agent,
        payload: Payload::Inline { value },
    }
}

fn plain(r: u128) -> Envelope {
    envelope(&ulid(MS, r), json!({"i": r as u64}))
}

/// A needs-input payload that names `request` as its request id.
fn asks(id: &str, request: &str) -> Envelope {
    envelope(
        id,
        json!({"kind": "needs-input", "requestId": request, "reason": "ended_without_done", "blocking": true}),
    )
}

fn store(fake: &Fake) -> DynamoStore {
    DynamoStore {
        client: fake.client(),
        table: "hamh-live-harness".into(),
    }
}

/// The Run item, with the image protocol run-session recorded for the run when given.
fn run_item(fake: &Fake, image: Option<&str>) {
    let mut item = json!({"PK": {"S": keys::run_pk(RUN)}, "SK": {"S": keys::META}, "runId": {"S": RUN}, "status": {"S": "active"}});
    if let Some(p) = image {
        item["imageProtocol"] = json!({"S": p});
    }
    fake.put(item);
}

/// Another writer of the shard: one event `id` appended through the head, as an append point does.
fn append_other(fake: &Fake, id: &str) {
    let seq = fake
        .get(&pk(), keys::EVENT_HEAD_SK)
        .and_then(|h| n_of(h.get("SEQ")))
        .unwrap_or(0)
        + 1;
    fake.put(json!({"PK": {"S": pk()}, "SK": {"S": keys::EVENT_HEAD_SK}, "SEQ": {"N": seq.to_string()}, "LAST": {"S": id}}));
    fake.put(json!({"PK": {"S": pk()}, "SK": {"S": id}, "SEQ": {"N": seq.to_string()}, "envelope": {"M": {}}}));
}

/// The `requestId` of the inline payload of the stored event `id`.
fn stored_request_id(fake: &Fake, id: &str) -> Option<String> {
    let item = fake.get(&pk(), id)?;
    s_of(
        item.get("envelope")?
            .pointer("/M/payload/M/value/M/requestId"),
    )
}

/// The id a re-minted event is stored under, from its `#MINT#` pointer.
fn minted(fake: &Fake, offered: &str) -> String {
    let p = fake
        .get(&pk(), &keys::event_mint_sk(offered))
        .expect("a re-mint pointer");
    s_of(p.get("ID")).unwrap()
}

#[tokio::test]
async fn d309qfix_a_question_re_minted_on_the_success_path_names_its_new_id() {
    let fake = Fake::new();
    let s = store(&fake);
    // A post of two events commits; then another writer moves the shard past the rest of the next post.
    s.put_events(RUN, AGENT, &[plain(1), plain(2)])
        .await
        .unwrap();
    append_other(&fake, &ulid(MS + 1, 7));
    // The next post holds the stored two (a retry after a lost answer) and two behind events: no refusal, they are re-minted.
    let q = ulid(MS, 3);
    let other_request = ulid(MS, 99);
    let not_its_own = asks(&ulid(MS, 4), &other_request);
    s.put_events(
        RUN,
        AGENT,
        &[plain(1), plain(2), asks(&q, &q), not_its_own.clone()],
    )
    .await
    .unwrap();
    let new_id = minted(&fake, &q);
    assert_ne!(new_id, q, "the question was re-minted");
    assert_eq!(
        stored_request_id(&fake, &new_id).as_deref(),
        Some(new_id.as_str()),
        "the stored question names its new id as its request id"
    );
    // A payload whose requestId names another id keeps it.
    let other_id = minted(&fake, &not_its_own.event_id);
    assert_eq!(
        stored_request_id(&fake, &other_id).as_deref(),
        Some(other_request.as_str())
    );
}

#[tokio::test]
async fn d309qfix_a_run_on_an_older_worker_image_has_its_behind_events_stored_without_seq() {
    for image in [
        Some("1.90.0"),
        Some("1.89.0"),
        Some("1.76.0"),
        Some("not a version"),
    ] {
        let fake = Fake::new();
        run_item(&fake, image);
        let s = store(&fake);
        s.put_events(RUN, AGENT, &[plain(10)]).await.unwrap();
        // A batch with one behind event (5) and one new event (11): stored, not refused.
        s.put_events(RUN, AGENT, &[plain(5), plain(11)])
            .await
            .unwrap_or_else(|e| panic!("image {image:?}: {e}"));
        assert_eq!(
            fake.events(&pk()),
            vec![
                (ulid(MS, 5), None),
                (ulid(MS, 10), Some(1)),
                (ulid(MS, 11), Some(2)),
            ],
            "image {image:?}: the behind event without SEQ, the new one appended"
        );
        let head = fake.get(&pk(), keys::EVENT_HEAD_SK).unwrap();
        assert_eq!(n_of(head.get("SEQ")), Some(2));
        assert_eq!(
            s_of(head.get("LAST")).as_deref(),
            Some(ulid(MS, 11).as_str())
        );
        assert!(
            fake.get(&pk(), &keys::event_mint_sk(&ulid(MS, 5)))
                .is_none(),
            "nothing re-minted"
        );
        // The same batch again (an agentd of the earlier release requeues a post) writes nothing.
        let before = fake.partition(&pk());
        s.put_events(RUN, AGENT, &[plain(5), plain(11)])
            .await
            .unwrap();
        assert_eq!(fake.partition(&pk()), before, "image {image:?}");
    }
}

#[tokio::test]
async fn d309qfix_a_run_item_without_an_image_record_is_served_as_an_older_image() {
    let fake = Fake::new();
    run_item(&fake, None);
    let s = store(&fake);
    s.put_events(RUN, AGENT, &[plain(10)]).await.unwrap();
    s.put_events(RUN, AGENT, &[plain(5)]).await.unwrap();
    assert_eq!(
        fake.events(&pk()),
        vec![(ulid(MS, 5), None), (ulid(MS, 10), Some(1))]
    );
}

#[tokio::test]
async fn d309qfix_an_older_image_never_overwrites_an_event_stored_meanwhile() {
    let fake = Fake::new();
    run_item(&fake, Some("1.89.0"));
    let s = store(&fake);
    s.put_events(RUN, AGENT, &[plain(10)]).await.unwrap();
    // Between the plan and the put of the behind event, another writer stores the same id with a SEQ: the put keeps it.
    let mut done = false;
    fake.hook(move |op, _, table| {
        if op == "PutItem" && !done {
            done = true;
            let item = json!({"PK": {"S": pk()}, "SK": {"S": ulid(MS, 5)}, "SEQ": {"N": "9"}, "envelope": {"M": {}}});
            table
                .items
                .insert((pk(), ulid(MS, 5)), item.as_object().cloned().unwrap());
        }
        Hook::Pass
    });
    s.put_events(RUN, AGENT, &[plain(5)]).await.unwrap();
    let kept = fake.get(&pk(), &ulid(MS, 5)).unwrap();
    assert_eq!(n_of(kept.get("SEQ")), Some(9), "the first stored copy wins");
}

#[tokio::test]
async fn d309qfix_a_run_on_an_image_that_handles_the_refusal_gets_it_with_nothing_written() {
    let fake = Fake::new();
    run_item(&fake, Some(NEWER_IMAGE));
    let s = store(&fake);
    s.put_events(RUN, AGENT, &[plain(10)]).await.unwrap();
    let before = fake.partition(&pk());
    let r = s.put_events(RUN, AGENT, &[plain(5), plain(11)]).await;
    assert_eq!(r, Err(StoreError::Behind));
    assert_eq!(
        fake.partition(&pk()),
        before,
        "nothing of the batch is stored"
    );
}
