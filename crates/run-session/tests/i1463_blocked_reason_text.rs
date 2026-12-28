//! Issue 1463: the words `AgentCoreSessions` gives run-session for an AgentCore error are the messages of the error's chain, each once,
//! with no SDK debug view and nothing of the raw reply; the whole text the SDK gives goes to the function's log as one `agentcore-error`
//! line. Real SDK service errors through the adapter over recorded HTTP exchanges (no network).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use run_session::aws::agentcore_error_line;
use run_session::ops::{StatesFailure, failure_reason};
use run_session::ports::Sessions;
use serde_json::{Value, json};
use support::agentcore_replay::{
    ARN, VCPU_MESSAGE, adapter_error, agentcore, agentcore_client, error_body, event_with, json10,
};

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

fn markers(text: &str) -> Vec<&'static str> {
    DEBUG_MARKERS
        .iter()
        .copied()
        .filter(|m| text.contains(m))
        .collect()
}

const REFUSAL: &str =
    "Received error (400) from runtime: the invocation names a member this worker does not read";

/// The failure the run machine's Catch writes for an error of the Lambda (`Error` the error type, `Cause` the Lambda's error document).
fn machine_failure(e: &run_session::error::RunSessionError) -> StatesFailure {
    StatesFailure {
        error: Some(e.error_type().to_string()),
        cause: Some(
            json!({"errorType": e.error_type(), "errorMessage": e.to_string()}).to_string(),
        ),
    }
}

#[tokio::test]
async fn i1463_the_vcpu_limit_through_the_adapter_reads_the_message_once() {
    let e = adapter_error(424, &error_body("RuntimeClientError", VCPU_MESSAGE)).await;
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
    let text = e.to_string();
    assert_eq!(
        text,
        format!("InvokeAgentRuntime: service error: RuntimeClientError: {VCPU_MESSAGE}")
    );
    assert!(text.contains("RuntimeClientError"), "{text}");
    assert_eq!(text.matches(VCPU_MESSAGE).count(), 1, "{text}");
    assert_eq!(markers(&text), Vec::<&str>::new(), "{text}");
}

#[tokio::test]
async fn i1463_a_refused_start_reads_its_words_once_and_the_machine_keeps_them() {
    let e = adapter_error(400, &error_body("RuntimeClientError", REFUSAL)).await;
    assert_eq!(e.error_type(), "RunSessionInvalid", "{e}");
    let text = e.to_string();
    assert_eq!(text.matches(REFUSAL).count(), 1, "{text}");
    assert_eq!(markers(&text), Vec::<&str>::new(), "{text}");
    assert_eq!(failure_reason(&machine_failure(&e)), text);
}

#[tokio::test]
async fn i1463_a_throttled_start_still_reads_throttled() {
    let e = adapter_error(429, &error_body("ThrottlingException", "Rate exceeded")).await;
    assert_eq!(
        run_session::slices::start_failure(Some(&machine_failure(&e))),
        ham_core::lost_session::START_THROTTLED,
        "{e}"
    );
}

/// The lead's addition: a 429 whose reply names no error code at all was read as throttled only through the SDK's debug view, which
/// held the status; the short text keeps the status, so it still reads as throttled.
#[tokio::test]
async fn i1463_a_429_without_an_error_code_still_reads_throttled() {
    let r = json10(vec![(429, "")]);
    let e = agentcore(&r)
        .invoke(ARN, "v7", "S", b"{}")
        .await
        .unwrap_err();
    let text = e.to_string();
    assert!(
        text.starts_with("InvokeAgentRuntime: service error (HTTP "),
        "{text}"
    );
    // Review of issue 1463: the exact form, one pair of brackets.
    assert_eq!(
        text,
        "InvokeAgentRuntime: service error (HTTP 429): unhandled error; Bedrock AgentCore asked to slow down (too many requests at once); wait a minute, then try again"
    );
    assert_eq!(markers(&text), Vec::<&str>::new(), "{text}");
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
    assert_eq!(
        run_session::slices::start_failure(Some(&machine_failure(&e))),
        ham_core::lost_session::START_THROTTLED,
        "{e}"
    );
}

/// Review of issue 1463: the status of a 429 with no error code reads ` (HTTP 429)`, and `start_failure` reads that form as throttled.
#[tokio::test]
async fn i1463fix_a_429_status_reads_throttled_in_the_plain_form() {
    let r = json10(vec![(429, "")]);
    let e = agentcore(&r)
        .invoke(ARN, "v7", "S", b"{}")
        .await
        .unwrap_err();
    let text = e.to_string();
    assert_eq!(
        text,
        "InvokeAgentRuntime: service error (HTTP 429): unhandled error; Bedrock AgentCore asked to slow down (too many requests at once); wait a minute, then try again"
    );
    assert_eq!(
        run_session::slices::start_failure(Some(&machine_failure(&e))),
        ham_core::lost_session::START_THROTTLED,
        "{e}"
    );
}

