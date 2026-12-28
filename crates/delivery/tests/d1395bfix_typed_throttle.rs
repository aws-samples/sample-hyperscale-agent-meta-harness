//! Issue 1395, the review of run D1395b, finding 7: the CodeCommit adapter classifies a throttle by the SDK's typed error code
//! (`delivery::throttle::is_throttle_code`) and writes the text from it, so the typed code and the text classifier agree whatever words the
//! SDK prints around the code. CodeCommit answers recorded exchanges; no network.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use delivery::aws::CodeCommitApi;
use delivery::error::DeliveryError;
use delivery::gateway::CodeCommit;
use delivery::throttle::{is_throttle, is_throttle_text};

fn replay(status: u16, code: &str, message: &str) -> StaticReplayClient {
    let body = serde_json::json!({"__type": code, "message": message}).to_string();
    StaticReplayClient::new(vec![ReplayEvent::new(
        http::Request::builder()
            .uri("https://example.invalid/")
            .body(SdkBody::empty())
            .unwrap(),
        http::Response::builder()
            .status(status)
            .header("content-type", "application/x-amz-json-1.1")
            .body(SdkBody::from(body))
            .unwrap(),
    )])
}

fn cc(r: &StaticReplayClient) -> CodeCommitApi {
    CodeCommitApi {
        client: aws_sdk_codecommit::Client::from_conf(
            aws_sdk_codecommit::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_codecommit::config::Region::new("us-west-2"))
                .credentials_provider(aws_sdk_codecommit::config::Credentials::for_tests())
                .retry_config(aws_sdk_codecommit::config::retry::RetryConfig::disabled())
                .http_client(r.clone())
                .build(),
        ),
    }
}

fn unavailable_text(e: DeliveryError) -> String {
    match e {
        DeliveryError::Unavailable(m) => m,
        other => panic!("not Unavailable: {other:?}"),
    }
}

#[tokio::test]
async fn d1395bfix_the_adapter_writes_a_throttle_from_the_sdks_typed_code() {
    // A throttle is named by its code: the text is `CodeCommit <operation>: <code>: <message>`, the form the classifier reads, whatever the
    // SDK's own display of the error says around the code.
    let r = replay(400, "ThrottlingException", "Rate exceeded");
    let e = cc(&r)
        .get_repository("hamh-e2e-python-calc")
        .await
        .unwrap_err();
    let text = unavailable_text(e.clone());
    assert_eq!(
        text,
        "CodeCommit GetRepository: ThrottlingException: Rate exceeded; CodeCommit asked to slow down (too many requests at once); wait a minute, then try again"
    );
    assert!(is_throttle(&e) && is_throttle_text(&text));
    let r = replay(400, "TooManyRequestsException", "Too many requests");
    let e = cc(&r)
        .create_repository("hamh-e2e-new-20261217", "d", &[])
        .await
        .unwrap_err();
    assert_eq!(
        unavailable_text(e),
        "CodeCommit CreateRepository: TooManyRequestsException: Too many requests; CodeCommit asked to slow down (too many requests at once); wait a minute, then try again"
    );
}

#[tokio::test]
async fn d1395bfix_an_answer_whose_code_is_no_throttle_is_no_throttle_even_when_its_message_reads_like_one()
 {
    // The message of a 500 names the throttle's words; the code is InternalFailure, so the classifier must not call it a throttle.
    let r = replay(500, "InternalFailure", "upstream said ThrottlingException");
    let e = cc(&r)
        .get_repository("hamh-e2e-python-calc")
        .await
        .unwrap_err();
    assert_eq!(e.error_type(), "Unavailable", "{e}");
    assert!(!is_throttle(&e), "{e}");
    // An access denial stays what it was: no throttle.
    let r = replay(400, "AccessDeniedException", "not authorized");
    let e = cc(&r)
        .get_repository("hamh-e2e-python-calc")
        .await
        .unwrap_err();
    assert!(!is_throttle(&e), "{e}");
}
