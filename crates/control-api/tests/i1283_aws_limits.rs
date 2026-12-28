//! Issue 1283: the three reads of the limits through the stage's own role, against recorded answers (aws-smithy StaticReplayClient). No network.
//!
//! - `Execution::tpm_use`: one CloudWatch GetMetricData in the row's Region for the row's model id, metric `EstimatedTPMQuotaUsage` of
//!   `AWS/Bedrock`, statistic Sum per 60 s over the window; the answer is the highest minute (0 for a window with no data); a refusal, a
//!   throttle and a fault are unread with the reason; a stage without a CloudWatch client does not ask.
//! - `Execution::account_quota`: one GetServiceQuota of service `bedrock-agentcore` in the client's Region.
//! - `Execution::sessions_in_use`: one GetMetricData in the stage's Region of AgentCore's `ActiveSessionCount` (Service AgentCore.Runtime),
//!   statistic Maximum per 60 s; the highest minute.
#![allow(clippy::unwrap_used)]

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use control_api::aws::SfnExecution;
use control_api::handler::Execution;
use control_api::quota::QuotaRead;
use serde_json::{Value, json};

const MODEL: &str = "us.anthropic.claude-opus-5-5";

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
                        .body(SdkBody::from(body))
                        .unwrap(),
                )
            })
            .collect(),
    )
}

fn json_body(v: Value) -> (u16, &'static str, Vec<u8>) {
    (
        200,
        "application/x-amz-json-1.0",
        v.to_string().into_bytes(),
    )
}

fn json_error(status: u16, ty: &str) -> (u16, &'static str, Vec<u8>) {
    (
        status,
        "application/x-amz-json-1.0",
        json!({"__type": ty, "message": "stand-in"})
            .to_string()
            .into_bytes(),
    )
}

/// A GetMetricData answer with one result of `values`.
fn metric(values: &[f64]) -> (u16, &'static str, Vec<u8>) {
    let mut e = aws_smithy_cbor::Encoder::new(Vec::new());
    e.begin_map()
        .str("MetricDataResults")
        .begin_array()
        .begin_map();
    e.str("Id")
        .str("use")
        .str("StatusCode")
        .str("Complete")
        .str("Values")
        .begin_array();
    for v in values {
        e.double(*v);
    }
    e.end().end().end().end();
    (200, "application/cbor", e.into_writer())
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
    quotas: &StaticReplayClient,
    metrics: Option<&StaticReplayClient>,
) -> SfnExecution {
    SfnExecution {
        client: client!(aws_sdk_sfn, sfn),
        state_machine_arn: "arn:aws:states:us-west-2:123456789012:stateMachine:hamh-direct-run"
            .into(),
        ssm: client!(aws_sdk_ssm, replay(vec![])),
        quotas: client!(aws_sdk_servicequotas, quotas),
        metrics: metrics.map(|m| client!(aws_sdk_cloudwatch, m)),
        deployment_prefix: "/hamh/direct".into(),
        helper: None,
        gateway: None,
    }
}

#[tokio::test]
async fn i1283_the_measured_use_is_one_get_metric_data_in_the_rows_region_and_its_highest_minute() {
    let m = replay(vec![
        metric(&[120_000.0, 1_250_000.0, 40.0]),
        metric(&[]),
        metric_error(400, "AccessDenied"),
        metric_error(400, "Throttling"),
        metric_error(500, "InternalServiceFault"),
    ]);
    let x = execution(&replay(vec![]), &replay(vec![]), Some(&m));
    assert_eq!(
        x.tpm_use("us-east-1", MODEL, 15).await,
        QuotaRead::Value(1_250_000.0),
        "TRIGGER PRESENT: the highest minute"
    );
    assert_eq!(
        x.tpm_use("us-east-1", MODEL, 15).await,
        QuotaRead::Value(0.0),
        "a window with no data is no use"
    );
    for want in [
        "AccessDenied",
        "CloudWatch asked to slow down",
        "InternalServiceFault",
    ] {
        match x.tpm_use("us-east-1", MODEL, 15).await {
            QuotaRead::Unread(why) => assert!(why.contains(want), "{want}: {why}"),
            other => panic!("{want}: {other:?}"),
        }
    }
    let sent: Vec<_> = m.actual_requests().collect();
    assert_eq!(sent.len(), 5, "one call per read, no retry");
    for q in &sent {
        assert!(
            q.uri().contains("monitoring.us-east-1.amazonaws.com"),
            "the row's Region: {}",
            q.uri()
        );
        assert!(q.uri().ends_with("/operation/GetMetricData"), "{}", q.uri());
    }
    // The query names the metric, the namespace, the model and a Sum per minute.
    let body = sent[0].body().bytes().unwrap_or_default().to_vec();
    let text = String::from_utf8_lossy(&body);
    for word in [
        "EstimatedTPMQuotaUsage",
        "AWS/Bedrock",
        "ModelId",
        MODEL,
        "Sum",
    ] {
        assert!(text.contains(word), "the query names {word}: {text:?}");
    }
    // A stage without a CloudWatch client does not ask.
    let none = execution(&replay(vec![]), &replay(vec![]), None);
    assert_eq!(
        none.tpm_use("us-east-1", MODEL, 15).await,
        QuotaRead::NotAsked
    );
}

