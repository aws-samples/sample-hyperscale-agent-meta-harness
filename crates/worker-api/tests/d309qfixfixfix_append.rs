//! Issue 309: a run whose Run item records the image protocol 1.89.0 (an image without the refusal's handling, `run_takes_refusal`)
//! gets no member `reminted` in the 200 answer of `/internal/events`: its behind events are stored without `SEQ` before any chunk is
//! planned, so no chunk re-mints an event and the answer is exactly the typed members. The same batch on a run whose image handles the
//! refusal names the re-mint. The test drives the route over `DynamoStore` and the in-memory stand-in of DynamoDB in `i309_support`
//! (no network).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::i309_support;

use harness_protocol::api::internal::{
    EventsBatchRequest, EventsBatchResponse, ProcessCredentials,
};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::store::{event_shard, keys};
use i309_support::{Fake, n_of};
use serde_json::{Value, json};
use worker_api::aws::DynamoStore;
use worker_api::creds::MintPlan;
use worker_api::handler::{
    CallbackError, Callbacks, Deps, InternalRequest, MintError, Minter, TokenContext, handle,
};

const RUN: &str = "01M9F0000000000000000000R4";
const AGENT: &str = "direct";
const MS: u64 = 1_790_000_000_000;
const ROLE: &str = "hamh-live-harness-worker-session";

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
        ts: "2026-12-19T05:00:00Z".into(),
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

/// The Run item, with the image protocol run-session recorded for the run.
fn run_item(fake: &Fake, image: &str) {
    fake.put(json!({"PK": {"S": keys::run_pk(RUN)}, "SK": {"S": keys::META}, "runId": {"S": RUN}, "status": {"S": "active"},
                    "imageProtocol": {"S": image}}));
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

/// A stored prefix, then another writer above the rest, then the retry with a behind question and a behind event: the answer's body, and
/// whether the question is stored under the id given.
async fn retry_behind(image: &str) -> (Value, bool) {
    let fake = Fake::new();
    run_item(&fake, image);
    let d = deps(&fake);
    let (status, body) = post(&d, vec![plain(1), plain(2)]).await;
    assert_eq!(status, 200, "{body}");
    append_other(&fake, &ulid(MS + 1, 7));
    let (status, body) = post(&d, vec![plain(1), plain(2), question(3), plain(4)]).await;
    assert_eq!(status, 200, "image {image}: {body}");
    // The question is stored under the id given (the older image) or under its re-mint, with a pointer.
    assert!(
        fake.get(&pk(), &ulid(MS, 3)).is_some()
            || fake
                .get(&pk(), &keys::event_mint_sk(&ulid(MS, 3)))
                .is_some(),
        "image {image}: the question is stored"
    );
    (body, fake.get(&pk(), &ulid(MS, 3)).is_some())
}

#[tokio::test]
async fn d309qfixfixfix_a_run_on_image_protocol_1_89_0_gets_no_member() {
    let (body, as_given) = retry_behind("1.89.0").await;
    assert!(
        as_given,
        "the older image stores the question under the id given"
    );
    assert_eq!(
        body,
        json!({"accepted": 4, "pending": []}),
        "the behind events are stored without SEQ under the ids given: nothing re-minted, no member"
    );
    // The same batch on an image that handles the refusal is re-minted on the success path and names it.
    let (newer, _) = retry_behind("1.91.0").await;
    assert!(newer.get("reminted").is_some(), "{newer}");
}

/// Issue 309: the 200 answer of `/internal/events` is the wire type `EventsBatchResponse` with every member typed: an answer that names a
/// re-mint reads back through the type with its member `reminted` (the id given to the id stored), and an answer without a re-mint carries
/// no such member.
#[tokio::test]
async fn i309_the_re_mint_map_is_a_typed_member_of_the_events_answer() {
    let (body, _) = retry_behind("1.91.0").await;
    let typed: EventsBatchResponse = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&typed).unwrap(),
        body,
        "every member of the answer is a member of the type"
    );
    assert!(
        body["reminted"][ulid(MS, 3)].is_string(),
        "the answer names the question's re-mint: {body}"
    );
    let (plain, _) = retry_behind("1.89.0").await;
    let typed: EventsBatchResponse = serde_json::from_value(plain.clone()).unwrap();
    assert_eq!(serde_json::to_value(&typed).unwrap(), plain);
    assert!(plain.get("reminted").is_none(), "{plain}");
}
