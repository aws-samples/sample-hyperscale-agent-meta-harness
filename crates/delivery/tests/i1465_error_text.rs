//! Issue 1465: delivery's AWS errors read issue 1463's short form, from the crate `aws-error-text`: the messages of the chain once, the
//! code, the HTTP status of a reply with no modeled code, no debug view and nothing of the raw reply. The readers keep the base's verdict:
//! S3's AccessDenied stays `AccessDenied` (a 403 with no body is `Unavailable` with "(HTTP 403)"), CodeCommit's permanent and throttle
//! arms are as before, and a message that quotes a throttle's words is still no throttle. Each returned error prints one `aws-error` line
//! with the whole text on standard error. Recorded exchanges through the real adapters; no network.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use aws_error_text::MESSAGE_CHARS;
use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use delivery::aws::{CodeCommitApi, DynamoTable, S3Blobs, sdk_unavailable, unavailable};
use delivery::error::DeliveryError;
use delivery::gateway::CodeCommit;
use delivery::ports::{Allowlist, Blobs};
use delivery::throttle::{is_throttle, is_throttle_text, without_throttle_words};
use harness_protocol::target::RepoTarget;
use serde_json::{Value, json};

/// The value of the reply's request id header: it belongs to the raw reply, never to the words.
const REQUEST_ID: &str = "5d8e3b62-1465-4f9a-a2c1-0123456789ab";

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

fn cc(r: &StaticReplayClient) -> CodeCommitApi {
    CodeCommitApi {
        client: client!(aws_sdk_codecommit, r),
    }
}

fn s3(r: &StaticReplayClient) -> S3Blobs {
    S3Blobs {
        client: client!(aws_sdk_s3, r),
        bucket: "hamh-direct-artifacts-111122223333".into(),
    }
}

fn s3_denied_xml() -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Error><Code>AccessDenied</Code><Message>Access Denied</Message>\
         <RequestId>{REQUEST_ID}</RequestId><HostId>aGVsbG8=</HostId></Error>"
    )
}

/// A file under the temp folder whose name is new at every run: the process id with the clock, so a
/// later process that is handed the same id never meets a file an earlier one left.
fn scratch_file(label: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!("i1465-{label}-{}-{nanos}", std::process::id()))
}

fn text_of(e: &DeliveryError) -> String {
    match e {
        DeliveryError::Refused(m)
        | DeliveryError::Invalid(m)
        | DeliveryError::Unavailable(m)
        | DeliveryError::AccessDenied(m)
        | DeliveryError::StillFlagged(m)
        | DeliveryError::Throttled(m) => m.clone(),
    }
}

/// The base's text of the CodeCommit adapter's last arm, built as the base built it, for the same reply.
async fn base_codecommit_text(status: u16, code: &str, message: &str) -> String {
    let r = replay(status, J11, &json_body(code, message));
    let e = client!(aws_sdk_codecommit, r)
        .get_repository()
        .repository_name("hamh-e2e-python-calc")
        .send()
        .await
        .unwrap_err();
    format!(
        "CodeCommit GetRepository: {}",
        without_throttle_words(&aws_sdk_codecommit::error::DisplayErrorContext(&e).to_string())
    )
}

#[tokio::test]
async fn i1465_an_s3_access_denial_stays_access_denied_with_its_message_once() {
    let r = replay(403, "application/xml", &s3_denied_xml());
    let path = scratch_file("denied");
    let e = s3(&r)
        .get_to_file("runs/R1/deliverable/x.zip", &path)
        .await
        .unwrap_err();
    assert!(matches!(e, DeliveryError::AccessDenied(_)), "{e:?}");
    let text = text_of(&e);
    assert_eq!(
        text,
        "s3 get runs/R1/deliverable/x.zip: service error: unhandled error (AccessDenied): Access Denied"
    );
    assert_short(&text);
}

#[tokio::test]
async fn i1465_a_403_with_no_body_is_unavailable_with_its_status() {
    let r = replay(403, "application/xml", "");
    let path = scratch_file("empty");
    let e = s3(&r)
        .get_to_file("runs/R1/deliverable/x.zip", &path)
        .await
        .unwrap_err();
    assert!(matches!(e, DeliveryError::Unavailable(_)), "{e:?}");
    let text = text_of(&e);
    assert!(text.contains("(HTTP 403)"), "{text}");
    assert_short(&text);
}

#[tokio::test]
async fn i1465_codecommits_permanent_and_throttle_arms_are_as_before() {
    let r = replay(
        400,
        J11,
        &json_body("InvalidRepositoryNameException", "bad name"),
    );
    let e = cc(&r).get_repository("bad name!").await.unwrap_err();
    assert!(matches!(e, DeliveryError::Invalid(_)), "{e:?}");
    assert_eq!(
        text_of(&e),
        "CodeCommit GetRepository: InvalidRepositoryNameException: bad name"
    );
    let r = replay(400, J11, &json_body("ThrottlingException", "Rate exceeded"));
    let e = cc(&r)
        .get_repository("hamh-e2e-python-calc")
        .await
        .unwrap_err();
    assert_eq!(
        text_of(&e),
        "CodeCommit GetRepository: ThrottlingException: Rate exceeded; CodeCommit asked to slow down (too many requests at once); wait a minute, then try again"
    );
    assert!(is_throttle(&e));
}

