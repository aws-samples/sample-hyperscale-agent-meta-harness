//! The DynamoDB and Step Functions adapters behind cancel: the agent read, the versioned run
//! update and StopExecution, against recorded HTTP exchanges (StaticReplayClient). No network.

#![allow(clippy::unwrap_used)]

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use control_api::aws::{DynamoStore, SfnExecution, execution_arn};
use control_api::handler::{Execution, Store, StoreError};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::{GoalItem, RunItem};
use serde_json::{Value, json};

const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
const OWNER: &str = "arn:aws:sts::800000000022:assumed-role/Admin/testuser";
const MACHINE: &str = "arn:aws:states:us-west-2:800000000022:stateMachine:hamh-live-run";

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
                        .header("content-type", "application/x-amz-json-1.0")
                        .body(SdkBody::from(body.to_string()))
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
                .region($sdk::config::Region::new("us-west-2"))
                .credentials_provider($sdk::config::Credentials::for_tests())
                .retry_config($sdk::config::retry::RetryConfig::disabled())
                .http_client($replay.clone())
                .build(),
        )
    };
}

fn ddb(r: &StaticReplayClient) -> DynamoStore {
    DynamoStore {
        client: client!(aws_sdk_dynamodb, r),
        table: "hamh-live-harness".into(),
    }
}

fn bodies(r: &StaticReplayClient) -> Vec<Value> {
    r.actual_requests()
        .map(|q| serde_json::from_slice(q.body().bytes().unwrap_or_default()).unwrap())
        .collect()
}

/// Issue 309: the answers of the two reads before a write that appends to shard 0 holding no event: the head (`GetItem`, none) and the
/// newest stored key (`Query`, none).
const HEAD: (u16, &str) = (200, "{}");
const TAIL: (u16, &str) = (200, r#"{"Count": 0, "Items": []}"#);

/// The bodies of the `TransactWriteItems` requests and of every request that is no read of the shard head or tail.
fn writes(r: &StaticReplayClient) -> Vec<Value> {
    bodies(r)
        .into_iter()
        .filter(|b| {
            b["Key"]["SK"] != json!({"S": "#HEAD"})
                && !b["KeyConditionExpression"]
                    .as_str()
                    .is_some_and(|k| k.contains(":floor"))
        })
        .collect()
}

fn run_item(version: u64) -> RunItem {
    serde_json::from_value(json!({
        "runId": RUN, "ownerPrincipalArn": OWNER, "promptSha256": "cd".repeat(32),
        "target": {"mode": "s3-only"}, "status": "paused", "phase": "green",
        "enginePolicyVersion": 1, "createdAt": "2026-09-27T01:00:00Z", "version": version
    }))
    .unwrap()
}

fn goal_item(version: u64) -> GoalItem {
    serde_json::from_value(json!({
        "runId": RUN, "objective": "x", "requirements": [], "specSha256": "", "acceptanceSha256": "",
        "status": "paused", "phase": "green", "version": version
    }))
    .unwrap()
}

fn status_event() -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: "01K5ZQ4T8M3N6P7R9S0V1W2X41".into(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: 0,
        ts: "2026-09-27T01:05:00Z".into(),
        event_type: EventType::GoalStatus,
        authority: Authority::Harness,
        payload: Payload::Inline {
            value: json!({"status": "paused", "phase": "green"}),
        },
    }
}

