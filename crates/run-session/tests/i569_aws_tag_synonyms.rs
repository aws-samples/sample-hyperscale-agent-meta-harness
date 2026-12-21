//! Issue 569: the DynamoDB calls behind the tag synonyms of run-session, against recorded HTTP exchanges (StaticReplayClient). The batch
//! read names the keys of the tags in the owner's partition and projects the key and the tag only; the keys DynamoDB leaves unprocessed
//! are asked once more and a key left after that is unknown. The put sends the item of `runtag::dynamo::synonyms_put` with its condition;
//! a failed condition is `false`. The read of a run's tag lists is one consistent read of its own search item.
#![allow(clippy::unwrap_used)]

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use ham_core::run_index::{owner_pk, search_sk};
use ham_core::runtag::dynamo::{synonyms_put, synonyms_sk};
use harness_protocol::store::RunItem;
use harness_protocol::target::E2E_ACCOUNT;
use run_session::aws::DynamoStore;
use run_session::ports::Store;
use serde_json::{Value, json};

const RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6B7";
const CREATED: &str = "2026-10-13T18:00:00Z";
const TABLE: &str = "hamh-direct-harness";
const CCF: &str = r#"{"__type":"com.amazonaws.dynamodb.v20120810#ConditionalCheckFailedException","message":"The conditional request failed"}"#;

fn owner() -> String {
    format!("arn:aws:sts::{E2E_ACCOUNT}:assumed-role/Admin/tester")
}

fn replay(responses: Vec<(u16, String)>) -> StaticReplayClient {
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
                        .body(SdkBody::from(body))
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
        table: TABLE.into(),
        research_table: None,
    }
}

fn bodies(r: &StaticReplayClient) -> Vec<Value> {
    r.actual_requests()
        .map(|q| serde_json::from_slice(q.body().bytes().unwrap_or_default()).unwrap())
        .collect()
}

fn key(tag: &str) -> Value {
    json!({"PK": {"S": owner_pk(&owner())}, "SK": {"S": synonyms_sk(tag)}})
}

fn tags() -> Vec<String> {
    ["topic:log-parsing", "tech:rust", "topic:billing-export"]
        .iter()
        .map(|t| (*t).to_string())
        .collect()
}

#[tokio::test]
async fn i569_the_batch_read_asks_once_more_and_a_key_left_twice_is_unknown() {
    let first = json!({
        "Responses": {TABLE: [{"SK": {"S": synonyms_sk("topic:log-parsing")}, "tag": {"S": "topic:log-parsing"}}]},
        "UnprocessedKeys": {TABLE: {"Keys": [key("tech:rust")]}}
    });
    let second =
        json!({"Responses": {TABLE: []}, "UnprocessedKeys": {TABLE: {"Keys": [key("tech:rust")]}}});
    let r = replay(vec![(200, first.to_string()), (200, second.to_string())]);
    let got = ddb(&r)
        .synonym_lookup(&owner_pk(&owner()), &tags())
        .await
        .unwrap();
    assert_eq!(got.held, ["topic:log-parsing"]);
    assert_eq!(
        got.unknown,
        ["tech:rust"],
        "not held, not missing: not sent"
    );
    let sent = bodies(&r);
    assert_eq!(
        sent.len(),
        2,
        "one read and one more for the unprocessed key"
    );
    let asked = &sent[0]["RequestItems"][TABLE];
    assert_eq!(asked["Keys"].as_array().unwrap().len(), 3);
    for k in asked["Keys"].as_array().unwrap() {
        assert_eq!(
            k["PK"]["S"],
            owner_pk(&owner()),
            "the owner's partition only"
        );
        assert!(k["SK"]["S"].as_str().unwrap().starts_with("TSYN#"));
    }
    assert_eq!(asked["ProjectionExpression"], "#sk, #tag");
    assert_eq!(
        asked["ExpressionAttributeNames"],
        json!({"#sk": "SK", "#tag": "tag"})
    );
    assert_eq!(
        sent[1]["RequestItems"][TABLE]["Keys"],
        json!([key("tech:rust")])
    );
}

