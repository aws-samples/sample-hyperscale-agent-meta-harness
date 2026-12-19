//! Issue 763: the DynamoDB adapter of the risk decisions against recorded HTTP exchanges (StaticReplayClient), as `aws_adapters.rs` does:
//! the transaction of the history row and the pointer, the newest-first Query of `RISKDEC#` rows, and the consistent read of the pointer.
//! No network.
#![allow(clippy::unwrap_used)]

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use control_api::aws::DynamoStore;
use control_api::handler::{RiskDecisionWrite, Store, StoreError};
use harness_protocol::risk_decision::{RiskDecisionItem, RiskDecisionKind};
use serde_json::{Value, json};

const RUN: &str = "01M5A2R7K3000000000000000R";
const ID: &str = "01M5A2R7K3000000000000000D";
const AT: &str = "2026-12-16T17:00:00.123Z";

fn replay(responses: Vec<(u16, &str)>) -> StaticReplayClient {
    StaticReplayClient::new(
        responses
            .into_iter()
            .map(|(status, body)| {
                ReplayEvent::new(
                    http::Request::builder()
                        .uri("https://example.invalid/")
                        .body(SdkBody::empty())
                        .unwrap(),
                    http::Response::builder()
                        .status(status)
                        .header("content-type", "application/x-amz-json-1.0")
                        .body(SdkBody::from(body.to_string()))
                        .unwrap(),
                )
            })
            .collect(),
    )
}

fn ddb(r: &StaticReplayClient) -> DynamoStore {
    DynamoStore {
        client: aws_sdk_dynamodb::Client::from_conf(
            aws_sdk_dynamodb::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_dynamodb::config::Region::new(
                    harness_protocol::target::E2E_REGION,
                ))
                .credentials_provider(aws_sdk_dynamodb::config::Credentials::for_tests())
                .retry_config(aws_sdk_dynamodb::config::retry::RetryConfig::disabled())
                .http_client(r.clone())
                .build(),
        ),
        table: "hamh-test-harness".into(),
    }
}

fn bodies(r: &StaticReplayClient) -> Vec<Value> {
    r.actual_requests()
        .map(|q| serde_json::from_slice(q.body().bytes().unwrap_or_default()).unwrap())
        .collect()
}

