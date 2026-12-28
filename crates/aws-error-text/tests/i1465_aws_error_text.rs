//! Issue 1465: the one crate of the short text of an AWS SDK error (issue 1463's form, moved here so that every crate that shows an AWS
//! error to a person uses it): the messages of the error's chain, each once, the code kept, the HTTP status of a reply that carries no
//! modeled code, at most `MESSAGE_CHARS` characters, no debug view and nothing of the raw reply. `whole_text` keeps the whole text for the
//! log and `error_line` is the one shape of its log line. Real DynamoDB SDK errors over recorded HTTP exchanges; no network.

#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use aws_error_text::{MESSAGE_CHARS, error_line, error_text, sdk_error_text, whole_text};
use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use serde_json::{Value, json};

/// The value of the reply's request id header: it belongs to the raw reply, never to the words.
const REQUEST_ID: &str = "7e2b9c41-1465-4a0b-9d3e-0123456789ab";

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
            .body(SdkBody::from(body.to_string()))
            .unwrap(),
    )])
}

fn dynamo(r: &StaticReplayClient) -> aws_sdk_dynamodb::Client {
    use aws_sdk_dynamodb as sdk;
    sdk::Client::from_conf(
        sdk::Config::builder()
            .behavior_version_latest()
            .region(sdk::config::Region::new("us-west-2"))
            .credentials_provider(sdk::config::Credentials::for_tests())
            .retry_config(sdk::config::retry::RetryConfig::disabled())
            .http_client(r.clone())
            .build(),
    )
}

fn body(code: &str, message: &str) -> String {
    json!({"__type": code, "message": message}).to_string()
}

type GetError = aws_sdk_dynamodb::error::SdkError<
    aws_sdk_dynamodb::operation::get_item::GetItemError,
    aws_sdk_dynamodb::config::http::HttpResponse,
>;

/// The error of one GetItem whose reply is `status`, `content_type` and `body`.
async fn get_error(status: u16, content_type: &str, body: &str) -> GetError {
    let r = replay(status, content_type, body);
    dynamo(&r)
        .get_item()
        .table_name("hamh-direct-harness")
        .key(
            "PK",
            aws_sdk_dynamodb::types::AttributeValue::S("RUN#r".into()),
        )
        .send()
        .await
        .unwrap_err()
}

async fn json_error(status: u16, code: &str, message: &str) -> GetError {
    get_error(status, "application/x-amz-json-1.0", &body(code, message)).await
}

/// The words a person reads: no debug view, no header of the reply, at most `MESSAGE_CHARS` characters.
fn assert_short(text: &str) {
    assert_eq!(markers(text), Vec::<&str>::new(), "{text}");
    assert!(!text.contains(REQUEST_ID), "no header of the reply: {text}");
    assert!(text.chars().count() <= MESSAGE_CHARS, "{text}");
}

#[tokio::test]
async fn i1465_a_modeled_code_reads_its_shape_name_and_its_message_once() {
    let e = json_error(
        400,
        "ResourceNotFoundException",
        "Requested resource not found",
    )
    .await;
    let text = sdk_error_text(&e);
    assert_eq!(
        text,
        "service error: ResourceNotFoundException: Requested resource not found"
    );
    assert_eq!(
        text.matches("Requested resource not found").count(),
        1,
        "{text}"
    );
    assert_short(&text);
    // The generic form reads the same words, without a status.
    assert_eq!(error_text(&e), text);
}

#[tokio::test]
async fn i1465_an_unmodeled_400_keeps_its_code_and_no_status() {
    let e = json_error(400, "BrandNewException", "try later").await;
    let text = sdk_error_text(&e);
    assert_eq!(
        text,
        "service error: unhandled error (BrandNewException): try later"
    );
    assert_short(&text);
}

