//! Issue 1205: the two adapters of the wake against recorded HTTP exchanges (no network). `DynamoStore::waiting_for` queries GSI1 for the
//! runs that may wait for a delivered run: the delivered run's owner, `createdAt` from the delivered run's on, filtered to `status`
//! active and `startWhen.afterRun` equal to the delivered run, at most `hold::WAKE_PAGES_MAX` pages of `hold::WAKE_PAGE_LIMIT` items.
//! `AgentCoreSessions::start_run` starts the run machine's execution named after the run with the hold's input; ExecutionAlreadyExists
//! means the run was started.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use harness_protocol::store::RunItem;
use run_session::aws::{AgentCoreSessions, DynamoStore};
use run_session::hold::{WAKE_PAGE_LIMIT, WAKE_PAGES_MAX};
use run_session::ports::{Sessions, Store};
use serde_json::{Value, json};
use support::fakes::{MACHINE, OWNER};

const TABLE: &str = "hamh-direct-harness";
const A: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6B7";
const CREATED: &str = "2026-10-13T18:00:00Z";

fn replay(responses: Vec<(u16, String)>) -> StaticReplayClient {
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
                        .header("content-type", "application/x-amz-json-1.0")
                        .body(SdkBody::from(body))
                        .unwrap(),
                )
            })
            .collect(),
    )
}

macro_rules! client {
    ($sdk:ident, $replay:expr) => {
        $sdk::Client::from_conf(
            $sdk::Config::builder()
                .behavior_version_latest()
                .region($sdk::config::Region::new("us-east-1"))
                .credentials_provider($sdk::config::Credentials::for_tests())
                .retry_config($sdk::config::retry::RetryConfig::disabled())
                .http_client($replay.clone())
                .build(),
        )
    };
}

fn bodies(r: &StaticReplayClient) -> Vec<Value> {
    r.actual_requests()
        .map(|q| {
            serde_json::from_slice(q.body().bytes().unwrap_or_default()).unwrap_or(Value::Null)
        })
        .collect()
}

