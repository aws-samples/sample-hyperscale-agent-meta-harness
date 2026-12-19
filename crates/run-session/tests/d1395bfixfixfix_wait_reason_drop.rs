//! Issue 1395 part two, the review of its third round: the reaper's write `Store::drop_wait_reason` through the DynamoDB adapter against
//! recorded HTTP exchanges (the aws-smithy `StaticReplayClient`; no network). The Run item loses `statusReason` whatever its status, but only
//! a reason that is a wait's (`begins_with(statusReason, 'throttled: ')`), so a later writer's reason stays; no version moves. Beside
//! `i1395b_wait_reason_write.rs`, which pins `set_planning_wait`.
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
async fn d1395bfixfixfix_drop_wait_reason_removes_only_a_wait_reason_whatever_the_status() {
    // Taken off; a reason that is no wait's (the condition failed) stays and answers false; a failure of the table is `Unavailable`.
    let r = json10(vec![(200, "{}"), (400, CCF), (500, DDB_500)]);
    let s = ddb(&r);
    assert!(s.drop_wait_reason(RUN).await.unwrap());
    assert!(!s.drop_wait_reason(RUN).await.unwrap());
    assert_eq!(
        s.drop_wait_reason(RUN).await.unwrap_err().error_type(),
        "RunSessionUnavailable"
    );
    let b = bodies(&r);
    assert_eq!(b.len(), 3);
    for q in &b {
        assert_eq!(q["TableName"], TABLE);
        assert_eq!(
            q["Key"],
            json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "META"}})
        );
        assert_eq!(q["UpdateExpression"], "REMOVE statusReason");
        assert_eq!(q["ConditionExpression"], "begins_with(statusReason, :wait)");
        assert_eq!(
            q["ExpressionAttributeValues"],
            json!({":wait": {"S": "throttled: "}}),
            "only the wait's prefix, no status and no version: {q}"
        );
        assert!(q.get("ExpressionAttributeNames").is_none(), "{q}");
    }
}
