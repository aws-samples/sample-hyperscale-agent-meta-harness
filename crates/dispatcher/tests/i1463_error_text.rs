//! Issue 1463: the words of an AgentCore error that reach a person are the messages of its error chain, each once, the service's code
//! kept, at most `MESSAGE_CHARS` characters, with no SDK debug view and nothing of the raw reply (status line, headers, body). The whole
//! text the SDK can give stays in `AwsError::detail`, for the log. Recorded HTTP exchanges through the real SDK client; no network.

#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use dispatcher::aws::{
    AwsError, MESSAGE_CHARS, delete_capacity_provider_session, error_text, invoke_at,
    stop_session_at,
};
use dispatcher::endpoints::LIVE;
use dispatcher::ids::runtime_session_id;

const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
const ARN: &str = "arn:aws:bedrock-agentcore:us-west-2:111122223333:runtime/w-abc";
const PROVIDER: &str = "hamh_direct_instances-AbCdEfGhIj";
/// The value of the reply's request id header: it belongs to the raw reply, never to the words.
const REQUEST_ID: &str = "5f0c1d2e-aaaa-bbbb-cccc-0123456789ab";
const VCPU_MESSAGE: &str = "Failed to launch EC2 instance: You have requested more vCPU capacity than your current vCPU limit of 1152 \
                            allows for the instance bucket that the specified instance type belongs to.";

/// What the SDK's debug view of an error and its raw reply writes.
const DEBUG_MARKERS: [&str; 7] = [
    "raw",
    "Response",
    "headers",
    "SdkBody",
    "ErrorMetadata",
    "retryable",
    "__type",
];

fn debug_markers(text: &str) -> Vec<&'static str> {
    DEBUG_MARKERS
        .iter()
        .copied()
        .filter(|m| text.contains(m))
        .collect()
}

fn replay(status: u16, headers: &[(&str, &str)], body: &str) -> StaticReplayClient {
    let mut response = http::Response::builder()
        .status(status)
        .header("content-type", "application/json");
    for (name, value) in headers {
        response = response.header(*name, *value);
    }
    StaticReplayClient::new(vec![ReplayEvent::new(
        http::Request::builder()
            .uri("https://example.invalid/")
            .body(SdkBody::empty())
            .unwrap(),
        response.body(SdkBody::from(body.to_string())).unwrap(),
    )])
}

fn agentcore(r: &StaticReplayClient) -> aws_sdk_bedrockagentcore::Client {
    aws_sdk_bedrockagentcore::Client::from_conf(
        aws_sdk_bedrockagentcore::Config::builder()
            .behavior_version_latest()
            .region(aws_sdk_bedrockagentcore::config::Region::new("us-west-2"))
            .credentials_provider(aws_sdk_bedrockagentcore::config::Credentials::for_tests())
            .retry_config(aws_sdk_bedrockagentcore::config::retry::RetryConfig::disabled())
            .http_client(r.clone())
            .build(),
    )
}

fn body(code: &str, message: &str) -> String {
    serde_json::json!({"__type": code, "message": message}).to_string()
}

async fn invoke_error(status: u16, headers: &[(&str, &str)], body: &str) -> AwsError {
    let r = replay(status, headers, body);
    let sid = runtime_session_id(RUN, "direct", 1);
    invoke_at(&agentcore(&r), ARN, LIVE, &sid, b"{}".to_vec(), 0)
        .await
        .unwrap_err()
}

#[tokio::test]
async fn i1463_a_vcpu_limit_reply_reads_its_message_once_with_no_raw_reply() {
    let e = invoke_error(
        424,
        &[("x-amzn-requestid", REQUEST_ID)],
        &body("RuntimeClientError", VCPU_MESSAGE),
    )
    .await;
    let text = e.to_string();
    assert_eq!(
        text,
        format!("InvokeAgentRuntime: service error: RuntimeClientError: {VCPU_MESSAGE}"),
        "the chain's messages, each once"
    );
    assert_eq!(text.matches(VCPU_MESSAGE).count(), 1, "{text}");
    assert_eq!(debug_markers(&text), Vec::<&str>::new(), "{text}");
    assert!(!text.contains(REQUEST_ID), "no header of the reply: {text}");
    // The whole text the SDK gives stays for the log.
    let detail = e.detail();
    assert!(detail.starts_with("InvokeAgentRuntime: "), "{detail}");
    assert!(detail.contains("__type"), "the body of the reply: {detail}");
    assert!(
        detail.matches(VCPU_MESSAGE).count() > 1,
        "the debug view repeats the message: {detail}"
    );
}