#[tokio::test]
async fn i1465_codecommits_other_answers_read_the_short_form_and_no_throttle() {
    let quoting = "upstream said ThrottlingException and HTTP 503";
    let base = base_codecommit_text(500, "InternalFailure", quoting).await;
    assert!(!is_throttle_text(&base), "the base: {base}");
    let r = replay(500, J11, &json_body("InternalFailure", quoting));
    let e = cc(&r)
        .get_repository("hamh-e2e-python-calc")
        .await
        .unwrap_err();
    let text = text_of(&e);
    assert!(matches!(e, DeliveryError::Unavailable(_)), "{e:?}");
    assert!(!is_throttle(&e) && !is_throttle_text(&text), "{text}");
    assert!(
        text.starts_with("CodeCommit GetRepository: service error"),
        "{text}"
    );
    assert!(text.contains("InternalFailure"), "the code: {text}");
    assert_eq!(text.matches("upstream said").count(), 1, "{text}");
    assert_short(&text);
    // A reply with no code keeps its status, spaced apart so it is no throttle of the git endpoint.
    let r = replay(503, J11, "");
    let e = cc(&r)
        .get_repository("hamh-e2e-python-calc")
        .await
        .unwrap_err();
    let text = text_of(&e);
    assert!(text.contains("(HTTP status 503)"), "{text}");
    assert!(!is_throttle(&e), "{text}");
    assert_short(&text);
}

#[tokio::test]
async fn i1465_a_dynamodb_error_reads_its_message_once() {
    let r = replay(
        400,
        J10,
        &json_body(
            "com.amazonaws.dynamodb.v20120810#ResourceNotFoundException",
            "Requested resource not found",
        ),
    );
    let t = DynamoTable {
        client: client!(aws_sdk_dynamodb, r),
        table: "hamh-direct-harness".into(),
    };
    let target = RepoTarget::CodeCommit {
        name: "hamh-e2e-python-calc".into(),
    };
    let e = t.repo_allow(&target).await.unwrap_err();
    assert_eq!(
        text_of(&e),
        "service error: ResourceNotFoundException: Requested resource not found"
    );
}

#[tokio::test]
async fn i1465_the_generic_wrapper_takes_a_build_error_and_an_sdk_error() {
    let b = aws_sdk_codecommit::types::Target::builder()
        .build()
        .unwrap_err();
    let e = unavailable(b);
    assert!(matches!(e, DeliveryError::Unavailable(_)));
    assert!(text_of(&e).contains("repository_name"), "{e:?}");
    assert_short(&text_of(&e));
    let r = replay(503, J10, "");
    let sdk = client!(aws_sdk_dynamodb, r)
        .get_item()
        .table_name("t")
        .key("PK", aws_sdk_dynamodb::types::AttributeValue::S("p".into()))
        .send()
        .await
        .unwrap_err();
    assert!(!text_of(&unavailable(&sdk)).contains("HTTP"), "no status");
    assert!(text_of(&sdk_unavailable(&sdk)).contains("(HTTP 503)"));
}

/// The child of [`i1465_each_returned_error_prints_one_line_of_the_whole_text`]: an S3 denial (through `s3_error` over the wrapper) and a
/// CodeCommit fault. Alone it only shows that both fail.
#[tokio::test]
async fn i1465_child_fails_an_s3_read_and_a_codecommit_call() {
    let r = replay(403, "application/xml", &s3_denied_xml());
    let path = scratch_file("child");
    assert!(s3(&r).get_to_file("runs/R1/x", &path).await.is_err());
    let r = replay(500, J11, &json_body("InternalFailure", "boom"));
    assert!(cc(&r).get_repository("hamh-e2e-python-calc").await.is_err());
}

#[test]
fn i1465_each_returned_error_prints_one_line_of_the_whole_text() {
    let child = "i1465_error_text::i1465_child_fails_an_s3_read_and_a_codecommit_call";
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", child, "--nocapture", "--test-threads=1"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "the child failed: {stdout}{stderr}");
    assert!(stdout.contains("1 passed"), "the child ran: {stdout}");
    let lines: Vec<Value> = stderr
        .lines()
        .filter_map(|l| {
            l.find('{')
                .and_then(|i| serde_json::from_str::<Value>(&l[i..]).ok())
        })
        .filter(|v| v["warning"] == json!("aws-error"))
        .collect();
    assert_eq!(
        lines.len(),
        2,
        "one line per error, on standard error: {stderr}"
    );
    for v in &lines {
        let detail = v["detail"].as_str().unwrap();
        assert!(detail.contains("raw"), "the whole text: {detail}");
    }
}
