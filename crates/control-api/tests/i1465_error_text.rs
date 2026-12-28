//! Issue 1465: control-api's AWS errors read issue 1463's short form, from the crate `aws-error-text`: an API answer's reason and the
//! limits' reasons name the messages of the chain once, the code, the HTTP status of a reply with no modeled code, and nothing of the raw
//! reply or the SDK's debug view. CloudWatch's arms keep their verdict, the client words that `ham` reads are still found, and each
//! returned error prints one `aws-error` line with the whole text on standard output. Recorded exchanges; no network.
#![allow(clippy::unwrap_used)]

use aws_error_text::MESSAGE_CHARS;
use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use control_api::aws::{DynamoStore, SfnExecution, sdk_unavailable, unavailable};
use control_api::handler::{Execution, Store, StoreError};
use control_api::quota::QuotaRead;
use control_api::stage_values::{DynamoLockItem, LockItem};
use serde_json::{Value, json};

/// The value of the reply's request id header: it belongs to the raw reply, never to the words.
const REQUEST_ID: &str = "b27c4e95-1465-4a6d-8e3f-0123456789ab";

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
    assert!(text.chars().count() <= MESSAGE_CHARS + 40, "{text}");
}

fn replay(responses: Vec<(u16, &'static str, Vec<u8>)>) -> StaticReplayClient {
    StaticReplayClient::new(
        responses
            .into_iter()
            .map(|(status, content, body)| {
                ReplayEvent::new(
                    http::Request::builder()
                        .uri("https://example.invalid/")
                        .body(SdkBody::empty())
                        .unwrap(),
                    http::Response::builder()
                        .status(status)
                        .header("content-type", content)
                        .header("smithy-protocol", "rpc-v2-cbor")
                        .header("x-amzn-requestid", REQUEST_ID)
                        .body(SdkBody::from(body))
                        .unwrap(),
                )
            })
            .collect(),
    )
}

const J10: &str = "application/x-amz-json-1.0";
const J11: &str = "application/x-amz-json-1.1";

fn json_error(
    status: u16,
    content: &'static str,
    ty: &str,
    message: &str,
) -> (u16, &'static str, Vec<u8>) {
    (
        status,
        content,
        json!({"__type": ty, "message": message})
            .to_string()
            .into_bytes(),
    )
}

fn metric_error(status: u16, ty: &str) -> (u16, &'static str, Vec<u8>) {
    let mut e = aws_smithy_cbor::Encoder::new(Vec::new());
    e.begin_map()
        .str("__type")
        .str(ty)
        .str("message")
        .str("stand-in")
        .end();
    (status, "application/cbor", e.into_writer())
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

fn execution(
    sfn: &StaticReplayClient,
    ssm: &StaticReplayClient,
    metrics: Option<&StaticReplayClient>,
) -> SfnExecution {
    SfnExecution {
        client: client!(aws_sdk_sfn, sfn),
        state_machine_arn: "arn:aws:states:us-west-2:111122223333:stateMachine:hamh-direct-run"
            .into(),
        ssm: client!(aws_sdk_ssm, ssm),
        quotas: client!(aws_sdk_servicequotas, replay(vec![])),
        metrics: metrics.map(|m| client!(aws_sdk_cloudwatch, m)),
        deployment_prefix: "/hamh/direct".into(),
        helper: None,
        gateway: None,
    }
}

fn ddb(r: &StaticReplayClient) -> DynamoStore {
    DynamoStore {
        client: client!(aws_sdk_dynamodb, r),
        table: "hamh-direct-harness".into(),
    }
}

fn words(e: &StoreError) -> String {
    match e {
        StoreError::Unavailable(m) | StoreError::NotSetUp(m) | StoreError::Refused(m) => m.clone(),
        other => other.to_string(),
    }
}

/// The reason of a CloudWatch read that got no answer, as the base built it (`DisplayErrorContext`) and as it is built now.
fn unread(q: QuotaRead) -> String {
    match q {
        QuotaRead::Unread(why) => why,
        other => panic!("not unread: {other:?}"),
    }
}

#[tokio::test]
async fn i1465_a_store_read_answers_its_message_once_with_no_raw_reply() {
    let r = replay(vec![json_error(
        400,
        J10,
        "com.amazonaws.dynamodb.v20120810#ResourceNotFoundException",
        "Requested resource not found",
    )]);
    let e = ddb(&r).get_run("R1").await.unwrap_err();
    assert!(matches!(e, StoreError::Unavailable(_)), "{e:?}");
    assert_eq!(
        words(&e),
        "service error: ResourceNotFoundException: Requested resource not found"
    );
    assert_short(&words(&e));
}

#[tokio::test]
async fn i1465_a_store_read_with_no_code_keeps_its_status() {
    let r = replay(vec![(503, J10, Vec::new())]);
    let e = ddb(&r).get_run("R1").await.unwrap_err();
    assert!(words(&e).contains("(HTTP 503)"), "{e:?}");
    assert_short(&words(&e));
}

#[tokio::test]
async fn i1465_a_refused_queue_write_names_access_denied_once() {
    // `ham` reads "AccessDeniedException" in the server's words (crates/ham/tests/aws_cli_profiles.rs:481,
    // crates/ham/tests/i1212_quota_views.rs:293).
    let r = replay(vec![json_error(
        400,
        J10,
        "AccessDeniedException",
        "not authorized to perform dynamodb:UpdateItem",
    )]);
    let e = ddb(&r).queue_for_update("R1").await.unwrap_err();
    assert!(matches!(e, StoreError::NotSetUp(_)), "{e:?}");
    let text = words(&e);
    assert!(text.contains("AccessDeniedException"), "{text}");
    assert_eq!(text.matches("not authorized").count(), 1, "{text}");
    assert_short(&text);
}

#[tokio::test]
async fn i1465_a_refused_ssm_read_is_not_set_up_with_its_code() {
    let ssm = replay(vec![json_error(
        400,
        J11,
        "AccessDeniedException",
        "not authorized to perform ssm:GetParameter",
    )]);
    let x = execution(&replay(vec![]), &ssm, None);
    let e = x.instances_available().await.unwrap_err();
    assert!(matches!(e, StoreError::NotSetUp(_)), "{e:?}");
    let text = words(&e);
    assert!(text.contains("AccessDeniedException"), "{text}");
    assert_eq!(text.matches("not authorized").count(), 1, "{text}");
    assert_short(&text);
}

#[tokio::test]
async fn i1465_a_refused_start_is_refused_with_its_message_once() {
    let sfn = replay(vec![json_error(
        400,
        J10,
        "ExecutionLimitExceeded",
        "too many executions",
    )]);
    let x = execution(&sfn, &replay(vec![]), None);
    let e = x
        .start("01M4X3Q7R9S0V1W2X3Y4Z5A6B7", &json!({}))
        .await
        .unwrap_err();
    assert!(matches!(e, StoreError::Refused(_)), "{e:?}");
    let text = words(&e);
    assert_eq!(
        text,
        "service error: ExecutionLimitExceeded: too many executions"
    );
    assert_short(&text);
}

#[tokio::test]
async fn i1465_cloudwatchs_arms_keep_their_verdict_and_no_answer_reads_the_short_form() {
    // The arms with a code read the code, as before; the arm with none read the whole text and now reads the short one.
    let m = replay(vec![
        metric_error(400, "AccessDenied"),
        metric_error(400, "Throttling"),
        metric_error(400, "InvalidParameterValue"),
        (503, "application/cbor", Vec::new()),
    ]);
    let x = execution(&replay(vec![]), &replay(vec![]), Some(&m));
    let denied = unread(x.tpm_use("us-east-1", "m", 15).await);
    assert_eq!(
        denied,
        "CloudWatch refused the read: the stage's role lacks cloudwatch:GetMetricData (AccessDenied)"
    );
    assert_eq!(
        unread(x.tpm_use("us-east-1", "m", 15).await),
        "CloudWatch asked to slow down (too many requests at once); wait a minute, then try again"
    );
    assert_eq!(
        unread(x.tpm_use("us-east-1", "m", 15).await),
        "CloudWatch refused the read (InvalidParameterValue)"
    );
    let none = unread(x.tpm_use("us-east-1", "m", 15).await);
    assert!(none.starts_with("no answer from CloudWatch: "), "{none}");
    assert!(none.contains("(HTTP 503)"), "{none}");
    assert_short(&none);
}

#[tokio::test]
async fn i1465_a_lock_item_read_that_fails_reads_the_short_form() {
    let r = replay(vec![json_error(
        400,
        J10,
        "com.amazonaws.dynamodb.v20120810#ResourceNotFoundException",
        "Requested resource not found",
    )]);
    let item = DynamoLockItem {
        client: client!(aws_sdk_dynamodb, r),
        table: "hamh-direct-harness".into(),
    };
    let e = item.read().await.unwrap_err();
    assert!(matches!(e, StoreError::NotSetUp(_)), "{e:?}");
    assert_eq!(
        words(&e),
        "service error: ResourceNotFoundException: Requested resource not found"
    );
    let r = replay(vec![(500, J10, Vec::new())]);
    let item = DynamoLockItem {
        client: client!(aws_sdk_dynamodb, r),
        table: "hamh-direct-harness".into(),
    };
    let e = item.read().await.unwrap_err();
    assert!(matches!(e, StoreError::Unavailable(_)), "{e:?}");
    assert!(words(&e).contains("(HTTP 500)"), "{e:?}");
    assert_short(&words(&e));
}

#[tokio::test]
async fn i1465_the_generic_wrapper_takes_a_build_error_and_an_sdk_error() {
    let b = aws_sdk_dynamodb::types::Put::builder().build().unwrap_err();
    let e = unavailable(b);
    assert!(words(&e).contains("item"), "{e:?}");
    assert_short(&words(&e));
    let r = replay(vec![(503, J10, Vec::new())]);
    let sdk = client!(aws_sdk_dynamodb, r)
        .get_item()
        .table_name("t")
        .key("PK", aws_sdk_dynamodb::types::AttributeValue::S("p".into()))
        .send()
        .await
        .unwrap_err();
    assert!(!words(&unavailable(&sdk)).contains("HTTP"), "no status");
    assert!(words(&sdk_unavailable(&sdk)).contains("(HTTP 503)"));
}

/// The child of [`i1465_each_returned_error_prints_one_line_of_the_whole_text`]: a failed store read and a refused SSM read. Alone it only
/// shows that both fail.
#[tokio::test]
async fn i1465_child_fails_a_store_read_and_an_ssm_read() {
    let r = replay(vec![json_error(
        400,
        J10,
        "ResourceNotFoundException",
        "gone",
    )]);
    assert!(ddb(&r).get_run("R1").await.is_err());
    let ssm = replay(vec![json_error(400, J11, "AccessDeniedException", "no")]);
    let x = execution(&replay(vec![]), &ssm, None);
    assert!(x.instances_available().await.is_err());
}

#[test]
fn i1465_each_returned_error_prints_one_line_of_the_whole_text() {
    let child = "i1465_error_text::i1465_child_fails_a_store_read_and_an_ssm_read";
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
    for v in &lines {
        assert!(v["detail"].as_str().unwrap().contains("raw"), "{v}");
    }
}

fn s3(r: &StaticReplayClient) -> control_api::aws::S3Blobs {
    control_api::aws::S3Blobs {
        client: aws_sdk_s3::Client::from_conf(
            aws_sdk_s3::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_s3::config::Region::new("us-east-1"))
                .credentials_provider(aws_sdk_s3::config::Credentials::for_tests())
                .retry_config(aws_sdk_s3::config::retry::RetryConfig::disabled())
                .http_client(r.clone())
                .force_path_style(true)
                .build(),
        ),
        bucket: "hamh-direct-harness-111122223333".into(),
        credentials: None,
        signer: None,
    }
}

fn s3_denied() -> (u16, &'static str, Vec<u8>) {
    (
        403,
        "application/xml",
        b"<Error><Code>AccessDenied</Code><Message>Access Denied</Message></Error>".to_vec(),
    )
}

/// The child of [`i1465_a_refusal_that_is_returned_prints_one_line_and_one_that_is_dropped_none`]: a refused ranged read, whose refusal
/// the answer carries, then a refused read of a named version, which the caller drops (no object). Alone it shows the two verdicts.
#[tokio::test]
async fn i1465_child_reads_a_refused_prefix_and_a_refused_version() {
    use control_api::handler::Blobs;
    let r = replay(vec![s3_denied()]);
    let e = s3(&r)
        .read_prefix("runs/R1/input/request.json", 64)
        .await
        .unwrap_err();
    assert!(matches!(e, StoreError::Unavailable(_)), "{e:?}");
    assert!(words(&e).contains("AccessDenied"), "{e:?}");
    assert_short(&words(&e));
    println!("I1465-SPLIT");
    let r = replay(vec![s3_denied()]);
    let got = s3(&r)
        .read_prefix_version("runs/R1/snapshot/latest.bundle", "v1", 64)
        .await
        .unwrap();
    assert!(got.is_none(), "a refused version is no object");
}

#[test]
fn i1465_a_refusal_that_is_returned_prints_one_line_and_one_that_is_dropped_none() {
    let child = "i1465_error_text::i1465_child_reads_a_refused_prefix_and_a_refused_version";
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", child, "--nocapture", "--test-threads=1"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "the child failed: {stdout}");
    assert!(stdout.contains("1 passed"), "the child ran: {stdout}");
    let (returned, dropped) = stdout.split_once("I1465-SPLIT").unwrap();
    let count = |part: &str| {
        part.lines()
            .filter_map(|l| {
                l.find('{')
                    .and_then(|i| serde_json::from_str::<Value>(&l[i..]).ok())
            })
            .filter(|v| v["warning"] == json!("aws-error"))
            .count()
    };
    assert_eq!(count(returned), 1, "the returned refusal: {returned}");
    assert_eq!(count(dropped), 0, "the dropped refusal: {dropped}");
}

/// The words the clients read in a server's text (copied, not imported; ham and ham-core are not changed by issue 1465) are still found
/// in the short form of the same reply: crates/ham-core/tests/b814_sharing_switch.rs:302 ("ValidationException"),
/// crates/ham/tests/aws_cli_profiles.rs:481 and crates/ham/tests/i1212_quota_views.rs:293 ("AccessDeniedException"),
/// crates/ham/tests/i1146_upload_start.rs:556 ("NotFound").
#[tokio::test]
async fn i1465_the_words_the_clients_read_are_in_the_short_text() {
    for (code, word) in [
        ("ValidationException", "ValidationException"),
        ("AccessDeniedException", "AccessDeniedException"),
        (
            "com.amazonaws.dynamodb.v20120810#ResourceNotFoundException",
            "NotFound",
        ),
    ] {
        let r = replay(vec![json_error(400, J10, code, "stand-in words")]);
        let e = ddb(&r).get_run("R1").await.unwrap_err();
        let text = words(&e);
        assert!(text.contains(word), "{word}: {text}");
        assert_eq!(text.matches("stand-in words").count(), 1, "{text}");
        assert_short(&text);
    }
}