#[tokio::test]
async fn i1463_stop_and_delete_errors_read_their_message_once() {
    let denied = body("AccessDeniedException", "not allowed");
    let r = replay(403, &[("x-amzn-requestid", REQUEST_ID)], &denied);
    let sid = runtime_session_id(RUN, "direct", 1);
    let stop = stop_session_at(&agentcore(&r), ARN, LIVE, &sid, 0)
        .await
        .unwrap_err();
    assert_eq!(
        stop.to_string(),
        "StopRuntimeSession: service error: AccessDeniedException: not allowed"
    );
    let r = replay(403, &[("x-amzn-requestid", REQUEST_ID)], &denied);
    let delete = delete_capacity_provider_session(&agentcore(&r), PROVIDER, &sid)
        .await
        .unwrap_err();
    assert_eq!(
        delete.to_string(),
        "DeleteCapacityProviderSession: service error: AccessDeniedException: not allowed"
    );
    for e in [&stop, &delete] {
        assert_eq!(debug_markers(&e.to_string()), Vec::<&str>::new(), "{e}");
        assert!(!e.to_string().contains(REQUEST_ID), "{e}");
        assert!(e.detail().contains("__type"), "{}", e.detail());
    }
}

#[tokio::test]
async fn i1463_an_error_code_the_model_does_not_know_is_kept() {
    let e = invoke_error(
        400,
        &[],
        r#"{"__type":"BrandNewException","message":"try later"}"#,
    )
    .await;
    let text = e.to_string();
    assert!(text.contains("BrandNewException"), "{text}");
    assert_eq!(text.matches("try later").count(), 1, "{text}");
    assert_eq!(debug_markers(&text), Vec::<&str>::new(), "{text}");
}

#[tokio::test]
async fn i1463_a_reply_without_an_error_code_keeps_its_http_status() {
    let e = invoke_error(429, &[("x-amzn-requestid", REQUEST_ID)], "").await;
    let text = e.to_string();
    assert!(
        text.starts_with("InvokeAgentRuntime: service error (HTTP "),
        "the status follows the first message: {text}"
    );
    assert!(text.contains("429"), "{text}");
    assert_eq!(debug_markers(&text), Vec::<&str>::new(), "{text}");
    assert!(!text.contains(REQUEST_ID), "{text}");
    // A reply that names its code says no status: the code says more.
    let modeled = invoke_error(429, &[], &body("ThrottlingException", "Rate exceeded")).await;
    assert_eq!(
        modeled.to_string(),
        "InvokeAgentRuntime: service error: ThrottlingException: Rate exceeded; Bedrock AgentCore asked to slow down (too many requests at once); wait a minute, then try again"
    );
}

/// Review of issue 1463: the status of a reply with no error code reads ` (HTTP <code>)`, one pair of brackets.
#[tokio::test]
async fn i1463fix_a_reply_without_an_error_code_reads_its_status_in_the_plain_form() {
    let e = invoke_error(429, &[("x-amzn-requestid", REQUEST_ID)], "").await;
    assert_eq!(
        e.to_string(),
        "InvokeAgentRuntime: service error (HTTP 429): unhandled error; Bedrock AgentCore asked to slow down (too many requests at once); wait a minute, then try again"
    );
    let e = invoke_error(503, &[], "").await;
    assert_eq!(
        e.to_string(),
        "InvokeAgentRuntime: service error (HTTP 503): unhandled error"
    );
}

/// Review of issue 1463: a reply whose code the SDK's model does not name carries no modeled code either, so it keeps its status.
#[tokio::test]
async fn i1463fix_an_unmodeled_code_keeps_the_http_status() {
    let e = invoke_error(429, &[], &body("SlowDown", "please slow down")).await;
    let text = e.to_string();
    assert_eq!(
        text,
        "InvokeAgentRuntime: service error (HTTP 429): unhandled error (SlowDown): please slow down; Bedrock AgentCore asked to slow down (too many requests at once); wait a minute, then try again"
    );
    assert_eq!(debug_markers(&text), Vec::<&str>::new(), "{text}");
    // A modeled code still says no status.
    let modeled = invoke_error(403, &[], &body("AccessDeniedException", "not allowed")).await;
    assert_eq!(
        modeled.to_string(),
        "InvokeAgentRuntime: service error: AccessDeniedException: not allowed"
    );
}

