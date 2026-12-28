//! Issue 1525: the calls of control-api that made one attempt repeat a throttled answer, and only that: the read of a pinned version's protocol, the
//! invokes of the two helper functions (a throttled invoke ran nothing; a fault may have, so it is never sent again) and the allowlist's batch
//! read. Recorded HTTP exchanges; no network.
#![allow(clippy::unwrap_used)]

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use control_api::aws::{DynamoStore, RepoGatewayReader, RunSessionHelper, SfnExecution};
use control_api::handler::{BaseRead, Execution as _, Store as _, StoreError};
use harness_protocol::target::RepoTarget;
use serde_json::json;
use std::time::Duration;

const THROTTLED: &str = r#"{"__type":"TooManyRequestsException","message":"Rate exceeded"}"#;
const SENTENCE: &str =
    "asked to slow down (too many requests at once); wait a minute, then try again";

fn replay(answers: &[(u16, &str)]) -> StaticReplayClient {
    let event = |(status, body): &(u16, &str)| {
        let asked = http::Request::builder().uri("https://example.invalid/");
        let answer = http::Response::builder()
            .status(*status)
            .header("content-type", "application/x-amz-json-1.1")
            // The delay a service may ask for, in milliseconds.
            .header("x-amz-retry-after", "1");
        ReplayEvent::new(
            asked.body(SdkBody::empty()).unwrap(),
            answer.body(SdkBody::from(body.to_string())).unwrap(),
        )
    };
    StaticReplayClient::new(answers.iter().map(event).collect())
}

/// A shared configuration of three attempts with short pauses.
fn config(r: &StaticReplayClient) -> aws_config::SdkConfig {
    aws_config::SdkConfig::builder()
        .behavior_version(aws_config::BehaviorVersion::latest())
        .region(aws_config::Region::new("us-west-2"))
        .credentials_provider(aws_sdk_lambda::config::SharedCredentialsProvider::new(
            aws_sdk_lambda::config::Credentials::for_tests(),
        ))
        .retry_config(
            aws_config::retry::RetryConfig::standard()
                .with_initial_backoff(Duration::from_millis(1)),
        )
        .http_client(r.clone())
        .build()
}

fn gateway(r: &StaticReplayClient) -> RepoGatewayReader {
    RepoGatewayReader::from_lookup(&config(r), |_| Some("gateway".into())).unwrap()
}

fn repo() -> RepoTarget {
    "cc:hamh-e2e-hamh".parse().unwrap()
}

