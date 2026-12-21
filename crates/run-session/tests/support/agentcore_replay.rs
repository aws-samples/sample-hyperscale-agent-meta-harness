//! Issue 1463: the AgentCore adapter of the Lambda over recorded HTTP exchanges (the aws-smithy `StaticReplayClient`; no network), for the
//! tests that pass a real SDK service error through `AgentCoreSessions` and read the words it gives. The replay helpers and the adapter are
//! the ones of `tests/aws_adapters.rs`, which keeps its own copy.

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use run_session::aws::AgentCoreSessions;
use run_session::error::RunSessionError;
use run_session::ports::Sessions;

/// A runtime ARN of the documentation account.
pub const ARN: &str = "arn:aws:bedrock-agentcore:us-east-1:111122223333:runtime/hamh_direct_harness_worker_python-AbCdEf";

/// The words AgentCore gave a live Instances start whose stage account was at its vCPU limit (issue 1420).
pub const VCPU_MESSAGE: &str = "Failed to launch EC2 instance: You have requested more vCPU capacity than your current vCPU limit of 1152 \
                                allows for the instance bucket that the specified instance type belongs to.";

/// One recorded exchange: any request, answered with `status`, `content_type`, the extra `headers` and `body`.
pub fn event_with(
    status: u16,
    content_type: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> ReplayEvent {
    let mut response = http::Response::builder()
        .status(status)
        .header("content-type", content_type);
    for (name, value) in headers {
        response = response.header(*name, *value);
    }
    ReplayEvent::new(
        http::Request::builder()
            .uri("https://example.invalid/")
            .body(SdkBody::empty())
            .unwrap(),
        response.body(SdkBody::from(body.to_string())).unwrap(),
    )
}

pub fn event(status: u16, content_type: &str, body: &str) -> ReplayEvent {
    event_with(status, content_type, &[], body)
}

pub fn json10(responses: Vec<(u16, &str)>) -> StaticReplayClient {
    StaticReplayClient::new(
        responses
            .into_iter()
            .map(|(s, b)| event(s, "application/x-amz-json-1.0", b))
            .collect(),
    )
}

/// The AgentCore data-plane client over `r`, retries off.
pub fn agentcore_client(r: &StaticReplayClient) -> aws_sdk_bedrockagentcore::Client {
    aws_sdk_bedrockagentcore::Client::from_conf(
        aws_sdk_bedrockagentcore::Config::builder()
            .behavior_version_latest()
            .region(aws_sdk_bedrockagentcore::config::Region::new("us-east-1"))
            .credentials_provider(aws_sdk_bedrockagentcore::config::Credentials::for_tests())
            .retry_config(aws_sdk_bedrockagentcore::config::retry::RetryConfig::disabled())
            .http_client(r.clone())
            .build(),
    )
}

/// The AgentCore control-plane client over `r`, retries off.
pub fn control_client(r: &StaticReplayClient) -> aws_sdk_bedrockagentcorecontrol::Client {
    aws_sdk_bedrockagentcorecontrol::Client::from_conf(
        aws_sdk_bedrockagentcorecontrol::Config::builder()
            .behavior_version_latest()
            .region(aws_sdk_bedrockagentcorecontrol::config::Region::new(
                "us-east-1",
            ))
            .credentials_provider(aws_sdk_bedrockagentcorecontrol::config::Credentials::for_tests())
            .retry_config(aws_sdk_bedrockagentcorecontrol::config::retry::RetryConfig::disabled())
            .http_client(r.clone())
            .build(),
    )
}

/// The adapter of the Lambda over `r`, both clients on the same replay.
pub fn agentcore(r: &StaticReplayClient) -> AgentCoreSessions {
    AgentCoreSessions {
        client: agentcore_client(r),
        control: control_client(r),
        conflict_base_ms: 0,
        runtime_parameter: None,
        instances_parameter: None,
        capacity_provider_parameter: None,
        deploy_lock_parameter: None,
        run_machine: None,
    }
}

/// The error `AgentCoreSessions::invoke` gives for a reply of `status` with `body`, as the fake runtime of a walked run then raises it.
pub async fn adapter_error(status: u16, body: &str) -> RunSessionError {
    let r = json10(vec![(status, body)]);
    agentcore(&r)
        .invoke(ARN, "v7", "S", b"{}")
        .await
        .expect_err("the replayed reply is an error")
}

/// The JSON body of an AgentCore error reply.
pub fn error_body(code: &str, message: &str) -> String {
    serde_json::json!({"__type": code, "message": message}).to_string()
}
