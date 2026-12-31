//! Issue 308: the answer of `POST /internal/heartbeat` carries `shardTail`, the newest stored event id of the caller's own shard (the run
//! and the agent of its IAM session, never a member of the request), so agentd raises its event id generator above every stored id before
//! it names the first event of a session. An empty shard and a read that fails leave the member out, and the heartbeat is answered as before.
#![allow(clippy::unwrap_used)]

use harness_protocol::api::internal::{HeartbeatRequest, HeartbeatResponse, PendingControl};
use harness_protocol::common::{Engine, Transport};
use harness_protocol::envelope::{Authority, Envelope};
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::{AgentItem, AgentStatus, CredsBinding, TurnItem, event_shard};
use std::collections::BTreeMap;
use std::sync::Mutex;
use worker_api::creds::MintPlan;
use worker_api::handler::{
    CallbackError, Callbacks, Deps, InternalRequest, MintError, Minter, Store, StoreError,
    TokenContext, handle_logged,
};

const ROLE: &str = "hamh-live-harness-worker-session";
const RUN: &str = "R1";
const OWN_TAIL: &str = "01M9EYJH50ERGRKMC35MXKNVPN";
const OTHER_TAIL: &str = "01M9EZZZZZZZZZZZZZZZZZZZZZ";

/// A store whose shards hold the newest ids given, and which notes every shard it was asked for.
#[derive(Default)]
struct World {
    /// (run, shard) -> the newest stored event id.
    tails: BTreeMap<(String, u8), String>,
    fail_tail: bool,
    asked: Mutex<Vec<(String, u8)>>,
    heartbeats: Mutex<u32>,
}

impl Store for World {
    async fn get_turn(&self, _: &str, _: &str, _: u32) -> Result<Option<TurnItem>, StoreError> {
        Ok(None)
    }
    async fn mark_turn_ended(&self, _: &str, _: &str, _: u32) -> Result<(), StoreError> {
        Ok(())
    }
    async fn get_agent(&self, run: &str, agent: &str) -> Result<Option<AgentItem>, StoreError> {
        Ok(Some(AgentItem {
            run_id: run.into(),
            agent_id: agent.into(),
            task_id: "t1".into(),
            attempt: 1,
            runtime_arn: "arn".into(),
            runtime_session_id: "R1-direct-session-000000000000000000001".into(),
            generation: 1,
            engine: Engine::OPENCODE,
            engine_version: "1.18.32".into(),
            transport: Transport::Acp,
            model_id: "m".into(),
            pool: "p".into(),
            status: AgentStatus::Running,
            heartbeat_at: None,
            creds: Some(CredsBinding {
                nonce_sha256: CredsBinding::hash_nonce("n0"),
                revoked: false,
                tenant: "t".into(),
                mode: "repo".into(),
                session_policy: "{}".into(),
                completion_key_sha256: None,
                output_pins_required: None,
            }),
            version: 1,
            session_generation: None,
            generation_started_at: None,
            runtime_version: None,
            runtime_endpoint: None,
            engine_policy_version: None,
            harness_controls: vec![],
            features: vec![],
            capacity_provider_id: None,
            nonce_ciphertext: None,
            compute: None,
            fenced_generation: None,
            recover_after_stop: None,
            report_open: false,
        }))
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
    async fn shard_tail(&self, run: &str, shard: u8) -> Result<Option<String>, StoreError> {
        self.asked.lock().unwrap().push((run.to_string(), shard));
        if self.fail_tail {
            return Err(StoreError::Unavailable("throttled".into()));
        }
        Ok(self.tails.get(&(run.to_string(), shard)).cloned())
    }
    async fn record_heartbeat(&self, _: &str, _: &str, _: u32) -> Result<(), StoreError> {
        *self.heartbeats.lock().unwrap() += 1;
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
        _: &harness_protocol::common::Usage,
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
    async fn take_controls(&self, _: &str, _: &str) -> Result<Vec<PendingControl>, StoreError> {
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

fn deps(store: World) -> Deps<World, NoMint, NoCallbacks> {
    Deps {
        store,
        minter: NoMint,
        callbacks: NoCallbacks,
        role_name: ROLE.into(),
        bucket: "b".into(),
    }
}

fn shard_of(agent: &str) -> u8 {
    event_shard(Authority::Agent, Some(agent))
}

/// A world in which the direct agent's shard and the shard of another agent of the same run both hold events.
fn two_shards() -> World {
    assert_ne!(
        shard_of("direct"),
        shard_of("a7"),
        "the two agents need two shards"
    );
    World {
        tails: BTreeMap::from([
            ((RUN.to_string(), shard_of("direct")), OWN_TAIL.to_string()),
            ((RUN.to_string(), shard_of("a7")), OTHER_TAIL.to_string()),
        ]),
        ..World::default()
    }
}

/// A plain heartbeat of `body_agent` sent by the worker session `<RUN>.<caller_agent>`.
async fn beat(
    d: &Deps<World, NoMint, NoCallbacks>,
    caller_agent: &str,
    body_agent: &str,
) -> (u16, String, Vec<String>) {
    let req = InternalRequest {
        method: "POST".into(),
        path: "/internal/heartbeat".into(),
        caller_arn: Some(format!(
            "arn:aws:sts::111122223333:assumed-role/{ROLE}/{RUN}.{caller_agent}"
        )),
        completion_key: None,
        body: serde_json::to_string(&HeartbeatRequest {
            usage_by_model: Vec::new(),
            run_id: RUN.into(),
            agent_id: body_agent.into(),
            turn: 1,
            ending: None,
            usage: None,
        })
        .unwrap(),
    };
    let (resp, log) = handle_logged(req, d).await;
    (resp.status, resp.body, log)
}

#[tokio::test]
async fn i308_the_heartbeat_answer_names_the_newest_stored_id_of_the_callers_own_shard() {
    let d = deps(two_shards());
    let (status, body, _) = beat(&d, "direct", "direct").await;
    assert_eq!(status, 200, "{body}");
    let answer: HeartbeatResponse = serde_json::from_str(&body).unwrap();
    assert!(answer.ok);
    assert_eq!(answer.shard_tail.as_deref(), Some(OWN_TAIL), "{body}");
    assert_eq!(
        *d.store.heartbeats.lock().unwrap(),
        1,
        "the beat is recorded as before"
    );
}

#[tokio::test]
async fn i308_another_agents_shard_is_never_read_and_the_request_cannot_choose_one() {
    let d = deps(two_shards());
    let (status, body, _) = beat(&d, "direct", "direct").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        d.store.asked.lock().unwrap().clone(),
        vec![(RUN.to_string(), shard_of("direct"))],
        "only the caller's own shard is read"
    );
    assert!(!body.contains(OTHER_TAIL), "{body}");
    // A body that names another agent than the caller's session is refused before anything is read.
    let (status, body, _) = beat(&d, "direct", "a7").await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        d.store.asked.lock().unwrap().len(),
        1,
        "a refused heartbeat reads no shard"
    );
}

#[tokio::test]
async fn i308_an_empty_shard_leaves_the_member_out() {
    let d = deps(World::default());
    let (status, body, _) = beat(&d, "direct", "direct").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body, r#"{"ok":true}"#,
        "the answer is the text it always was"
    );
}

#[tokio::test]
async fn i308_a_read_of_the_tail_that_fails_leaves_the_member_out_and_says_so_in_the_log() {
    let d = deps(World {
        fail_tail: true,
        ..two_shards()
    });
    let (status, body, log) = beat(&d, "direct", "direct").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, r#"{"ok":true}"#);
    assert!(
        log.iter().any(|l| l.contains("shard tail")),
        "the failed read is a diagnostic: {log:?}"
    );
    assert_eq!(*d.store.heartbeats.lock().unwrap(), 1);
}

// ---- the DynamoDB read, against recorded HTTP exchanges ------------------------------------------------------------------------------

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use worker_api::aws::DynamoStore;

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
        .region(aws_sdk_dynamodb::config::Region::new("us-west-2"))
        .credentials_provider(aws_sdk_dynamodb::config::Credentials::for_tests())
        .http_client(client.clone())
        .build();
    DynamoStore {
        client: aws_sdk_dynamodb::Client::from_conf(conf),
        table: "hamh-live-harness".into(),
    }
}

