//! Issue 309: run-session's harness append and the questions worker-api re-mints.
//!
//! Lost races: run-session's `append_harness` answers `Lost` (a lost race the caller does not retry, which `put_event` reads as done) only when
//! one of the writer's own actions carries the ConditionalCheckFailed. A cancellation whose ConditionalCheckFailed is the head's while an event
//! put reports another code is an error, so the caller retries and no event is dropped.
//!
//! Re-minted questions: a question that worker-api re-mints on its success path stays answerable: its stored payload names its new id, and control-api's
//! admission of `POST /v1/runs/{runId}/input` (`input::admit`) takes an answer to that id. run-session's tests reach both crates (it depends on
//! worker-api and control-api), and the three share the in-memory stand-in of DynamoDB (no network).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::i309_support;

use harness_protocol::goal::GoalStatus;
use harness_protocol::store::keys;
use i309_support::{Fake, Hook, s_of};
use run_session::aws::DynamoStore;
use run_session::events;
use run_session::ports::Store;
use serde_json::json;

const RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6B8";
const MS: u64 = 1_790_000_000_000;

fn store(fake: &Fake) -> DynamoStore {
    DynamoStore {
        client: fake.client(),
        table: "hamh-direct-harness".into(),
        research_table: None,
    }
}

/// A cancelled transaction with these reasons, one per action, as the service answers it.
fn cancelled(codes: &[&str]) -> Hook {
    let reasons: Vec<_> = codes.iter().map(|c| json!({"Code": c})).collect();
    Hook::Answer(
        400,
        json!({"__type": "com.amazonaws.dynamodb.v20120810#TransactionCanceledException",
               "message": "Transaction cancelled, please refer cancellation reasons for specific reasons",
               "CancellationReasons": reasons}),
    )
}

#[tokio::test]
async fn d309qfix_put_event_with_the_heads_condition_failed_and_a_conflict_on_the_event_is_an_error()
 {
    let fake = Fake::new();
    let e = events::goal_complete(RUN, MS);
    let mut first = true;
    fake.hook(move |op, _, _| {
        if op == "TransactWriteItems" && first {
            first = false;
            return cancelled(&["ConditionalCheckFailed", "TransactionConflict"]);
        }
        Hook::Pass
    });
    let r = store(&fake).put_event(&e).await;
    assert!(r.is_err(), "the event is not dropped silently: {r:?}");
    // The caller's retry stores it.
    store(&fake).put_event(&e).await.unwrap();
    assert_eq!(
        fake.events(&keys::event_pk(RUN, 0)),
        vec![(e.event_id.clone(), Some(1))]
    );
}

#[tokio::test]
async fn d309qfix_a_status_move_whose_own_action_conflicts_while_the_head_failed_is_an_error() {
    let fake = Fake::new();
    fake.put(json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "META"}, "runId": {"S": RUN}, "status": {"S": "active"}, "version": {"N": "3"}}));
    let run: harness_protocol::store::RunItem = serde_json::from_value(json!({
        "runId": RUN,
        "ownerPrincipalArn": format!("arn:aws:sts::{}:assumed-role/Admin/someone", harness_protocol::target::E2E_ACCOUNT),
        "promptSha256": "ab".repeat(32), "target": {"mode": "s3-only"},
        "status": "active", "phase": "planning", "enginePolicyVersion": 0, "createdAt": "2026-10-13T18:00:00Z", "version": 4
    }))
    .unwrap();
    // The Run item's update conflicts with another transaction (no failed condition of its own; the Goal update is the second own
    // action) and the head's condition, the third action, failed.
    fake.hook(|op, b, _| {
        if op == "TransactWriteItems" {
            let n = b["TransactItems"].as_array().map_or(0, Vec::len);
            let mut codes = vec!["TransactionConflict", "None", "ConditionalCheckFailed"];
            codes.resize(n, "None");
            return cancelled(&codes);
        }
        Hook::Pass
    });
    let e = events::goal_complete(RUN, MS);
    let r = store(&fake)
        .set_run_status(&run, GoalStatus::Complete, std::slice::from_ref(&e))
        .await;
    assert!(r.is_err(), "a conflict is retried, not a lost race: {r:?}");
}

#[tokio::test]
async fn d309qfix_a_status_move_whose_own_condition_failed_is_still_a_lost_race() {
    let fake = Fake::new();
    let run: harness_protocol::store::RunItem = serde_json::from_value(json!({
        "runId": RUN,
        "ownerPrincipalArn": format!("arn:aws:sts::{}:assumed-role/Admin/someone", harness_protocol::target::E2E_ACCOUNT),
        "promptSha256": "ab".repeat(32), "target": {"mode": "s3-only"},
        "status": "active", "phase": "planning", "enginePolicyVersion": 0, "createdAt": "2026-10-13T18:00:00Z", "version": 4
    }))
    .unwrap();
    fake.hook(|op, b, _| {
        if op == "TransactWriteItems" {
            let n = b["TransactItems"].as_array().map_or(0, Vec::len);
            let mut codes = vec!["ConditionalCheckFailed", "ConditionalCheckFailed"];
            codes.resize(n, "None");
            return cancelled(&codes);
        }
        Hook::Pass
    });
    let e = events::goal_complete(RUN, MS);
    assert!(
        !store(&fake)
            .set_run_status(&run, GoalStatus::Complete, std::slice::from_ref(&e))
            .await
            .unwrap(),
        "the writer's own condition failed: the race is lost, as before"
    );
}