#[tokio::test]
async fn i569_a_whole_read_needs_one_call_and_a_failure_is_an_error() {
    let all = json!({"Responses": {TABLE: []}});
    let r = replay(vec![(200, all.to_string())]);
    let got = ddb(&r)
        .synonym_lookup(&owner_pk(&owner()), &tags())
        .await
        .unwrap();
    assert!(got.held.is_empty() && got.unknown.is_empty());
    assert_eq!(bodies(&r).len(), 1);
    let r = replay(vec![(
        500,
        r#"{"__type":"com.amazonaws.dynamodb.v20120810#InternalServerError","message":"boom"}"#
            .into(),
    )]);
    assert!(
        ddb(&r)
            .synonym_lookup(&owner_pk(&owner()), &tags())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn i569_the_put_is_the_spec_with_its_condition_and_a_lost_condition_is_false() {
    let syn: Vec<String> = [
        "logfile reading",
        "error parsing",
        "log analysis",
        "parse errors",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    let spec = synonyms_put(
        &owner_pk(&owner()),
        "topic:log-parsing",
        &syn,
        "2026-12-18T00:00:00Z",
        "us.anthropic.claude-haiku-5-5",
        "ts-1",
    );
    let r = replay(vec![(200, "{}".into()), (400, CCF.into())]);
    assert!(ddb(&r).put_synonyms(&spec).await.unwrap());
    assert!(
        !ddb(&r).put_synonyms(&spec).await.unwrap(),
        "another fill stored it first"
    );
    let sent = bodies(&r);
    assert_eq!(sent[0]["TableName"], TABLE);
    assert_eq!(sent[0]["ConditionExpression"], "attribute_not_exists(#sk)");
    assert_eq!(sent[0]["ExpressionAttributeNames"], json!({"#sk": "SK"}));
    let item = &sent[0]["Item"];
    assert_eq!(item["PK"]["S"], owner_pk(&owner()));
    assert_eq!(item["SK"]["S"], synonyms_sk("topic:log-parsing"));
    assert_eq!(item["tag"]["S"], "topic:log-parsing");
    assert_eq!(item["syn"]["L"].as_array().unwrap().len(), 4);
    assert_eq!(item["synVer"]["S"], "ts-1");
    let mut names: Vec<&str> = item
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["PK", "SK", "syn", "synAt", "synModel", "synVer", "tag"]
    );
    let r = replay(vec![(
        500,
        r#"{"__type":"com.amazonaws.dynamodb.v20120810#InternalServerError","message":"boom"}"#
            .into(),
    )]);
    assert!(ddb(&r).put_synonyms(&spec).await.is_err());
}

fn run() -> RunItem {
    serde_json::from_value(json!({
        "runId": RUN, "ownerPrincipalArn": owner(), "promptSha256": "cd".repeat(32),
        "target": {"mode": "s3-only"}, "status": "active", "phase": "planning",
        "enginePolicyVersion": 0, "createdAt": CREATED, "version": 1
    }))
    .unwrap()
}

#[tokio::test]
async fn i569_the_tag_lists_are_one_consistent_read_of_the_runs_own_item() {
    let item = json!({"Item": {
        "runTags": {"L": [{"S": "topic:log-parsing"}]},
        "runTagsUser": {"L": [{"S": "project:billing-export"}]},
        "runTagsOff": {"L": [{"S": "tech:java"}]},
        "repository": {"S": "cc:billing-export"}
    }});
    let r = replay(vec![(200, item.to_string()), (200, "{}".into())]);
    let got = ddb(&r).run_tag_lists(&run()).await.unwrap().unwrap();
    assert_eq!(got.auto, ["topic:log-parsing"]);
    assert_eq!(got.user, ["project:billing-export"]);
    assert_eq!(got.off, ["tech:java"]);
    assert_eq!(got.repository, "cc:billing-export");
    assert_eq!(
        ddb(&r).run_tag_lists(&run()).await.unwrap(),
        None,
        "no item"
    );
    let sent = bodies(&r);
    assert_eq!(sent[0]["Key"]["PK"]["S"], owner_pk(&owner()));
    assert_eq!(sent[0]["Key"]["SK"]["S"], search_sk(CREATED, RUN));
    assert_eq!(sent[0]["ConsistentRead"], true);
    let projection = sent[0]["ProjectionExpression"].as_str().unwrap();
    for name in ["#runTags", "#runTagsUser", "#runTagsOff", "#repository"] {
        assert!(projection.contains(name), "{projection}");
    }
}