#[tokio::test]
async fn i308_the_tail_is_one_consistent_query_of_the_shards_partition_newest_first_that_reads_only_the_key()
 {
    let page = format!(
        r#"{{"Count": 1, "Items": [{{"PK": {{"S": "EVT#R1#28"}}, "SK": {{"S": "{OWN_TAIL}"}}}}]}}"#
    );
    let client = replay(vec![(200, &page), (200, r#"{"Count": 0, "Items": []}"#)]);
    let store = ddb(&client);
    assert_eq!(
        store.shard_tail("R1", 28).await.unwrap().as_deref(),
        Some(OWN_TAIL)
    );
    assert_eq!(
        store.shard_tail("R1", 3).await.unwrap(),
        None,
        "an empty shard"
    );
    let sent: Vec<serde_json::Value> = client
        .actual_requests()
        .map(|r| serde_json::from_slice(r.body().bytes().unwrap_or_default()).unwrap())
        .collect();
    assert_eq!(sent.len(), 2);
    let q = &sent[0];
    assert_eq!(q["TableName"], "hamh-live-harness");
    assert_eq!(q["ConsistentRead"], true);
    assert_eq!(q["ScanIndexForward"], false, "newest first");
    assert_eq!(q["Limit"], 1);
    // Issue 309: the key is bounded at `SK >= "0"`, so the shard head and the re-mint pointers (`#...`) are never the tail.
    assert_eq!(q["KeyConditionExpression"], "PK = :pk AND SK >= :floor");
    assert_eq!(q["ProjectionExpression"], "SK");
    assert_eq!(
        q["ExpressionAttributeValues"],
        serde_json::json!({":pk": {"S": "EVT#R1#28"}, ":floor": {"S": "0"}})
    );
    assert_eq!(
        sent[1]["ExpressionAttributeValues"],
        serde_json::json!({":pk": {"S": "EVT#R1#03"}, ":floor": {"S": "0"}})
    );
}

#[tokio::test]
async fn i308_a_service_error_of_the_tail_read_is_unavailable() {
    let client = replay(vec![(
        400,
        r#"{"__type": "com.amazonaws.dynamodb.v20120810#ProvisionedThroughputExceededException", "message": "slow down"}"#,
    )]);
    assert!(matches!(
        ddb(&client).shard_tail("R1", 28).await,
        Err(StoreError::Unavailable(_))
    ));
}
