//! Issue 1465: run-session's AWS errors (DynamoDB, KMS, SSM, S3; the AgentCore calls are issue 1463's) read issue 1463's short form, from
//! the crate `aws-error-text`: a run's reason names the messages of the chain once, the code, the HTTP status of a reply with no modeled
//! code, and nothing of the raw reply or the SDK's debug view. The readers of `$.session.failure` (`start_failure`, `runtime_error`) give
//! the base's verdict for the same reply, the endpoint read prints one line, and each returned error prints one `aws-error` line with the
//! whole text on standard output. Real SDK errors through the adapters over recorded HTTP exchanges; no network.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use aws_error_text::MESSAGE_CHARS;
use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use run_session::aws::{
    DynamoStore, KmsTokens, S3Blobs, context, resolve_runtime_arn, runtime_error, sdk_context,
};
use run_session::error::RunSessionError;
use run_session::ops::StatesFailure;
use run_session::ports::{Blobs, Sessions, Store, Tokens};
use serde_json::{Value, json};
use support::agentcore_replay::{ARN, VCPU_MESSAGE, agentcore, error_body, json10};
use worker_api::handler::TokenContext;

/// The value of the reply's request id header: it belongs to the raw reply, never to the words.
const REQUEST_ID: &str = "4f9d1c27-1465-4b8a-9e6d-0123456789ab";

/// What the SDK's debug view of an error and its raw reply writes.
const DEBUG_MARKERS: [&str; 9] = [
    "raw",
    "Response",
    "headers",
    "SdkBody",
    "ErrorMetadata",
    "retryable",
    "__type",
    "StatusCode(",
    "aws_request_id",
];

fn markers(text: &str) -> Vec<&'static str> {
    DEBUG_MARKERS
        .iter()
        .copied()
        .filter(|m| text.contains(m))
        .collect()
}

fn assert_short(text: &str) {
    assert_eq!(markers(text), Vec::<&str>::new(), "{text}");
    assert!(!text.contains(REQUEST_ID), "no header of the reply: {text}");
    assert!(text.chars().count() <= MESSAGE_CHARS + 120, "{text}");
}

fn replay(status: u16, content_type: &str, body: &str) -> StaticReplayClient {
    StaticReplayClient::new(vec![ReplayEvent::new(
        http::Request::builder()
            .uri("https://example.invalid/")
            .body(SdkBody::empty())
            .unwrap(),
        http::Response::builder()
            .status(status)
            .header("content-type", content_type)
            .header("x-amzn-requestid", REQUEST_ID)
            .header("x-amz-request-id", REQUEST_ID)
            .body(SdkBody::from(body.to_string()))
            .unwrap(),
    )])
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

const J10: &str = "application/x-amz-json-1.0";
const J11: &str = "application/x-amz-json-1.1";

fn ddb(r: &StaticReplayClient) -> DynamoStore {
    DynamoStore {
        client: client!(aws_sdk_dynamodb, r),
        table: "hamh-direct-harness".into(),
        research_table: None,
    }
}

fn kms(r: &StaticReplayClient) -> KmsTokens {
    KmsTokens {
        client: client!(aws_sdk_kms, r),
        key_id: "arn:aws:kms:us-east-1:111122223333:key/data".into(),
    }
}

fn ctx() -> TokenContext {
    TokenContext {
        run_id: "01M4X3Q7R9S0V1W2X3Y4Z5A6B7".into(),
        agent_id: "direct-nonce".into(),
        turn: 1,
    }
}

/// The failure the run machine's Catch writes for an error of the Lambda (`Error` the error type, `Cause` the Lambda's error document).
fn machine_failure(error_type: &str, message: &str) -> StatesFailure {
    StatesFailure {
        error: Some(error_type.to_string()),
        cause: Some(json!({"errorType": error_type, "errorMessage": message}).to_string()),
    }
}

/// The verdict `start_failure` gives a Lambda error of `e`.
fn start_verdict(e: &RunSessionError) -> &'static str {
    run_session::slices::start_failure(Some(&machine_failure(e.error_type(), &e.to_string())))
}

/// The text the base built for a DynamoDB reply: `DisplayErrorContext` of the same SDK error.
async fn base_dynamo_text(status: u16, reply: &str) -> String {
    let r = replay(status, J10, reply);
    let e = client!(aws_sdk_dynamodb, r)
        .get_item()
        .table_name("hamh-direct-harness")
        .key(
            "PK",
            aws_sdk_dynamodb::types::AttributeValue::S("RUN#r".into()),
        )
        .send()
        .await
        .unwrap_err();
    aws_sdk_dynamodb::error::DisplayErrorContext(&e).to_string()
}

