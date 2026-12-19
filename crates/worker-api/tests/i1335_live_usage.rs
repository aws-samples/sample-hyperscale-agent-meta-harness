//! Issue 1335: a plain heartbeat that carries the open turn's usage so far (`HeartbeatRequest.usage`) is kept as the Turn item's
//! `liveUsage`: one `record_live_usage` with the request's run, agent and turn, after the keep-alive steps (`record_heartbeat`, then the
//! `turn_alive` callback) and beside the shard-tail read. A heartbeat without the member, the notice of an end, a stale and a fenced
//! generation write none. A live write that fails logs one line and the answer is the 200 body it would have been. The AwsStore write is
//! one conditional UpdateItem whose expressions are pinned here: never lower in any count, never once the turn has `usage`, and never on a
//! turn that ended or was lost.
#![allow(clippy::unwrap_used)]

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use harness_protocol::api::internal::PendingControl;
use harness_protocol::common::Usage;
use harness_protocol::envelope::Envelope;
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::{AgentItem, CredsBinding, TurnItem};
use harness_protocol::target::{E2E_ACCOUNT, E2E_REGION};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use worker_api::aws::DynamoStore;
use worker_api::creds::MintPlan;
use worker_api::handler::{
    CallbackError, Callbacks, Deps, InternalRequest, MintError, Minter, Store, StoreError,
    TokenContext, handle_logged,
};

const ROLE: &str = "hamh-direct-harness-worker-session";
const RUN: &str = "01M7Q3K9T2B5C8D1E4F6G0H3J5";
const NONCE: &str = "the-first-nonce-of-this-session";

fn usage(n: u64) -> Usage {
    Usage {
        input_tokens: n,
        output_tokens: 10 * n,
        cache_read_input_tokens: 100 * n,
        cache_write_input_tokens: 1000 * n,
    }
}

/// Every call the handler made of the store and the callbacks, in order.
#[derive(Default)]
struct World {
    agent: Mutex<Option<AgentItem>>,
    calls: Arc<Mutex<Vec<String>>>,
    live_fails: bool,
}