/// Review of issue 1463: an unmodeled code on a fault of the service keeps its status too, and the words still read unavailable.
#[tokio::test]
async fn i1463fix_an_unmodeled_code_on_a_service_fault_keeps_the_http_status() {
    let e = invoke_error(503, &[], &body("BackendBusy", "try again soon")).await;
    assert_eq!(
        e.to_string(),
        "InvokeAgentRuntime: service error (HTTP 503): unhandled error (BackendBusy): try again soon"
    );
}

/// An error of links whose `Debug` must never be written.
struct Link {
    text: &'static str,
    source: Option<Box<Link>>,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DEBUG-VIEW")
    }
}

impl std::fmt::Display for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.text)
    }
}

impl std::error::Error for Link {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|s| s as &(dyn std::error::Error + 'static))
    }
}

fn chain(texts: &[&'static str]) -> Option<Box<Link>> {
    texts.split_first().map(|(text, rest)| {
        Box::new(Link {
            text,
            source: chain(rest),
        })
    })
}

#[test]
fn i1463_error_text_joins_each_link_once_and_never_the_debug_view() {
    let e = chain(&["outer", "mid: inner words", "inner words"]).unwrap();
    let text = error_text(&*e);
    assert_eq!(text, "outer: mid: inner words");
    assert!(!text.contains("DEBUG-VIEW"), "{text}");
    // An empty link is left out, and a link's text is trimmed.
    let e = chain(&[" outer ", "  ", "last"]).unwrap();
    assert_eq!(error_text(&*e), "outer: last");
}

#[tokio::test]
async fn i1463_a_long_message_is_cut_at_message_chars_on_a_character_boundary() {
    assert_eq!(MESSAGE_CHARS, 500);
    for unit in ["a", "é"] {
        let long = unit.repeat(3_000);
        let e = invoke_error(424, &[], &body("RuntimeClientError", &long)).await;
        let AwsError::Call { op, message, .. } = &e else {
            panic!("a call error: {e}");
        };
        assert_eq!(*op, "InvokeAgentRuntime");
        assert_eq!(message.chars().count(), MESSAGE_CHARS, "{unit}");
        assert!(message.ends_with("..."), "{unit}: {message}");
        assert!(
            message.starts_with("service error: RuntimeClientError: "),
            "{message}"
        );
        assert_eq!(e.to_string(), format!("InvokeAgentRuntime: {message}"));
        assert!(
            e.detail().contains(&long),
            "the log keeps the whole message"
        );
    }
}

/// Review of issue 1463: an error code the SDK's model does not name is read from the reply's metadata, whose own `Display` is a debug
/// struct (`Error { code: .., message: .. }`); the words keep the code and the message alone.
#[tokio::test]
async fn i1463_an_unmodeled_code_reads_its_code_and_its_message_alone() {
    let e = invoke_error(
        400,
        &[("x-amzn-requestid", REQUEST_ID)],
        r#"{"__type":"BrandNewException","message":"try later"}"#,
    )
    .await;
    assert_eq!(
        e.to_string(),
        "InvokeAgentRuntime: service error: unhandled error (BrandNewException): try later"
    );
}

/// Review of issue 1463: the words written here, not by the SDK, are their own detail, and a refused qualifier's detail is its words.
#[tokio::test]
async fn i1463_words_written_here_are_their_own_detail() {
    let none = StaticReplayClient::new(vec![]);
    let sid = runtime_session_id(RUN, "direct", 1);
    let e = delete_capacity_provider_session(&agentcore(&none), "x", &sid)
        .await
        .unwrap_err();
    assert_eq!(
        e.detail(),
        "DeleteCapacityProviderSession: the capacity provider id is not a capacity provider id"
    );
    assert_eq!(e.detail(), e.to_string());
    let e = delete_capacity_provider_session(&agentcore(&none), PROVIDER, "has space")
        .await
        .unwrap_err();
    assert_eq!(
        e.detail(),
        "DeleteCapacityProviderSession: the session id is not a runtime session id"
    );
    let e = invoke_at(&agentcore(&none), ARN, "7", &sid, vec![], 0)
        .await
        .unwrap_err();
    assert!(matches!(e, AwsError::Qualifier { .. }), "{e}");
    assert_eq!(e.detail(), e.to_string());
    assert_eq!(none.actual_requests().count(), 0, "nothing was sent");
}