fn targets(r: &StaticReplayClient) -> Vec<String> {
    r.actual_requests()
        .map(|q| {
            q.headers()
                .get("x-amz-target")
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

fn principal() -> String {
    format!(
        "arn:aws:sts::{}:assumed-role/Reviewer/alice",
        harness_protocol::target::E2E_ACCOUNT
    )
}

fn item() -> RiskDecisionItem {
    RiskDecisionItem {
        run_id: RUN.into(),
        decision_id: ID.into(),
        decision: RiskDecisionKind::Override,
        reason: Some("a protected flow".into()),
        hotfix_run_id: None,
        principal_arn: principal(),
        decided_at: AT.into(),
        report_disposition: "human-led".into(),
        report_head_sha: "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b".into(),
    }
}

/// The stored row as the table returns it, under `sk`.
fn stored(sk: &str) -> Value {
    json!({
        "PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": sk}, "runId": {"S": RUN}, "decisionId": {"S": ID},
        "decision": {"S": "override"}, "reason": {"S": "a protected flow"}, "principalArn": {"S": principal()},
        "decidedAt": {"S": AT}, "reportDisposition": {"S": "human-led"},
        "reportHeadSha": {"S": "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b"}
    })
}

#[tokio::test]
async fn i763_the_record_is_one_transaction_of_the_history_row_and_the_conditional_pointer() {
    let r = replay(vec![(200, "{}")]);
    let s = ddb(&r);
    assert_eq!(
        s.put_risk_decision(RUN, &item()).await.unwrap(),
        RiskDecisionWrite::Recorded
    );
    assert_eq!(targets(&r), ["DynamoDB_20120810.TransactWriteItems"]);
    let b = &bodies(&r)[0];
    let items = b["TransactItems"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{b}");
    let history = &items[0]["Put"];
    let pointer = &items[1]["Put"];
    assert_eq!(history["TableName"], "hamh-test-harness");
    assert_eq!(history["Item"]["PK"]["S"], format!("RUN#{RUN}"));
    assert_eq!(history["Item"]["SK"]["S"], format!("RISKDEC#{AT}#{ID}"));
    assert!(history.get("ConditionExpression").is_none(), "{history}");
    assert_eq!(pointer["Item"]["PK"]["S"], format!("RUN#{RUN}"));
    assert_eq!(pointer["Item"]["SK"]["S"], format!("RISKID#{ID}"));
    assert_eq!(pointer["ConditionExpression"], "attribute_not_exists(PK)");
    for row in [history, pointer] {
        assert_eq!(row["Item"]["decision"]["S"], "override");
        assert_eq!(row["Item"]["principalArn"]["S"], principal());
        assert_eq!(row["Item"]["reason"]["S"], "a protected flow");
        assert!(row["Item"].get("hotfixRunId").is_none(), "{row}");
    }
}

#[tokio::test]
async fn i763_a_pointer_that_is_there_reads_the_stored_decision_and_other_failures_are_unavailable()
{
    let cancelled = r#"{"__type":"com.amazonaws.dynamodb.v20120810#TransactionCanceledException",
      "message":"Transaction cancelled [None, ConditionalCheckFailed]",
      "CancellationReasons":[{"Code":"None"},{"Code":"ConditionalCheckFailed"}]}"#;
    let conflict = r#"{"__type":"com.amazonaws.dynamodb.v20120810#TransactionCanceledException",
      "message":"Transaction cancelled [TransactionConflict, None]",
      "CancellationReasons":[{"Code":"TransactionConflict"},{"Code":"None"}]}"#;
    let throttled = r#"{"__type":"com.amazonaws.dynamodb.v20120810#ThrottlingException","message":"slow down"}"#;
    let got = json!({"Item": stored(&format!("RISKID#{ID}"))}).to_string();
    let r = replay(vec![
        (400, cancelled),
        (200, &got),
        (400, cancelled),
        (200, "{}"),
        (400, conflict),
        (400, throttled),
    ]);
    let s = ddb(&r);
    match s.put_risk_decision(RUN, &item()).await.unwrap() {
        RiskDecisionWrite::Exists(i) => assert_eq!(*i, item()),
        other => panic!("{other:?}"),
    }
    // A failed condition whose pointer reads as absent, a conflict and a throttle are faults a retry may pass.
    for _ in 0..3 {
        assert!(matches!(
            s.put_risk_decision(RUN, &item()).await,
            Err(StoreError::Unavailable(_))
        ));
    }
    let t = targets(&r);
    assert_eq!(t[1], "DynamoDB_20120810.GetItem");
    let b = bodies(&r);
    assert_eq!(b[1]["Key"]["SK"]["S"], format!("RISKID#{ID}"));
    assert_eq!(b[1]["ConsistentRead"], true);
}

#[tokio::test]
async fn i763_the_pointer_is_one_consistent_get_and_the_history_one_newest_first_query() {
    let got = json!({"Item": stored(&format!("RISKID#{ID}"))}).to_string();
    let page = json!({
        "Items": [stored(&format!("RISKDEC#{AT}#{ID}")), {"PK": {"S": "x"}, "SK": {"S": "RISKDEC#bad"}}],
        "Count": 2,
        "LastEvaluatedKey": {"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": format!("RISKDEC#{AT}#{ID}")}}
    })
    .to_string();
    let last = json!({"Items": [], "Count": 0}).to_string();
    let r = replay(vec![(200, &got), (200, "{}"), (200, &page), (200, &last)]);
    let s = ddb(&r);
    assert_eq!(s.risk_decision_by_id(RUN, ID).await.unwrap(), Some(item()));
    assert_eq!(s.risk_decision_by_id(RUN, ID).await.unwrap(), None);
    let (items, more) = s.risk_decisions(RUN, None).await.unwrap();
    assert_eq!(
        items,
        vec![item()],
        "the row that does not decode is left out"
    );
    assert!(more);
    assert_eq!(
        s.risk_decisions(RUN, Some(1)).await.unwrap(),
        (vec![], false)
    );
    let b = bodies(&r);
    assert_eq!(b[0]["Key"]["PK"]["S"], format!("RUN#{RUN}"));
    assert_eq!(b[0]["Key"]["SK"]["S"], format!("RISKID#{ID}"));
    assert_eq!(b[0]["ConsistentRead"], true);
    for q in [&b[2], &b[3]] {
        assert_eq!(
            q["KeyConditionExpression"],
            "PK = :pk AND begins_with(SK, :sk)"
        );
        assert_eq!(
            q["ExpressionAttributeValues"][":pk"]["S"],
            format!("RUN#{RUN}")
        );
        assert_eq!(q["ExpressionAttributeValues"][":sk"]["S"], "RISKDEC#");
        assert_eq!(q["ScanIndexForward"], false);
        assert_eq!(q["ConsistentRead"], true);
    }
    assert!(b[2].get("Limit").is_none(), "{}", b[2]);
    assert_eq!(b[3]["Limit"], 1);
    assert_eq!(
        targets(&r),
        [
            "DynamoDB_20120810.GetItem",
            "DynamoDB_20120810.GetItem",
            "DynamoDB_20120810.Query",
            "DynamoDB_20120810.Query"
        ]
    );
}