impl World {
    fn note(&self, s: String) {
        self.calls.lock().unwrap().push(s);
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Store for World {
    async fn get_agent(&self, _: &str, _: &str) -> Result<Option<AgentItem>, StoreError> {
        Ok(self.agent.lock().unwrap().clone())
    }
    async fn get_goal_status(&self, _: &str) -> Result<Option<GoalStatus>, StoreError> {
        Ok(Some(GoalStatus::Active))
    }
    async fn rotate_nonce(&self, _: &str, _: &str, _: &str, _: &str) -> Result<(), StoreError> {
        Ok(())
    }
    async fn put_events(&self, _: &str, _: &str, _: &[Envelope]) -> Result<(), StoreError> {
        Ok(())
    }
    async fn shard_tail(&self, _: &str, _: u8) -> Result<Option<String>, StoreError> {
        self.note("shard_tail".into());
        Ok(None)
    }
    async fn record_heartbeat(&self, run: &str, agent: &str, turn: u32) -> Result<(), StoreError> {
        self.note(format!("record_heartbeat {run} {agent} {turn}"));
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
        self.note("record_turn_usage".into());
        Ok(())
    }
    async fn record_live_usage(
        &self,
        run: &str,
        agent: &str,
        turn: u32,
        u: &Usage,
    ) -> Result<(), StoreError> {
        self.note(format!(
            "record_live_usage {run} {agent} {turn} {}",
            u.output_tokens
        ));
        if self.live_fails {
            return Err(StoreError::Unavailable("throttled".into()));
        }
        Ok(())
    }
    async fn record_turn_transcript(
        &self,
        _: &str,
        _: &str,
        _: u32,
        _: &harness_protocol::transcript::TranscriptSummary,
    ) -> Result<(), StoreError> {
        Ok(())
    }
    async fn get_turn(&self, _: &str, _: &str, n: u32) -> Result<Option<TurnItem>, StoreError> {
        Ok(Some(
            serde_json::from_value(json!({
                "runId": RUN, "agentId": "direct", "n": n, "taskTokenCiphertext": "Y3Q=", "startedAt": "2026-12-12T14:57:00Z",
                "rulesDigest": "", "version": 1
            }))
            .unwrap(),
        ))
    }
    async fn mark_turn_ended(&self, _: &str, _: &str, _: u32) -> Result<(), StoreError> {
        Ok(())
    }
    async fn take_controls(&self, _: &str, _: &str) -> Result<Vec<PendingControl>, StoreError> {
        Ok(vec![])
    }
    async fn fence_agent(&self, _: &str, _: &str, _: u32) -> Result<bool, StoreError> {
        self.note("fence_agent".into());
        Ok(true)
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

/// The callbacks write into the store's call list, so the order of the two is one order.
struct Calls(Arc<Mutex<Vec<String>>>);
impl Calls {
    fn note(&self, s: String) {
        self.0.lock().unwrap().push(s);
    }
}
impl Callbacks for Calls {
    async fn turn_done(&self, _: &str, _: &TokenContext, _: &str) -> Result<(), CallbackError> {
        self.note("turn_done".into());
        Ok(())
    }
    async fn turn_alive(&self, _: &str, ctx: &TokenContext) -> Result<(), CallbackError> {
        self.note(format!("turn_alive {}", ctx.turn));
        Ok(())
    }
}

fn key() -> String {
    CredsBinding::completion_key(NONCE)
}

/// The Agent item of a run in session `generation`, fenced at `fenced` when given, with the completion key of [`NONCE`].
fn agent(generation: u32, fenced: Option<u32>) -> AgentItem {
    let mut v = json!({
        "runId": RUN, "agentId": "direct", "taskId": "root", "attempt": 1,
        "runtimeArn": format!("arn:aws:bedrock-agentcore:{E2E_REGION}:{E2E_ACCOUNT}:runtime/hamh_direct_worker-AbCdEf"),
        "runtimeSessionId": format!("{RUN}-direct-g{generation}"), "generation": generation, "engine": "cline", "engineVersion": "3.0.71",
        "transport": "acp", "modelId": "us.anthropic.claude-opus-5-5", "pool": "direct", "status": "running",
        "sessionGeneration": generation, "version": 4,
        "creds": {"nonceSha256": CredsBinding::hash_nonce(NONCE), "revoked": false, "tenant": "t", "mode": "s3-only", "sessionPolicy": "{}",
                  "completionKeySha256": CredsBinding::hash_completion_key(&key())}
    });
    if let Some(f) = fenced {
        v["fencedGeneration"] = json!(f);
    }
    serde_json::from_value(v).unwrap()
}

fn deps(agent: AgentItem, live_fails: bool) -> Deps<World, NoMint, Calls> {
    let calls = Arc::new(Mutex::new(Vec::new()));
    Deps {
        store: World {
            agent: Mutex::new(Some(agent)),
            calls: calls.clone(),
            live_fails,
        },
        minter: NoMint,
        callbacks: Calls(calls),
        role_name: ROLE.into(),
        bucket: format!("hamh-direct-harness-{E2E_ACCOUNT}"),
    }
}

async fn post(
    d: &Deps<World, NoMint, Calls>,
    body: Value,
    with_key: bool,
) -> (u16, String, Vec<String>) {
    let req = InternalRequest {
        method: "POST".into(),
        path: "/internal/heartbeat".into(),
        caller_arn: Some(format!(
            "arn:aws:sts::{E2E_ACCOUNT}:assumed-role/{ROLE}/{RUN}.direct"
        )),
        completion_key: with_key.then(key),
        body: body.to_string(),
    };
    let (resp, log) = handle_logged(req, d).await;
    (resp.status, resp.body, log)
}

fn beat(turn: u32, with: Option<Usage>) -> Value {
    let mut v = json!({"runId": RUN, "agentId": "direct", "turn": turn});
    if let Some(u) = with {
        v["usage"] = serde_json::to_value(u).unwrap();
    }
    v
}

fn lives(calls: &[String]) -> Vec<&String> {
    calls
        .iter()
        .filter(|c| c.starts_with("record_live_usage"))
        .collect()
}

#[tokio::test]
async fn i1335_a_plain_beat_with_the_member_is_one_live_write_after_the_keep_alive_steps() {
    let d = deps(agent(3, None), false);
    let (status, body, _) = post(&d, beat(3, Some(usage(7))), false).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, r#"{"ok":true}"#);
    let calls = d.store.calls();
    assert_eq!(
        lives(&calls),
        [&format!("record_live_usage {RUN} direct 3 70")],
        "one write with the request's run, agent and turn: {calls:?}"
    );
    let at = |p: &str| calls.iter().position(|c| c.starts_with(p)).unwrap();
    assert!(
        at("record_heartbeat") < at("record_live_usage"),
        "{calls:?}"
    );
    assert!(at("turn_alive") < at("record_live_usage"), "{calls:?}");
    // A second beat with the same figure writes it again: a write that failed is repaired at the next beat.
    post(&d, beat(3, Some(usage(7))), false).await;
    assert_eq!(lives(&d.store.calls()).len(), 2);
    assert!(
        !calls.iter().any(|c| c == "record_turn_usage"),
        "no write of the final usage: {calls:?}"
    );
}

#[tokio::test]
async fn i1335_a_beat_without_the_member_writes_no_live_figure() {
    let d = deps(agent(3, None), false);
    let (status, body, _) = post(&d, beat(3, None), false).await;
    assert_eq!((status, body.as_str()), (200, r#"{"ok":true}"#));
    let calls = d.store.calls();
    assert!(lives(&calls).is_empty(), "{calls:?}");
    assert_eq!(
        calls,
        [
            "record_heartbeat 01M7Q3K9T2B5C8D1E4F6G0H3J5 direct 3",
            "turn_alive 3",
            "shard_tail"
        ],
        "the calls of 1.89.0"
    );
}

#[tokio::test]
async fn i1335_a_stale_a_fenced_generation_and_the_notice_of_an_end_write_no_live_figure() {
    // Stale: the request names another session than the Agent item's.
    let d = deps(agent(4, None), false);
    let (status, _, _) = post(&d, beat(3, Some(usage(7))), false).await;
    assert_eq!(status, 409);
    assert!(d.store.calls().is_empty(), "{:?}", d.store.calls());
    // Fenced: the generation the item is at is fenced.
    let d = deps(agent(3, Some(3)), false);
    let (status, _, _) = post(&d, beat(3, Some(usage(7))), false).await;
    assert_eq!(status, 409);
    assert!(lives(&d.store.calls()).is_empty(), "{:?}", d.store.calls());
    // The notice of an end with the key: the ending path, never a live write, even if a worker put the member on it.
    let d = deps(agent(3, None), false);
    let mut notice = beat(3, Some(usage(7)));
    notice["ending"] = json!(true);
    let (status, body, _) = post(&d, notice, true).await;
    assert_eq!(status, 200, "{body}");
    let calls = d.store.calls();
    assert!(
        calls.iter().any(|c| c == "fence_agent"),
        "the ending path ran: {calls:?}"
    );
    assert!(lives(&calls).is_empty(), "{calls:?}");
}

#[tokio::test]
async fn i1335_a_live_write_that_fails_logs_one_line_and_answers_the_same_200() {
    let d = deps(agent(3, None), true);
    let (status, body, log) = post(&d, beat(3, Some(usage(7))), false).await;
    assert_eq!((status, body.as_str()), (200, r#"{"ok":true}"#));
    let lines: Vec<&String> = log
        .iter()
        .filter(|l| l.contains("live usage not stored"))
        .collect();
    assert_eq!(lines.len(), 1, "{log:?}");
    assert!(
        lines[0].starts_with("heartbeat turn 3: live usage not stored: "),
        "{log:?}"
    );
}

fn replay(responses: Vec<(u16, &str)>) -> StaticReplayClient {
    StaticReplayClient::new(
        responses
            .into_iter()
            .map(|(status, body)| {
                ReplayEvent::new(
                    http::Request::builder()
                        .uri("https://example.invalid/")
                        .body(SdkBody::empty())
                        .unwrap(),
                    http::Response::builder()
                        .status(status)
                        .body(SdkBody::from(body.to_string()))
                        .unwrap(),
                )
            })
            .collect(),
    )
}

fn ddb(client: &StaticReplayClient) -> DynamoStore {
    let conf = aws_sdk_dynamodb::Config::builder()
        .behavior_version_latest()
        .region(aws_sdk_dynamodb::config::Region::new(E2E_REGION))
        .credentials_provider(aws_sdk_dynamodb::config::Credentials::for_tests())
        .http_client(client.clone())
        .build();
    DynamoStore {
        client: aws_sdk_dynamodb::Client::from_conf(conf),
        table: "hamh-direct-harness".into(),
    }
}

#[tokio::test]
async fn i1335_the_dynamo_write_is_one_conditional_update_never_lower_and_never_after_usage() {
    let ccf = r#"{"__type":"com.amazonaws.dynamodb.v20120810#ConditionalCheckFailedException","message":"The conditional request failed"}"#;
    let client = replay(vec![(200, "{}"), (400, ccf), (500, "{}")]);
    let store = ddb(&client);
    store
        .record_live_usage(RUN, "direct", 3, &usage(7))
        .await
        .unwrap();
    // A failed condition (a lower count, a reported or ended turn, no item) is no failure: nothing is stored.
    store
        .record_live_usage(RUN, "direct", 3, &usage(1))
        .await
        .unwrap();
    assert!(matches!(
        store.record_live_usage(RUN, "direct", 3, &usage(7)).await,
        Err(StoreError::Unavailable(_))
    ));
    let b: Vec<Value> = client
        .actual_requests()
        .map(|r| serde_json::from_slice(r.body().bytes().unwrap_or_default()).unwrap())
        .collect();
    assert_eq!(b.len(), 3, "one request per write");
    assert_eq!(b[0]["Key"]["PK"], json!({"S": format!("RUN#{RUN}")}));
    assert_eq!(b[0]["Key"]["SK"], json!({"S": "TURN#direct#000003"}));
    assert_eq!(b[0]["UpdateExpression"], "SET #l = :l");
    assert_eq!(
        b[0]["ConditionExpression"],
        "attribute_exists(PK) AND attribute_not_exists(#u) AND attribute_not_exists(endedAt) AND attribute_not_exists(lostAt) AND (attribute_not_exists(#l) OR (#l.inputTokens <= :i AND #l.outputTokens <= :o AND #l.cacheReadInputTokens <= :r AND #l.cacheWriteInputTokens <= :w))"
    );
    assert_eq!(
        b[0]["ExpressionAttributeNames"],
        json!({"#l": "liveUsage", "#u": "usage"})
    );
    assert_eq!(
        b[0]["ExpressionAttributeValues"],
        json!({
            ":l": {"M": {"inputTokens": {"N": "7"}, "outputTokens": {"N": "70"},
                         "cacheReadInputTokens": {"N": "700"}, "cacheWriteInputTokens": {"N": "7000"}}},
            ":i": {"N": "7"}, ":o": {"N": "70"}, ":r": {"N": "700"}, ":w": {"N": "7000"}
        })
    );
}

#[tokio::test]
async fn i1335_a_store_that_does_not_keep_live_figures_answers_ok() {
    // The default of the trait: the fakes of the other tests keep working and the heartbeat answers as before.
    struct Bare;
    impl Store for Bare {
        async fn get_agent(&self, _: &str, _: &str) -> Result<Option<AgentItem>, StoreError> {
            Ok(None)
        }
        async fn get_goal_status(&self, _: &str) -> Result<Option<GoalStatus>, StoreError> {
            Ok(None)
        }
        async fn rotate_nonce(&self, _: &str, _: &str, _: &str, _: &str) -> Result<(), StoreError> {
            Ok(())
        }
        async fn put_events(&self, _: &str, _: &str, _: &[Envelope]) -> Result<(), StoreError> {
            Ok(())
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
            _: &harness_protocol::transcript::TranscriptSummary,
        ) -> Result<(), StoreError> {
            Ok(())
        }
        async fn get_turn(&self, _: &str, _: &str, _: u32) -> Result<Option<TurnItem>, StoreError> {
            Ok(None)
        }
        async fn mark_turn_ended(&self, _: &str, _: &str, _: u32) -> Result<(), StoreError> {
            Ok(())
        }
        async fn take_controls(&self, _: &str, _: &str) -> Result<Vec<PendingControl>, StoreError> {
            Ok(vec![])
        }
    }
    assert_eq!(
        Bare.record_live_usage(RUN, "direct", 1, &usage(1)).await,
        Ok(())
    );
}

/// The pinned condition of the DynamoDB write, read as DynamoDB reads it, against an item: a test of what the text says, not of the
/// service. Each clause of the condition is named once below, so a change of the text is a change of this test.
/// The test below models the expression; `i1335_the_dynamo_write_is_one_conditional_update_never_lower_and_never_after_usage` pins its text.
fn condition_holds(item: &Value, new: &Usage) -> bool {
    let has = |k: &str| item.get(k).is_some();
    let le = |stored: &Value, k: &str, v: u64| stored[k].as_u64().unwrap() <= v;
    has("PK")
        && !has("usage")
        && !has("endedAt")
        && !has("lostAt")
        && match item.get("liveUsage") {
            None => true,
            Some(l) => {
                le(l, "inputTokens", new.input_tokens)
                    && le(l, "outputTokens", new.output_tokens)
                    && le(l, "cacheReadInputTokens", new.cache_read_input_tokens)
                    && le(l, "cacheWriteInputTokens", new.cache_write_input_tokens)
            }
        }
}

#[test]
fn i1335_the_modelled_condition_expression_stores_no_lower_figure_and_none_lower_in_one_count() {
    let stored = |l: Usage| json!({"PK": "RUN#r", "liveUsage": serde_json::to_value(l).unwrap()});
    // The first figure of a turn is stored, and so is one no lower in any count.
    assert!(condition_holds(&json!({"PK": "RUN#r"}), &usage(5)));
    assert!(
        condition_holds(&stored(usage(5)), &usage(5)),
        "the same figure again"
    );
    assert!(condition_holds(&stored(usage(5)), &usage(6)));
    // A lower figure (the answer of a prompt moved runs out of the outside sum) is not stored: the higher one stays.
    assert!(!condition_holds(&stored(usage(6)), &usage(5)));
    // Higher in three counts and lower in one: not stored. A per-count maximum would store a figure nobody reported.
    let mixed = Usage {
        cache_write_input_tokens: 1,
        ..usage(9)
    };
    assert!(!condition_holds(&stored(usage(5)), &mixed));
    // Never once the turn has `usage`, has ended or was lost, and never on a turn with no item.
    for (k, v) in [
        ("usage", serde_json::to_value(usage(9)).unwrap()),
        ("endedAt", json!("2026-12-12T20:30:00Z")),
        ("lostAt", json!("2026-12-12T20:30:00Z")),
    ] {
        let mut item = stored(usage(1));
        item[k] = v;
        assert!(!condition_holds(&item, &usage(9)), "{k}");
    }
    assert!(!condition_holds(&json!({}), &usage(9)));
}