fn targets(r: &StaticReplayClient) -> Vec<String> {
    r.actual_requests()
        .map(|q| {
            q.headers()
                .get("x-amz-target")
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

fn ddb(r: &StaticReplayClient) -> DynamoStore {
    DynamoStore {
        client: client!(aws_sdk_dynamodb, r),
        table: TABLE.into(),
        research_table: None,
    }
}

fn sessions(r: &StaticReplayClient) -> AgentCoreSessions {
    AgentCoreSessions {
        client: client!(aws_sdk_bedrockagentcore, r),
        control: client!(aws_sdk_bedrockagentcorecontrol, r),
        conflict_base_ms: 0,
        runtime_parameter: None,
        instances_parameter: None,
        capacity_provider_parameter: None,
        deploy_lock_parameter: None,
        run_machine: Some(client!(aws_sdk_sfn, r)),
    }
}

/// Run A as the delivered run: its owner and its `createdAt` are what the query reads.
fn named() -> RunItem {
    serde_json::from_value(json!({
        "runId": A, "ownerPrincipalArn": OWNER, "promptSha256": "ab".repeat(32),
        "target": {"mode": "s3-only"}, "status": "complete", "phase": "delivering",
        "enginePolicyVersion": 0, "createdAt": CREATED, "version": 3,
    }))
    .unwrap()
}

/// One page of GSI1 with these run ids; `more` adds the key of the last item as `LastEvaluatedKey`.
fn page(ids: &[&str], more: bool) -> String {
    let items: Vec<Value> = ids.iter().map(|id| json!({"runId": {"S": id}})).collect();
    let mut v = json!({"Items": items, "Count": ids.len(), "ScannedCount": WAKE_PAGE_LIMIT});
    if more {
        v["LastEvaluatedKey"] = json!({
            "PK": {"S": "RUN#01M4X3Q7R9S0V1W2X3Y4Z5A6Z9"}, "SK": {"S": "META"},
            "ownerPrincipalArn": {"S": OWNER}, "createdAt": {"S": "2026-10-13T18:30:00Z"},
        });
    }
    v.to_string()
}

#[tokio::test]
async fn i1205_the_waiters_query_reads_gsi1_for_the_owner_from_the_runs_creation_on() {
    let w1 = "01M4X3Q7R9S0V1W2X3Y4Z5A6C1";
    let w2 = "01M4X3Q7R9S0V1W2X3Y4Z5A6C2";
    let r = replay(vec![(200, page(&[w1], true)), (200, page(&[w2], false))]);
    let ids = ddb(&r).waiting_for(&named()).await.unwrap();
    assert_eq!(ids, vec![w1.to_string(), w2.to_string()]);
    assert_eq!(targets(&r), vec!["DynamoDB_20120810.Query"; 2]);
    let b = bodies(&r);
    let q = &b[0];
    assert_eq!(q["TableName"], TABLE);
    assert_eq!(q["IndexName"], "GSI1");
    assert_eq!(
        q["KeyConditionExpression"],
        "ownerPrincipalArn = :o AND createdAt >= :c"
    );
    assert_eq!(
        q["FilterExpression"],
        "#status = :active AND startWhen.afterRun = :a"
    );
    assert_eq!(q["ExpressionAttributeNames"], json!({"#status": "status"}));
    assert_eq!(
        q["ExpressionAttributeValues"],
        json!({":o": {"S": OWNER}, ":c": {"S": CREATED}, ":active": {"S": "active"}, ":a": {"S": A}})
    );
    assert_eq!(q["ProjectionExpression"], "runId");
    assert_eq!(q["Limit"], WAKE_PAGE_LIMIT);
    // An index read is never a consistent read (DynamoDB refuses one on a global secondary index).
    assert!(q.get("ConsistentRead").is_none(), "{q}");
    assert!(q.get("ExclusiveStartKey").is_none(), "{q}");
    // The second page goes on from the key the first one ended at, with the same query.
    assert_eq!(
        b[1]["ExclusiveStartKey"]["createdAt"],
        json!({"S": "2026-10-13T18:30:00Z"})
    );
    assert_eq!(b[1]["KeyConditionExpression"], q["KeyConditionExpression"]);
}

#[tokio::test]
async fn i1205_the_waiters_query_stops_at_its_bound_of_pages_and_reports_a_failure() {
    let pages: Vec<(u16, String)> = (0..WAKE_PAGES_MAX + 2)
        .map(|_| (200, page(&["01M4X3Q7R9S0V1W2X3Y4Z5A6C1"], true)))
        .collect();
    let r = replay(pages);
    let ids = ddb(&r).waiting_for(&named()).await.unwrap();
    assert_eq!(ids.len(), WAKE_PAGES_MAX, "one id per page read");
    assert_eq!(
        r.actual_requests().count(),
        WAKE_PAGES_MAX,
        "a waiter past the bound is left to its hold"
    );
    let failing = replay(vec![(
        500,
        r#"{"__type":"com.amazonaws.dynamodb.v20120810#InternalServerError","message":"boom"}"#
            .to_string(),
    )]);
    let e = ddb(&failing).waiting_for(&named()).await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
}

#[tokio::test]
async fn i1205_the_run_machine_is_started_with_the_holds_name_and_input_and_a_repeat_is_a_start() {
    let w = "01M4X3Q7R9S0V1W2X3Y4Z5A6C1";
    let started = json!({"executionArn": format!("{}:{w}", MACHINE.replace(":stateMachine:", ":execution:")), "startDate": 1790370000}).to_string();
    let exists = json!({"__type": "ExecutionAlreadyExists", "message": format!("Execution Already Exists: '{w}'")}).to_string();
    let denied = json!({"__type": "AccessDeniedException", "message": "not allowed"}).to_string();
    let r = replay(vec![(200, started), (400, exists), (400, denied)]);
    let s = sessions(&r);
    let input = json!({"runId": w});
    s.start_run(MACHINE, w, &input).await.unwrap();
    s.start_run(MACHINE, w, &input)
        .await
        .expect("an execution of that name exists: the run was started");
    let e = s.start_run(MACHINE, w, &input).await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
    assert!(e.to_string().contains("AccessDenied"), "{e}");
    assert_eq!(targets(&r), vec!["AWSStepFunctions.StartExecution"; 3]);
    let b = bodies(&r);
    assert_eq!(b[0]["stateMachineArn"], MACHINE);
    assert_eq!(b[0]["name"], w);
    assert_eq!(
        serde_json::from_str::<Value>(b[0]["input"].as_str().unwrap()).unwrap(),
        json!({"runId": w})
    );
    // An adapter without the client starts nothing and says so.
    let none = AgentCoreSessions {
        run_machine: None,
        ..sessions(&replay(vec![]))
    };
    let e = none.start_run(MACHINE, w, &input).await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
}
