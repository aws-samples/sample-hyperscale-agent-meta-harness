//! Issue 569: the AWS adapters of the tag synonyms, over the SDK's replay client. The request after a tag edit is ONE asynchronous
//! invoke (`x-amz-invocation-type: Event`) of the run-session function with the op `tag-synonyms`, and its errors have fixed words; the
//! page of `GET /v1/tags/synonyms` is one `Query` of the caller's partition by the `TSYN#` prefix with no `Limit`, and its token starts the
//! next page inside that partition only.
#![allow(clippy::unwrap_used)]

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use control_api::aws::{DynamoStore, RunSessionHelper};
use control_api::handler::{Store, StoreError};
use control_api::tag_synonyms::{decode_token, encode_token, request_payload};
use ham_core::run_index::owner_pk;
use ham_core::runtag::dynamo::synonyms_sk;
use harness_protocol::target::E2E_ACCOUNT;
use serde_json::{Value, json};

const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";

fn owner() -> String {
    format!("arn:aws:sts::{E2E_ACCOUNT}:assumed-role/Admin/person")
}

/// One scripted answer of the service: the status, the headers and the body.
type Scripted<'a> = (u16, Vec<(&'a str, &'a str)>, String);

fn replay(responses: Vec<Scripted<'_>>) -> StaticReplayClient {
    StaticReplayClient::new(
        responses
            .into_iter()
            .map(|(status, headers, body)| {
                let mut response = http::Response::builder().status(status);
                for (k, v) in headers {
                    response = response.header(k, v);
                }
                ReplayEvent::new(
                    http::Request::builder()
                        .uri("https://example.invalid/")
                        .body(SdkBody::empty())
                        .unwrap(),
                    response.body(SdkBody::from(body)).unwrap(),
                )
            })
            .collect(),
    )
}

macro_rules! client {
    ($sdk:ident, $http:expr) => {
        $sdk::Client::from_conf(
            $sdk::Config::builder()
                .behavior_version_latest()
                .region($sdk::config::Region::new("us-west-2"))
                .credentials_provider($sdk::config::Credentials::for_tests())
                .retry_config($sdk::config::retry::RetryConfig::disabled())
                .http_client($http.clone())
                .build(),
        )
    };
}

fn helper(r: &StaticReplayClient) -> RunSessionHelper {
    RunSessionHelper {
        client: client!(aws_sdk_lambda, r),
        function: "hamh-direct-run-session".into(),
    }
}

#[tokio::test]
async fn i569_the_request_is_one_event_invoke_of_the_op() {
    let r = replay(vec![(202, vec![], String::new())]);
    helper(&r)
        .request_tag_synonyms(&[RUN.to_string()])
        .await
        .unwrap();
    let sent: Vec<_> = r.actual_requests().collect();
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0]
            .uri()
            .contains("/functions/hamh-direct-run-session/invocations")
    );
    assert_eq!(
        sent[0].headers().get("x-amz-invocation-type"),
        Some("Event")
    );
    let body: Value = serde_json::from_slice(sent[0].body().bytes().unwrap()).unwrap();
    assert_eq!(body, json!({"op": "tag-synonyms", "runIds": [RUN]}));
    assert_eq!(
        request_payload(&[]),
        json!({"op": "tag-synonyms", "runIds": []})
    );
}

#[tokio::test]
async fn i569_an_invoke_failure_has_fixed_words() {
    for (status, kind, words, want_setup) in [
        (
            403,
            "AccessDeniedException",
            "(AccessDeniedException)",
            true,
        ),
        (
            404,
            "ResourceNotFoundException",
            "(ResourceNotFoundException)",
            true,
        ),
        (
            429,
            "TooManyRequestsException",
            "Lambda asked to slow down (too many requests at once); wait a minute, then try again",
            false,
        ),
    ] {
        let r = replay(vec![(
            status,
            vec![("x-amzn-errortype", kind)],
            json!({"message": "secret detail of the service"}).to_string(),
        )]);
        let e = helper(&r)
            .request_tag_synonyms(&[RUN.to_string()])
            .await
            .unwrap_err();
        let text = format!("{e:?}");
        assert!(!text.contains("secret detail"), "{text}");
        assert!(text.contains(words), "{text}");
        assert_eq!(matches!(e, StoreError::NotSetUp(_)), want_setup, "{text}");
    }
}