mod question {
    //! A question worker-api re-minted on its success path is answered through control-api's admission.
    use super::{Fake, s_of};
    use control_api::handler::{Blobs, Deps, Execution, StoreError, V1Request, handle};
    use harness_protocol::api::v1::DownloadUrlResponse;
    use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
    use harness_protocol::store::{AgentItem, EventItem, Keyed, RunItem, event_shard, keys};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::time::Duration;
    use worker_api::handler::Store as _;

    const RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6C1";
    const MS: u64 = 1_790_000_000_000;

    fn ulid(ms: u64, r: u128) -> String {
        const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        let v = (u128::from(ms) << 80) | (r & ((1u128 << 80) - 1));
        (0..26)
            .map(|i| CROCKFORD[((v >> (125 - 5 * i)) & 31) as usize] as char)
            .collect()
    }

    fn me() -> String {
        format!(
            "arn:aws:sts::{}:assumed-role/Admin/someone",
            harness_protocol::target::E2E_ACCOUNT
        )
    }

    fn event(id: &str, value: Value) -> Envelope {
        Envelope {
            schema_version: 1,
            event_id: id.into(),
            run_id: RUN.into(),
            task_id: None,
            agent_id: Some("direct".into()),
            seq: 1,
            ts: "2026-12-18T04:00:00Z".into(),
            event_type: EventType::TurnProgress,
            authority: Authority::Agent,
            payload: Payload::Inline { value },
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

    /// Stores `item` as its writer does: its serde form plus `PK` and `SK`, and the raw attributes of `extra`.
    fn put_item<T: serde::Serialize + Keyed>(fake: &Fake, item: &T, extra: Value) {
        let key = item.key();
        let mut v = av(&serde_json::to_value(item).unwrap())["M"].clone();
        v["PK"] = json!({"S": key.pk});
        v["SK"] = json!({"S": key.sk});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        fake.put(v);
    }

    struct NoBlobs;
    impl Blobs for NoBlobs {
        async fn put(&self, key: &str, _: &[u8]) -> Result<String, StoreError> {
            Ok(format!("s3://b/{key}"))
        }
        fn bucket(&self) -> &str {
            "b"
        }
        async fn presign_get(
            &self,
            _: &str,
            _: Duration,
        ) -> Result<DownloadUrlResponse, StoreError> {
            Err(StoreError::Unavailable("not used".into()))
        }
    }
    struct NoExecution;
    impl Execution for NoExecution {
        async fn start(&self, _: &str, _: &Value) -> Result<(), StoreError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn d309qfix_a_question_worker_api_re_minted_is_answered_through_control_apis_admission() {
        let fake = Fake::new();
        let run: RunItem = serde_json::from_value(json!({
            "runId": RUN, "ownerPrincipalArn": me(), "promptSha256": "ab".repeat(32), "target": {"mode": "s3-only"},
            "status": "active", "phase": "planning", "enginePolicyVersion": 0, "createdAt": "2026-12-18T04:00:00Z", "version": 1
        }))
        .unwrap();
        // The run is on an image whose agentd handles the refusal (the Run item's image record, issue 1247): worker-api re-mints.
        put_item(&fake, &run, json!({"imageProtocol": {"S": "1.91.0"}}));
        let agent: AgentItem = serde_json::from_value(json!({
            "runId": RUN, "agentId": "direct", "taskId": "root", "attempt": 1,
            "runtimeArn": "arn:aws:bedrock-agentcore:us-east-1:111122223333:runtime/hamh_direct_harness_worker-x",
            "runtimeSessionId": format!("{RUN}-direct-g1"), "generation": 1, "engine": "cline",
            "engineVersion": "3.0.71", "transport": "acp", "modelId": "us.anthropic.claude-opus-5-5",
            "pool": "direct", "status": "running", "version": 1, "sessionGeneration": 1
        }))
        .unwrap();
        put_item(&fake, &agent, json!({}));
        // worker-api stores a post, another writer moves the shard on, and the retry of the post holds a question behind it.
        let worker = worker_api::aws::DynamoStore {
            client: fake.client(),
            table: "hamh-direct-harness".into(),
        };
        let first = event(&ulid(MS, 1), json!({"i": 1}));
        worker
            .put_events(RUN, "direct", std::slice::from_ref(&first))
            .await
            .unwrap();
        let pk = keys::event_pk(RUN, event_shard(Authority::Agent, Some("direct")));
        let other = ulid(MS + 1, 7);
        fake.put(json!({"PK": {"S": pk}, "SK": {"S": keys::EVENT_HEAD_SK}, "SEQ": {"N": "2"}, "LAST": {"S": other}}));
        put_item(
            &fake,
            &EventItem {
                envelope: event(&other, json!({"i": 2})),
            },
            json!({"SEQ": {"N": "2"}}),
        );
        let q = ulid(MS, 3);
        let question = event(
            &q,
            json!({"kind": "needs-input", "requestId": q, "reason": "ended_without_done", "blocking": true, "options": ["finish"]}),
        );
        worker
            .put_events(RUN, "direct", &[first, question])
            .await
            .unwrap();
        let pointer = fake.get(&pk, &keys::event_mint_sk(&q)).expect("re-minted");
        let new_id = s_of(pointer.get("ID")).unwrap();
        // The person answers the question by the id the run's events show.
        let control = control_api::aws::DynamoStore {
            client: fake.client(),
            table: "hamh-direct-harness".into(),
        };
        let deps = Deps {
            store: control,
            blobs: NoBlobs,
            execution: NoExecution,
            account: harness_protocol::target::E2E_ACCOUNT.into(),
            operators: vec![],
            controllers: vec![],
            repo_names: Default::default(),
            default_model: None,
            default_engine: None,
            opencode_default_model: None,
            workflow_files: false,
            test_authority: false,
        };
        let out = handle(
            V1Request {
                method: "POST".into(),
                path: format!("/v1/runs/{RUN}/input"),
                caller_arn: Some(me()),
                source_ip: None,
                headers: BTreeMap::new(),
                query: BTreeMap::new(),
                body: json!({"requestId": new_id, "action": "finish"}).to_string(),
            },
            &deps,
        )
        .await;
        assert_eq!(out.status, 202, "{}", out.body);
    }
}

mod older_image {
    //! Older worker images end to end: a behind event worker-api stores without SEQ for a run on an older image reaches a reader whose cursor is
    //! below it; a reader whose cursor is already above it does not see it.
    use super::Fake;
    use control_api::handler::Store as _;
    use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
    use harness_protocol::store::keys;
    use serde_json::json;
    use worker_api::handler::Store as _;

    const RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6C2";
    const MS: u64 = 1_790_000_000_000;

    fn ulid(ms: u64, r: u128) -> String {
        const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        let v = (u128::from(ms) << 80) | (r & ((1u128 << 80) - 1));
        (0..26)
            .map(|i| CROCKFORD[((v >> (125 - 5 * i)) & 31) as usize] as char)
            .collect()
    }

    fn event(r: u128) -> Envelope {
        Envelope {
            schema_version: 1,
            event_id: ulid(MS, r),
            run_id: RUN.into(),
            task_id: None,
            agent_id: Some("direct".into()),
            seq: 1,
            ts: "2026-12-18T04:00:00Z".into(),
            event_type: EventType::TurnProgress,
            authority: Authority::Agent,
            payload: Payload::Inline {
                value: json!({"r": r as u64}),
            },
        }
    }

    fn ids(e: &[Envelope]) -> Vec<String> {
        e.iter().map(|e| e.event_id.clone()).collect()
    }

    #[tokio::test]
    async fn d309qfix_an_older_images_behind_event_reaches_a_reader_below_it() {
        let fake = Fake::new();
        fake.put(json!({"PK": {"S": keys::run_pk(RUN)}, "SK": {"S": keys::META}, "imageProtocol": {"S": "1.89.0"}}));
        let worker = worker_api::aws::DynamoStore {
            client: fake.client(),
            table: "t".into(),
        };
        let reader = control_api::aws::DynamoStore {
            client: fake.client(),
            table: "t".into(),
        };
        let shard = harness_protocol::store::event_shard(Authority::Agent, Some("direct"));
        worker
            .put_events(RUN, "direct", &[event(1), event(10)])
            .await
            .unwrap();
        // A reader that has read 1 only, and one that has read 10.
        let below = ulid(MS, 1);
        let above = ulid(MS, 10);
        // The fenced older session posts 5 (behind 10) with a new 11.
        worker
            .put_events(RUN, "direct", &[event(5), event(11)])
            .await
            .unwrap();
        let p = reader
            .events_page(RUN, shard, Some(&below), 500)
            .await
            .unwrap();
        assert_eq!(
            ids(&p.events),
            vec![ulid(MS, 5), ulid(MS, 10), ulid(MS, 11)],
            "{:?}",
            p.logs
        );
        let p = reader
            .events_page(RUN, shard, Some(&above), 500)
            .await
            .unwrap();
        assert_eq!(
            ids(&p.events),
            vec![ulid(MS, 11)],
            "late below this cursor, as before issue 309"
        );
        let p = reader.events_page(RUN, shard, None, 500).await.unwrap();
        assert_eq!(
            ids(&p.events),
            vec![ulid(MS, 1), ulid(MS, 5), ulid(MS, 10), ulid(MS, 11)]
        );
    }
}
