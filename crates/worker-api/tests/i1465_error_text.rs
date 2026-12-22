//! Issue 1465: worker-api's AWS errors read issue 1463's short form, from the crate `aws-error-text`: the STS mint names the STS code and
//! its message once, the KMS and Step Functions callbacks name their codes, a reply with no code keeps its HTTP status, and nothing of the
//! raw reply or the SDK's debug view reaches the text; each returned error prints one `aws-error` line with the whole text on the
//! function's log (standard output). Recorded exchanges; no network.

#![allow(clippy::unwrap_used)]

use aws_error_text::MESSAGE_CHARS;
use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use serde_json::{Value, json};
use worker_api::aws::{SfnCallbacks, StsMinter, context_error, sdk_context_error};
use worker_api::creds::MintPlan;
use worker_api::handler::{CallbackError, Callbacks, Minter, TokenContext};

/// The value of the reply's request id header: it belongs to the raw reply, never to the words.
const REQUEST_ID: &str = "9a4f2d17-1465-4c3e-b1a0-0123456789ab";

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
    assert!(text.chars().count() <= MESSAGE_CHARS + 20, "{text}");
}

fn replay(responses: Vec<(u16, &str, String)>) -> StaticReplayClient {
    StaticReplayClient::new(
        responses
            .into_iter()
            .map(|(status, content_type, body)| {
                ReplayEvent::new(
                    http::Request::builder()
                        .uri("https://example.invalid/")
                        .body(SdkBody::empty())
                        .unwrap(),
                    http::Response::builder()
                        .status(status)
                        .header("content-type", content_type)
                        .header("x-amzn-requestid", REQUEST_ID)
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
                .region($sdk::config::Region::new("us-west-2"))
                .credentials_provider($sdk::config::Credentials::for_tests())
                .retry_config($sdk::config::retry::RetryConfig::disabled())
                .http_client($replay.clone())
                .build(),
        )
    };
}

const J11: &str = "application/x-amz-json-1.1";
const J10: &str = "application/x-amz-json-1.0";

fn json_body(code: &str, message: &str) -> String {
    json!({"__type": code, "message": message}).to_string()
}

const MINT_DENIED: &str = "User: arn:aws:sts::111122223333:assumed-role/Admin/op is not authorized to perform: sts:SetSourceIdentity";

fn sts_denied_xml() -> String {
    format!(
        "<ErrorResponse xmlns=\"https://sts.amazonaws.com/doc/2011-06-15/\">\n  <Error><Type>Sender</Type><Code>AccessDenied</Code>\
         <Message>{MINT_DENIED}</Message></Error>\n  <RequestId>{REQUEST_ID}</RequestId>\n</ErrorResponse>"
    )
}

fn minter(r: &StaticReplayClient) -> StsMinter {
    StsMinter {
        client: client!(aws_sdk_sts, r),
        role_arn: "arn:aws:iam::111122223333:role/hamh-direct-harness-worker-session".into(),
    }
}

fn plan() -> MintPlan {
    MintPlan {
        role_session_name: "R1.a1".into(),
        source_identity: "a1".into(),
        tags: vec![("run".into(), "R1".into())],
        session_policy: "{\"Version\":\"2012-10-17\"}".into(),
        duration_seconds: 3600,
    }
}

fn callbacks(kms: &StaticReplayClient, sfn: &StaticReplayClient) -> SfnCallbacks {
    SfnCallbacks {
        kms: client!(aws_sdk_kms, kms),
        sfn: client!(aws_sdk_sfn, sfn),
    }
}

fn ctx() -> TokenContext {
    TokenContext {
        run_id: "R1".into(),
        agent_id: "a1".into(),
        turn: 2,
    }
}

fn words(e: &CallbackError) -> String {
    match e {
        CallbackError::Closed(m) | CallbackError::Unavailable(m) => m.clone(),
    }
}

const PLAIN: &str = r#"{"Plaintext": "dG9rLTE=", "KeyId": "k"}"#;

#[tokio::test]
async fn i1465_a_refused_mint_names_the_sts_code_and_its_message_once() {
    let r = replay(vec![(403, "text/xml", sts_denied_xml())]);
    let e = minter(&r).mint(&plan()).await.unwrap_err();
    // The base's verdict: the text names the STS code and its message ("service error" alone does not). AssumeRole models no
    // AccessDenied, so the code reads in the unmodeled form.
    assert!(e.0.contains("AccessDenied"), "{e:?}");
    assert!(e.0.contains("sts:SetSourceIdentity"), "{e:?}");
    assert_eq!(e.0.matches(MINT_DENIED).count(), 1, "{e:?}");
    assert_eq!(
        e.0,
        format!("service error: unhandled error (AccessDenied): {MINT_DENIED}")
    );
    assert_short(&e.0);
}

#[tokio::test]
async fn i1465_a_mint_with_no_code_keeps_its_status() {
    let r = replay(vec![(503, "text/xml", String::new())]);
    let e = minter(&r).mint(&plan()).await.unwrap_err();
    assert!(e.0.contains("(HTTP 503)"), "{e:?}");
    assert_short(&e.0);
}

#[tokio::test]
async fn i1465_a_kms_refusal_is_closed_and_names_its_code_once() {
    let kms = replay(vec![(
        400,
        J11,
        json_body("InvalidCiphertextException", "context mismatch"),
    )]);
    let e = callbacks(&kms, &replay(vec![]))
        .turn_alive("Y2lwaGVy", &ctx())
        .await
        .unwrap_err();
    assert!(matches!(e, CallbackError::Closed(_)), "{e:?}");
    assert_eq!(
        words(&e),
        "service error: InvalidCiphertextException: context mismatch"
    );
    assert_short(&words(&e));
}

#[tokio::test]
async fn i1465_a_closed_task_and_a_fault_keep_their_verdict() {
    let kms = replay(vec![(200, J11, PLAIN.into()), (200, J11, PLAIN.into())]);
    let sfn = replay(vec![
        (400, J10, json_body("TaskTimedOut", "Task Timed Out")),
        (503, J10, String::new()),
    ]);
    let c = callbacks(&kms, &sfn);
    let e = c.turn_done("Y2lwaGVy", &ctx(), "{}").await.unwrap_err();
    assert!(matches!(e, CallbackError::Closed(_)), "{e:?}");
    assert_eq!(words(&e), "service error: TaskTimedOut: Task Timed Out");
    let e = c.turn_alive("Y2lwaGVy", &ctx()).await.unwrap_err();
    assert!(matches!(e, CallbackError::Unavailable(_)), "{e:?}");
    assert!(words(&e).contains("(HTTP 503)"), "{e:?}");
    assert_short(&words(&e));
}

#[tokio::test]
async fn i1465_the_generic_wrapper_takes_a_build_error_and_an_sdk_error() {
    // A builder's own error: no reply, so no status.
    let b = aws_sdk_sts::types::Tag::builder().build().unwrap_err();
    let text = context_error(b);
    assert!(text.contains("key"), "{text}");
    assert_short(&text);
    let kms = replay(vec![(
        400,
        J11,
        json_body("IncorrectKeyException", "wrong key"),
    )]);
    let e = client!(aws_sdk_kms, kms)
        .decrypt()
        .ciphertext_blob(aws_sdk_kms::primitives::Blob::new(b"x".to_vec()))
        .send()
        .await
        .unwrap_err();
    // The generic wrapper keeps no status; the SDK wrapper keeps it when the reply names no code.
    assert_eq!(
        context_error(&e),
        "service error: IncorrectKeyException: wrong key"
    );
    assert_eq!(sdk_context_error(&e), context_error(&e));
    assert_short(&context_error(&e));
}

/// The child of [`i1465_each_returned_error_prints_one_line_of_the_whole_text`]: a refused mint and a callback whose token does not
/// decrypt. Alone it only shows that both fail.
#[tokio::test]
async fn i1465_child_fails_a_mint_and_a_callback() {
    let r = replay(vec![(403, "text/xml", sts_denied_xml())]);
    assert!(minter(&r).mint(&plan()).await.is_err());
    let kms = replay(vec![(
        400,
        J11,
        json_body("InvalidCiphertextException", "context mismatch"),
    )]);
    assert!(
        callbacks(&kms, &replay(vec![]))
            .turn_alive("Y2lwaGVy", &ctx())
            .await
            .is_err()
    );
}

#[test]
fn i1465_each_returned_error_prints_one_line_of_the_whole_text() {
    let child = "i1465_error_text::i1465_child_fails_a_mint_and_a_callback";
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
        .filter(|v| v["warning"] == json!("aws-error"))
        .collect();
    assert_eq!(lines.len(), 2, "one line per error: {stdout}");
    let details: Vec<&str> = lines
        .iter()
        .map(|v| v["detail"].as_str().unwrap())
        .collect();
    assert!(
        details[0].contains("raw") && details[0].matches(MINT_DENIED).count() > 1,
        "the whole text of the mint: {}",
        details[0]
    );
    assert!(
        details[1].contains("raw") && details[1].contains("InvalidCiphertextException"),
        "the whole text of the callback: {}",
        details[1]
    );
}

/// The events of the chunk writes below: three events of agent `a1` of run `R1`.
fn chunk_events() -> Vec<harness_protocol::envelope::Envelope> {
    use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
    (1..=3u64)
        .map(|i| Envelope {
            schema_version: 1,
            event_id: format!("01M3B8X7YK{i:016}"),
            run_id: "R1".into(),
            task_id: None,
            agent_id: Some("a1".into()),
            seq: i,
            ts: "2026-12-21T04:00:00Z".into(),
            event_type: EventType::TurnProgress,
            authority: Authority::Agent,
            payload: Payload::Inline {
                value: json!({ "i": i }),
            },
        })
        .collect()
}

/// The words of a refused chunk write of the event append point: the DynamoDB stand-in of `i309_support`
/// answers the first `TransactWriteItems` with `answer`.
async fn refused_chunk_write(answer: Value) -> String {
    use crate::i309_support::{Fake, Hook};
    use worker_api::handler::{Store, StoreError};
    let fake = Fake::new();
    let mut first = true;
    fake.hook(move |op, _, _| {
        if op == "TransactWriteItems" && first {
            first = false;
            return Hook::Answer(400, answer.clone());
        }
        Hook::Pass
    });
    let store = worker_api::aws::DynamoStore {
        client: fake.client(),
        table: "hamh-live-harness".into(),
    };
    match store.put_events("R1", "a1", &chunk_events()).await {
        Err(StoreError::Unavailable(m)) => m,
        other => panic!("a refused chunk write is Unavailable: {other:?}"),
    }
}

#[tokio::test]
async fn i1465_a_refused_chunk_write_that_is_no_cancellation_reads_the_short_form() {
    let m = refused_chunk_write(json!({
        "__type": "com.amazonaws.dynamodb.v20120810#ThrottlingException",
        "message": "Rate of requests exceeds the allowed throughput"
    }))
    .await;
    assert!(m.contains("ThrottlingException"), "{m}");
    assert_eq!(
        m.matches("Rate of requests exceeds the allowed throughput")
            .count(),
        1,
        "{m}"
    );
    assert_short(&m);
}

#[tokio::test]
async fn i1465_a_cancelled_chunk_write_whose_reasons_are_no_stored_event_reads_the_short_form() {
    // Reasons that do not fit the chunk (one for four actions) are `Cancelled::Other`: the error it is.
    let m = refused_chunk_write(json!({
        "__type": "com.amazonaws.dynamodb.v20120810#TransactionCanceledException",
        "message": "Transaction cancelled, please refer cancellation reasons for specific reasons [TransactionConflict]",
        "CancellationReasons": [{"Code": "TransactionConflict", "Message": "Transaction is ongoing for the item"}]
    }))
    .await;
    assert!(m.contains("TransactionCanceledException"), "{m}");
    assert_short(&m);
}
