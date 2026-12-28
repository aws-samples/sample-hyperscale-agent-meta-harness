//! Issue 1525: when the harness table stays throttled, the 503 of the internal routes names the service that asked to slow down and what to do,
//! for a read of the route's own store and for one of the message ledger. Another failure of the table keeps the fixed words. Recorded HTTP
//! exchanges; no network.
#![allow(clippy::unwrap_used)]

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use harness_protocol::api::internal::ProcessCredentials;
use harness_protocol::target::{E2E_ACCOUNT, E2E_REGION};
use serde_json::json;
use worker_api::aws::DynamoStore;
use worker_api::creds::MintPlan;
use worker_api::handler::{
    CallbackError, Callbacks, Deps, InternalRequest, MintError, Minter, TokenContext, handle,
};

const ROLE: &str = "hamh-direct-harness-worker-session";
const RUN: &str = "01M7Q3K9T2B5C8D1E4F6G0H3J5";
const THROTTLED: &str = r#"{"__type":"com.amazonaws.dynamodb.v20120810#ProvisionedThroughputExceededException","message":"too fast"}"#;
const FAULT: &str = r#"{"__type":"com.amazonaws.dynamodb.v20120810#InternalServerError","message":"the store's own words"}"#;

struct Unused;
impl Minter for Unused {
    async fn mint(&self, _: &MintPlan) -> Result<ProcessCredentials, MintError> {
        Err(MintError("unused".into()))
    }
}
impl Callbacks for Unused {
    async fn turn_done(&self, _: &str, _: &TokenContext, _: &str) -> Result<(), CallbackError> {
        Ok(())
    }
    async fn turn_alive(&self, _: &str, _: &TokenContext) -> Result<(), CallbackError> {
        Ok(())
    }
}

/// The message of the 503 that `/internal/message-session` answers over a table with these answers.
async fn refused(answers: &[(u16, &str)]) -> String {
    let event = |(status, body): &(u16, &str)| {
        let asked = http::Request::builder().uri("https://example.invalid/");
        let answer = http::Response::builder().status(*status);
        ReplayEvent::new(
            asked.body(SdkBody::empty()).unwrap(),
            answer.body(SdkBody::from(body.to_string())).unwrap(),
        )
    };
    let conf = aws_sdk_dynamodb::Config::builder()
        .behavior_version_latest()
        .region(aws_sdk_dynamodb::config::Region::new(E2E_REGION))
        .credentials_provider(aws_sdk_dynamodb::config::Credentials::for_tests())
        .retry_config(aws_sdk_dynamodb::config::retry::RetryConfig::disabled())
        .http_client(StaticReplayClient::new(answers.iter().map(event).collect()))
        .build();
    let deps = Deps {
        store: DynamoStore {
            client: aws_sdk_dynamodb::Client::from_conf(conf),
            table: "t".into(),
        },
        minter: Unused,
        callbacks: Unused,
        role_name: ROLE.into(),
        bucket: "b".into(),
    };
    let request = InternalRequest {
        method: "POST".into(),
        path: "/internal/message-session".into(),
        caller_arn: Some(format!(
            "arn:aws:sts::{E2E_ACCOUNT}:assumed-role/{ROLE}/{RUN}.direct"
        )),
        completion_key: None,
        body:
            json!({"runId": RUN, "agentId": "direct", "generation": RUN, "epoch": "e", "number": 1})
                .to_string(),
    };
    let answer = handle(request, &deps).await;
    assert_eq!(answer.status, 503, "{}", answer.body);
    let body: serde_json::Value = serde_json::from_str(&answer.body).unwrap();
    assert_eq!(body["code"], "store_unavailable");
    body["message"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn i1525_a_throttled_table_is_named_by_the_answer_of_an_internal_route() {
    let said = "the harness store is unavailable: DynamoDB asked to slow down (too many requests at once); wait a minute, then try again";
    // The read of the caller's Agent item, then (with no such item) the first read of the message ledger.
    assert_eq!(refused(&[(400, THROTTLED)]).await, said);
    assert_eq!(refused(&[(200, "{}"), (400, THROTTLED)]).await, said);
}

/// What stays: the table's own words of another failure never reach the caller.
#[tokio::test]
async fn i1525_another_failure_of_the_table_keeps_the_fixed_words() {
    let fixed = "the harness store is unavailable";
    assert_eq!(refused(&[(500, FAULT)]).await, fixed);
    assert_eq!(refused(&[(200, "{}"), (500, FAULT)]).await, fixed);
}
