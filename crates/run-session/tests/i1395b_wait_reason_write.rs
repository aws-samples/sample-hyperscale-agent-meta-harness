//! Issue 1395, part two: the one write of a run that waits at planning for CodeCommit, `Store::set_planning_wait`, through the DynamoDB
//! adapter against recorded HTTP exchanges (the aws-smithy `StaticReplayClient`; no network). The Run item gets `statusReason` (the
//! throttled call and the time of the next try) only while the run is `active`, and `None` takes the reason off again. No version moves,
//! so no control-api write (a cancel) loses to it.
#![allow(clippy::unwrap_used)]

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use run_session::aws::DynamoStore;
use run_session::ports::Store;
use serde_json::{Value, json};

const RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6B7";
const TABLE: &str = "hamh-direct-harness";
const CCF: &str = r#"{"__type":"com.amazonaws.dynamodb.v20120810#ConditionalCheckFailedException","message":"The conditional request failed"}"#;
const DDB_500: &str =
    r#"{"__type":"com.amazonaws.dynamodb.v20120810#InternalServerError","message":"boom"}"#;

fn json10(responses: Vec<(u16, &str)>) -> StaticReplayClient {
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

fn ddb(r: &StaticReplayClient) -> DynamoStore {
    DynamoStore {
        client: aws_sdk_dynamodb::Client::from_conf(
            aws_sdk_dynamodb::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_dynamodb::config::Region::new("us-east-1"))
                .credentials_provider(aws_sdk_dynamodb::config::Credentials::for_tests())
                .retry_config(aws_sdk_dynamodb::config::retry::RetryConfig::disabled())
                .http_client(r.clone())
                .build(),
        ),
        table: TABLE.into(),
        research_table: None,
    }
}

fn bodies(r: &StaticReplayClient) -> Vec<Value> {
    r.actual_requests()
        .map(|q| serde_json::from_slice(q.body().bytes().unwrap_or_default()).unwrap())
        .collect()
}

#[tokio::test]
async fn i1395b_the_wait_reason_is_written_only_while_the_run_is_active_and_taken_off_with_none() {
    let reason = "throttled: CodeCommit GetRepository of hamh-e2e-a throttled since 2026-12-16T10:00:00Z; the next try is at 2026-12-16T10:00:20Z";
    let r = json10(vec![(200, "{}"), (400, CCF), (200, "{}"), (500, DDB_500)]);
    let s = ddb(&r);
    assert!(s.set_planning_wait(RUN, Some(reason)).await.unwrap());
    assert!(!s.set_planning_wait(RUN, Some(reason)).await.unwrap());
    assert!(s.set_planning_wait(RUN, None).await.unwrap());
    assert_eq!(
        s.set_planning_wait(RUN, None)
            .await
            .unwrap_err()
            .error_type(),
        "RunSessionUnavailable"
    );
    let b = bodies(&r);
    assert_eq!(b[0]["TableName"], TABLE);
    assert_eq!(b[0]["Key"]["PK"], json!({"S": format!("RUN#{RUN}")}));
    assert_eq!(b[0]["Key"]["SK"], json!({"S": "META"}));
    assert_eq!(b[0]["UpdateExpression"], "SET statusReason = :reason");
    assert_eq!(b[0]["ConditionExpression"], "#status = :active");
    assert_eq!(b[0]["ExpressionAttributeNames"]["#status"], "status");
    assert_eq!(
        b[0]["ExpressionAttributeValues"][":reason"],
        json!({"S": reason})
    );
    assert_eq!(
        b[0]["ExpressionAttributeValues"][":active"],
        json!({"S": "active"})
    );
    assert_eq!(b[2]["UpdateExpression"], "REMOVE statusReason");
    assert_eq!(b[2]["ConditionExpression"], "#status = :active");
    assert!(
        b[2]["ExpressionAttributeValues"].get(":reason").is_none(),
        "{}",
        b[2]
    );
}
