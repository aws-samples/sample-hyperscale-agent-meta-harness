//! Issue 1525: the clients that `wiring::wire` makes repeat a throttled call by the one policy, also the two throttles the SDK's own classifiers
//! do not know: an HTTP 429 whose reply names no known code, and a DynamoDB transaction cancelled because the table throttled one of its
//! actions. What a person reads when the tries are spent names the service that asked to slow down and what to do. Recorded HTTP exchanges; no
//! network.
#![allow(clippy::unwrap_used)]

use super::i1429_stage_reads::{env, replay};
use aws_smithy_http_client::test_util::StaticReplayClient;
use run_session::wiring::{LambdaDeps, wire};
use std::time::Duration;

const ARN: &str = "arn:aws:bedrock-agentcore:us-west-2:123456789012:runtime/worker-abc";
const NO_CODE: &str = r#"{"message":"Rate exceeded"}"#;
const CANCELLED: &str = r#"{"__type":"com.amazonaws.dynamodb.v20120810#TransactionCanceledException","message":"Transaction cancelled","CancellationReasons":[{"Code":"ThrottlingError","Message":"Throughput exceeds the current capacity"}]}"#;

fn put() -> aws_sdk_dynamodb::types::TransactWriteItem {
    use aws_sdk_dynamodb::types::{AttributeValue, Put, TransactWriteItem};
    let put = Put::builder()
        .table_name("t")
        .item("PK", AttributeValue::S("RUN#r".into()));
    TransactWriteItem::builder()
        .put(put.build().unwrap())
        .build()
}

/// The function's dependencies from a shared configuration that repeats as the SDK does, with short pauses.
async fn wired(r: &StaticReplayClient) -> LambdaDeps {
    let e = env();
    let config = aws_config::SdkConfig::builder()
        .behavior_version(aws_config::BehaviorVersion::latest())
        .region(aws_config::Region::new("us-west-2"))
        .credentials_provider(
            aws_credential_types::provider::SharedCredentialsProvider::new(
                aws_credential_types::Credentials::for_tests(),
            ),
        )
        .retry_config(
            aws_config::retry::RetryConfig::standard()
                .with_initial_backoff(Duration::from_millis(1)),
        )
        .http_client(r.clone())
        .build();
    wire(&config, move |k| e.get(k).map(|v| (*v).to_string()))
        .await
        .unwrap()
}

async fn stop(r: &StaticReplayClient) -> Result<bool, dispatcher::aws::AwsError> {
    let deps = wired(r).await;
    let session = "s".repeat(40);
    dispatcher::aws::stop_session_at(&deps.sessions.client, ARN, "live", &session, 0).await
}

#[tokio::test]
async fn i1525_a_429_that_names_no_code_is_asked_again() {
    let r = replay(vec![(429, NO_CODE.into()), (200, "{}".into())]);
    assert!(stop(&r).await.unwrap());
    assert_eq!(r.actual_requests().count(), 2);
}

#[tokio::test]
async fn i1525_a_throttle_that_lasts_is_told_with_the_service_and_what_to_do() {
    let r = replay(vec![(429, NO_CODE.into()); 3]);
    let text = stop(&r).await.unwrap_err().to_string();
    assert_eq!(
        r.actual_requests().count(),
        3,
        "the three attempts of this configuration"
    );
    assert!(
        text.ends_with(
            "Bedrock AgentCore asked to slow down (too many requests at once); wait a minute, then try again"
        ),
        "{text}"
    );
}

/// Whether a transaction whose first answer is `first` and whose second is a success ends well, and how often it was sent.
async fn transaction(first: String) -> (bool, usize) {
    let r = replay(vec![(400, first), (200, "{}".into())]);
    let deps = wired(&r).await;
    let sent = deps.store.client.transact_write_items();
    let sent = sent.transact_items(put()).send().await;
    (sent.is_ok(), r.actual_requests().count())
}

#[tokio::test]
async fn i1525_a_transaction_the_table_throttled_is_sent_again() {
    assert_eq!(transaction(CANCELLED.into()).await, (true, 2));
}

/// What stays: a cancellation that is an answer is never repeated.
#[tokio::test]
async fn i1525_a_transaction_that_lost_its_condition_is_sent_once() {
    let lost = CANCELLED.replace("ThrottlingError", "ConditionalCheckFailed");
    assert_eq!(transaction(lost).await, (false, 1));
    let both = CANCELLED.replace("[{", r#"[{"Code":"ConditionalCheckFailed"},{"#);
    assert_eq!(transaction(both).await, (false, 1));
}
