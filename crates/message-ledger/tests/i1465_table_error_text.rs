//! Issue 1465: the DynamoDB table's errors read issue 1463's short form, from the crate `aws-error-text`: the messages of the chain once,
//! the code, the HTTP status of a reply with no modeled code, no debug view and nothing of the raw reply. A ValidationException is told by
//! its code (not by the text), a contended write, which callers retry, writes no log line, and every other error writes one `aws-error`
//! line with the whole text to the function's log (standard output). Recorded exchanges; no network.

#![allow(clippy::unwrap_used)]

use aws_error_text::MESSAGE_CHARS;
use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use message_ledger::dynamo::DynamoTable;
use message_ledger::table::{Item, PK, SK, Table, TableError, WriteOp};
use serde_json::{Value, json};

/// The value of the reply's request id header: it belongs to the raw reply, never to the words.
const REQUEST_ID: &str = "3c51e0a2-1465-4d2b-8f7e-0123456789ab";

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

fn replay(status: u16, headers: &[(&str, &str)], body: &str) -> StaticReplayClient {
    let mut response = http::Response::builder()
        .status(status)
        .header("content-type", "application/x-amz-json-1.0")
        .header("x-amzn-requestid", REQUEST_ID);
    for (k, v) in headers {
        response = response.header(*k, *v);
    }
    StaticReplayClient::new(vec![ReplayEvent::new(
        http::Request::builder()
            .uri("https://example.invalid/")
            .body(SdkBody::empty())
            .unwrap(),
        response.body(SdkBody::from(body.to_string())).unwrap(),
    )])
}

fn client(r: &StaticReplayClient) -> aws_sdk_dynamodb::Client {
    use aws_sdk_dynamodb as sdk;
    sdk::Client::from_conf(
        sdk::Config::builder()
            .behavior_version_latest()
            .region(sdk::config::Region::new("us-east-1"))
            .credentials_provider(sdk::config::Credentials::for_tests())
            .retry_config(sdk::config::retry::RetryConfig::disabled())
            .http_client(r.clone())
            .build(),
    )
}

fn table(r: &StaticReplayClient) -> DynamoTable {
    DynamoTable::new(client(r), "hamh-direct-harness")
}

fn body(code: &str, message: &str) -> String {
    json!({"__type": code, "message": message}).to_string()
}

fn one_put() -> Vec<WriteOp> {
    let mut item = Item::new();
    item.insert(PK.into(), json!("RUN#r"));
    item.insert(SK.into(), json!("MSG#1"));
    vec![WriteOp::Put { item, cond: None }]
}

fn words(e: &TableError) -> String {
    match e {
        TableError::Invalid(m) | TableError::Contended(m) | TableError::Unavailable(m) => m.clone(),
        TableError::ConditionFailed { .. } => String::new(),
    }
}

fn assert_short(text: &str) {
    assert_eq!(markers(text), Vec::<&str>::new(), "{text}");
    assert!(!text.contains(REQUEST_ID), "no header of the reply: {text}");
    assert!(text.chars().count() <= MESSAGE_CHARS, "{text}");
}

/// The text the base built for the transaction's error of the same reply (`DisplayErrorContext`), which its reader judged.
async fn base_text(status: u16, headers: &[(&str, &str)], reply: &str) -> String {
    use aws_sdk_dynamodb::types::{AttributeValue, Put, TransactWriteItem};
    let r = replay(status, headers, reply);
    let put = Put::builder()
        .table_name("hamh-direct-harness")
        .item("PK", AttributeValue::S("RUN#r".into()))
        .build()
        .unwrap();
    let e = client(&r)
        .transact_write_items()
        .transact_items(TransactWriteItem::builder().put(put).build())
        .send()
        .await
        .unwrap_err();
    aws_sdk_dynamodb::error::DisplayErrorContext(&e).to_string()
}

/// The `aws-error` lines the child test `child` of this file printed on standard output, run alone in a process of its own.
fn error_lines_of(child: &str) -> Vec<Value> {
    let name = format!("i1465_table_error_text::{child}");
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--nocapture", "--test-threads=1"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "the child failed: {stdout}");
    assert!(stdout.contains("1 passed"), "the child ran: {stdout}");
    stdout
        .lines()
        .filter_map(|l| {
            l.find('{')
                .and_then(|i| serde_json::from_str::<Value>(&l[i..]).ok())
        })
        .filter(|v| v["warning"] == json!("aws-error"))
        .collect()
}

