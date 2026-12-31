//! The DynamoDB update behind `touch_run_index` against recorded HTTP exchanges (StaticReplayClient): it addresses the
//! owner-keyed search item and sets only the outcome word and the time (and the key fields where the item is new), and a later
//! time is never overwritten by an earlier one.
#![allow(clippy::unwrap_used)]

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use ham_core::run_index::{owner_pk, search_sk};
use harness_protocol::store::RunItem;
use run_session::aws::DynamoStore;
use run_session::ports::Store;
use serde_json::{Value, json};

const RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6B7";
const OWNER: &str = "arn:aws:sts::444455556666:assumed-role/Admin/exampleuser";
const CCF: &str = r#"{"__type":"com.amazonaws.dynamodb.v20120810#ConditionalCheckFailedException","message":"The conditional request failed"}"#;
const DDB_500: &str =
    r#"{"__type":"com.amazonaws.dynamodb.v20120810#InternalServerError","message":"boom"}"#;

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
                .region(aws_sdk_dynamodb::config::Region::new("us-east-1"))
                .credentials_provider(aws_sdk_dynamodb::config::Credentials::for_tests())
                .retry_config(aws_sdk_dynamodb::config::retry::RetryConfig::disabled())
                .http_client(r.clone())
                .build(),
        ),
        table: "hamh-direct-harness".into(),
        research_table: None,
    }
}

fn bodies(r: &StaticReplayClient) -> Vec<Value> {
    r.actual_requests()
        .map(|q| serde_json::from_slice(q.body().bytes().unwrap_or_default()).unwrap())
        .collect()
}

fn run() -> RunItem {
    serde_json::from_value(json!({
        "runId": RUN, "ownerPrincipalArn": OWNER, "promptSha256": "cd".repeat(32),
        "target": {"mode": "s3-only"}, "status": "complete", "phase": "green",
        "enginePolicyVersion": 0, "createdAt": "2026-10-13T18:00:00Z", "version": 4
    }))
    .unwrap()
}

#[tokio::test]
async fn the_touch_sets_the_outcome_and_the_time_and_the_key_fields_of_a_new_item() {
    let r = replay(vec![(200, "{}")]);
    ddb(&r)
        .touch_run_index(
            &run(),
            Some("Cline reported done"),
            "2026-10-13T19:05:00Z",
            None,
        )
        .await
        .unwrap();
    let b = &bodies(&r)[0];
    assert_eq!(b["TableName"], "hamh-direct-harness");
    assert_eq!(
        b["Key"],
        json!({"PK": {"S": owner_pk(OWNER)}, "SK": {"S": search_sk("2026-10-13T18:00:00Z", RUN)}})
    );
    let expr = b["UpdateExpression"].as_str().unwrap();
    assert!(expr.starts_with("SET "), "{expr}");
    // The key fields only where the item is new; the end fields always; the start's fields never.
    assert!(expr.contains("runId = if_not_exists(runId, :r)"), "{expr}");
    assert!(
        expr.contains("createdAt = if_not_exists(createdAt, :c)"),
        "{expr}"
    );
    assert!(
        expr.contains("lastActivity = :t") && expr.contains("outcome = :o"),
        "{expr}"
    );
    assert!(
        !expr.contains("promptHead") && !expr.contains("model") && !expr.contains("repository"),
        "{expr}"
    );
    assert_eq!(
        b["ExpressionAttributeValues"][":t"],
        json!({"S": "2026-10-13T19:05:00Z"})
    );
    assert_eq!(
        b["ExpressionAttributeValues"][":o"],
        json!({"S": "Cline reported done"})
    );
    assert_eq!(b["ExpressionAttributeValues"][":r"], json!({"S": RUN}));
    assert_eq!(
        b["ExpressionAttributeValues"][":c"],
        json!({"S": "2026-10-13T18:00:00Z"})
    );
    // An earlier time never replaces a later one (a delayed retry of a first attempt).
    // On equal times the write goes through only when it cannot replace a different outcome: the start and the end of a run may share
    // a second, and two attempts of the same end carry the same word.
    assert_eq!(
        b["ConditionExpression"],
        "attribute_not_exists(lastActivity) OR lastActivity < :t OR (lastActivity = :t AND (attribute_not_exists(outcome) OR outcome = :o))"
    );
    assert!(!b.to_string().contains("ownerPrincipalArn"), "{b}");
}