#[tokio::test]
async fn a_run_update_sets_the_run_and_goal_fields_at_their_versions_and_the_event_in_one_transaction()
 {
    // Issue 309: the status event goes through shard 0's append point: the head is read first and its update joins the transaction.
    let r = replay(vec![HEAD, TAIL, (200, "{}"), (200, "{}")]);
    let s = ddb(&r);
    s.update_run(&run_item(5), Some(&goal_item(8)), Some(&status_event()))
        .await
        .unwrap();
    s.update_run(&run_item(6), None, None).await.unwrap();
    let b = writes(&r);
    let items = b[0]["TransactItems"].as_array().unwrap();
    assert_eq!(items.len(), 4, "run, goal, the head, the event");
    assert_eq!(items[2]["Update"]["Key"]["SK"], json!({"S": "#HEAD"}));
    // Updates of the fields control-api owns, never a whole-item Put: run-tasks keeps its run
    // machine on the root Goal and dispatch its runtime pins on the Run item (live 2026-09-27: a
    // Put on pause erased `runMachine`, and the run blocked at integrate in "phase none").
    assert!(items[0].get("Put").is_none(), "{}", items[0]);
    assert!(items[1].get("Put").is_none(), "{}", items[1]);
    let run = &items[0]["Update"];
    assert_eq!(
        run["Key"],
        json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "META"}})
    );
    assert_eq!(run["UpdateExpression"], "SET #status = :status, #v = :next");
    assert_eq!(run["ConditionExpression"], "#v = :v");
    assert_eq!(
        run["ExpressionAttributeNames"],
        json!({"#v": "version", "#status": "status"})
    );
    assert_eq!(run["ExpressionAttributeValues"][":status"]["S"], "paused");
    assert_eq!(run["ExpressionAttributeValues"][":next"]["N"], "5");
    assert_eq!(run["ExpressionAttributeValues"][":v"]["N"], "4");
    let goal = &items[1]["Update"];
    assert_eq!(
        goal["Key"],
        json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "GOAL#root"}})
    );
    assert_eq!(
        goal["UpdateExpression"],
        "SET #status = :status, #v = :next"
    );
    assert_eq!(goal["ConditionExpression"], "#v = :v");
    assert_eq!(goal["ExpressionAttributeValues"][":v"]["N"], "7");
    assert_eq!(goal["ExpressionAttributeValues"][":next"]["N"], "8");
    assert_eq!(goal["ExpressionAttributeValues"][":status"]["S"], "paused");
    let event = &items[3]["Put"];
    assert_eq!(event["Item"]["PK"]["S"], format!("EVT#{RUN}#00"));
    assert_eq!(event["Item"]["envelope"]["M"]["type"]["S"], "goal.status");
    assert_eq!(event["Item"]["SEQ"]["N"], "1");
    assert_eq!(event["ConditionExpression"], "attribute_not_exists(PK)");
    // Without a goal or an event the transaction holds the Run item alone.
    assert_eq!(b[1]["TransactItems"].as_array().unwrap().len(), 1);
    assert_eq!(GoalStatus::Paused, run_item(5).status);
}

#[tokio::test]
async fn a_lost_version_race_is_a_conflict_and_other_failures_are_unavailable() {
    let cancelled = r#"{"__type":"com.amazonaws.dynamodb.v20120810#TransactionCanceledException",
      "message":"Transaction cancelled [ConditionalCheckFailed, None]",
      "CancellationReasons":[{"Code":"ConditionalCheckFailed"},{"Code":"None"}]}"#;
    let throttled = r#"{"__type":"com.amazonaws.dynamodb.v20120810#ThrottlingException","message":"slow down"}"#;
    let r = replay(vec![(400, cancelled), (400, throttled)]);
    let s = ddb(&r);
    assert_eq!(
        s.update_run(&run_item(5), Some(&goal_item(8)), None)
            .await
            .unwrap_err(),
        StoreError::Conflict
    );
    assert!(matches!(
        s.update_run(&run_item(5), None, None).await,
        Err(StoreError::Unavailable(_))
    ));
}

#[tokio::test]
async fn agents_are_a_consistent_query_of_the_run_partition() {
    let agent = json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "AGENT#direct"}, "runId": {"S": RUN},
        "agentId": {"S": "direct"}, "taskId": {"S": "root"}, "attempt": {"N": "1"}, "runtimeArn": {"S": "arn"},
        "runtimeSessionId": {"S": "s"}, "generation": {"N": "1"}, "engine": {"S": "cline"}, "engineVersion": {"S": "1"},
        "transport": {"S": "acp"}, "modelId": {"S": "m"}, "pool": {"S": "p"}, "status": {"S": "running"},
        "version": {"N": "1"}});
    let agents = json!({"Items": [agent]}).to_string();
    let r = replay(vec![(200, &agents)]);
    let s = ddb(&r);
    let a = s.list_agents(RUN).await.unwrap();
    assert_eq!(a[0].agent_id, "direct");
    let b = bodies(&r);
    assert_eq!(
        b[0]["ExpressionAttributeValues"][":sk"],
        json!({"S": "AGENT#"})
    );
    assert_eq!(b[0]["ConsistentRead"], true);
}