#[tokio::test]
async fn i1465_a_store_read_names_its_message_once_with_no_raw_reply() {
    let reply = error_body(
        "com.amazonaws.dynamodb.v20120810#ResourceNotFoundException",
        "Requested resource not found",
    );
    let r = replay(400, J10, &reply);
    let e = ddb(&r)
        .get_run("01M4X3Q7R9S0V1W2X3Y4Z5A6B7")
        .await
        .unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
    let text = e.to_string();
    assert!(
        text.ends_with("service error: ResourceNotFoundException: Requested resource not found"),
        "{text}"
    );
    assert_eq!(
        text.matches("Requested resource not found").count(),
        1,
        "{text}"
    );
    assert_short(&text);
    // start_failure and runtime_error read the base's text and the new one alike.
    let base = base_dynamo_text(400, &reply).await;
    let old = RunSessionError::Unavailable(base.clone());
    assert_eq!(start_verdict(&e), start_verdict(&old), "{base}");
    assert_eq!(
        runtime_error(text).error_type(),
        runtime_error(base).error_type()
    );
}

#[tokio::test]
async fn i1465_a_throttled_store_and_a_429_with_no_code_read_throttled_as_on_base() {
    // A modeled throttle code: the base and the new text both name it.
    let reply = error_body(
        "com.amazonaws.dynamodb.v20120810#ProvisionedThroughputExceededException",
        "Rate exceeded",
    );
    let r = replay(400, J10, &reply);
    let e = ddb(&r)
        .get_run("01M4X3Q7R9S0V1W2X3Y4Z5A6B7")
        .await
        .unwrap_err();
    let old = RunSessionError::Unavailable(base_dynamo_text(400, &reply).await);
    assert_eq!(
        start_verdict(&e),
        ham_core::lost_session::START_THROTTLED,
        "{e}"
    );
    assert_eq!(start_verdict(&e), start_verdict(&old));
    // A 429 that names no code: the base read the status in its debug view, the short text keeps it as "(HTTP 429)".
    let r = replay(429, J10, "");
    let e = ddb(&r)
        .get_run("01M4X3Q7R9S0V1W2X3Y4Z5A6B7")
        .await
        .unwrap_err();
    assert!(e.to_string().contains("(HTTP 429)"), "{e}");
    let old = RunSessionError::Unavailable(base_dynamo_text(429, "").await);
    assert_eq!(
        start_verdict(&e),
        ham_core::lost_session::START_THROTTLED,
        "{e}"
    );
    assert_eq!(start_verdict(&e), start_verdict(&old));
    assert_short(&e.to_string());
}

/// Review of issue 1465: DynamoDB's throttle codes whose message names no throttle word read throttled as on the base. The base found
/// "throttl" only in its debug view (the field `throttling_reasons` of these two shapes); the short text keeps the code alone.
#[tokio::test]
async fn i1465_dynamodb_throttle_codes_read_throttled_as_on_base() {
    for code in [
        "ProvisionedThroughputExceededException",
        "RequestLimitExceeded",
    ] {
        let reply = error_body(
            &format!("com.amazonaws.dynamodb.v20120810#{code}"),
            "capacity is short",
        );
        let r = replay(400, J10, &reply);
        let e = ddb(&r)
            .get_run("01M4X3Q7R9S0V1W2X3Y4Z5A6B7")
            .await
            .unwrap_err();
        let old = RunSessionError::Unavailable(base_dynamo_text(400, &reply).await);
        assert_eq!(
            start_verdict(&old),
            ham_core::lost_session::START_THROTTLED,
            "the base: {old}"
        );
        assert_eq!(start_verdict(&e), start_verdict(&old), "{code}: {e}");
        assert_short(&e.to_string());
    }
}

#[tokio::test]
async fn i1465_a_vcpu_limit_in_a_store_message_reads_no_capacity_as_on_base() {
    // The capacity words reach start_failure from any text of the failure; the short text keeps the message whole.
    let reply = error_body(
        "com.amazonaws.dynamodb.v20120810#InternalServerError",
        VCPU_MESSAGE,
    );
    let r = replay(500, J10, &reply);
    let e = ddb(&r)
        .get_run("01M4X3Q7R9S0V1W2X3Y4Z5A6B7")
        .await
        .unwrap_err();
    let old = RunSessionError::Unavailable(base_dynamo_text(500, &reply).await);
    assert_eq!(
        start_verdict(&e),
        ham_core::lost_session::START_NO_CAPACITY,
        "{e}"
    );
    assert_eq!(start_verdict(&e), start_verdict(&old));
    assert_eq!(e.to_string().matches(VCPU_MESSAGE).count(), 1, "{e}");
}