#[tokio::test]
async fn without_an_outcome_only_the_time_is_set() {
    let r = replay(vec![(200, "{}")]);
    ddb(&r)
        .touch_run_index(&run(), None, "2026-10-13T19:05:00Z", None)
        .await
        .unwrap();
    let b = &bodies(&r)[0];
    let expr = b["UpdateExpression"].as_str().unwrap();
    assert!(
        expr.contains("lastActivity = :t") && !expr.contains("outcome"),
        "{expr}"
    );
    assert!(b["ExpressionAttributeValues"].get(":o").is_none());
    // No outcome to compare: the placeholder is not in the condition either (DynamoDB refuses an unused or missing value).
    assert_eq!(
        b["ConditionExpression"],
        "attribute_not_exists(lastActivity) OR lastActivity < :t OR (lastActivity = :t AND attribute_not_exists(outcome))"
    );
}

#[tokio::test]
async fn a_later_time_already_there_is_not_an_error_and_a_failed_call_is() {
    let r = replay(vec![(400, CCF), (500, DDB_500)]);
    let s = ddb(&r);
    s.touch_run_index(&run(), None, "2026-10-13T19:05:00Z", None)
        .await
        .unwrap();
    assert!(
        s.touch_run_index(&run(), None, "2026-10-13T19:05:00Z", None)
            .await
            .is_err()
    );
}

/// The end of a run and the name of a run have separate writers: the touch never names an attribute the name op owns, so neither
/// can undo the other whichever comes first.
#[tokio::test]
async fn the_touch_never_names_the_name_attributes() {
    let r = replay(vec![(200, "{}"), (200, "{}")]);
    let s = ddb(&r);
    s.touch_run_index(
        &run(),
        Some("Cline reported done"),
        "2026-10-13T19:05:00Z",
        None,
    )
    .await
    .unwrap();
    s.touch_run_index(&run(), None, "2026-10-13T19:05:00Z", None)
        .await
        .unwrap();
    for b in bodies(&r) {
        let text = b.to_string();
        for name_attribute in ["runName", "runNameSource", "runNameModel"] {
            assert!(!text.contains(name_attribute), "{name_attribute} in {text}");
        }
    }
}

// Issue 1151: the provider's text of a run the model provider stopped goes in the same update as the outcome; an outcome without it takes
// an earlier one off, and a touch without an outcome names neither.
#[tokio::test]
async fn i1151_the_providers_text_is_set_with_the_outcome() {
    let r = replay(vec![(200, "{}")]);
    ddb(&r)
        .touch_run_index(
            &run(),
            Some("Cline stopped: the model provider failed"),
            "2026-10-13T19:05:00Z",
            Some("engine error -32603: Internal error: blocked"),
        )
        .await
        .unwrap();
    let b = &bodies(&r)[0];
    let expr = b["UpdateExpression"].as_str().unwrap();
    assert!(expr.contains("providerDetail = :p"), "{expr}");
    assert!(!expr.contains("REMOVE"), "{expr}");
    assert_eq!(
        b["ExpressionAttributeValues"][":p"]["S"],
        "engine error -32603: Internal error: blocked"
    );
}

