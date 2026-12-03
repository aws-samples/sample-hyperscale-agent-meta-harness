//! The helper call of prompt help: the adapter that `RunSessionHelper::from_lookup` builds makes ONE attempt. A person waits for
//! the answer, so an invocation that fails is not sent again, also when the configuration the adapter is built from sends a failed call
//! again, as the configuration this service loads does.
#![allow(clippy::unwrap_used)]

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use control_api::aws::RunSessionHelper;
use control_api::handler::StoreError;
use std::time::Duration;

const FUNCTION: &str = "hamh-direct-run-session";
const PROMPT: &str = "fix the flaky login test";

/// The function's answers in order: a failure of the service, then the answer of the op.
fn failure_then_answer() -> StaticReplayClient {
    let event = |status: u16, body: &str| {
        ReplayEvent::new(
            http::Request::builder()
                .uri("https://example.invalid/")
                .body(SdkBody::empty())
                .unwrap(),
            http::Response::builder()
                .status(status)
                .body(SdkBody::from(body.to_string()))
                .unwrap(),
        )
    };
    StaticReplayClient::new(vec![
        event(500, r#"{"message":"the service failed"}"#),
        event(200, r#"{"suggestion":"A clearer wording.","state":"ok"}"#),
    ])
}

/// A configuration that sends a failed call again, up to three attempts, as the standard mode does.
fn retrying(http: &StaticReplayClient) -> aws_config::SdkConfig {
    aws_config::SdkConfig::builder()
        .behavior_version(aws_config::BehaviorVersion::latest())
        .region(aws_config::Region::new("us-west-2"))
        .credentials_provider(aws_sdk_lambda::config::SharedCredentialsProvider::new(
            aws_sdk_lambda::config::Credentials::for_tests(),
        ))
        .retry_config(
            aws_config::retry::RetryConfig::standard()
                .with_max_attempts(3)
                .with_initial_backoff(Duration::from_millis(1)),
        )
        .http_client(http.clone())
        .build()
}

#[tokio::test]
async fn b668_the_helper_from_the_environment_invokes_once_though_its_configuration_retries() {
    // TRIGGER PRESENT: a plain client of this configuration sends the failed invocation again and reads the second answer.
    let http = failure_then_answer();
    let plain = aws_sdk_lambda::Client::new(&retrying(&http));
    let out = plain
        .invoke()
        .function_name(FUNCTION)
        .payload(aws_sdk_lambda::primitives::Blob::new("{}"))
        .send()
        .await;
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(
        http.actual_requests().count(),
        2,
        "the configuration retries"
    );

    // The helper built from the same configuration makes one attempt: the failure is its answer.
    let http = failure_then_answer();
    let helper = RunSessionHelper::from_lookup(&retrying(&http), |name| {
        (name == "RUN_SESSION_FUNCTION").then(|| FUNCTION.to_string())
    })
    .unwrap();
    let got = helper.help_prompt(PROMPT).await;
    assert!(
        matches!(got, Err(StoreError::Unavailable(_))),
        "the failed invocation is the answer: {got:?}"
    );
    assert_eq!(http.actual_requests().count(), 1, "one attempt");
}