#[tokio::test]
async fn cancel_stops_the_named_execution_and_a_missing_one_is_already_stopped() {
    let stopped = r#"{"stopDate": 1790370000}"#;
    let missing = r#"{"__type": "ExecutionDoesNotExist", "message": "Execution Does Not Exist"}"#;
    let denied = r#"{"__type": "AccessDeniedException", "message": "not allowed"}"#;
    let r = replay(vec![(200, stopped), (400, missing), (400, denied)]);
    let x = SfnExecution {
        client: client!(aws_sdk_sfn, r),
        state_machine_arn: MACHINE.into(),
        ssm: client!(aws_sdk_ssm, replay(vec![])),
        quotas: client!(aws_sdk_servicequotas, replay(vec![])),
        metrics: None,
        deployment_prefix: "/hamh/live".into(),
        helper: None,
        gateway: None,
    };
    x.stop(RUN, &format!("cancelled by {OWNER}")).await.unwrap();
    x.stop(RUN, "c").await.unwrap();
    let e = x.stop(RUN, "c").await.unwrap_err();
    assert!(
        matches!(e, StoreError::Unavailable(ref m) if m.contains("AccessDenied")),
        "{e:?}"
    );
    let b = bodies(&r);
    assert_eq!(
        b[0]["executionArn"],
        format!("arn:aws:states:us-west-2:800000000022:execution:hamh-live-run:{RUN}")
    );
    assert_eq!(b[0]["cause"], format!("cancelled by {OWNER}"));
    assert_eq!(
        execution_arn(MACHINE, "R1"),
        "arn:aws:states:us-west-2:800000000022:execution:hamh-live-run:R1"
    );
}