#[tokio::test]
async fn i1283_an_account_limit_is_one_get_service_quota_of_agentcore() {
    let quota = |v: f64| {
        json_body(
            json!({"Quota": {"ServiceCode": "bedrock-agentcore", "QuotaCode": "L-3E5722B2", "Value": v}}),
        )
    };
    let q = replay(vec![
        quota(5000.0),
        json_error(400, "NoSuchResourceException"),
        json_error(400, "AccessDeniedException"),
    ]);
    let x = execution(&replay(vec![]), &q, None);
    assert_eq!(
        x.account_quota("bedrock-agentcore", "L-3E5722B2").await,
        QuotaRead::Value(5000.0)
    );
    for want in ["NoSuchResourceException", "AccessDeniedException"] {
        match x.account_quota("bedrock-agentcore", "L-3E5722B2").await {
            QuotaRead::Unread(why) => assert!(why.contains(want), "{want}: {why}"),
            other => panic!("{want}: {other:?}"),
        }
    }
    let sent: Vec<_> = q.actual_requests().collect();
    assert_eq!(sent.len(), 3);
    let body: Value = serde_json::from_slice(sent[0].body().bytes().unwrap_or_default()).unwrap();
    assert_eq!(
        body,
        json!({"ServiceCode": "bedrock-agentcore", "QuotaCode": "L-3E5722B2"})
    );
    assert!(
        sent[0]
            .uri()
            .contains("servicequotas.us-west-2.amazonaws.com"),
        "{}",
        sent[0].uri()
    );
    assert_eq!(
        x.region().as_deref(),
        Some("us-west-2"),
        "the Region of the stage's run machine"
    );
}

#[tokio::test]
async fn i1283_the_sessions_in_use_are_the_highest_minute_of_active_session_count_in_the_stage_region()
 {
    let m = replay(vec![
        metric(&[2.0, 7.0, 3.0]),
        metric(&[]),
        metric_error(400, "AccessDenied"),
    ]);
    let x = execution(&replay(vec![]), &replay(vec![]), Some(&m));
    assert_eq!(x.sessions_in_use(5).await, QuotaRead::Value(7.0));
    assert_eq!(x.sessions_in_use(5).await, QuotaRead::Value(0.0));
    match x.sessions_in_use(5).await {
        QuotaRead::Unread(why) => assert!(why.contains("AccessDenied"), "{why}"),
        other => panic!("{other:?}"),
    }
    let sent: Vec<_> = m.actual_requests().collect();
    assert_eq!(sent.len(), 3, "one call per read, no retry");
    assert!(
        sent[0].uri().contains("monitoring.us-west-2.amazonaws.com"),
        "the Region of the stage's run machine: {}",
        sent[0].uri()
    );
    let body = sent[0].body().bytes().unwrap_or_default().to_vec();
    let text = String::from_utf8_lossy(&body);
    for word in [
        "ActiveSessionCount",
        "AWS/Bedrock-AgentCore",
        "Service",
        "AgentCore.Runtime",
        "Maximum",
    ] {
        assert!(text.contains(word), "the query names {word}: {text:?}");
    }
    // A stage without a CloudWatch client does not ask.
    let none = execution(&replay(vec![]), &replay(vec![]), None);
    assert_eq!(none.sessions_in_use(5).await, QuotaRead::NotAsked);
}

