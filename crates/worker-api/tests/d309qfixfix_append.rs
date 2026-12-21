//! Issue 309: worker-api tells agentd the id it re-minted an event to. When the append point re-mints a behind event on its success path (the
//! batch holds a stored event, so it is not refused), the 200 answer of `/internal/events` carries the member `reminted`, an object of the id
//! the writer gave to the id stored (`EventsBatchResponse::reminted`, protocol 1.91.0). A retry whose re-mint was committed under a lost answer finds the event by its
//! `#MINT#` pointer and names it again; an answer that re-minted nothing has no such member. agentd maps an answer to the stored id onto the
//! id its open window waits on (agentd's `d309qfixfix_` test). The tests drive the route over `DynamoStore` and the in-memory stand-in of
//! DynamoDB in `i309_support` (no network).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::i309_support;

use harness_protocol::api::internal::{EventsBatchRequest, ProcessCredentials};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::store::{event_shard, keys};
use i309_support::{Fake, Hook, n_of, s_of};
use serde_json::{Value, json};
use worker_api::aws::DynamoStore;
use worker_api::creds::MintPlan;
use worker_api::handler::{
    CallbackError, Callbacks, Deps, InternalRequest, MintError, Minter, TokenContext, handle,
};

const RUN: &str = "01M9F0000000000000000000R3";
const AGENT: &str = "direct";
const MS: u64 = 1_790_000_000_000;
const ROLE: &str = "hamh-live-harness-worker-session";
/// The member of the answer that names the re-minted ids.
const MEMBER: &str = "reminted";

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
        ts: "2026-12-19T04:00:00Z".into(),
        event_type: EventType::TurnProgress,
        authority: Authority::Agent,
        payload: Payload::Inline { value },
    }
}

fn plain(r: u128) -> Envelope {
    envelope(&ulid(MS, r), json!({"i": r as u64}))
}

/// A blocking question: its event id IS its request id.
fn question(r: u128) -> Envelope {
    let id = ulid(MS, r);
    envelope(
        &id,
        json!({"kind": "needs-input", "requestId": id, "reason": "ended_without_done", "blocking": true}),
    )
}

struct NoMint;
impl Minter for NoMint {
    async fn mint(&self, _: &MintPlan) -> Result<ProcessCredentials, MintError> {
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

fn deps(fake: &Fake) -> Deps<DynamoStore, NoMint, NoCallbacks> {
    Deps {
        store: DynamoStore {
            client: fake.client(),
            table: "hamh-live-harness".into(),
        },
        minter: NoMint,
        callbacks: NoCallbacks,
        role_name: ROLE.into(),
        bucket: "b".into(),
    }
}

/// One post of `/internal/events` as agentd makes it; the status and the body as JSON.
async fn post(d: &Deps<DynamoStore, NoMint, NoCallbacks>, events: Vec<Envelope>) -> (u16, Value) {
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
    (resp.status, serde_json::from_str(&resp.body).unwrap())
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

/// The id a re-minted event is stored under, from its `#MINT#` pointer.
fn minted(fake: &Fake, offered: &str) -> String {
    let p = fake
        .get(&pk(), &keys::event_mint_sk(offered))
        .expect("a re-mint pointer");
    s_of(p.get("ID")).unwrap()
}

#[tokio::test]
async fn d309qfixfix_the_answer_names_the_id_each_event_was_re_minted_to() {
    let fake = Fake::new();
    let d = deps(&fake);
    // A post of two events commits; then another writer moves the shard past the rest of the next post.
    let (status, body) = post(&d, vec![plain(1), plain(2)]).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.get(MEMBER).is_none(), "nothing re-minted: {body}");
    append_other(&fake, &ulid(MS + 1, 7));
    // The retry of the post (its answer was lost) holds the stored two and a question and an event behind the shard: no refusal, both
    // are re-minted, and the answer names their new ids.
    let q = question(3);
    let (status, body) = post(&d, vec![plain(1), plain(2), q.clone(), plain(4)]).await;
    assert_eq!(status, 200, "{body}");
    let new_q = minted(&fake, &q.event_id);
    let new_4 = minted(&fake, &ulid(MS, 4));
    assert_eq!(
        body[MEMBER],
        json!({q.event_id.clone(): new_q, ulid(MS, 4): new_4}),
        "{body}"
    );
    // The typed members are as before.
    assert_eq!(body["accepted"], json!(4));
}

#[tokio::test]
async fn d309qfixfix_a_retry_after_a_lost_answer_names_the_re_mint_again() {
    let fake = Fake::new();
    let d = deps(&fake);
    assert_eq!(post(&d, vec![plain(1)]).await.0, 200);
    append_other(&fake, &ulid(MS + 1, 7));
    // The chunk that re-mints the question commits and its answer is lost.
    let mut lost = false;
    fake.hook(move |op, body, _| {
        if op == "TransactWriteItems" && !lost && body.to_string().contains(keys::EVENT_MINT_PREFIX)
        {
            lost = true;
            return Hook::LoseAnswer;
        }
        Hook::Pass
    });
    let q = question(3);
    let (status, _) = post(&d, vec![plain(1), q.clone()]).await;
    assert_ne!(status, 200, "the answer was lost");
    fake.clear_hook();
    let new_q = minted(&fake, &q.event_id);
    // The retry stores nothing again and names the id the question was stored under.
    let before = fake.partition(&pk());
    let (status, body) = post(&d, vec![plain(1), q.clone()]).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(fake.partition(&pk()), before, "nothing written twice");
    assert_eq!(body[MEMBER], json!({q.event_id.clone(): new_q}), "{body}");
}

#[tokio::test]
async fn d309qfixfix_an_answer_that_re_minted_nothing_has_no_map() {
    let fake = Fake::new();
    let d = deps(&fake);
    let (status, body) = post(&d, vec![plain(1), plain(2)]).await;
    assert_eq!(status, 200);
    assert_eq!(body, json!({"accepted": 2, "pending": []}));
    // A repeat of a stored batch re-mints nothing either.
    let (_, body) = post(&d, vec![plain(1), plain(2)]).await;
    assert_eq!(body, json!({"accepted": 2, "pending": []}));
}