#[tokio::test]
async fn i569_the_page_is_one_query_of_the_callers_partition_with_no_limit() {
    let me = owner();
    let sk = synonyms_sk("topic:log-parsing");
    let page = json!({
        "Items": [
            {"tag": {"S": "topic:log-parsing"}, "syn": {"L": [{"S": "logfile reading"}, {"S": "error parsing"}, {"S": "log analysis"}, {"S": "parse errors"}]}},
            {"tag": {"S": "tech:broken"}, "syn": {"S": "not a list"}}
        ],
        "LastEvaluatedKey": {"PK": {"S": owner_pk(&me)}, "SK": {"S": sk}}
    });
    let r = replay(vec![
        (
            200,
            vec![("content-type", "application/x-amz-json-1.0")],
            page.to_string(),
        ),
        (
            200,
            vec![("content-type", "application/x-amz-json-1.0")],
            json!({"Items": []}).to_string(),
        ),
    ]);
    let store = DynamoStore {
        client: client!(aws_sdk_dynamodb, r),
        table: "hamh-direct-harness".into(),
    };
    let first = store.list_tag_synonyms(&me, None).await.unwrap();
    assert_eq!(
        first.entries.len(),
        1,
        "an item that is not a tag and a list of text is left out"
    );
    assert_eq!(first.entries[0].0, "topic:log-parsing");
    let token = first.next_token.clone().unwrap();
    assert_eq!(decode_token(&me, &token).unwrap().1, sk);
    let second = store.list_tag_synonyms(&me, Some(&token)).await.unwrap();
    assert!(second.entries.is_empty() && second.next_token.is_none());
    let bodies: Vec<Value> = r
        .actual_requests()
        .map(|q| serde_json::from_slice(q.body().bytes().unwrap()).unwrap())
        .collect();
    assert_eq!(bodies.len(), 2);
    for b in &bodies {
        assert!(b.get("Limit").is_none(), "no Limit: {b}");
        assert_eq!(
            b["KeyConditionExpression"],
            "#pk = :pk AND begins_with(#sk, :sk)"
        );
        assert_eq!(b["ExpressionAttributeValues"][":pk"]["S"], owner_pk(&me));
        assert_eq!(b["ExpressionAttributeValues"][":sk"]["S"], "TSYN#");
        assert_eq!(b["Select"], "SPECIFIC_ATTRIBUTES");
    }
    assert!(bodies[0].get("ExclusiveStartKey").is_none());
    assert_eq!(bodies[1]["ExclusiveStartKey"]["PK"]["S"], owner_pk(&me));
    assert_eq!(bodies[1]["ExclusiveStartKey"]["SK"]["S"], sk);

    // A token of another caller, or one that names a key outside the dictionary, is refused before any read.
    let r = replay(vec![]);
    let store = DynamoStore {
        client: client!(aws_sdk_dynamodb, r),
        table: "hamh-direct-harness".into(),
    };
    let other = format!("arn:aws:sts::{E2E_ACCOUNT}:assumed-role/Admin/other");
    for bad in [
        encode_token(&other, &sk),
        encode_token(&me, "SRCH#2026-01-01T00:00:00Z#01K5ZQ4T8M3N6P7R9S0V1W2X3Y"),
        encode_token(&me, "TSYN#short"),
        "%%%".to_string(),
    ] {
        assert_eq!(
            store.list_tag_synonyms(&me, Some(&bad)).await.unwrap_err(),
            StoreError::BadCursor
        );
    }
    assert_eq!(r.actual_requests().count(), 0);
}

#[test]
fn i569_every_token_the_route_issues_reads_back() {
    // The token holds the caller's principal ARN. An IAM user's ARN carries its path (IAM allows up to 512 characters of U+0021 to
    // U+007E, `"` and `\` among them, which JSON escapes to two bytes each) and a name of up to 64: every token the route hands out to
    // such a caller is one it reads back.
    let path = format!("/{}/", "\"".repeat(510));
    let caller = format!("arn:aws:iam::{E2E_ACCOUNT}:user{path}{}", "u".repeat(64));
    let sk = synonyms_sk("topic:log-parsing");
    let token = encode_token(&caller, &sk);
    assert_eq!(
        decode_token(&caller, &token).unwrap().1,
        sk,
        "{} characters",
        token.len()
    );
}