/// Issue 1283: the account quota carries the unit and the period Service Quotas answers for it, so no limit assumes a
/// period of its own; NoSuchResource names both cases of the GetServiceQuota reference (no such
/// quota code, or no applied value available), never that the default holds.
#[tokio::test]
async fn dnew_r48fix_an_account_quota_carries_its_own_unit_and_period() {
    use control_api::quota::AccountQuota;
    let q = replay(vec![
        json_body(
            json!({"Quota": {"ServiceCode": "bedrock-agentcore", "QuotaCode": "L-8EE2AEA2",
            "QuotaName": "Rate of new Runtime session creation", "Value": 25.0, "Unit": "None",
            "Period": {"PeriodValue": 1, "PeriodUnit": "SECOND"}}}),
        ),
        json_body(
            json!({"Quota": {"ServiceCode": "bedrock-agentcore", "QuotaCode": "L-3E5722B2", "Value": 5000.0}}),
        ),
        json_error(400, "NoSuchResourceException"),
    ]);
    let x = execution(&replay(vec![]), &q, None);
    assert_eq!(
        x.account_quota_of("bedrock-agentcore", "L-8EE2AEA2").await,
        AccountQuota::Value {
            value: 25.0,
            unit: Some("None".into()),
            period: Some((1, "second".into())),
        }
    );
    assert_eq!(
        x.account_quota_of("bedrock-agentcore", "L-3E5722B2").await,
        AccountQuota::Value {
            value: 5000.0,
            unit: None,
            period: None,
        }
    );
    match x.account_quota_of("bedrock-agentcore", "L-8EE2AEA2").await {
        AccountQuota::Unread(why) => {
            assert!(why.contains("NoSuchResourceException"), "{why}");
            assert!(!why.contains("default holds"), "{why}");
            assert!(why.contains("L-8EE2AEA2"), "the code it asked for: {why}");
        }
        other => panic!("{other:?}"),
    }
}

/// Issue 1283: the GetServiceQuota reference gives NoSuchResource for two cases (the service holds no such quota code, or the applied value of
/// the quota is not available), so both reads name both and claim neither: no "default holds" and no "holds no quota" alone.
#[tokio::test]
async fn i1283_no_such_resource_names_both_cases_of_the_reference() {
    use control_api::quota::AccountQuota;
    let q = replay(vec![
        json_error(400, "NoSuchResourceException"),
        json_error(400, "NoSuchResourceException"),
    ]);
    let x = execution(&replay(vec![]), &q, None);
    let account = match x.account_quota_of("bedrock-agentcore", "L-3E5722B2").await {
        AccountQuota::Unread(why) => why,
        other => panic!("{other:?}"),
    };
    let tpm = match x.tpm_quota("us-west-2", "L-4A544964").await {
        QuotaRead::Unread(why) => why,
        other => panic!("{other:?}"),
    };
    for why in [&account, &tpm] {
        assert!(why.contains("NoSuchResourceException"), "{why}");
        assert!(
            why.contains("holds no such quota code")
                && why.contains("applied value is not available"),
            "both cases of the reference: {why}"
        );
        assert!(!why.contains("default holds"), "{why}");
    }
    assert!(account.contains("L-3E5722B2"), "{account}");
}

/// Issue 1525: a throttle that Service Quotas' model does not name is a throttle, no refusal.
#[tokio::test]
async fn i1525_a_throttled_account_quota_says_so_whatever_code_names_it() {
    for (status, body, code) in [
        (
            400,
            r#"{"__type":"ThrottlingException","message":"Rate exceeded"}"#,
            "ThrottlingException",
        ),
        (429, r#"{"message":"Rate exceeded"}"#, "Unknown"),
    ] {
        let quotas = replay(vec![(status, "application/x-amz-json-1.1", body.into()); 2]);
        let metrics = replay(vec![metric_error(status, code)]);
        let x = execution(&replay(vec![]), &quotas, Some(&metrics));
        let used = format!("{:?}", x.sessions_in_use(60).await);
        assert!(
            used.contains("CloudWatch asked to slow down"),
            "{status}: {used}"
        );
        let account = x.account_quota_of("bedrock-agentcore", "L-3E5722B2").await;
        let model = x.tpm_quota("us-east-1", "L-3E5722B2").await;
        for said in [format!("{account:?}"), format!("{model:?}")] {
            assert!(
                said.contains("Service Quotas asked to slow down"),
                "{status}: {said}"
            );
        }
    }
}