/// The record of a cancel against the table. The attribute name is typed here, not taken from a constant of the product: this is
/// the name run-session and worker-api read (`cancelRequestedAt`), and a write under another name would pass every other test.
#[tokio::test]
async fn b853_record_cancel_against_the_table() {
    use control_api::handler::CancelWrite;
    const AT: &str = "2026-11-16T07:05:22Z";
    let event = Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: "01K5ZQ4T8M3N6P7R9S0V1W2X42".into(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: 0,
        ts: AT.into(),
        event_type: EventType::RunWaiting,
        authority: Authority::Harness,
        payload: Payload::Inline {
            value: json!({"kind": "cancel-recorded", "requestedAt": AT, "sessionLive": true}),
        },
    };
    // Issue 309: the transaction holds the Run item, the shard head and the event.
    let failed_condition = r#"{"__type":"com.amazonaws.dynamodb.v20120810#TransactionCanceledException",
      "message":"Transaction cancelled [ConditionalCheckFailed, None, None]",
      "CancellationReasons":[{"Code":"ConditionalCheckFailed"},{"Code":"None"},{"Code":"None"}]}"#;
    let conflict = r#"{"__type":"com.amazonaws.dynamodb.v20120810#TransactionCanceledException",
      "message":"Transaction cancelled [TransactionConflict, None, None]",
      "CancellationReasons":[{"Code":"TransactionConflict"},{"Code":"None"},{"Code":"None"}]}"#;
    let throttled = r#"{"__type":"com.amazonaws.dynamodb.v20120810#ThrottlingException","message":"slow down"}"#;
    // The Run item as the table returns it to the consistent read that follows a failed condition.
    let stored = |status: &str, cancel: Option<&str>| {
        let mut item = json!({
            "PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "META"}, "runId": {"S": RUN},
            "ownerPrincipalArn": {"S": OWNER}, "promptSha256": {"S": "cd".repeat(32)},
            "target": {"M": {"mode": {"S": "s3-only"}}}, "status": {"S": status}, "phase": {"S": "green"},
            "enginePolicyVersion": {"N": "1"}, "createdAt": {"S": "2026-11-16T07:00:00Z"}, "version": {"N": "5"},
        });
        if let Some(at) = cancel {
            item["cancelRequestedAt"] = json!({"S": at});
        }
        json!({"Item": item}).to_string()
    };
    let recorded_before = stored("active", Some("2026-11-16T07:01:00Z"));
    let cleared = stored("cleared", None);
    let active_without = stored("active", None);
    // Issue 309: each cancel reads the shard head and tail first.
    let r = replay(vec![
        HEAD,
        TAIL,
        (200, "{}"),
        HEAD,
        TAIL,
        (400, failed_condition),
        (200, recorded_before.as_str()),
        HEAD,
        TAIL,
        (400, failed_condition),
        (200, cleared.as_str()),
        HEAD,
        TAIL,
        (400, conflict),
        HEAD,
        TAIL,
        (400, failed_condition),
        (200, active_without.as_str()),
        HEAD,
        TAIL,
        (400, throttled),
    ]);
    let s = ddb(&r);
    // An active run without a record: the time and the event, in one write.
    assert_eq!(
        s.record_cancel(RUN, AT, &event).await.unwrap(),
        CancelWrite::Recorded
    );
    // A second cancel: the condition fails, the item is read, and the first time stands.
    assert_eq!(
        s.record_cancel(RUN, AT, &event).await.unwrap(),
        CancelWrite::Already("2026-11-16T07:01:00Z".into())
    );
    // A run that is no longer active gets neither the time nor the event.
    assert_eq!(
        s.record_cancel(RUN, AT, &event).await.unwrap(),
        CancelWrite::NotActive
    );
    // Another writer of the item at the same instant.
    assert_eq!(
        s.record_cancel(RUN, AT, &event).await.unwrap(),
        CancelWrite::Busy
    );
    // The condition failed and the item reads as active without the record: the read raced a writer.
    assert_eq!(
        s.record_cancel(RUN, AT, &event).await.unwrap(),
        CancelWrite::Busy
    );
    assert!(matches!(
        s.record_cancel(RUN, AT, &event).await,
        Err(StoreError::Unavailable(_))
    ));

    let b = writes(&r);
    let items = b[0]["TransactItems"].as_array().unwrap();
    assert_eq!(
        items.len(),
        3,
        "the Run item, the shard head and the event, one transaction"
    );
    assert_eq!(items[1]["Update"]["Key"]["SK"], json!({"S": "#HEAD"}));
    let run = &items[0]["Update"];
    assert_eq!(
        run["Key"],
        json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "META"}})
    );
    assert_eq!(run["UpdateExpression"], "SET #cancel = :at");
    assert_eq!(
        run["ConditionExpression"],
        "#status = :active AND attribute_not_exists(#cancel)"
    );
    assert_eq!(
        run["ExpressionAttributeNames"],
        json!({"#cancel": "cancelRequestedAt", "#status": "status"})
    );
    assert_eq!(
        run["ExpressionAttributeValues"],
        json!({":at": {"S": AT}, ":active": {"S": "active"}})
    );
    let put = &items[2]["Put"];
    assert_eq!(put["Item"]["PK"]["S"], format!("EVT#{RUN}#00"));
    assert_eq!(put["Item"]["envelope"]["M"]["type"]["S"], "run.waiting");
    assert_eq!(put["ConditionExpression"], "attribute_not_exists(PK)");
    // The read after a failed condition is a consistent read of the Run item.
    assert_eq!(
        b[2]["Key"],
        json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "META"}})
    );
    assert_eq!(b[2]["ConsistentRead"], true);
    assert_eq!(b.len(), 9);
    assert_eq!(
        bodies(&r).len(),
        9 + 2 * 6,
        "each of the six cancels read the head and the tail"
    );
}