#[tokio::test]
async fn i1465_a_get_error_reads_its_message_once_with_no_raw_reply() {
    let r = replay(
        400,
        &[],
        &body(
            "com.amazonaws.dynamodb.v20120810#ResourceNotFoundException",
            "Requested resource not found",
        ),
    );
    let e = table(&r).get("RUN#r", "MSGCTL").await.unwrap_err();
    assert!(matches!(e, TableError::Unavailable(_)), "{e:?}");
    let text = words(&e);
    assert_eq!(
        text,
        "service error: ResourceNotFoundException: Requested resource not found"
    );
    assert_eq!(text.matches("Requested resource not found").count(), 1);
    assert_short(&text);
}

#[tokio::test]
async fn i1465_a_query_error_with_no_code_keeps_its_status() {
    let r = replay(503, &[], "");
    let e = table(&r).query("RUN#r", "MSG#").await.unwrap_err();
    let text = words(&e);
    assert!(text.contains("(HTTP 503)"), "{text}");
    assert_short(&text);
}

#[tokio::test]
async fn i1465_a_validation_error_is_invalid_by_its_code_as_on_base() {
    let reply = body(
        "com.amazon.coral.validate#ValidationException",
        "Item size has exceeded the maximum allowed size",
    );
    // The base's verdict came from its text, which named the code.
    assert!(
        base_text(400, &[], &reply)
            .await
            .contains("ValidationException")
    );
    let r = replay(400, &[], &reply);
    let e = table(&r).transact(one_put()).await.unwrap_err();
    assert!(matches!(e, TableError::Invalid(_)), "{e:?}");
    let text = words(&e);
    assert_eq!(
        text.matches("Item size has exceeded the maximum allowed size")
            .count(),
        1,
        "{text}"
    );
    assert_short(&text);
}

#[tokio::test]
async fn i1465_a_header_that_names_validation_makes_no_invalid() {
    // Only a header of the reply holds the word: the base read it in the debug view and called the write invalid; the code says otherwise.
    let header = [("x-amzn-errortype-note", "ValidationException")];
    let reply = body(
        "com.amazonaws.dynamodb.v20120810#InternalServerError",
        "boom",
    );
    let base = base_text(500, &header, &reply).await;
    assert!(base.contains("ValidationException"), "{base}");
    let r = replay(500, &header, &reply);
    let e = table(&r).transact(one_put()).await.unwrap_err();
    assert!(matches!(e, TableError::Unavailable(_)), "{e:?}");
    assert!(!words(&e).contains("ValidationException"), "{e:?}");
}

/// Issue 1525: a throttle is no contention: the client has repeated it, so the ledger makes no further round.
#[tokio::test]
async fn i1465_a_contended_write_stays_contended_and_a_throttled_one_is_unavailable() {
    for (code, contended) in [
        ("ProvisionedThroughputExceededException", false),
        ("RequestLimitExceeded", false),
        ("TransactionInProgressException", true),
    ] {
        let reply = body(
            &format!("com.amazonaws.dynamodb.v20120810#{code}"),
            "slow down",
        );
        let r = replay(400, &[], &reply);
        let e = table(&r).transact(one_put()).await.unwrap_err();
        assert_eq!(
            matches!(e, TableError::Contended(_)),
            contended,
            "{code}: {e:?}"
        );
        let text = words(&e);
        assert!(text.contains(code), "{text}");
        assert_eq!(text.contains("asked to slow down"), !contended, "{text}");
        assert_short(&text);
    }
}

/// The child of [`i1465_each_returned_error_prints_one_line_and_a_contended_one_none`]: a failed get, a failed transaction and a
/// contended transaction. Alone it only shows that they fail.
#[tokio::test]
async fn i1465_child_fails_a_get_a_write_and_a_contended_write() {
    let fault = body(
        "com.amazonaws.dynamodb.v20120810#InternalServerError",
        "boom",
    );
    let r = replay(500, &[], &fault);
    assert!(table(&r).get("RUN#r", "MSGCTL").await.is_err());
    let r = replay(500, &[], &fault);
    assert!(table(&r).transact(one_put()).await.is_err());
    let busy = body(
        "com.amazonaws.dynamodb.v20120810#TransactionInProgressException",
        "slow down",
    );
    let r = replay(400, &[], &busy);
    assert!(matches!(
        table(&r).transact(one_put()).await,
        Err(TableError::Contended(_))
    ));
}

#[test]
fn i1465_each_returned_error_prints_one_line_and_a_contended_one_none() {
    let lines = error_lines_of("i1465_child_fails_a_get_a_write_and_a_contended_write");
    assert_eq!(
        lines.len(),
        2,
        "one line per error, none for the contended one: {lines:?}"
    );
    for v in &lines {
        let detail = v["detail"].as_str().unwrap();
        assert!(
            detail.contains("raw") && detail.contains("__type"),
            "the whole text: {detail}"
        );
        assert!(
            !detail.contains("ProvisionedThroughputExceeded"),
            "{detail}"
        );
        assert_eq!(v.as_object().unwrap().len(), 2, "{v}");
    }
}