#[tokio::test]
async fn i1151_an_outcome_without_the_text_takes_an_earlier_one_off() {
    let r = replay(vec![(200, "{}")]);
    ddb(&r)
        .touch_run_index(
            &run(),
            Some("Cline reported done"),
            "2026-10-13T19:05:00Z",
            None,
        )
        .await
        .unwrap();
    let expr = bodies(&r)[0]["UpdateExpression"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(expr.ends_with(" REMOVE providerDetail"), "{expr}");
}

#[tokio::test]
async fn i1151_a_touch_without_an_outcome_names_no_providers_text() {
    let r = replay(vec![(200, "{}")]);
    ddb(&r)
        .touch_run_index(&run(), None, "2026-10-13T19:05:00Z", None)
        .await
        .unwrap();
    let expr = bodies(&r)[0]["UpdateExpression"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!expr.contains("providerDetail"), "{expr}");
}

// Issue 1161 point 12: the update of `start-session` that records the commit a run started from on its search item: `baseSha` only where it
// is not set, the key fields only where the item is new, and no attribute of another writer.
#[tokio::test]
async fn i1161_the_update_sets_the_commit_only_where_it_is_not_set() {
    let r = replay(vec![(200, "{}")]);
    let base = "2".repeat(40);
    ddb(&r)
        .put_run_fact(&run(), "baseSha", &base)
        .await
        .unwrap();
    let b = &bodies(&r)[0];
    assert_eq!(b["Key"]["PK"]["S"], owner_pk(OWNER));
    assert_eq!(b["Key"]["SK"]["S"], search_sk("2026-10-13T18:00:00Z", RUN));
    assert_eq!(
        b["UpdateExpression"],
        "SET runId = if_not_exists(runId, :r), createdAt = if_not_exists(createdAt, :c), baseSha = if_not_exists(baseSha, :b)"
    );
    assert_eq!(b["ExpressionAttributeValues"][":b"]["S"], base.as_str());
    assert!(b.get("ConditionExpression").is_none(), "{b}");
}

#[tokio::test]
async fn i1161_a_failed_update_of_the_commit_is_an_error() {
    let r = replay(vec![(500, DDB_500)]);
    assert!(
        ddb(&r)
            .put_run_fact(&run(), "baseSha", &"2".repeat(40))
            .await
            .is_err()
    );
}

// Issue 1235: an end that names its outcome word sets `outcomeCode` and the goal loop's stop (a map of `rule` and `workFiles`) in the same
// update as the label; an end with a word and no stop takes an earlier stop off; `touch_run_index` (no word) names neither.
#[tokio::test]
async fn i1235_the_end_sets_the_outcome_word_and_the_goal_stop_with_the_label() {
    let r = replay(vec![(200, "{}")]);
    let stop = harness_protocol::direct::DirectGoalStop {
        rule: "no-progress".into(),
        work_files: Some(60),
    };
    ddb(&r)
        .touch_run_index_end(
            &run(),
            Some("Cline stopped: the harness ended the run (5 rounds in a row changed no file)"),
            "2026-10-13T19:05:00Z",
            None,
            Some("stopped_other"),
            Some(&stop),
        )
        .await
        .unwrap();
    let b = &bodies(&r)[0];
    let expr = b["UpdateExpression"].as_str().unwrap();
    assert!(expr.contains("outcome = :o"), "{expr}");
    assert!(expr.contains("outcomeCode = :oc"), "{expr}");
    assert!(expr.contains("goalStop = :gs"), "{expr}");
    let removes = expr.split_once(" REMOVE ").map_or("", |(_, r)| r);
    assert!(!removes.contains("goalStop"), "{expr}");
    assert_eq!(
        b["ExpressionAttributeValues"][":oc"],
        json!({"S": "stopped_other"})
    );
    assert_eq!(
        b["ExpressionAttributeValues"][":gs"],
        json!({"M": {"rule": {"S": "no-progress"}, "workFiles": {"N": "60"}}})
    );
    // The condition is the one of every end: a later time, or the same time and the same label.
    assert_eq!(
        b["ConditionExpression"],
        "attribute_not_exists(lastActivity) OR lastActivity < :t OR (lastActivity = :t AND (attribute_not_exists(outcome) OR outcome = :o))"
    );
}

#[tokio::test]
async fn i1235_an_end_without_a_stop_takes_an_earlier_one_off_and_an_older_caller_names_neither() {
    let r = replay(vec![(200, "{}"), (200, "{}")]);
    let s = ddb(&r);
    s.touch_run_index_end(
        &run(),
        Some("Cline reported done"),
        "2026-10-13T19:05:00Z",
        None,
        Some("reported_done"),
        None,
    )
    .await
    .unwrap();
    s.touch_run_index(
        &run(),
        Some("Cline reported done"),
        "2026-10-13T19:05:00Z",
        None,
    )
    .await
    .unwrap();
    let b = bodies(&r);
    let first = b[0]["UpdateExpression"].as_str().unwrap();
    assert!(first.contains("outcomeCode = :oc"), "{first}");
    assert!(
        first.ends_with(" REMOVE providerDetail, goalStop"),
        "{first}"
    );
    let second = b[1]["UpdateExpression"].as_str().unwrap();
    assert!(
        !second.contains("outcomeCode") && !second.contains("goalStop"),
        "{second}"
    );
}

// Issue 1362: an end that names its word sets the model a switched run ended on (`endedOnModelId`, a string) and its switch count
// (`modelSwitches`, a number) in the same update as the label; an end with a word and without them takes earlier ones off; `touch_run_index`
// (no word) names neither.
#[tokio::test]
async fn i1362_the_end_sets_the_ended_on_model_and_count_or_takes_them_off() {
    let r = replay(vec![(200, "{}"), (200, "{}"), (200, "{}")]);
    let s = ddb(&r);
    s.touch_run_index_ended_on(
        &run(),
        Some("Cline reported done"),
        "2026-12-11T09:15:03Z",
        None,
        Some("reported_done"),
        None,
        Some(("us.openai.gpt-6.1-sol", 5)),
    )
    .await
    .unwrap();
    s.touch_run_index_ended_on(
        &run(),
        Some("Cline reported done"),
        "2026-12-11T09:15:04Z",
        None,
        Some("reported_done"),
        None,
        None,
    )
    .await
    .unwrap();
    s.touch_run_index(
        &run(),
        Some("Cline reported done"),
        "2026-12-11T09:15:05Z",
        None,
    )
    .await
    .unwrap();
    let b = bodies(&r);
    let set = b[0]["UpdateExpression"].as_str().unwrap();
    assert!(set.contains("endedOnModelId = :em"), "{set}");
    assert!(set.contains("modelSwitches = :ms"), "{set}");
    assert!(set.contains("outcomeCode = :oc"), "{set}");
    let removes = set.split_once(" REMOVE ").map_or("", |(_, r)| r);
    assert!(
        !removes.contains("endedOnModelId") && !removes.contains("modelSwitches"),
        "{set}"
    );
    assert_eq!(
        b[0]["ExpressionAttributeValues"][":em"],
        json!({"S": "us.openai.gpt-6.1-sol"})
    );
    assert_eq!(b[0]["ExpressionAttributeValues"][":ms"], json!({"N": "5"}));
    let off = b[1]["UpdateExpression"].as_str().unwrap();
    let removes = off.split_once(" REMOVE ").map_or("", |(_, r)| r);
    assert!(
        removes.contains("endedOnModelId") && removes.contains("modelSwitches"),
        "{off}"
    );
    assert!(!off.contains(":em") && !off.contains(":ms"), "{off}");
    let older = b[2]["UpdateExpression"].as_str().unwrap();
    assert!(
        !older.contains("endedOnModelId") && !older.contains("modelSwitches"),
        "{older}"
    );
}

/// Row R43 (review): the search item of the next run of a series. The adapter's update sets the start fields control-api's start sets,
/// each only where it is not set (`if_not_exists`), on the owner-keyed item, with no condition and no attribute another writer owns.
#[tokio::test]
async fn r43fix_the_start_fields_of_a_series_run_are_set_only_where_they_are_not_set() {
    let r = replay(vec![(200, "{}"), (500, DDB_500)]);
    let s = ddb(&r);
    let item = ham_core::run_index::RunIndexItem::at_start(
        RUN,
        "2026-10-13T18:00:00Z",
        "Run the nightly dependency audit",
        Some("us.anthropic.claude-opus-5-5"),
        &harness_protocol::target::RunTarget::S3Only,
    );
    s.put_run_index_start(OWNER, &item).await.unwrap();
    let b = &bodies(&r)[0];
    assert_eq!(
        b["Key"],
        json!({"PK": {"S": owner_pk(OWNER)}, "SK": {"S": search_sk("2026-10-13T18:00:00Z", RUN)}})
    );
    let expr = b["UpdateExpression"].as_str().unwrap();
    for set in [
        "runId = if_not_exists(runId, :r)",
        "createdAt = if_not_exists(createdAt, :c)",
        "promptHead = if_not_exists(promptHead, :p)",
        "promptTruncated = if_not_exists(promptTruncated, :pt)",
        "repository = if_not_exists(repository, :repo)",
        "lastActivity = if_not_exists(lastActivity, :la)",
        "model = if_not_exists(model, :m)",
    ] {
        assert!(expr.contains(set), "{set}: {expr}");
    }
    assert!(
        !expr.contains("outcome") && !expr.contains("runName") && !expr.contains("runTags"),
        "{expr}"
    );
    assert_eq!(
        b["ExpressionAttributeValues"][":p"],
        json!({"S": "Run the nightly dependency audit"})
    );
    assert_eq!(
        b["ExpressionAttributeValues"][":repo"],
        json!({"S": "s3-only"})
    );
    assert!(b.get("ConditionExpression").is_none(), "{b}");
    assert!(!b.to_string().contains("ownerPrincipalArn"), "{b}");
    // A failed call is an error (the series write logs it and goes on).
    assert!(s.put_run_index_start(OWNER, &item).await.is_err());
}