#[tokio::test]
async fn i1465_a_kms_refusal_stays_invalid_and_a_fault_keeps_its_status() {
    let r = replay(400, J11, &error_body("InvalidCiphertextException", "bad"));
    let e = kms(&r).decrypt("Y2lwaGVy", &ctx()).await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionInvalid");
    assert_eq!(e.to_string().matches("bad").count(), 1, "{e}");
    assert!(e.to_string().contains("InvalidCiphertextException"), "{e}");
    assert_short(&e.to_string());
    let r = replay(503, J11, "");
    let e = kms(&r).encrypt("t", &ctx()).await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable");
    assert!(e.to_string().contains("(HTTP 503)"), "{e}");
    assert_short(&e.to_string());
}

#[tokio::test]
async fn i1465_an_ssm_read_and_an_s3_read_read_the_short_form() {
    let r = replay(
        400,
        J11,
        &error_body(
            "AccessDeniedException",
            "not authorized to perform ssm:GetParameter",
        ),
    );
    let e = resolve_runtime_arn(&client!(aws_sdk_ssm, r), "/hamh/direct/worker-runtime-arn")
        .await
        .unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
    assert!(e.to_string().contains("AccessDeniedException"), "{e}");
    assert_eq!(e.to_string().matches("not authorized").count(), 1, "{e}");
    assert_short(&e.to_string());
    let r = replay(403, "application/xml", "");
    let b = S3Blobs {
        client: client!(aws_sdk_s3, r),
        bucket: "hamh-direct-harness-111122223333".into(),
    };
    let e = b.delete("runs/R1/x").await.unwrap_err();
    assert!(e.to_string().contains("(HTTP 403)"), "{e}");
    assert_short(&e.to_string());
}

#[tokio::test]
async fn i1465_the_generic_wrapper_takes_a_build_error_and_an_sdk_error() {
    let b = aws_sdk_dynamodb::types::Update::builder()
        .build()
        .unwrap_err();
    let text = context(b);
    assert!(text.contains("key"), "{text}");
    assert_short(&text);
    let r = replay(503, J10, "");
    let sdk = client!(aws_sdk_dynamodb, r)
        .get_item()
        .table_name("t")
        .key("PK", aws_sdk_dynamodb::types::AttributeValue::S("p".into()))
        .send()
        .await
        .unwrap_err();
    assert!(
        !context(&sdk).contains("HTTP"),
        "the generic wrapper keeps no status"
    );
    assert!(
        sdk_context(&sdk).contains("(HTTP 503)"),
        "{}",
        sdk_context(&sdk)
    );
}

/// The child of [`i1465_each_returned_error_prints_one_line_and_the_endpoint_one`]: a failed store read, a failed KMS call and a failed
/// endpoint read. Alone it only shows that they fail.
#[tokio::test]
async fn i1465_child_fails_a_store_read_a_kms_call_and_an_endpoint_read() {
    let r = replay(
        500,
        J10,
        &error_body(
            "com.amazonaws.dynamodb.v20120810#InternalServerError",
            "boom",
        ),
    );
    assert!(ddb(&r).get_run("01M4X3Q7R9S0V1W2X3Y4Z5A6B7").await.is_err());
    let r = replay(500, J11, &error_body("KMSInternalException", "down"));
    assert!(kms(&r).encrypt("t", &ctx()).await.is_err());
    let r = json10(vec![(
        500,
        &error_body("InternalServerException", "down for maintenance"),
    )]);
    assert!(agentcore(&r).endpoint(ARN, "live").await.is_err());
}

#[test]
fn i1465_each_returned_error_prints_one_line_and_the_endpoint_one() {
    let child = "i1465_error_text::i1465_child_fails_a_store_read_a_kms_call_and_an_endpoint_read";
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", child, "--nocapture", "--test-threads=1"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "the child failed: {stdout}");
    assert!(stdout.contains("1 passed"), "the child ran: {stdout}");
    let lines: Vec<Value> = stdout
        .lines()
        .filter_map(|l| {
            l.find('{')
                .and_then(|i| serde_json::from_str::<Value>(&l[i..]).ok())
        })
        .filter(|v| v["warning"].is_string())
        .collect();
    let aws: Vec<&Value> = lines
        .iter()
        .filter(|v| v["warning"] == json!("aws-error"))
        .collect();
    assert_eq!(
        aws.len(),
        2,
        "one aws-error line per store and KMS error: {stdout}"
    );
    for v in &aws {
        assert!(v["detail"].as_str().unwrap().contains("raw"), "{v}");
    }
    let endpoint: Vec<&Value> = lines
        .iter()
        .filter(|v| v["warning"] == json!("agentcore-error"))
        .collect();
    assert_eq!(
        endpoint.len(),
        1,
        "the endpoint read prints one line: {stdout}"
    );
    let detail = endpoint[0]["detail"].as_str().unwrap();
    assert!(
        detail.starts_with("GetAgentRuntimeEndpoint: ") && detail.contains("raw"),
        "the whole text: {detail}"
    );
}