/// Review of issue 1463: a 429 whose error code the SDK's model does not name, and which is no throttle word, still reads throttled
/// through its status.
#[tokio::test]
async fn i1463fix_a_429_with_an_unmodeled_code_reads_throttled() {
    let e = adapter_error(429, &error_body("SlowDown", "please slow down")).await;
    let text = e.to_string();
    assert_eq!(
        text,
        "InvokeAgentRuntime: service error (HTTP 429): unhandled error (SlowDown): please slow down; Bedrock AgentCore asked to slow down (too many requests at once); wait a minute, then try again"
    );
    assert_eq!(markers(&text), Vec::<&str>::new(), "{text}");
    assert_eq!(
        run_session::slices::start_failure(Some(&machine_failure(&e))),
        ham_core::lost_session::START_THROTTLED,
        "{e}"
    );
}

#[tokio::test]
async fn i1463_the_log_line_holds_the_whole_text_of_the_error() {
    let r = aws_smithy_http_client::test_util::StaticReplayClient::new(vec![event_with(
        424,
        "application/json",
        &[],
        &error_body("RuntimeClientError", VCPU_MESSAGE),
    )]);
    let e = dispatcher::aws::invoke_at(
        &agentcore_client(&r),
        ARN,
        "v7",
        &"s".repeat(40),
        b"{}".to_vec(),
        0,
    )
    .await
    .unwrap_err();
    let line = agentcore_error_line(&e.detail());
    assert!(!line.contains('\n'), "one line: {line}");
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["warning"], json!("agentcore-error"), "{line}");
    let detail = v["detail"].as_str().unwrap();
    assert_eq!(detail, e.detail());
    assert!(detail.starts_with("InvokeAgentRuntime: "), "{detail}");
    assert!(
        detail.contains("raw") && detail.contains("__type"),
        "the debug view: {detail}"
    );
}

#[tokio::test]
async fn i1463_an_endpoint_read_that_fails_reads_its_words_once() {
    let r = json10(vec![(
        500,
        &error_body("InternalServerException", "down for maintenance"),
    )]);
    let e = agentcore(&r).endpoint(ARN, "live").await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
    let text = e.to_string();
    assert_eq!(text.matches("down for maintenance").count(), 1, "{text}");
    assert_eq!(markers(&text), Vec::<&str>::new(), "{text}");
}

#[tokio::test]
async fn i1463fix_an_endpoint_read_keeps_the_status_of_an_unmodeled_code() {
    let r = json10(vec![(429, &error_body("SlowDown", "please slow down"))]);
    let e = agentcore(&r).endpoint(ARN, "live").await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
    let text = e.to_string();
    assert_eq!(
        text,
        "service error (HTTP 429): unhandled error (SlowDown): please slow down; Bedrock AgentCore asked to slow down (too many requests at once); wait a minute, then try again"
    );
    assert_eq!(markers(&text), Vec::<&str>::new(), "{text}");
}

/// The child of [`i1463_the_adapter_prints_the_whole_text_to_the_log_for_invoke_and_endpoint`]: one failed invoke and one failed
/// endpoint read through the adapter. Alone it only shows that both fail.
#[tokio::test]
async fn i1463_child_fails_an_invoke_and_an_endpoint_read() {
    let invoke = adapter_error(424, &error_body("RuntimeClientError", VCPU_MESSAGE)).await;
    let r = json10(vec![(
        500,
        &error_body("InternalServerException", "down for maintenance"),
    )]);
    let endpoint = agentcore(&r).endpoint(ARN, "live").await.unwrap_err();
    assert_eq!(invoke.error_type(), "RunSessionUnavailable");
    assert_eq!(endpoint.error_type(), "RunSessionUnavailable");
}

/// Review of issue 1463: the adapter prints the whole text of each AgentCore error to the function's log (standard output), one
/// `agentcore-error` line per error, the invoke's with its op name and the endpoint read's with `GetAgentRuntimeEndpoint: `. The test
/// runs its child test in a process of its own to read what it printed.
#[test]
fn i1463_the_adapter_prints_the_whole_text_to_the_log_for_invoke_and_endpoint() {
    let child = "i1463_blocked_reason_text::i1463_child_fails_an_invoke_and_an_endpoint_read";
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", child, "--nocapture", "--test-threads=1"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "the child failed: {stdout}");
    let details: Vec<String> = stdout
        .lines()
        // The test runner writes its own words before the first line the child prints, on the same line.
        .filter_map(|l| {
            l.find('{')
                .and_then(|i| serde_json::from_str::<Value>(&l[i..]).ok())
        })
        .filter(|v| v["warning"] == json!("agentcore-error"))
        .map(|v| v["detail"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(details.len(), 2, "one line per error: {stdout}");
    assert!(
        details[0].starts_with("InvokeAgentRuntime: ") && details[0].contains("raw"),
        "{}",
        details[0]
    );
    assert!(
        details[0].matches(VCPU_MESSAGE).count() > 1,
        "the whole old text: {}",
        details[0]
    );
    assert!(
        details[1].starts_with("GetAgentRuntimeEndpoint: ") && details[1].contains("raw"),
        "{}",
        details[1]
    );
}