#[tokio::test]
async fn i1465_an_unmodeled_429_and_503_keep_their_status() {
    let e = json_error(429, "SlowDown", "please slow down").await;
    assert_eq!(
        sdk_error_text(&e),
        "service error (HTTP 429): unhandled error (SlowDown): please slow down; DynamoDB asked to slow down (too many requests at once); wait a minute, then try again"
    );
    let e = json_error(503, "BackendBusy", "try again soon").await;
    let text = sdk_error_text(&e);
    assert_eq!(
        text,
        "service error (HTTP 503): unhandled error (BackendBusy): try again soon"
    );
    assert_short(&text);
}

#[tokio::test]
async fn i1465_a_reply_with_no_code_keeps_its_status_for_an_empty_and_an_html_body() {
    let html = "<html><body><h1>Service Unavailable</h1></body></html>";
    for status in [429u16, 503] {
        for (content_type, reply) in [("application/x-amz-json-1.0", ""), ("text/html", html)] {
            let e = get_error(status, content_type, reply).await;
            let text = sdk_error_text(&e);
            assert!(
                text.contains(&format!("(HTTP {status})")),
                "{status} {content_type}: {text}"
            );
            assert!(!text.contains("<html>"), "no body of the reply: {text}");
            assert_short(&text);
            // The log keeps the reply.
            assert!(whole_text(&e).contains("raw"), "{}", whole_text(&e));
        }
    }
}

#[tokio::test]
async fn i1465_a_build_error_reads_its_words_with_no_status() {
    // A request that could not be built: no reply, so no status.
    let r = replay(200, "application/x-amz-json-1.0", "{}");
    let e = dynamo(&r).get_item().send().await.unwrap_err();
    let text = sdk_error_text(&e);
    assert!(!text.contains("HTTP"), "{text}");
    assert!(text.contains("table_name"), "the missing member: {text}");
    assert_short(&text);
    assert_eq!(r.actual_requests().count(), 0, "nothing was sent");
    // A builder's own error through the generic form.
    let b = aws_sdk_dynamodb::types::Put::builder().build().unwrap_err();
    let text = error_text(&b);
    assert!(text.contains("item was not specified"), "{text}");
    assert!(!text.contains("HTTP"), "{text}");
    assert_short(&text);
}

#[tokio::test]
async fn i1465_a_long_message_is_cut_and_keeps_its_code_and_its_status() {
    assert_eq!(MESSAGE_CHARS, 500);
    for unit in ["a", "é"] {
        let long = unit.repeat(3_000);
        let e = json_error(503, "BackendBusy", &long).await;
        let text = sdk_error_text(&e);
        assert_eq!(text.chars().count(), MESSAGE_CHARS, "{unit}");
        assert!(text.ends_with("..."), "{unit}: {text}");
        assert!(
            text.starts_with("service error (HTTP 503): unhandled error (BackendBusy): "),
            "{text}"
        );
        assert_short(&text);
        let e = json_error(400, "ResourceNotFoundException", &long).await;
        let text = sdk_error_text(&e);
        assert_eq!(text.chars().count(), MESSAGE_CHARS, "{unit}");
        assert!(text.ends_with("..."), "{unit}: {text}");
        assert!(
            text.starts_with("service error: ResourceNotFoundException: "),
            "{text}"
        );
        assert!(
            whole_text(&e).contains(&long),
            "the log keeps the whole message"
        );
    }
}

#[tokio::test]
async fn i1465_the_whole_text_holds_the_debug_view_and_the_line_is_one_json_line() {
    let e = json_error(
        400,
        "ResourceNotFoundException",
        "Requested resource not found",
    )
    .await;
    let whole = whole_text(&e);
    assert!(whole.contains("raw"), "{whole}");
    assert!(whole.contains("__type"), "the body of the reply: {whole}");
    assert!(
        whole.matches("Requested resource not found").count() > 1,
        "the debug view repeats the message: {whole}"
    );
    let line = error_line(&whole);
    assert!(!line.contains('\n'), "one line: {line}");
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["warning"], json!("aws-error"), "{line}");
    assert_eq!(v["detail"], json!(whole), "{line}");
    assert_eq!(v.as_object().unwrap().len(), 2, "{line}");
}