#[tokio::test]
async fn i1525_a_throttled_invoke_of_a_helper_function_is_sent_again() {
    let r = replay(&[(429, THROTTLED), (200, r#"{"exists":true}"#)]);
    let got = gateway(&r).base_exists(&repo(), "refs/heads/main").await;
    assert!(matches!(got, Ok(BaseRead::Exists)), "{got:?}");
    assert_eq!(r.actual_requests().count(), 2);
    let r = replay(&[
        (429, THROTTLED),
        (200, r#"{"suggestion":"x","state":"ok"}"#),
    ]);
    let helper = RunSessionHelper::from_lookup(&config(&r), |_| Some("helper".into())).unwrap();
    assert!(helper.help_prompt("fix it").await.is_ok());
}

#[tokio::test]
async fn i1525_an_invoke_throttled_to_the_end_says_so() {
    let r = replay(&[(429, THROTTLED); 3]);
    let got = gateway(&r).base_exists(&repo(), "refs/heads/main").await;
    let Err(StoreError::Unavailable(m)) = got else {
        panic!("{got:?}")
    };
    assert!(m.ends_with(&format!("Lambda {SENTENCE}")), "{m}");
}

/// What stays: an invoke that met a fault may have run, so it is sent once.
#[tokio::test]
async fn i1525_an_invoke_that_met_a_fault_is_sent_once() {
    let r = replay(&[(500, "{}"), (200, r#"{"exists":true}"#)]);
    assert!(
        gateway(&r)
            .base_exists(&repo(), "refs/heads/main")
            .await
            .is_err()
    );
    assert_eq!(r.actual_requests().count(), 1);
}

#[tokio::test]
async fn i1525_a_throttled_read_of_a_pinned_protocol_is_asked_again() {
    let value = json!({"Parameter": {"Name": "p", "Value": "1.85.0"}}).to_string();
    let slow = r#"{"__type":"ThrottlingException","message":"Rate exceeded"}"#;
    let r = replay(&[(400, slow), (200, &value)]);
    let c = config(&r);
    let x = SfnExecution {
        client: aws_sdk_sfn::Client::new(&c),
        state_machine_arn: "arn:aws:states:us-west-2:111122223333:stateMachine:x-run".into(),
        // The client of the Lambda: one attempt, because `StageReads` repeats the other reads.
        ssm: control_api::stage_reads::ssm_client(&c),
        quotas: aws_sdk_servicequotas::Client::new(&c),
        metrics: None,
        deployment_prefix: "/hamh/direct".into(),
        helper: None,
        gateway: None,
    };
    let got = x.version_image_protocol(false, "40").await;
    assert_eq!(got, Ok(Some("1.85.0".into())));
    assert_eq!(r.actual_requests().count(), 2);
}

#[tokio::test]
async fn i1525_keys_a_throttled_batch_left_are_asked_for_by_the_policy() {
    let index = json!({"Item": {"PK": {"S": "REPOALLOW#INDEX"}, "SK": {"S": "META"}, "targets": {"SS": ["cc:hamh-e2e-foo"]}}});
    let left = json!({"Responses": {}, "UnprocessedKeys": {"t": {"Keys": [{"PK": {"S": "a"}, "SK": {"S": "META"}}]}}});
    let done = json!({"Responses": {"t": [{"PK": {"S": "a"}, "SK": {"S": "META"}, "target": {"S": "cc:hamh-e2e-foo"},
        "addedBy": {"S": "me"}, "addedAt": {"S": "2026-09-25T00:00:00Z"}}]}});
    let (index, left, done) = (index.to_string(), left.to_string(), done.to_string());
    let mut answers = vec![(200, index.as_str())];
    answers.extend([(200, left.as_str()); 5]);
    answers.push((200, &done));
    let store = |r: &StaticReplayClient| DynamoStore {
        client: aws_sdk_dynamodb::Client::new(&config(r)),
        table: "t".into(),
    };
    let r = replay(&answers);
    let list = store(&r).repo_allow_list().await.unwrap();
    assert_eq!(list.len(), 1, "the sixth ask answers");
    // Past the policy's attempts the reason names the service.
    answers.pop();
    answers.push((200, &left));
    let e = store(&replay(&answers))
        .repo_allow_list()
        .await
        .unwrap_err();
    assert!(
        e.to_string().ends_with(&format!("DynamoDB {SENTENCE}")),
        "{e}"
    );
}

/// A transaction the table throttled to the end is told by its cancellation reasons, which name no service: the text ends with the sentence.
#[tokio::test]
async fn i1525_a_write_whose_transaction_stays_throttled_names_the_table() {
    use harness_protocol::risk_decision::{RiskDecisionItem, RiskDecisionKind};
    const RUN: &str = "01M5A2R7K3000000000000000R";
    let cancelled = |codes: &[&str]| {
        let reasons: Vec<_> = codes.iter().map(|c| json!({"Code": c})).collect();
        json!({"__type": "com.amazonaws.dynamodb.v20120810#TransactionCanceledException", "message": "Transaction cancelled",
            "CancellationReasons": reasons})
        .to_string()
    };
    let store = |r: &StaticReplayClient| DynamoStore {
        client: aws_sdk_dynamodb::Client::new(&config(r)),
        table: "t".into(),
    };
    let decision = RiskDecisionItem {
        run_id: RUN.into(),
        decision_id: "d".into(),
        decision: RiskDecisionKind::Override,
        reason: None,
        hotfix_run_id: None,
        principal_arn: "p".into(),
        decided_at: "2026-12-16T17:00:00.123Z".into(),
        report_disposition: "human-led".into(),
        report_head_sha: "a".repeat(40),
    };
    let two = cancelled(&["ThrottlingError", "None"]);
    let e = store(&replay(&[(400, &two)]))
        .put_risk_decision(RUN, &decision)
        .await
        .unwrap_err();
    let mut told = vec![e.to_string()];
    let event: harness_protocol::envelope::Envelope = serde_json::from_value(json!({
        "schemaVersion": harness_protocol::envelope::SCHEMA_VERSION, "eventId": "01K5ZQ4T8M3N6P7R9S0V1W2X42", "runId": RUN, "seq": 0,
        "ts": "2026-11-16T07:05:22Z", "type": "run.waiting", "authority": "harness", "payload": {"kind": "inline", "value": {}}
    }))
    .unwrap();
    let three = cancelled(&["ThrottlingError", "None", "None"]);
    let empty = r#"{"Count": 0, "Items": []}"#;
    let r = replay(&[(200, "{}"), (200, empty), (400, &three)]);
    let e = store(&r)
        .record_cancel(RUN, "2026-11-16T07:05:22Z", &event)
        .await
        .unwrap_err();
    told.push(e.to_string());
    let control = serde_json::from_value(json!({
        "runId": RUN, "agentId": "direct", "controlId": "c", "control": {"kind": "cancel"}, "createdAt": "2026-11-16T07:05:22Z"
    }))
    .unwrap();
    let r = replay(&[(200, "{}"), (200, empty), (400, &three)]);
    let e = store(&r).put_answer(&control, &event).await.unwrap_err();
    told.push(e.to_string());
    for text in told {
        assert!(text.ends_with(&format!("DynamoDB {SENTENCE}")), "{text}");
    }
}
