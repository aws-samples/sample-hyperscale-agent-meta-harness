//! DynamoDB, S3 and Step Functions adapters against recorded HTTP exchanges (aws-smithy
//! StaticReplayClient, as in crates/worker-api/tests/aws_adapters.rs): the exact requests they send
//! and how they read the responses. No network.

#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use control_api::aws::{DynamoStore, PageSkips, S3Blobs, SfnExecution, skip_line};
use control_api::handler::{Blobs, DeployLock, DeployedAs, Execution, Store, StoreError, TagRead};
use ham_core::run_index::{RunIndexItem, owner_pk, search_sk};
use ham_core::runtag::dynamo::{edit_update, expr_rejects};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::store::{ArtifactKind, GoalItem, IdempotencyItem, RunItem};
use harness_protocol::target::RunTarget;
use serde_json::{Value, json};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
const OWNER: &str = "arn:aws:sts::800000000022:assumed-role/Admin/testuser";
const CCF: &str = r#"{"__type":"com.amazonaws.dynamodb.v20120810#ConditionalCheckFailedException","message":"The conditional request failed"}"#;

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

fn ddb(r: &StaticReplayClient) -> DynamoStore {
    DynamoStore {
        client: client!(aws_sdk_dynamodb, r),
        table: "hamh-live-harness".into(),
    }
}

fn bodies(r: &StaticReplayClient) -> Vec<Value> {
    r.actual_requests()
        .map(|q| serde_json::from_slice(q.body().bytes().unwrap_or_default()).unwrap())
        .collect()
}

fn claim(run_id: &str) -> IdempotencyItem {
    IdempotencyItem {
        principal_arn: OWNER.into(),
        idempotency_key: "k-1".into(),
        run_id: run_id.into(),
        request_sha256: "ab".repeat(32),
        claimed_at: "2026-09-25T20:00:00Z".into(),
    }
}

fn run_item() -> RunItem {
    RunItem {
        pause_wait: None,
        acting_principal_arn: None,
        required_base_sha: None,
        start_inputs: None,
        test_account: None,
        delivery_problem: None,
        report_after: false,
        start_tags: Vec::new(),
        schedule: None,
        scheduled_from: None,
        external_ref: None,
        cancel_requested_at: None,
        run_id: RUN.into(),
        owner_principal_arn: OWNER.into(),
        prompt_sha256: "cd".repeat(32),
        target: RunTarget::S3Only,
        base_ref: None,
        status: GoalStatus::Active,
        phase: GoalPhase::Planning,
        budget: None,
        deployment_digest: None,
        source_tree: None,
        engine_policy_version: 1,
        created_at: "2026-09-25T20:00:00Z".into(),
        version: 1,
        runtime_version: None,
        runtime_endpoint: None,
        aborted: None,
        continue_from: None,
        status_reason: None,
        resume_mode: None,
        slice: None,
        max_run_s: None,
        engine: None,
        recovered_copy: None,
        backend_version: None,
        start_when: None,
        uploads: None,
        update_wait: None,
        watch_acks: Vec::new(),
        watch_session: None,
    }
}

fn goal_item() -> GoalItem {
    serde_json::from_value(json!({
        "runId": RUN, "objective": "x", "requirements": [], "specSha256": "", "acceptanceSha256": "",
        "status": "active", "phase": "planning", "version": 1
    }))
    .unwrap()
}

fn created() -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: "01K5ZQ4T8M3N6P7R9S0V1W2X40".into(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: 0,
        ts: "2026-09-25T20:00:00Z".into(),
        event_type: EventType::RunCreated,
        authority: Authority::Harness,
        payload: Payload::Inline {
            value: json!({"target": {"mode": "s3-only"}}),
        },
    }
}

#[tokio::test]
async fn a_claim_is_a_conditional_put_of_the_idempotency_item() {
    let r = replay(vec![(200, "{}")]);
    let got = ddb(&r).claim_idempotency(&claim(RUN)).await.unwrap();
    assert_eq!(got, claim(RUN));
    let b = &bodies(&r)[0];
    assert_eq!(b["TableName"], "hamh-live-harness");
    assert_eq!(b["ConditionExpression"], "attribute_not_exists(PK)");
    assert_eq!(b["Item"]["PK"]["S"], format!("IDEM#{OWNER}#k-1"));
    assert_eq!(b["Item"]["SK"]["S"], "META");
    assert_eq!(b["Item"]["runId"]["S"], RUN);
    assert_eq!(b["Item"]["requestSha256"]["S"], "ab".repeat(32));
}

#[tokio::test]
async fn a_lost_claim_returns_the_stored_claim_read_consistently() {
    let stored = format!(
        r#"{{"Item": {{"PK": {{"S": "IDEM#{OWNER}#k-1"}}, "SK": {{"S": "META"}}, "principalArn": {{"S": "{OWNER}"}},
        "idempotencyKey": {{"S": "k-1"}}, "runId": {{"S": "01K5ZQ4T8M3N6P7R9S0V1W2X00"}},
        "requestSha256": {{"S": "{}"}}, "claimedAt": {{"S": "2026-09-25T19:59:00Z"}}}}}}"#,
        "ab".repeat(32)
    );
    let r = replay(vec![(400, CCF), (200, &stored)]);
    let got = ddb(&r).claim_idempotency(&claim(RUN)).await.unwrap();
    assert_eq!(got.run_id, "01K5ZQ4T8M3N6P7R9S0V1W2X00");
    let b = &bodies(&r)[1];
    assert_eq!(b["ConsistentRead"], true);
    assert_eq!(
        b["Key"],
        json!({"PK": {"S": format!("IDEM#{OWNER}#k-1")}, "SK": {"S": "META"}})
    );
}

#[tokio::test]
async fn create_run_writes_the_run_goal_and_event_in_one_transaction() {
    // Issue 309: `run.created` goes through shard 0's append point: the head and the tail are read first (none), and the head update
    // joins the transaction.
    let r = replay(vec![
        (200, "{}"),
        (200, r#"{"Count": 0, "Items": []}"#),
        (200, "{}"),
    ]);
    ddb(&r)
        .create_run(&run_item(), &goal_item(), &created())
        .await
        .unwrap();
    let b = &bodies(&r)[2];
    let items = b["TransactItems"].as_array().unwrap();
    assert_eq!(items.len(), 4, "run, goal, the head, the event");
    assert_eq!(items[2]["Update"]["Key"]["SK"]["S"], "#HEAD");
    let run = &items[0]["Put"];
    assert_eq!(run["TableName"], "hamh-live-harness");
    assert_eq!(run["Item"]["PK"]["S"], format!("RUN#{RUN}"));
    assert_eq!(run["Item"]["SK"]["S"], "META");
    assert_eq!(run["ConditionExpression"], "attribute_not_exists(PK)");
    // GSI1 keys for GET /v1/runs.
    assert_eq!(run["Item"]["ownerPrincipalArn"]["S"], OWNER);
    assert_eq!(run["Item"]["createdAt"]["S"], "2026-09-25T20:00:00Z");
    let goal = &items[1]["Put"];
    assert_eq!(goal["Item"]["SK"]["S"], "GOAL#root");
    assert_eq!(goal["ConditionExpression"], "attribute_not_exists(PK)");
    let event = &items[3]["Put"];
    assert_eq!(event["Item"]["PK"]["S"], format!("EVT#{RUN}#00"));
    assert_eq!(event["Item"]["SK"]["S"], "01K5ZQ4T8M3N6P7R9S0V1W2X40");
    assert_eq!(event["Item"]["envelope"]["M"]["type"]["S"], "run.created");
    assert_eq!(event["Item"]["SEQ"]["N"], "1");
}

#[tokio::test]
async fn a_transaction_cancelled_by_a_condition_is_a_conflict_and_other_failures_are_unavailable() {
    // Issue 309: the transaction holds the run, the goal, the shard head and the event, after the reads of the head and the tail.
    let cancelled = r#"{"__type":"com.amazonaws.dynamodb.v20120810#TransactionCanceledException",
      "message":"Transaction cancelled, please refer cancellation reasons for specific reasons [ConditionalCheckFailed, None, None, None]",
      "CancellationReasons":[{"Code":"ConditionalCheckFailed","Message":"The conditional request failed"},{"Code":"None"},{"Code":"None"},{"Code":"None"}]}"#;
    let empty = r#"{"Count": 0, "Items": []}"#;
    let r = replay(vec![(200, "{}"), (200, empty), (400, cancelled)]);
    let e = ddb(&r)
        .create_run(&run_item(), &goal_item(), &created())
        .await
        .unwrap_err();
    assert_eq!(e, StoreError::Conflict);

    let throttled = r#"{"__type":"com.amazonaws.dynamodb.v20120810#TransactionCanceledException",
      "message":"Transaction cancelled [ThrottlingError, None, None, None]",
      "CancellationReasons":[{"Code":"ThrottlingError"},{"Code":"None"},{"Code":"None"},{"Code":"None"}]}"#;
    let r = replay(vec![(200, "{}"), (200, empty), (400, throttled)]);
    let e = ddb(&r)
        .create_run(&run_item(), &goal_item(), &created())
        .await
        .unwrap_err();
    assert!(matches!(e, StoreError::Unavailable(_)), "{e:?}");
}

#[tokio::test]
async fn runs_and_root_goals_are_consistent_gets_and_missing_items_are_none() {
    let run_json = format!(
        r#"{{"Item": {{"PK": {{"S": "RUN#{RUN}"}}, "SK": {{"S": "META"}}, "runId": {{"S": "{RUN}"}},
        "ownerPrincipalArn": {{"S": "{OWNER}"}}, "promptSha256": {{"S": "x"}}, "target": {{"M": {{"mode": {{"S": "s3-only"}}}}}},
        "status": {{"S": "active"}}, "phase": {{"S": "planning"}}, "enginePolicyVersion": {{"N": "1"}},
        "createdAt": {{"S": "2026-09-25T20:00:00Z"}}, "version": {{"N": "1"}}}}}}"#
    );
    let r = replay(vec![(200, &run_json), (200, "{}"), (200, "{}")]);
    let s = ddb(&r);
    assert_eq!(
        s.get_run(RUN).await.unwrap().unwrap().owner_principal_arn,
        OWNER
    );
    assert_eq!(s.get_run(RUN).await.unwrap(), None);
    assert_eq!(s.get_root_goal(RUN).await.unwrap(), None);
    let b = bodies(&r);
    assert_eq!(b[0]["ConsistentRead"], true);
    assert_eq!(
        b[0]["Key"],
        json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "META"}})
    );
    assert_eq!(
        b[2]["Key"],
        json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "GOAL#root"}})
    );
}

#[tokio::test]
async fn list_runs_queries_gsi1_newest_first_and_round_trips_the_page_token() {
    let page1 = format!(
        r#"{{"Items": [{{"PK": {{"S": "RUN#{RUN}"}}, "SK": {{"S": "META"}}, "runId": {{"S": "{RUN}"}},
        "ownerPrincipalArn": {{"S": "{OWNER}"}}, "promptSha256": {{"S": "x"}}, "target": {{"M": {{"mode": {{"S": "s3-only"}}}}}},
        "status": {{"S": "active"}}, "phase": {{"S": "planning"}}, "enginePolicyVersion": {{"N": "1"}},
        "createdAt": {{"S": "2026-09-25T20:00:00Z"}}, "version": {{"N": "1"}}}}],
        "LastEvaluatedKey": {{"PK": {{"S": "RUN#{RUN}"}}, "SK": {{"S": "META"}}, "ownerPrincipalArn": {{"S": "{OWNER}"}},
        "createdAt": {{"S": "2026-09-25T20:00:00Z"}}}}}}"#
    );
    let r = replay(vec![(200, &page1), (200, r#"{"Items": []}"#)]);
    let s = ddb(&r);
    let (runs, next) = s.list_runs(OWNER, None).await.unwrap();
    assert_eq!(runs.len(), 1);
    let token = next.unwrap();
    assert!(!token.contains('"'), "opaque token: {token}");
    // Issue 1536: the token of the runs after one run, for a call that ends inside a page, is the one the table gives at that run.
    assert_eq!(s.runs_after(&runs[0]).as_ref(), Some(&token));
    let (runs, next) = s.list_runs(OWNER, Some(&token)).await.unwrap();
    assert!(runs.is_empty());
    assert_eq!(next, None);
    let b = bodies(&r);
    assert_eq!(b[0]["IndexName"], "GSI1");
    assert_eq!(b[0]["KeyConditionExpression"], "ownerPrincipalArn = :o");
    assert_eq!(b[0]["ExpressionAttributeValues"][":o"]["S"], OWNER);
    assert_eq!(b[0]["ScanIndexForward"], false);
    assert!(b[0].get("ExclusiveStartKey").is_none());
    assert_eq!(
        b[1]["ExclusiveStartKey"],
        json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "META"}, "ownerPrincipalArn": {"S": OWNER},
               "createdAt": {"S": "2026-09-25T20:00:00Z"}})
    );

    // A token the caller made up is refused before any call; so is another caller's token.
    let r = replay(vec![]);
    for bad in ["not base64 !!", "e30", "eyJQSyI6eyJTIjoiUlVOI3gifX0"] {
        assert_eq!(
            ddb(&r).list_runs(OWNER, Some(bad)).await.unwrap_err(),
            StoreError::BadCursor,
            "{bad}"
        );
    }
    let (_, Some(mine)) = ddb(&replay(vec![(200, &page1)]))
        .list_runs(OWNER, None)
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(
        ddb(&r)
            .list_runs(
                "arn:aws:sts::800000000022:assumed-role/Admin/someone",
                Some(&mine)
            )
            .await
            .unwrap_err(),
        StoreError::BadCursor
    );
    assert_eq!(r.actual_requests().count(), 0);
}

#[tokio::test]
async fn events_query_one_shard_after_the_cursor_consistently() {
    let item = format!(
        r#"{{"Items": [{{"PK": {{"S": "EVT#{RUN}#00"}}, "SK": {{"S": "01K5ZQ4T8M3N6P7R9S0V1W2X40"}}, "envelope": {{"M": {{
        "schemaVersion": {{"N": "1"}}, "eventId": {{"S": "01K5ZQ4T8M3N6P7R9S0V1W2X40"}}, "runId": {{"S": "{RUN}"}},
        "seq": {{"N": "0"}}, "ts": {{"S": "2026-09-25T20:00:00Z"}}, "type": {{"S": "run.created"}},
        "authority": {{"S": "harness"}}, "payload": {{"M": {{"kind": {{"S": "inline"}}, "value": {{"M": {{}}}}}}}}}}}}}}]}}"#
    );
    let r = replay(vec![(200, &item), (200, r#"{"Items": []}"#)]);
    let s = ddb(&r);
    let got = s.events(RUN, 0, None, 500).await.unwrap();
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].event_type, EventType::RunCreated);
    assert!(
        s.events(RUN, 7, Some("01K5ZQ4T8M3N6P7R9S0V1W2X40"), 500)
            .await
            .unwrap()
            .is_empty()
    );
    let b = bodies(&r);
    // Issue 309: from the start the key is bounded at SK >= "0" (the head and the pointers sort below it); with a cursor the read is
    // `SK >= :after`, one more than the page, because the cursor's own item gives its SEQ and is dropped.
    assert_eq!(b[0]["KeyConditionExpression"], "PK = :pk AND SK >= :floor");
    assert_eq!(
        b[0]["ExpressionAttributeValues"][":pk"]["S"],
        format!("EVT#{RUN}#00")
    );
    assert_eq!(b[0]["ConsistentRead"], true);
    assert_eq!(b[0]["Limit"], 501);
    assert_eq!(b[1]["KeyConditionExpression"], "PK = :pk AND SK >= :after");
    assert_eq!(
        b[1]["ExpressionAttributeValues"][":pk"]["S"],
        format!("EVT#{RUN}#07")
    );
    assert_eq!(
        b[1]["ExpressionAttributeValues"][":after"]["S"],
        "01K5ZQ4T8M3N6P7R9S0V1W2X40"
    );
}

#[tokio::test]
async fn the_request_blob_is_put_as_json_and_named_by_its_s3_uri() {
    let r = replay(vec![(200, "")]);
    let b = S3Blobs {
        client: client!(aws_sdk_s3, r),
        bucket: "hamh-live-harness-800000000022".into(),
        credentials: None,
        signer: None,
    };
    let uri = b
        .put("runs/R1/input/request.json", b"{\"prompt\":\"x\"}")
        .await
        .unwrap();
    assert_eq!(
        uri,
        "s3://hamh-live-harness-800000000022/runs/R1/input/request.json"
    );
    let q = r.actual_requests().next().unwrap();
    assert_eq!(q.method(), "PUT");
    assert!(
        q.uri().contains("hamh-live-harness-800000000022"),
        "{}",
        q.uri()
    );
    assert!(
        q.uri().contains("runs/R1/input/request.json"),
        "{}",
        q.uri()
    );
    assert_eq!(q.headers().get("content-type"), Some("application/json"));
    assert_eq!(q.body().bytes().unwrap(), b"{\"prompt\":\"x\"}");
}

#[tokio::test]
async fn the_run_execution_is_named_after_the_run_and_a_repeat_start_is_not_an_error() {
    let started = r#"{"executionArn": "arn:aws:states:us-west-2:800000000022:execution:hamh-live-run:R1", "startDate": 1790370000}"#;
    let exists =
        r#"{"__type": "ExecutionAlreadyExists", "message": "Execution Already Exists: 'R1'"}"#;
    let denied = r#"{"__type": "AccessDeniedException", "message": "not allowed"}"#;
    let r = replay(vec![(200, started), (400, exists), (400, denied)]);
    let x = SfnExecution {
        client: client!(aws_sdk_sfn, r),
        state_machine_arn: "arn:aws:states:us-west-2:800000000022:stateMachine:hamh-live-run"
            .into(),
        ssm: client!(aws_sdk_ssm, replay(vec![])),
        quotas: client!(aws_sdk_servicequotas, replay(vec![])),
        metrics: None,
        deployment_prefix: "/hamh/live".into(),
        helper: None,
        gateway: None,
    };
    x.start("R1", &json!({"runId": "R1"})).await.unwrap();
    x.start("R1", &json!({"runId": "R1"})).await.unwrap();
    let e = x.start("R1", &json!({"runId": "R1"})).await.unwrap_err();
    assert!(
        matches!(e, StoreError::Unavailable(ref m) if m.contains("AccessDenied")),
        "{e:?}"
    );
    let b = bodies(&r);
    assert_eq!(
        b[0]["stateMachineArn"],
        "arn:aws:states:us-west-2:800000000022:stateMachine:hamh-live-run"
    );
    assert_eq!(b[0]["name"], "R1");
    assert_eq!(
        serde_json::from_str::<Value>(b[0]["input"].as_str().unwrap()).unwrap(),
        json!({"runId": "R1"})
    );
}

fn artifact_json(id: &str, kind: &str, key: &str) -> String {
    format!(
        r#"{{"PK": {{"S": "RUN#{RUN}"}}, "SK": {{"S": "ART#{id}"}}, "runId": {{"S": "{RUN}"}},
        "artifactId": {{"S": "{id}"}}, "kind": {{"S": "{kind}"}},
        "s3Uri": {{"S": "s3://hamh-live-harness-800000000022/{key}"}},
        "sha256": {{"S": "{}"}}, "sizeBytes": {{"N": "2048"}}}}"#,
        "ab".repeat(32)
    )
}

#[tokio::test]
async fn artifacts_are_a_consistent_query_of_the_runs_art_items_across_pages() {
    let a = artifact_json(
        "01K5ZQ4T8M3N6P7R9S0V1W2X42",
        "zip",
        "runs/R/deliverable/x.zip",
    );
    let b = artifact_json(
        "01K5ZQ4T8M3N6P7R9S0V1W2X41",
        "evidence",
        "runs/R/evidence/e.md",
    );
    let page1 = format!(
        r#"{{"Items": [{a}], "LastEvaluatedKey": {{"PK": {{"S": "RUN#{RUN}"}}, "SK": {{"S": "ART#01K5ZQ4T8M3N6P7R9S0V1W2X42"}}}}}}"#
    );
    let page2 = format!(r#"{{"Items": [{b}]}}"#);
    let r = replay(vec![(200, &page1), (200, &page2)]);
    let got = ddb(&r).list_artifacts(RUN).await.unwrap();
    let ids: Vec<&str> = got.iter().map(|x| x.artifact_id.as_str()).collect();
    assert_eq!(
        ids,
        ["01K5ZQ4T8M3N6P7R9S0V1W2X41", "01K5ZQ4T8M3N6P7R9S0V1W2X42"],
        "sorted by artifactId"
    );
    assert_eq!(got[1].kind, ArtifactKind::Zip);
    assert_eq!(got[1].size_bytes, 2048);
    assert_eq!(
        got[1].s3_uri,
        "s3://hamh-live-harness-800000000022/runs/R/deliverable/x.zip"
    );
    let q = bodies(&r);
    assert_eq!(q.len(), 2);
    assert_eq!(q[0]["TableName"], "hamh-live-harness");
    assert_eq!(
        q[0]["KeyConditionExpression"],
        "PK = :pk AND begins_with(SK, :art)"
    );
    assert_eq!(
        q[0]["ExpressionAttributeValues"][":pk"]["S"],
        format!("RUN#{RUN}")
    );
    assert_eq!(q[0]["ExpressionAttributeValues"][":art"]["S"], "ART#");
    assert_eq!(q[0]["ConsistentRead"], true);
    assert!(q[0].get("ExclusiveStartKey").is_none());
    assert_eq!(
        q[1]["ExclusiveStartKey"]["SK"]["S"],
        "ART#01K5ZQ4T8M3N6P7R9S0V1W2X42"
    );
}

#[tokio::test]
async fn one_artifact_is_a_consistent_get_and_a_missing_one_is_none() {
    let item = format!(
        r#"{{"Item": {}}}"#,
        artifact_json(
            "01K5ZQ4T8M3N6P7R9S0V1W2X42",
            "zip",
            "runs/R/deliverable/x.zip"
        )
    );
    let denied =
        r#"{"__type": "com.amazonaws.dynamodb.v20120810#AccessDeniedException", "message": "no"}"#;
    let r = replay(vec![(200, &item), (200, "{}"), (400, denied)]);
    let s = ddb(&r);
    let got = s
        .get_artifact(RUN, "01K5ZQ4T8M3N6P7R9S0V1W2X42")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.run_id, RUN);
    assert_eq!(got.kind, ArtifactKind::Zip);
    assert_eq!(
        s.get_artifact(RUN, "01K5ZQ4T8M3N6P7R9S0V1W2X49")
            .await
            .unwrap(),
        None
    );
    assert!(matches!(
        s.get_artifact(RUN, "x").await.unwrap_err(),
        StoreError::Unavailable(_)
    ));
    let q = bodies(&r);
    assert_eq!(q[0]["Key"]["PK"]["S"], format!("RUN#{RUN}"));
    assert_eq!(q[0]["Key"]["SK"]["S"], "ART#01K5ZQ4T8M3N6P7R9S0V1W2X42");
    assert_eq!(q[0]["ConsistentRead"], true);
}

/// Unix seconds of a SigV4 `X-Amz-Date` (`YYYYMMDDTHHMMSSZ`), by days-from-civil.
fn amz_date_secs(d: &str) -> u64 {
    let n = |a: usize, b: usize| d[a..b].parse::<i64>().unwrap();
    let (y, m, day) = (n(0, 4), n(4, 6), n(6, 8));
    let (hh, mm, ss) = (n(9, 11), n(11, 13), n(13, 15));
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    (days * 86_400 + hh * 3600 + mm * 60 + ss) as u64
}

fn query_param(url: &str, name: &str) -> Option<String> {
    url.split_once('?')?
        .1
        .split('&')
        .find_map(|kv| kv.strip_prefix(&format!("{name}=")).map(str::to_string))
}

fn s3_with(creds: aws_sdk_s3::config::Credentials) -> S3Blobs {
    S3Blobs {
        client: aws_sdk_s3::Client::from_conf(
            aws_sdk_s3::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_s3::config::Region::new("us-west-2"))
                .credentials_provider(creds.clone())
                .build(),
        ),
        bucket: "hamh-live-harness-800000000022".into(),
        credentials: Some(aws_sdk_s3::config::SharedCredentialsProvider::new(creds)),
        signer: None,
    }
}

#[tokio::test]
async fn a_presigned_get_names_the_bucket_key_and_lifetime_and_its_expiry_follows_the_signature() {
    let b = s3_with(aws_sdk_s3::config::Credentials::new(
        "AKIDTESTONLY",
        "test-secret-not-a-key",
        None,
        None,
        "test",
    ));
    assert_eq!(b.bucket(), "hamh-live-harness-800000000022");
    let key = "runs/R1/deliverable/python-calc-R1-abc1234.zip";
    let out = b.presign_get(key, Duration::from_secs(900)).await.unwrap();
    assert!(
        out.url
            .starts_with("https://hamh-live-harness-800000000022.s3.us-west-2.amazonaws.com/"),
        "{}",
        out.url
    );
    assert!(out.url.contains(key), "{}", out.url);
    assert_eq!(
        query_param(&out.url, "X-Amz-Expires").as_deref(),
        Some("900")
    );
    assert!(
        query_param(&out.url, "X-Amz-Credential")
            .unwrap()
            .contains("us-west-2%2Fs3%2Faws4_request")
    );
    assert!(query_param(&out.url, "X-Amz-Signature").is_some());
    let signed = amz_date_secs(&query_param(&out.url, "X-Amz-Date").unwrap());
    assert_eq!(out.expires_at, control_api::ids::rfc3339(signed + 900));
}

#[tokio::test]
async fn a_presigned_get_never_claims_to_outlive_its_session_credentials() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let lapse = UNIX_EPOCH + Duration::from_secs(now + 300);
    let b = s3_with(aws_sdk_s3::config::Credentials::new(
        "AKIDTESTSESSION",
        "test-secret-not-a-key",
        Some("test-session-token".into()),
        Some(lapse),
        "test",
    ));
    let out = b
        .presign_get("runs/R1/evidence/EVIDENCE.md", Duration::from_secs(900))
        .await
        .unwrap();
    assert!(query_param(&out.url, "X-Amz-Security-Token").is_some());
    assert_eq!(out.expires_at, control_api::ids::rfc3339(now + 300));
}

#[tokio::test]
async fn a_run_item_that_does_not_parse_is_skipped_not_fatal() {
    // Live 2026-09-25: k-suite Run items written before the phases (phase "working") made
    // GET /v1/runs answer 503 for their owner.
    let page = format!(
        r#"{{"Items": [
        {{"PK": {{"S": "RUN#{RUN}"}}, "SK": {{"S": "META"}}, "runId": {{"S": "{RUN}"}},
          "ownerPrincipalArn": {{"S": "{OWNER}"}}, "promptSha256": {{"S": "x"}}, "target": {{"M": {{"mode": {{"S": "s3-only"}}}}}},
          "status": {{"S": "active"}}, "phase": {{"S": "working"}}, "enginePolicyVersion": {{"N": "0"}},
          "createdAt": {{"S": "2026-09-25T19:00:00Z"}}, "version": {{"N": "1"}}}},
        {{"PK": {{"S": "RUN#{RUN}"}}, "SK": {{"S": "META"}}, "runId": {{"S": "{RUN}"}},
          "ownerPrincipalArn": {{"S": "{OWNER}"}}, "promptSha256": {{"S": "x"}}, "target": {{"M": {{"mode": {{"S": "s3-only"}}}}}},
          "status": {{"S": "active"}}, "phase": {{"S": "red"}}, "enginePolicyVersion": {{"N": "0"}},
          "createdAt": {{"S": "2026-09-25T20:00:00Z"}}, "version": {{"N": "1"}}}}
        ]}}"#
    );
    let r = replay(vec![(200, &page)]);
    let (runs, next) = ddb(&r).list_runs(OWNER, None).await.unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].created_at, "2026-09-25T20:00:00Z");
    assert_eq!(next, None);
}

// Issue 1135: the run start reads the stage's release label in the same call as the deployment, so the Run item can record the version the
// stage reports.
#[tokio::test]
async fn i1135_the_deployment_read_also_reads_the_release_label() {
    let all = r#"{"Parameters": [
        {"Name": "/hamh/live/deployment-digest", "Type": "String", "Value": "ddd", "Version": 7},
        {"Name": "/hamh/live/deployed-source-tree", "Type": "String", "Value": "eee", "Version": 7},
        {"Name": "/hamh/live/release-version", "Type": "String", "Value": "5.47 eee", "Version": 2}],
        "InvalidParameters": []}"#;
    let r = replay(vec![(200, all)]);
    let x = SfnExecution {
        client: client!(aws_sdk_sfn, replay(vec![])),
        state_machine_arn: "arn:aws:states:us-west-2:123456789012:stateMachine:hamh-live-run"
            .into(),
        ssm: client!(aws_sdk_ssm, r),
        quotas: client!(aws_sdk_servicequotas, replay(vec![])),
        metrics: None,
        deployment_prefix: "/hamh/live".into(),
        helper: None,
        gateway: None,
    };
    let d = x.deployment().await.unwrap();
    assert_eq!(d.label.as_deref(), Some("5.47 eee"), "{d:?}");
    assert_eq!(d.source_tree.as_deref(), Some("eee"), "{d:?}");
    let b = bodies(&r);
    assert_eq!(
        b[0]["Names"],
        json!([
            "/hamh/live/deployment-digest",
            "/hamh/live/deployed-source-tree",
            "/hamh/live/release-version"
        ])
    );
}

#[tokio::test]
async fn the_deployment_is_read_from_the_stages_two_ssm_parameters_each_read_fresh() {
    let both = r#"{"Parameters": [
        {"Name": "/hamh/live/deployment-digest", "Type": "String", "Value": "ddd", "Version": 7},
        {"Name": "/hamh/live/deployed-source-tree", "Type": "String", "Value": "eee", "Version": 7}],
        "InvalidParameters": []}"#;
    // Before the stage's first deploy completes, neither parameter exists yet.
    let none = r#"{"Parameters": [], "InvalidParameters": ["/hamh/live/deployment-digest", "/hamh/live/deployed-source-tree"]}"#;
    let denied = r#"{"__type": "AccessDeniedException", "message": "not allowed"}"#;
    let r = replay(vec![(200, both), (200, none), (400, denied)]);
    let x = SfnExecution {
        client: client!(aws_sdk_sfn, replay(vec![])),
        state_machine_arn: "arn:aws:states:us-west-2:800000000022:stateMachine:hamh-live-run"
            .into(),
        ssm: client!(aws_sdk_ssm, r),
        quotas: client!(aws_sdk_servicequotas, replay(vec![])),
        metrics: None,
        deployment_prefix: "/hamh/live".into(),
        helper: None,
        gateway: None,
    };
    assert_eq!(
        x.deployment().await.unwrap(),
        DeployedAs {
            digest: Some("ddd".into()),
            source_tree: Some("eee".into()),
            label: None,
        }
    );
    assert_eq!(x.deployment().await.unwrap(), DeployedAs::default());
    let e = x.deployment().await.unwrap_err();
    assert!(
        matches!(e, StoreError::NotSetUp(ref m) if m.contains("AccessDenied")),
        "{e:?}"
    );
    let b = bodies(&r);
    assert_eq!(b.len(), 3);
    assert_eq!(
        b[0]["Names"],
        json!([
            "/hamh/live/deployment-digest",
            "/hamh/live/deployed-source-tree",
            "/hamh/live/release-version"
        ])
    );
}

#[tokio::test]
async fn the_instances_runtime_parameter_is_read_and_each_failure_has_its_own_error() {
    let param = |value: &str| {
        json!({"Parameter": {"Name": "/hamh/live/worker-python-instances-runtime-arn", "Type": "String", "Value": value}}).to_string()
    };
    let arn = param(
        "arn:aws:bedrock-agentcore:us-east-1:123456789012:runtime/hamh_direct_harness_worker_python_instances-XyZaBc",
    );
    let not_an_arn = param("not-an-arn");
    let missing = r#"{"__type": "ParameterNotFound", "message": "no such parameter"}"#;
    let throttled = r#"{"__type": "ThrottlingException", "message": "slow down"}"#;
    let fault = r#"{"__type": "InternalServerError", "message": "boom"}"#;
    let denied = r#"{"__type": "AccessDeniedException", "message": "not allowed"}"#;
    let invalid = r#"{"__type": "ValidationException", "message": "bad name"}"#;
    let r = replay(vec![
        (200, &arn),
        (200, &not_an_arn),
        (400, missing),
        (400, throttled),
        (500, fault),
        (400, denied),
        (400, invalid),
    ]);
    let x = SfnExecution {
        client: client!(aws_sdk_sfn, replay(vec![])),
        state_machine_arn: "arn:aws:states:us-west-2:123456789012:stateMachine:hamh-live-run"
            .into(),
        ssm: client!(aws_sdk_ssm, r),
        quotas: client!(aws_sdk_servicequotas, replay(vec![])),
        metrics: None,
        deployment_prefix: "/hamh/live".into(),
        helper: None,
        gateway: None,
    };
    assert!(x.instances_available().await.unwrap(), "a runtime ARN");
    assert!(
        !x.instances_available().await.unwrap(),
        "a value that is no ARN"
    );
    assert!(!x.instances_available().await.unwrap(), "no such parameter");
    for want in ["throttle", "service fault"] {
        let e = x.instances_available().await.unwrap_err();
        assert!(matches!(e, StoreError::Unavailable(_)), "{want}: {e:?}");
    }
    for want in ["AccessDenied", "Validation"] {
        let e = x.instances_available().await.unwrap_err();
        assert!(
            matches!(e, StoreError::NotSetUp(ref m) if m.contains(want)),
            "{want}: {e:?}"
        );
    }
    let b = bodies(&r);
    assert_eq!(b.len(), 7);
    assert_eq!(
        b[0]["Name"], "/hamh/live/worker-python-instances-runtime-arn",
        "the singular GetParameter, on the one parameter"
    );
}

#[tokio::test]
async fn a_control_is_a_conditional_put() {
    use harness_protocol::api::internal::PendingControl;
    use harness_protocol::store::ControlItem;
    let r = replay(vec![(200, "{}"), (400, CCF)]);
    let s = ddb(&r);
    let c = ControlItem {
        run_id: RUN.into(),
        agent_id: "direct".into(),
        control_id: "01K5ZQ4T8M3N6P7R9S0V1W2X70".into(),
        control: PendingControl::Cancel,
        created_at: "2026-09-25T20:01:00Z".into(),
        delivered_at: None,
    };
    s.put_control(&c).await.unwrap();
    assert_eq!(s.put_control(&c).await.unwrap_err(), StoreError::Conflict);
    let b = bodies(&r);
    assert_eq!(b[0]["ConditionExpression"], "attribute_not_exists(PK)");
    assert_eq!(b[0]["Item"]["PK"]["S"], format!("RUN#{RUN}"));
    assert_eq!(
        b[0]["Item"]["SK"]["S"],
        "CTRL#direct#01K5ZQ4T8M3N6P7R9S0V1W2X70"
    );
    assert_eq!(b[0]["Item"]["control"]["M"]["kind"]["S"], "cancel");
}

// ---- the repository allowlist -----------------------------------------------------

fn allow(t: &str) -> harness_protocol::store::RepoAllowItem {
    harness_protocol::store::RepoAllowItem {
        target: t.parse().unwrap(),
        added_by: OWNER.into(),
        added_at: "2026-09-27T03:00:00Z".into(),
    }
}

#[tokio::test]
async fn an_allow_writes_the_entry_and_adds_it_to_the_listing_in_one_transaction() {
    let r = replay(vec![(200, "{}"), (200, "{}")]);
    let d = ddb(&r);
    d.repo_allow_put(&allow("cc:hamh-e2e-foo")).await.unwrap();
    d.repo_allow_delete(&"cc:hamh-e2e-foo".parse().unwrap())
        .await
        .unwrap();
    let b = bodies(&r);
    let put = &b[0]["TransactItems"];
    assert_eq!(
        put[0]["Put"]["Item"]["PK"]["S"],
        format!(
            "REPOALLOW#cc:{}:hamh-e2e-foo",
            harness_protocol::target::E2E_REGION
        )
    );
    assert_eq!(put[0]["Put"]["Item"]["target"]["S"], "cc:hamh-e2e-foo");
    assert_eq!(put[1]["Update"]["Key"]["PK"]["S"], "REPOALLOW#INDEX");
    assert_eq!(put[1]["Update"]["UpdateExpression"], "ADD targets :t");
    assert_eq!(
        put[1]["Update"]["ExpressionAttributeValues"][":t"]["SS"],
        json!(["cc:hamh-e2e-foo"])
    );
    let del = &b[1]["TransactItems"];
    assert_eq!(
        del[0]["Delete"]["Key"]["PK"]["S"],
        format!(
            "REPOALLOW#cc:{}:hamh-e2e-foo",
            harness_protocol::target::E2E_REGION
        )
    );
    assert_eq!(del[1]["Update"]["UpdateExpression"], "DELETE targets :t");
}

#[tokio::test]
async fn the_listing_reads_the_index_then_each_entry() {
    let index = json!({"Item": {"PK": {"S": "REPOALLOW#INDEX"}, "SK": {"S": "META"},
        "targets": {"SS": ["gh:ex-sample1/app", "cc:hamh-e2e-foo"]}}})
    .to_string();
    let entry = |t: &str, pk: &str| {
        json!({"PK": {"S": pk}, "SK": {"S": "META"}, "target": {"S": t},
        "addedBy": {"S": OWNER}, "addedAt": {"S": "2026-09-27T03:00:00Z"}})
    };
    let batch = json!({"Responses": {"hamh-live-harness": [
        entry("gh:ex-sample1/app", "REPOALLOW#ex-sample1/app"),
        entry(
            "cc:hamh-e2e-foo",
            &format!("REPOALLOW#cc:{}:hamh-e2e-foo", harness_protocol::target::E2E_REGION)
        )
    ]}, "UnprocessedKeys": {}})
    .to_string();
    let r = replay(vec![(200, &index), (200, &batch)]);
    let d = ddb(&r);
    let got = d.repo_allow_list().await.unwrap();
    let targets: Vec<String> = got.iter().map(|i| i.target.to_string()).collect();
    assert_eq!(targets, ["cc:hamh-e2e-foo", "gh:ex-sample1/app"]);
    let b = bodies(&r);
    assert_eq!(b[0]["Key"]["PK"]["S"], "REPOALLOW#INDEX");
    assert_eq!(b[0]["ConsistentRead"], true);
    let keys = b[1]["RequestItems"]["hamh-live-harness"]["Keys"]
        .as_array()
        .unwrap();
    assert_eq!(keys.len(), 2);
    assert_eq!(
        b[1]["RequestItems"]["hamh-live-harness"]["ConsistentRead"],
        true
    );
    // No index item: an empty list and no batch read.
    let empty = replay(vec![(200, "{}")]);
    assert!(ddb(&empty).repo_allow_list().await.unwrap().is_empty());
    assert_eq!(bodies(&empty).len(), 1);
}

/// Issue 1164: a start for a `cc:` repository reads the one entry of its target, consistently, under the key the gateway reads.
#[tokio::test]
async fn i1164_a_start_reads_the_one_allowlist_entry_of_its_target() {
    let pk = format!(
        "REPOALLOW#cc:{}:hamh-e2e-hamh",
        harness_protocol::target::E2E_REGION
    );
    let found =
        json!({"Item": {"PK": {"S": pk}, "SK": {"S": "META"}, "target": {"S": "cc:hamh-e2e-hamh"},
        "addedBy": {"S": OWNER}, "addedAt": {"S": "2026-12-05T19:37:43Z"}}})
        .to_string();
    let r = replay(vec![(200, &found), (200, "{}")]);
    let d = ddb(&r);
    let target: harness_protocol::target::RepoTarget = "cc:hamh-e2e-hamh".parse().unwrap();
    let item = d.repo_allow_get(&target).await.unwrap().unwrap();
    assert_eq!(item.target, target);
    assert_eq!(item.added_by, OWNER);
    assert!(
        d.repo_allow_get(&target).await.unwrap().is_none(),
        "no item, no entry"
    );
    let b = bodies(&r);
    assert_eq!(b.len(), 2);
    assert_eq!(b[0]["TableName"], "hamh-live-harness");
    assert_eq!(b[0]["Key"]["PK"]["S"], pk);
    assert_eq!(b[0]["Key"]["SK"]["S"], "META");
    assert_eq!(b[0]["ConsistentRead"], true);
}

#[tokio::test]
async fn run_usage_is_a_consistent_query_of_the_runs_agent_and_turn_items_across_pages() {
    let agent = json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "AGENT#t1-a1"}, "runId": {"S": RUN},
        "agentId": {"S": "t1-a1"}, "taskId": {"S": "t1"}, "attempt": {"N": "1"}, "runtimeArn": {"S": "arn"},
        "runtimeSessionId": {"S": "s"}, "generation": {"N": "1"}, "engine": {"S": "opencode"}, "engineVersion": {"S": "1"},
        "transport": {"S": "acp"}, "modelId": {"S": "us.anthropic.claude-sonnet-5"}, "pool": {"S": "p"},
        "status": {"S": "running"}, "version": {"N": "1"}});
    let turn = |n: u32| {
        json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": format!("TURN#t1-a1#{n:06}")}, "runId": {"S": RUN},
        "agentId": {"S": "t1-a1"}, "n": {"N": n.to_string()}, "taskTokenCiphertext": {"S": "c"},
        "startedAt": {"S": "2026-09-27T00:00:00Z"}, "rulesDigest": {"S": "d"}, "version": {"N": "1"},
        "usage": {"M": {"inputTokens": {"N": "10"}, "outputTokens": {"N": "2"}, "cacheReadInputTokens": {"N": "0"},
                        "cacheWriteInputTokens": {"N": "0"}}}})
    };
    let page1 = json!({"Items": [agent]}).to_string();
    let turns1 = json!({"Items": [turn(1)], "LastEvaluatedKey": {"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "TURN#t1-a1#000001"}}}).to_string();
    let turns2 = json!({"Items": [turn(2)]}).to_string();
    let r = replay(vec![
        (200, &page1),
        (200, &turns1),
        (200, &turns2),
        (400, CCF),
    ]);
    let store = ddb(&r);
    let u = store.run_usage(RUN).await.unwrap();
    assert_eq!(u.agents.len(), 1);
    assert_eq!(u.turns.iter().map(|t| t.n).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(u.turns[0].usage.unwrap().input_tokens, 10);
    let b = bodies(&r);
    assert_eq!(
        b[0]["KeyConditionExpression"],
        "PK = :pk AND begins_with(SK, :sk)"
    );
    assert_eq!(
        b[0]["ExpressionAttributeValues"][":sk"],
        json!({"S": "AGENT#"})
    );
    assert_eq!(
        b[1]["ExpressionAttributeValues"][":sk"],
        json!({"S": "TURN#"})
    );
    assert_eq!(b[0]["ConsistentRead"], true);
    assert_eq!(
        b[2]["ExclusiveStartKey"]["SK"],
        json!({"S": "TURN#t1-a1#000001"})
    );
    assert!(matches!(
        store.run_usage(RUN).await,
        Err(StoreError::Unavailable(_))
    ));
}

// ---- the run index and run names -----------------------------------------------------------------------------------------

const RUN_NAME: &str = "Make uploads idempotent across retries now";

#[tokio::test]
async fn put_run_index_never_names_the_name_attributes() {
    // The start and the backfill write the search item with `if_not_exists`. Only `name-run` (run-session) writes the name, so a retry of
    // the start can neither set nor erase it. Even an item that carries a name must not make this adapter write one.
    let item = RunIndexItem {
        run_id: RUN.into(),
        created_at: "2026-09-25T20:00:00Z".into(),
        prompt_head: "Add percent_change".into(),
        prompt_truncated: false,
        model: Some("global.anthropic.claude-sonnet-5-5".into()),
        repository: "s3-only".into(),
        outcome: None,
        last_activity: "2026-09-25T20:00:00Z".into(),
        run_name: Some(RUN_NAME.into()),
        run_name_source: Some("ai".into()),
        run_name_model: Some("us.anthropic.claude-haiku-5-5".into()),
        ..Default::default()
    };
    let r = replay(vec![(200, "{}")]);
    ddb(&r).put_run_index(OWNER, &item).await.unwrap();
    let b = &bodies(&r)[0];
    let text = b.to_string();
    for needle in [
        "runName",
        "runNameSource",
        "runNameModel",
        "idempotent",
        "haiku",
    ] {
        assert!(!text.contains(needle), "{needle} was written: {text}");
    }
    // No bare `name` either: it is a DynamoDB reserved word and not the attribute's name.
    let expr = b["UpdateExpression"].as_str().unwrap();
    assert!(
        !expr
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| w.eq_ignore_ascii_case("name")),
        "{expr}"
    );
    assert!(expr.starts_with("SET "), "{expr}");
}

#[tokio::test]
async fn the_name_attributes_decode_from_the_stored_item() {
    // The item `name-run` creates when it runs before the start: the key, the run id, the creation time and the three attributes.
    let created = "2026-09-25T20:00:00Z";
    let stored = json!({"Items": [{
        "PK": {"S": owner_pk(OWNER)}, "SK": {"S": search_sk(created, RUN)},
        "runId": {"S": RUN}, "createdAt": {"S": created},
        "runName": {"S": RUN_NAME}, "runNameSource": {"S": "ai"},
        "runNameModel": {"S": "us.anthropic.claude-haiku-5-5"}
    }]});
    let r = replay(vec![(200, &stored.to_string())]);
    let got = ddb(&r)
        .run_index_between(OWNER, created, created)
        .await
        .unwrap();
    assert_eq!(got.len(), 1, "an item with only a name still decodes");
    let it = &got[0];
    assert_eq!(it.run_name.as_deref(), Some(RUN_NAME));
    assert_eq!(it.run_name_source.as_deref(), Some("ai"));
    assert_eq!(
        it.run_name_model.as_deref(),
        Some("us.anthropic.claude-haiku-5-5")
    );
    assert!(
        it.is_partial(),
        "no prompt head yet: the backfill completes it"
    );
}

// ---- run tags on the search item ---------------------------------------------------------------------------
// The tag writers own `runTags`, `runTagsUser`, `runTagsOff`, `runTagsAt`, `runTagsModel`, `runTagsVer`, `runTagsInh` and `runTagsRev`.
// This adapter only reads them: the start and the backfill never name them, and a tag attribute of a wrong type costs the row nothing but
// its tags. A page that dropped anything logs one line of counts.

const TAG_ATTRIBUTES: [&str; 9] = [
    "runTagsParent",
    "runTags",
    "runTagsUser",
    "runTagsOff",
    "runTagsAt",
    "runTagsModel",
    "runTagsVer",
    "runTagsInh",
    "runTagsRev",
];
const CREATED: &str = "2026-09-25T20:00:00Z";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";

/// A stored search item (DynamoDB JSON) with a prompt head, a model and a name, plus the attributes in `extra`.
fn stored_item(run: &str, extra: Value) -> Value {
    let mut item = json!({
        "PK": {"S": owner_pk(OWNER)}, "SK": {"S": search_sk(CREATED, run)},
        "runId": {"S": run}, "createdAt": {"S": CREATED}, "promptHead": {"S": "Add percent_change"},
        "promptTruncated": {"BOOL": false}, "repository": {"S": "s3-only"}, "lastActivity": {"S": CREATED},
        "model": {"S": SONNET}, "runName": {"S": RUN_NAME}, "runNameSource": {"S": "ai"}
    });
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        item[k] = v;
    }
    item
}

/// One window read of `items` with the log lines it wrote.
async fn window(items: Vec<Value>) -> (Vec<RunIndexItem>, Vec<String>) {
    let r = replay(vec![(200, &json!({ "Items": items }).to_string())]);
    let mut lines: Vec<String> = Vec::new();
    let got = ddb(&r)
        .run_index_window(OWNER, CREATED, CREATED, &mut |l: &str| {
            lines.push(l.to_string())
        })
        .await
        .unwrap();
    (got, lines)
}

fn counts(line: &str) -> (u64, u64, u64) {
    let v: Value = serde_json::from_str(line).unwrap();
    assert_eq!(v["event"], "run-index-skip", "{line}");
    (
        v["count"].as_u64().unwrap(),
        v["tagAttributes"].as_u64().unwrap(),
        v["offAttributes"].as_u64().unwrap(),
    )
}

#[tokio::test]
async fn put_run_index_never_names_the_tag_attributes() {
    // The start and the backfill write the search item with `if_not_exists`. Only the tag writers name the tag attributes, so a retry of
    // the start can neither set nor erase them. Even an item that carries tags must not make this adapter write any.
    let item = RunIndexItem {
        run_id: RUN.into(),
        created_at: CREATED.into(),
        prompt_head: "Add percent_change".into(),
        model: Some(SONNET.into()),
        repository: "s3-only".into(),
        last_activity: CREATED.into(),
        run_tags: Some(vec!["topic:canary-auto".into()]),
        run_tags_user: Some(vec!["topic:canary-user".into()]),
        run_tags_off: Some(vec!["topic:canary-off".into()]),
        run_tags_at: Some("2026-10-21T10:00:00Z".into()),
        run_tags_model: Some("us.anthropic.claude-haiku-5-5".into()),
        run_tags_ver: Some("rt-1".into()),
        run_tags_inh: Some("canary-parent".into()),
        run_tags_rev: Some(4),
        ..RunIndexItem::default()
    };
    let r = replay(vec![(200, "{}")]);
    ddb(&r).put_run_index(OWNER, &item).await.unwrap();
    let b = &bodies(&r)[0];
    let text = b.to_string();
    for needle in TAG_ATTRIBUTES
        .iter()
        .copied()
        .chain(["canary", "haiku", "rt-1"])
    {
        assert!(!text.contains(needle), "{needle} was written: {text}");
    }
    let expr = b["UpdateExpression"].as_str().unwrap();
    assert!(expr.starts_with("SET "), "{expr}");
}

#[tokio::test]
async fn the_tag_attributes_decode_from_the_stored_item() {
    // What the tag writers store: lists of text (an empty one is a list), text, and the revision as a number.
    let (got, lines) = window(vec![stored_item(
        RUN,
        json!({
            "runTags": {"L": [{"S": "topic:csv-export"}, {"S": "tech:python"}]},
            "runTagsUser": {"L": []},
            "runTagsOff": {"L": [{"S": "tech:python"}]},
            "runTagsAt": {"S": "2026-10-21T10:00:00Z"},
            "runTagsModel": {"S": "us.anthropic.claude-haiku-5-5"},
            "runTagsVer": {"S": "rt-1"},
            "runTagsInh": {"S": "01K5ZQ4T8M3N6P7R9S0V1W2X3Z"},
            "runTagsRev": {"N": "7"}
        }),
    )])
    .await;
    assert!(lines.is_empty(), "{lines:?}");
    let it = &got[0];
    assert_eq!(
        it.run_tags,
        Some(vec!["topic:csv-export".into(), "tech:python".into()])
    );
    assert_eq!(it.run_tags_user, Some(vec![]));
    assert_eq!(it.run_tags_off, Some(vec!["tech:python".into()]));
    assert_eq!(it.run_tags_at.as_deref(), Some("2026-10-21T10:00:00Z"));
    assert_eq!(
        it.run_tags_model.as_deref(),
        Some("us.anthropic.claude-haiku-5-5")
    );
    assert_eq!(it.run_tags_ver.as_deref(), Some("rt-1"));
    assert_eq!(
        it.run_tags_inh.as_deref(),
        Some("01K5ZQ4T8M3N6P7R9S0V1W2X3Z")
    );
    assert_eq!(it.run_tags_rev, Some(7));
    // The rest of the item is as it was.
    assert_eq!(it.prompt_head, "Add percent_change");
    assert_eq!(it.run_name.as_deref(), Some(RUN_NAME));
    // A string SET is read as its strings.
    let (got, lines) = window(vec![stored_item(
        RUN,
        json!({"runTags": {"SS": ["topic:a", "topic:b"]}}),
    )])
    .await;
    assert!(lines.is_empty(), "{lines:?}");
    let mut set = got[0].run_tags.clone().unwrap();
    set.sort();
    assert_eq!(set, ["topic:a", "topic:b"]);
}

#[tokio::test]
async fn a_wrong_typed_tag_attribute_keeps_the_title_model_and_name() {
    // Each of these dropped the whole item before (the old `.ok()`): the row lost its title, model and name along with its tags.
    let wrong = [
        ("runTags", json!({"N": "5"})),
        ("runTags", json!({"M": {"a": {"S": "b"}}})),
        ("runTags", json!({"BOOL": true})),
        ("runTags", json!({"S": "topic:a"})),
        ("runTags", json!({"L": [{"N": "1"}]})),
        ("runTags", json!({"L": [{"S": "topic:a"}, {"N": "1"}]})),
        ("runTags", json!({"NS": ["1", "2"]})),
        ("runTags", json!({"B": "AAEC"})),
        ("runTagsUser", json!({"N": "5"})),
        ("runTagsAt", json!({"N": "5"})),
        ("runTagsModel", json!({"L": []})),
        ("runTagsVer", json!({"M": {}})),
        ("runTagsInh", json!({"BOOL": false})),
        ("runTagsRev", json!({"S": "two"})),
        ("runTagsRev", json!({"N": "99999999999"})),
        ("runTagsRev", json!({"N": "-1"})),
        ("runTagsRev", json!({"N": "1.5"})),
    ];
    for (name, value) in wrong {
        let (got, lines) = window(vec![stored_item(RUN, json!({ name: value.clone() }))]).await;
        assert_eq!(got.len(), 1, "{name}={value}: the item must still decode");
        let it = &got[0];
        assert_eq!(it.prompt_head, "Add percent_change", "{name}={value}");
        assert_eq!(it.model.as_deref(), Some(SONNET), "{name}={value}");
        assert_eq!(it.run_name.as_deref(), Some(RUN_NAME), "{name}={value}");
        assert!(
            it.run_tags.is_none()
                && it.run_tags_user.is_none()
                && it.run_tags_at.is_none()
                && it.run_tags_model.is_none()
                && it.run_tags_ver.is_none()
                && it.run_tags_inh.is_none()
                && it.run_tags_rev.is_none(),
            "{name}={value}: {it:?}"
        );
        assert_eq!(
            lines.len(),
            1,
            "{name}={value}: counted, not silent: {lines:?}"
        );
        assert_eq!(counts(&lines[0]), (0, 1, 0), "{name}={value}");
    }
    // A null attribute is no attribute and no skip.
    let (got, lines) = window(vec![stored_item(RUN, json!({"runTags": {"NULL": true}}))]).await;
    assert_eq!(got[0].run_tags, None);
    assert!(lines.is_empty(), "{lines:?}");
}

#[tokio::test]
async fn a_damaged_removal_list_keeps_what_can_be_read_and_is_counted_apart() {
    // The person's removal wins on every read, so a removal list that is only partly unreadable must keep the removals it can read.
    let (got, lines) = window(vec![stored_item(
        RUN,
        json!({"runTagsOff": {"L": [{"S": "tech:python"}, {"N": "5"}, {"S": "topic:a"}]}}),
    )])
    .await;
    assert_eq!(
        got[0].run_tags_off,
        Some(vec!["tech:python".into(), "topic:a".into()])
    );
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(counts(&lines[0]), (0, 1, 1));
    let (got, lines) = window(vec![stored_item(
        RUN,
        json!({"runTagsOff": {"S": "tech:python"}}),
    )])
    .await;
    assert_eq!(got[0].run_tags_off, Some(vec!["tech:python".into()]));
    assert_eq!(counts(&lines[0]), (0, 1, 1));
    // Past repair: no list of text at all. The removals are lost and the log line says so.
    let (got, lines) = window(vec![stored_item(RUN, json!({"runTagsOff": {"M": {}}}))]).await;
    assert_eq!(got[0].run_tags_off, None);
    assert_eq!(counts(&lines[0]), (0, 1, 1));
}

#[tokio::test]
async fn an_undecodable_item_is_counted_not_silent() {
    // An item that is unreadable as a whole (a number where the run id belongs) is dropped, as before, and now counted. The other items of
    // the page still join, one of them with a tag attribute of a wrong type.
    let junk = json!({
        "PK": {"S": owner_pk(OWNER)}, "SK": {"S": "SRCH#canary-key#y"}, "runId": {"N": "5"},
        "promptHead": {"S": "canary-prompt-text"}, "runTags": {"L": [{"S": "topic:canary-tag"}]}
    });
    let good = stored_item(RUN, json!({}));
    let odd = stored_item("01K5ZQ4T8M3N6P7R9S0V1W2X3Z", json!({"runTags": {"N": "1"}}));
    let (got, lines) = window(vec![junk, good, odd]).await;
    assert_eq!(got.len(), 2, "the other items still join");
    assert_eq!(lines.len(), 1, "one line for the page: {lines:?}");
    assert_eq!(counts(&lines[0]), (1, 1, 0));
    // Counts only: no key, no prompt text, no tag, no run id.
    for k in ["canary", RUN, "SRCH", "PK", "topic:"] {
        assert!(
            !lines[0].contains(k),
            "{k} is in the log line: {}",
            lines[0]
        );
    }
    // A page of good items writes nothing.
    let (_, lines) = window(vec![stored_item(RUN, json!({"runTags": {"L": []}}))]).await;
    assert!(lines.is_empty(), "{lines:?}");
}

#[tokio::test]
async fn each_page_of_the_window_logs_its_own_count() {
    let junk = |n: u32| json!({"PK": {"S": owner_pk(OWNER)}, "SK": {"S": format!("SRCH#x#{n}")}, "runId": {"N": "5"}});
    let k = json!({"PK": {"S": owner_pk(OWNER)}, "SK": {"S": search_sk(CREATED, RUN)}});
    let r = replay(vec![
        (
            200,
            &json!({"Items": [junk(1), stored_item(RUN, json!({}))], "LastEvaluatedKey": k})
                .to_string(),
        ),
        (200, &json!({"Items": [junk(2), junk(3)]}).to_string()),
    ]);
    let mut lines: Vec<String> = Vec::new();
    let got = ddb(&r)
        .run_index_window(OWNER, CREATED, CREATED, &mut |l: &str| {
            lines.push(l.to_string())
        })
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(
        lines.iter().map(|l| counts(l)).collect::<Vec<_>>(),
        [(1, 0, 0), (2, 0, 0)]
    );
}

#[tokio::test]
async fn the_trait_read_decodes_the_same_window() {
    // `Store::run_index_between` is the window read with the Lambda's log as its sink.
    let r = replay(vec![(
        200,
        &json!({"Items": [stored_item(RUN, json!({"runTags": {"L": [{"S": "topic:a"}]}}))]})
            .to_string(),
    )]);
    let got = ddb(&r)
        .run_index_between(OWNER, CREATED, CREATED)
        .await
        .unwrap();
    assert_eq!(got[0].run_tags, Some(vec!["topic:a".into()]));
}

#[test]
fn the_skip_line_is_counts_only() {
    assert_eq!(skip_line(&PageSkips::default()), None);
    let line = skip_line(&PageSkips {
        items: 2,
        tag_attributes: 3,
        off_attributes: 1,
    })
    .unwrap();
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(
        v,
        json!({"event": "run-index-skip", "count": 2, "tagAttributes": 3, "offAttributes": 1})
    );
    assert!(!line.contains('\n'), "one line");
    for pages in [
        PageSkips {
            items: 0,
            tag_attributes: 1,
            off_attributes: 0,
        },
        PageSkips {
            items: 1,
            tag_attributes: 0,
            off_attributes: 0,
        },
    ] {
        assert!(skip_line(&pages).is_some(), "{pages:?}");
    }
}

// ---- the tag edit --------------------------------------------------------------------------------------------
// `POST /v1/tags/edit` reads one search item and writes its two person-owned lists. The read is one consistent GetItem that projects
// seven attributes; the write is the `UpdateItem` the library builds, sent as it is.

fn tag_strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

#[tokio::test]
async fn edit_update_text_is_the_runtag_spec() {
    let spec = edit_update(
        RUN,
        CREATED,
        &tag_strings(&["topic:a", "tech:b"]),
        &tag_strings(&["tech:c"]),
        Some(3),
    );
    assert_eq!(expr_rejects(&spec), None);
    let r = replay(vec![(200, "{}")]);
    ddb(&r)
        .put_run_tags(OWNER, &run_item(), &spec)
        .await
        .unwrap();
    let b = &bodies(&r)[0];
    assert_eq!(b["TableName"], "hamh-live-harness");
    assert_eq!(
        b["Key"],
        json!({"PK": {"S": owner_pk(OWNER)}, "SK": {"S": search_sk(CREATED, RUN)}}),
        "the partition is the caller's and the sort key is the one the start writes"
    );
    assert_eq!(b["UpdateExpression"], spec.expression.as_str());
    assert_eq!(
        b["ConditionExpression"],
        "attribute_not_exists(#runTagsRev) OR #runTagsRev = :r"
    );
    assert_eq!(
        b["ExpressionAttributeNames"],
        json!({
            "#runId": "runId", "#createdAt": "createdAt", "#runTagsUser": "runTagsUser",
            "#runTagsOff": "runTagsOff", "#runTagsRev": "runTagsRev"
        }),
        "names only the attributes of the edit"
    );
    assert_eq!(
        b["ExpressionAttributeValues"],
        json!({
            ":rid": {"S": RUN}, ":cat": {"S": CREATED},
            ":user": {"L": [{"S": "topic:a"}, {"S": "tech:b"}]}, ":off": {"L": [{"S": "tech:c"}]},
            ":zero": {"N": "0"}, ":one": {"N": "1"}, ":r": {"N": "3"}
        })
    );
    assert!(b.get("ReturnValues").is_none(), "{b}");
    let text = b.to_string();
    for needle in [
        "promptHead",
        "outcome",
        "lastActivity",
        "runName",
        "runTags\"",
        "runTagsAt",
        "runTagsInh",
    ] {
        assert!(!text.contains(needle), "{needle} is in the request: {text}");
    }
    // An empty list is removed, not set to an empty list; a run with no revision yet expects 0.
    let spec = edit_update(RUN, CREATED, &[], &tag_strings(&["tech:c"]), None);
    assert_eq!(expr_rejects(&spec), None);
    let r = replay(vec![(200, "{}")]);
    ddb(&r)
        .put_run_tags(OWNER, &run_item(), &spec)
        .await
        .unwrap();
    let b = &bodies(&r)[0];
    assert!(
        b["UpdateExpression"]
            .as_str()
            .unwrap()
            .contains("REMOVE #runTagsUser"),
        "{b}"
    );
    assert!(b["ExpressionAttributeValues"].get(":user").is_none());
    assert_eq!(b["ExpressionAttributeValues"][":r"], json!({"N": "0"}));
}

#[tokio::test]
async fn a_lost_race_is_a_conflict_and_other_failures_are_an_outage() {
    let spec = edit_update(RUN, CREATED, &tag_strings(&["topic:a"]), &[], Some(1));
    let r = replay(vec![(400, CCF)]);
    assert_eq!(
        ddb(&r).put_run_tags(OWNER, &run_item(), &spec).await,
        Err(StoreError::Conflict)
    );
    for (status, body) in [
        (
            500,
            r#"{"__type":"com.amazonaws.dynamodb.v20120810#InternalServerError","message":"x"}"#,
        ),
        (
            400,
            r#"{"__type":"com.amazonaws.dynamodb.v20120810#ValidationException","message":"x"}"#,
        ),
        (
            400,
            r#"{"__type":"com.amazonaws.dynamodb.v20120810#ProvisionedThroughputExceededException","message":"x"}"#,
        ),
    ] {
        let r = replay(vec![(status, body)]);
        assert!(
            matches!(
                ddb(&r).put_run_tags(OWNER, &run_item(), &spec).await,
                Err(StoreError::Unavailable(_))
            ),
            "{status} {body}"
        );
    }
}

/// The tag state of the run for a stored item whose tag attributes are `extra`.
async fn tag_state(extra: Value) -> (Option<TagRead>, Value) {
    let mut item = json!({
        "runId": {"S": RUN}, "createdAt": {"S": CREATED}, "repository": {"S": "cc:calc"}
    });
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        item[k] = v;
    }
    let r = replay(vec![(200, &json!({ "Item": item }).to_string())]);
    let got = ddb(&r).get_run_tag_state(OWNER, &run_item()).await.unwrap();
    (got, bodies(&r)[0].clone())
}

#[tokio::test]
async fn the_tag_state_read_is_one_consistent_projected_get_item() {
    let (got, b) = tag_state(json!({
        "runTags": {"L": [{"S": "topic:a"}]}, "runTagsUser": {"L": [{"S": "project:x"}]},
        "runTagsOff": {"L": [{"S": "tech:b"}]}, "runTagsRev": {"N": "4"}
    }))
    .await;
    assert_eq!(b["TableName"], "hamh-live-harness");
    assert_eq!(
        b["Key"],
        json!({"PK": {"S": owner_pk(OWNER)}, "SK": {"S": search_sk(CREATED, RUN)}})
    );
    assert_eq!(
        b["ConsistentRead"], true,
        "a compare-and-set base is read consistently"
    );
    // The projection, with its aliases resolved: seven attributes, none of the prompt, the name, the outcome or the bookkeeping text.
    let names = b["ExpressionAttributeNames"].as_object().unwrap();
    let mut projected: Vec<&str> = b["ProjectionExpression"]
        .as_str()
        .unwrap()
        .split(',')
        .map(|alias| names[alias.trim()].as_str().unwrap())
        .collect();
    projected.sort_unstable();
    assert_eq!(
        projected,
        [
            "createdAt",
            "repository",
            "runId",
            "runTags",
            "runTagsOff",
            "runTagsRev",
            "runTagsUser"
        ]
    );
    assert_eq!(names.len(), 7, "no alias that the projection does not use");
    let got = got.unwrap();
    assert!(got.unreadable.is_empty(), "{got:?}");
    let it = &got.item;
    assert_eq!(
        (
            it.run_id.as_str(),
            it.created_at.as_str(),
            it.repository.as_str()
        ),
        (RUN, CREATED, "cc:calc")
    );
    assert_eq!(it.run_tags, Some(tag_strings(&["topic:a"])));
    assert_eq!(it.run_tags_user, Some(tag_strings(&["project:x"])));
    assert_eq!(it.run_tags_off, Some(tag_strings(&["tech:b"])));
    assert_eq!(it.run_tags_rev, Some(4));
    // No item is no state: the first edit creates it.
    let r = replay(vec![(200, "{}")]);
    assert_eq!(
        ddb(&r).get_run_tag_state(OWNER, &run_item()).await,
        Ok(None)
    );
    // A store failure is not "no item".
    let r = replay(vec![(
        500,
        r#"{"__type":"com.amazonaws.dynamodb.v20120810#InternalServerError","message":"x"}"#,
    )]);
    assert!(matches!(
        ddb(&r).get_run_tag_state(OWNER, &run_item()).await,
        Err(StoreError::Unavailable(_))
    ));
}

#[tokio::test]
async fn a_tag_attribute_an_edit_would_replace_and_cannot_read_is_reported() {
    // What the edit replaces or compares against: the typed list, the removal list and the revision. The same decoder as the list row's
    // reads them (a wrong type is no value), and the adapter says which attributes were there and could not be read as written.
    let cases = [
        ("runTagsUser", json!({"N": "5"}), "runTagsUser"),
        (
            "runTagsUser",
            json!({"L": [{"S": "topic:a"}, {"N": "1"}]}),
            "runTagsUser",
        ),
        ("runTagsUser", json!({"M": {}}), "runTagsUser"),
        (
            "runTagsOff",
            json!({"L": [{"S": "tech:a"}, {"N": "5"}]}),
            "runTagsOff",
        ),
        ("runTagsOff", json!({"S": "tech:a"}), "runTagsOff"),
        ("runTagsOff", json!({"M": {}}), "runTagsOff"),
        ("runTagsRev", json!({"S": "two"}), "runTagsRev"),
        ("runTagsRev", json!({"N": "99999999999"}), "runTagsRev"),
        ("runTagsRev", json!({"N": "-1"}), "runTagsRev"),
        ("runTagsRev", json!({"N": "1.5"}), "runTagsRev"),
    ];
    for (name, value, flagged) in cases {
        let (got, _) = tag_state(json!({ name: value.clone() })).await;
        let got = got.unwrap();
        assert_eq!(got.unreadable, [flagged], "{name}={value}");
        assert_eq!(
            got.item.repository, "cc:calc",
            "{name}={value}: the rest of the item reads"
        );
    }
    // The automatic list is not replaced by an edit, and a null is no attribute; a string set is a list of text.
    for (name, value) in [
        ("runTags", json!({"N": "1"})),
        ("runTags", json!({"L": [{"N": "1"}]})),
        ("runTagsUser", json!({"NULL": true})),
        ("runTagsOff", json!({"NULL": true})),
        ("runTagsRev", json!({"NULL": true})),
        ("runTagsUser", json!({"SS": ["topic:a"]})),
        ("runTagsOff", json!({"SS": ["topic:a"]})),
        ("runTagsUser", json!({"L": []})),
    ] {
        let (got, _) = tag_state(json!({ name: value.clone() })).await;
        assert_eq!(
            got.unwrap().unreadable,
            Vec::<String>::new(),
            "{name}={value}"
        );
    }
    // An item that cannot be read at all is reported as such, with the ids the edit knows.
    let r = replay(vec![(
        200,
        &json!({"Item": {"runId": {"S": RUN}, "createdAt": {"S": CREATED}, "repository": {"N": "5"}}}).to_string(),
    )]);
    let got = ddb(&r)
        .get_run_tag_state(OWNER, &run_item())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.unreadable, ["item"]);
    assert_eq!(
        (got.item.run_id.as_str(), got.item.created_at.as_str()),
        (RUN, CREATED)
    );
    // The partly readable removal list keeps what it can, as the list row does.
    let (got, _) =
        tag_state(json!({"runTagsOff": {"L": [{"S": "tech:a"}, {"N": "5"}, {"S": "topic:b"}]}}))
            .await;
    assert_eq!(
        got.unwrap().item.run_tags_off,
        Some(tag_strings(&["tech:a", "topic:b"]))
    );
}

#[tokio::test]
async fn b804_admit_the_adapter_reads_the_one_lock_parameter_with_the_time_ssm_wrote_it() {
    let lock =
        "token=tok-b804\nholder=laptop:4242\nroute=runner\nstarted=2026-11-11T16:00:00Z\nbuild=";
    let held = json!({"Parameter": {
        "Name": "/hamh/live/deploy-lock", "Type": "String", "Value": lock, "Version": 3, "DataType": "text",
        "LastModifiedDate": 1794500000.123,
        "ARN": "arn:aws:ssm:us-west-2:123456789012:parameter/hamh/live/deploy-lock"}})
    .to_string();
    let undated =
        json!({"Parameter": {"Name": "/hamh/live/deploy-lock", "Type": "String", "Value": lock}})
            .to_string();
    let missing = r#"{"__type": "ParameterNotFound", "message": "no such parameter"}"#;
    let throttled = r#"{"__type": "ThrottlingException", "message": "slow down"}"#;
    let fault = r#"{"__type": "InternalServerError", "message": "boom"}"#;
    let denied = r#"{"__type": "AccessDeniedException", "message": "not allowed"}"#;
    let invalid = r#"{"__type": "ValidationException", "message": "bad name"}"#;
    let r = replay(vec![
        (200, &held),
        (200, &undated),
        (400, missing),
        (400, throttled),
        (500, fault),
        (400, denied),
        (400, invalid),
    ]);
    let x = SfnExecution {
        client: client!(aws_sdk_sfn, replay(vec![])),
        state_machine_arn: "arn:aws:states:us-west-2:123456789012:stateMachine:hamh-live-run"
            .into(),
        ssm: client!(aws_sdk_ssm, r),
        quotas: client!(aws_sdk_servicequotas, replay(vec![])),
        metrics: None,
        deployment_prefix: "/hamh/live".into(),
        helper: None,
        gateway: None,
    };
    assert_eq!(
        x.deploy_lock().await.unwrap(),
        Some(DeployLock {
            value: lock.into(),
            written_epoch_s: Some(1_794_500_000),
        }),
        "the text and the time SSM wrote it, in whole seconds"
    );
    assert_eq!(
        x.deploy_lock().await.unwrap(),
        Some(DeployLock {
            value: lock.into(),
            written_epoch_s: None,
        }),
        "an answer without a time"
    );
    assert_eq!(
        x.deploy_lock().await.unwrap(),
        None,
        "no such parameter: no deploy holds the stage"
    );
    for want in ["throttle", "service fault"] {
        let e = x.deploy_lock().await.unwrap_err();
        assert!(matches!(e, StoreError::Unavailable(_)), "{want}: {e:?}");
    }
    for want in ["AccessDenied", "Validation"] {
        let e = x.deploy_lock().await.unwrap_err();
        assert!(
            matches!(e, StoreError::NotSetUp(ref m) if m.contains(want)),
            "{want}: {e:?}"
        );
    }
    let b = bodies(&r);
    assert_eq!(b.len(), 7);
    for body in &b {
        assert_eq!(
            body,
            &json!({"Name": "/hamh/live/deploy-lock"}),
            "the singular GetParameter, on the one parameter, and nothing else"
        );
    }
}

/// The usage read gives what each Turn item's stored conversation summary declares as the tokens of the prompts that
/// answered. The attribute names are typed here as worker-api writes them (`transcript`, `answeredTokens`; its test
/// `b846_the_summary_is_stored_with_its_answered_tokens` pins the write), not taken from a constant of the product.
#[tokio::test]
async fn b846_run_usage_reads_the_answered_tokens_of_each_turn() {
    let agent = json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "AGENT#direct"}, "runId": {"S": RUN},
        "agentId": {"S": "direct"}, "taskId": {"S": "root"}, "attempt": {"N": "1"}, "runtimeArn": {"S": "arn"},
        "runtimeSessionId": {"S": "s"}, "generation": {"N": "1"}, "engine": {"S": "cline"}, "engineVersion": {"S": "1"},
        "transport": {"S": "acp"}, "modelId": {"S": "us.anthropic.claude-sonnet-5"}, "pool": {"S": "p"},
        "status": {"S": "running"}, "version": {"N": "1"}});
    let turn = |n: u32, transcript: Option<Value>| {
        let mut item = json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": format!("TURN#direct#{n:06}")}, "runId": {"S": RUN},
        "agentId": {"S": "direct"}, "n": {"N": n.to_string()}, "taskTokenCiphertext": {"S": "c"},
        "startedAt": {"S": "2026-09-27T00:00:00Z"}, "rulesDigest": {"S": "d"}, "version": {"N": "1"},
        "usage": {"M": {"inputTokens": {"N": "10"}, "outputTokens": {"N": "2"}, "cacheReadInputTokens": {"N": "0"},
                        "cacheWriteInputTokens": {"N": "0"}}}});
        if let Some(t) = transcript {
            item["transcript"] = t;
        }
        item
    };
    let agents = json!({"Items": [agent]}).to_string();
    let turns = json!({"Items": [
        // Session 1: a summary with the number. Session 2: the summary of a worker that predates the member. Session 3: no summary.
        turn(1, Some(json!({"M": {"lastTranscriptSeq": {"N": "2"}, "entries": {"L": []}, "answeredTokens": {"N": "813995"}}}))),
        turn(2, Some(json!({"M": {"lastTranscriptSeq": {"N": "6"}, "entries": {"L": []}}}))),
        turn(3, None)
    ]})
    .to_string();
    let r = replay(vec![(200, &agents), (200, &turns)]);
    let store = ddb(&r);
    let u = store.run_usage(RUN).await.unwrap();
    assert_eq!(
        u.turns.iter().map(|t| t.n).collect::<Vec<_>>(),
        [1, 2, 3],
        "TRIGGER PRESENT: the three Turn items are read"
    );
    assert_eq!(u.turns[0].usage.unwrap().input_tokens, 10);
    assert_eq!(
        u.answered,
        std::collections::BTreeMap::from([(("direct".to_string(), 1), 813_995)])
    );
    // Still one Query of the Turn items.
    let b = bodies(&r);
    assert_eq!(
        b.len(),
        2,
        "one read of the Agent items and one of the Turn items"
    );
    assert_eq!(
        b[1]["ExpressionAttributeValues"][":sk"],
        json!({"S": "TURN#"})
    );
    assert_eq!(b[1]["ConsistentRead"], true);
}

// Issue 1145: a held run's hold runs on the machine named beside the run machine. A repeat start of the hold (running or closed) is no
// error and a stop of a hold that does not exist is a success; any other failure may pass on a retry. A run machine whose name does not
// end in -run has no hold beside it: a start is refused as the stage's own setup, and there is no hold to stop.
#[tokio::test]
async fn i1145_the_hold_starts_and_stops_on_the_machine_beside_the_run_machine() {
    let started = r#"{"executionArn": "arn:aws:states:us-west-2:123456789012:execution:hamh-live-hold:R1", "startDate": 1790370000}"#;
    let exists =
        r#"{"__type": "ExecutionAlreadyExists", "message": "Execution Already Exists: 'R1'"}"#;
    let denied = r#"{"__type": "AccessDeniedException", "message": "not allowed"}"#;
    let stopped = r#"{"stopDate": 1790370100}"#;
    let gone =
        r#"{"__type": "ExecutionDoesNotExist", "message": "Execution Does Not Exist: 'R1'"}"#;
    let r = replay(vec![
        (200, started),
        (400, exists),
        (400, denied),
        (200, stopped),
        (400, gone),
        (400, denied),
    ]);
    let x = SfnExecution {
        client: client!(aws_sdk_sfn, r),
        state_machine_arn: "arn:aws:states:us-west-2:123456789012:stateMachine:hamh-live-run"
            .into(),
        ssm: client!(aws_sdk_ssm, replay(vec![])),
        quotas: client!(aws_sdk_servicequotas, replay(vec![])),
        metrics: None,
        deployment_prefix: "/hamh/live".into(),
        helper: None,
        gateway: None,
    };
    let input = json!({"runId": "R1", "hold": {"checks": 0}});
    x.start_hold("R1", &input).await.unwrap();
    x.start_hold("R1", &input).await.unwrap();
    let e = x.start_hold("R1", &input).await.unwrap_err();
    assert!(
        matches!(e, StoreError::Unavailable(ref m) if m.contains("AccessDenied")),
        "{e:?}"
    );
    x.stop_hold("R1", "cancelled by tester").await.unwrap();
    x.stop_hold("R1", "cancelled by tester").await.unwrap();
    let e = x.stop_hold("R1", "cancelled by tester").await.unwrap_err();
    assert!(
        matches!(e, StoreError::Unavailable(ref m) if m.contains("AccessDenied")),
        "{e:?}"
    );
    let b = bodies(&r);
    assert_eq!(
        b[0]["stateMachineArn"],
        "arn:aws:states:us-west-2:123456789012:stateMachine:hamh-live-hold"
    );
    assert_eq!(b[0]["name"], "R1");
    assert_eq!(
        serde_json::from_str::<Value>(b[0]["input"].as_str().unwrap()).unwrap(),
        input
    );
    assert_eq!(
        b[3]["executionArn"],
        "arn:aws:states:us-west-2:123456789012:execution:hamh-live-hold:R1"
    );
    assert_eq!(b[3]["cause"], "cancelled by tester");
    let lone = replay(vec![]);
    let y = SfnExecution {
        client: client!(aws_sdk_sfn, lone),
        state_machine_arn: "arn:aws:states:us-west-2:123456789012:stateMachine:other".into(),
        ssm: client!(aws_sdk_ssm, replay(vec![])),
        quotas: client!(aws_sdk_servicequotas, replay(vec![])),
        metrics: None,
        deployment_prefix: "/hamh/live".into(),
        helper: None,
        gateway: None,
    };
    let e = y.start_hold("R1", &input).await.unwrap_err();
    assert!(
        matches!(e, StoreError::NotSetUp(ref m) if m.contains("no hold machine")),
        "{e:?}"
    );
    y.stop_hold("R1", "cancelled by tester").await.unwrap();
    assert_eq!(lone.actual_requests().count(), 0, "nothing was sent");
}

// Issue 1099: the tags a follow-up carries from its parent decode from the stored item; a value of a wrong type costs the row nothing but
// that list, and the read counts it.
#[tokio::test]
async fn i1099_the_carried_tags_decode_and_a_wrong_type_is_counted() {
    let (got, lines) = window(vec![stored_item(
        RUN,
        json!({
            "runTags": {"L": [{"S": "topic:own"}, {"S": "topic:older"}]},
            "runTagsParent": {"L": [{"S": "topic:older"}]}
        }),
    )])
    .await;
    assert!(lines.is_empty(), "{lines:?}");
    assert_eq!(got[0].run_tags_parent, Some(vec!["topic:older".into()]));
    let (got, lines) = window(vec![stored_item(RUN, json!({"runTagsParent": {"N": "3"}}))]).await;
    assert_eq!(got[0].run_tags_parent, None);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(counts(&lines[0]), (0, 1, 0), "{lines:?}");
}

// The stage's queue of starts that wait for an update is one UpdateItem of the item QUEUE#stage-update that names the run queued
// before it in its answer (UPDATED_OLD). The first start finds no end; a role without the grant is the stage's own setup (NotSetUp, the 409
// of before); any other failure may pass on a retry.
#[tokio::test]
async fn b1053_a_queued_start_is_one_update_of_the_queue_item_that_answers_the_run_before_it() {
    let denied = r#"{"__type":"com.amazonaws.dynamodb.v20120810#AccessDeniedException","message":"not allowed"}"#;
    let fault =
        r#"{"__type":"com.amazonaws.dynamodb.v20120810#InternalServerError","message":"boom"}"#;
    let r = replay(vec![
        (200, "{}"),
        (
            200,
            r#"{"Attributes": {"tail": {"S": "01K6A0000000000000000000S7"}}}"#,
        ),
        (400, denied),
        (500, fault),
    ]);
    let s = ddb(&r);
    assert_eq!(s.queue_for_update(RUN).await.unwrap(), None);
    assert_eq!(
        s.queue_for_update(RUN).await.unwrap().as_deref(),
        Some("01K6A0000000000000000000S7")
    );
    assert!(matches!(
        s.queue_for_update(RUN).await,
        Err(StoreError::NotSetUp(_))
    ));
    assert!(matches!(
        s.queue_for_update(RUN).await,
        Err(StoreError::Unavailable(_))
    ));
    let b = &bodies(&r)[0];
    assert_eq!(b["TableName"], "hamh-live-harness");
    assert_eq!(b["Key"]["PK"]["S"], "QUEUE#stage-update");
    assert_eq!(b["Key"]["SK"]["S"], "META");
    assert_eq!(b["UpdateExpression"], "SET tail = :me");
    assert_eq!(b["ExpressionAttributeValues"][":me"]["S"], RUN);
    assert_eq!(b["ReturnValues"], "UPDATED_OLD");
    assert!(b.get("ConditionExpression").is_none(), "{b}");
}

/// Issue 1212: the quota read is one GetServiceQuota of service `bedrock` and the row's quota code, sent to Service Quotas in the row's Region (the call
/// overrides the client's own Region), and each answer maps to one outcome: a Value of 0 is 0, a Value above 0 is that value, and NoSuchResource (no such
/// quota code, or no applied value available), AccessDenied, TooManyRequests, a ServiceException and an answer without a Value are unread with their reason.
#[tokio::test]
async fn i1212_the_quota_read_is_one_get_service_quota_in_the_rows_region_and_maps_each_answer() {
    use control_api::quota::QuotaRead;
    let quota = |value: Value| {
        json!({"Quota": {"ServiceCode": "bedrock", "QuotaCode": "L-4A544964", "QuotaName": "stand-in", "Value": value,
                         "Unit": "None", "Adjustable": true, "GlobalQuota": false}})
        .to_string()
    };
    let zero = quota(json!(0.0));
    let ten = quota(json!(30_000_000.0));
    let none = json!({"Quota": {"ServiceCode": "bedrock", "QuotaCode": "L-4A544964"}}).to_string();
    let missing = r#"{"__type": "NoSuchResourceException", "message": "no applied value"}"#;
    let denied = r#"{"__type": "AccessDeniedException", "message": "not allowed"}"#;
    let throttled = r#"{"__type": "TooManyRequestsException", "message": "slow down"}"#;
    let fault = r#"{"__type": "ServiceException", "message": "boom"}"#;
    let r = replay(vec![
        (200, &zero),
        (200, &ten),
        (400, missing),
        (400, denied),
        (400, throttled),
        (500, fault),
        (200, &none),
    ]);
    let x = SfnExecution {
        client: client!(aws_sdk_sfn, replay(vec![])),
        state_machine_arn: "arn:aws:states:us-west-2:123456789012:stateMachine:hamh-live-run"
            .into(),
        ssm: client!(aws_sdk_ssm, replay(vec![])),
        quotas: client!(aws_sdk_servicequotas, r),
        metrics: None,
        deployment_prefix: "/hamh/live".into(),
        helper: None,
        gateway: None,
    };
    assert_eq!(
        x.tpm_quota("us-east-1", "L-4A544964").await,
        QuotaRead::Value(0.0)
    );
    assert_eq!(
        x.tpm_quota("us-east-1", "L-4A544964").await,
        QuotaRead::Value(30_000_000.0)
    );
    for want in [
        "NoSuchResourceException",
        "AccessDeniedException",
        "Service Quotas asked to slow down",
        "ServiceException",
        "no value",
    ] {
        match x.tpm_quota("us-east-1", "L-4A544964").await {
            QuotaRead::Unread(why) => assert!(why.contains(want), "{want}: {why}"),
            other => panic!("{want}: {other:?}"),
        }
    }
    let sent: Vec<_> = r.actual_requests().collect();
    assert_eq!(sent.len(), 7, "one call per read, no retry");
    for q in &sent {
        assert!(
            q.uri().contains("servicequotas.us-east-1.amazonaws.com"),
            "the row's Region, not the client's us-west-2: {}",
            q.uri()
        );
        assert_eq!(
            q.headers().get("x-amz-target"),
            Some("ServiceQuotasV20190624.GetServiceQuota")
        );
        let body: Value = serde_json::from_slice(q.body().bytes().unwrap_or_default()).unwrap();
        assert_eq!(
            body,
            json!({"ServiceCode": "bedrock", "QuotaCode": "L-4A544964"}),
            "the one quota and nothing else"
        );
    }
}

// Issue 1235: the list's window read takes the outcome word and the goal loop's stop that run-session's end wrote (a map attribute), with no
// code of its own, and a stop of another form is left out while the item is still read.
#[tokio::test]
async fn i1235_the_window_read_takes_the_outcome_word_and_the_goal_stop() {
    let (got, _) = window(vec![
        stored_item(
            RUN,
            json!({"outcome": {"S": "Cline reported done"}, "outcomeCode": {"S": "stopped_other"},
                   "goalStop": {"M": {"rule": {"S": "no-progress"}, "workFiles": {"N": "60"}}}}),
        ),
        stored_item(
            "01M4X3Q7R9S0V1W2X3Y4Z5A6B8",
            json!({"outcomeCode": {"N": "7"}, "goalStop": {"S": "no-progress"}}),
        ),
    ])
    .await;
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0].outcome_code.as_deref(), Some("stopped_other"));
    assert_eq!(
        got[0].goal_stop,
        Some(harness_protocol::direct::DirectGoalStop {
            rule: "no-progress".into(),
            work_files: Some(60),
        })
    );
    assert_eq!(got[1].outcome_code, None);
    assert_eq!(got[1].goal_stop, None);
    assert_eq!(
        got[1].model.as_deref(),
        Some(SONNET),
        "the item is still read"
    );
}

// Issue 1362: the window read takes the model a switched run ended on (`endedOnModelId`, a string) and its switch count (`modelSwitches`, a
// number) that run-session's end wrote, with no code of its own; a value of another type is left out while the item, and the page, are read.
#[tokio::test]
async fn i1362_the_window_read_takes_the_ended_on_model_and_the_switch_count() {
    let (got, _) = window(vec![
        stored_item(
            RUN,
            json!({"outcomeCode": {"S": "reported_done"}, "endedOnModelId": {"S": "us.openai.gpt-6.1-sol"},
                   "modelSwitches": {"N": "5"}}),
        ),
        stored_item(
            "01M4X3Q7R9S0V1W2X3Y4Z5A6B8",
            json!({"outcomeCode": {"S": "reported_done"}, "endedOnModelId": {"N": "7"}, "modelSwitches": {"S": "five"}}),
        ),
    ])
    .await;
    assert_eq!(got.len(), 2, "the page still decodes: {got:?}");
    let first = serde_json::to_value(&got[0]).unwrap();
    assert_eq!(
        first["endedOnModelId"], "us.openai.gpt-6.1-sol",
        "TRIGGER PRESENT: the item read has no ended-on model: {first}"
    );
    assert_eq!(first["modelSwitches"], 5, "{first}");
    assert_eq!(first["model"], SONNET, "the chosen model stays: {first}");
    let second = serde_json::to_value(&got[1]).unwrap();
    assert!(
        second.get("endedOnModelId").is_none() && second.get("modelSwitches").is_none(),
        "{second}"
    );
    assert_eq!(second["model"], SONNET, "the item is still read");
    assert_eq!(second["outcomeCode"], "reported_done", "{second}");
    // The row built from the item carries them.
    let summary: harness_protocol::api::v1::RunSummary = serde_json::from_value(json!({
        "runId": RUN, "status": "complete", "phase": "delivering", "target": {"mode": "s3-only"},
        "createdAt": CREATED, "ownerPrincipalArn": OWNER, "resumeMode": "follow_up",
    }))
    .unwrap();
    let row =
        serde_json::to_value(ham_core::run_index::RunRow::new(summary, Some(&got[0]))).unwrap();
    assert_eq!(row["endedOnModelId"], "us.openai.gpt-6.1-sol", "{row}");
    assert_eq!(row["modelSwitches"], 5, "{row}");
}

#[tokio::test]
async fn i757_put_run_index_sets_the_ticket_key_once_and_a_plain_start_names_none() {
    // Issue 757: the ticket key is a start field: set only where the item has none, a map of text, and never named by a start without one.
    let ticket: harness_protocol::api::v1::ExternalRef =
        serde_json::from_value(json!({"kind": "jira", "key": "PROJ-123"})).unwrap();
    let item = RunIndexItem::at_start(
        RUN,
        CREATED,
        "Fix the login form",
        Some(SONNET),
        &RunTarget::S3Only,
    )
    .with_external_ref(Some(&ticket));
    let r = replay(vec![(200, "{}")]);
    ddb(&r).put_run_index(OWNER, &item).await.unwrap();
    let b = &bodies(&r)[0];
    let expr = b["UpdateExpression"].as_str().unwrap();
    assert!(
        expr.contains("externalRef = if_not_exists(externalRef, :x)"),
        "{expr}"
    );
    assert_eq!(
        b["ExpressionAttributeValues"][":x"],
        json!({"M": {"kind": {"S": "jira"}, "key": {"S": "PROJ-123"}}}),
        "{b}"
    );
    let plain = RunIndexItem::at_start(
        RUN,
        CREATED,
        "Tidy the readme",
        Some(SONNET),
        &RunTarget::S3Only,
    );
    let r = replay(vec![(200, "{}")]);
    ddb(&r).put_run_index(OWNER, &plain).await.unwrap();
    let text = bodies(&r)[0].to_string();
    assert!(!text.contains("externalRef"), "{text}");
    // The window read gives the key back.
    let (got, _) = window(vec![stored_item(
        RUN,
        json!({"externalRef": {"M": {"kind": {"S": "jira"}, "key": {"S": "PROJ-123"}}}}),
    )])
    .await;
    assert_eq!(got[0].external_ref.as_ref(), Some(&ticket));
}

/// Review of issue 1281 (finding 5): the image protocol of a run is one consistent GetItem of the Run item that projects the one attribute
/// run-session writes (`imageProtocol`); an item without it, and no item, read as none recorded.
#[tokio::test]
async fn dnew_r45bfix_the_image_protocol_of_a_run_is_one_projected_consistent_read() {
    let r = replay(vec![
        (200, r#"{"Item": {"imageProtocol": {"S": "1.83.0"}}}"#),
        (200, r#"{"Item": {}}"#),
        (200, "{}"),
    ]);
    let store = ddb(&r);
    assert_eq!(
        store.image_protocol_of(RUN).await.unwrap().as_deref(),
        Some("1.83.0")
    );
    assert_eq!(store.image_protocol_of(RUN).await.unwrap(), None);
    assert_eq!(store.image_protocol_of(RUN).await.unwrap(), None);
    let b = &bodies(&r)[0];
    assert_eq!(b["ConsistentRead"], true);
    assert_eq!(
        b["Key"],
        json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "META"}})
    );
    assert_eq!(b["ProjectionExpression"], "#image");
    assert_eq!(
        b["ExpressionAttributeNames"],
        json!({"#image": "imageProtocol"})
    );
}

/// Second review of issue 1281, finding 1: the switch a message asks for is stored before the ledger admits the message, as one PutItem
/// without a condition: the put of a new message replaces a switch an earlier attempt of the same id left (one the service took back, or
/// one with another model) and hands it out again.
#[tokio::test]
async fn dnew_r45bfixfix_a_switch_is_put_whole_over_an_earlier_attempt() {
    use harness_protocol::api::internal::PendingControl;
    use harness_protocol::store::ControlItem;
    let r = replay(vec![(200, "{}")]);
    let c = ControlItem {
        run_id: RUN.into(),
        agent_id: "direct".into(),
        control_id: "01K5ZQ4T8M3N6P7R9S0V1W2X71".into(),
        control: PendingControl::SwitchModel {
            message_id: "01K5ZQ4T8M3N6P7R9S0V1W2X71".into(),
            model: "global.anthropic.claude-sonnet-5-5".into(),
        },
        created_at: "2026-12-11T15:00:00Z".into(),
        delivered_at: None,
    };
    ddb(&r).replace_control(&c).await.unwrap();
    let b = &bodies(&r)[0];
    assert!(b.get("ConditionExpression").is_none(), "{b}");
    assert_eq!(
        b["Item"]["SK"]["S"],
        "CTRL#direct#01K5ZQ4T8M3N6P7R9S0V1W2X71"
    );
    assert_eq!(b["Item"]["control"]["M"]["kind"]["S"], "switchModel");
    assert!(b["Item"].get("deliveredAt").is_none(), "{b}");
}

/// Second review of issue 1281, finding 1: the switch of a message the ledger does not hold is taken back: one UpdateItem marks it handed out,
/// so worker-api never hands it out (its read skips a control with `deliveredAt`); a control that is not there is no error.
#[tokio::test]
async fn dnew_r45bfixfix_a_switch_is_taken_back_by_marking_it_handed_out() {
    let r = replay(vec![(200, "{}"), (400, CCF)]);
    let s = ddb(&r);
    assert!(
        s.retire_control(RUN, "direct", "01K5ZQ4T8M3N6P7R9S0V1W2X71")
            .await
            .unwrap()
    );
    assert!(
        !s.retire_control(RUN, "direct", "01K5ZQ4T8M3N6P7R9S0V1W2X71")
            .await
            .unwrap()
    );
    let b = &bodies(&r)[0];
    assert_eq!(
        b["Key"],
        json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "CTRL#direct#01K5ZQ4T8M3N6P7R9S0V1W2X71"}})
    );
    assert_eq!(b["UpdateExpression"], "SET deliveredAt = :at");
    assert_eq!(b["ConditionExpression"], "attribute_exists(PK)");
}

/// Issue 1281: a take-back the table does not answer (a service fault, not a failed condition) is the store's unavailability, so the route
/// logs that the switch was not taken back; only a control that is not there answers `false`.
#[tokio::test]
async fn dnew_r45bfixfixfix_a_take_back_the_table_does_not_answer_is_unavailable() {
    let fault =
        r#"{"__type":"com.amazonaws.dynamodb.v20120810#InternalServerError","message":"boom"}"#;
    let r = replay(vec![(500, fault)]);
    let e = ddb(&r)
        .retire_control(RUN, "direct", "01K5ZQ4T8M3N6P7R9S0V1W2X71")
        .await
        .unwrap_err();
    assert!(matches!(e, StoreError::Unavailable(_)), "{e:?}");
}

/// Issue 1361: the operator's list is one Scan of index GSI1 (only Run items carry its key), at most 100 items a page, never a Scan of the
/// table; its `nextToken` round-trips the `LastEvaluatedKey`, whose owner is the last row's, and is bound to the caller it was issued to.
#[tokio::test]
async fn i1361_scan_runs_scans_gsi1_a_page_at_a_time_and_binds_the_token_to_the_caller() {
    let other = "arn:aws:sts::111122223333:assumed-role/verifier/coordinator";
    let page1 = format!(
        r#"{{"Items": [{{"PK": {{"S": "RUN#{RUN}"}}, "SK": {{"S": "META"}}, "runId": {{"S": "{RUN}"}},
        "ownerPrincipalArn": {{"S": "{other}"}}, "promptSha256": {{"S": "x"}}, "target": {{"M": {{"mode": {{"S": "s3-only"}}}}}},
        "status": {{"S": "active"}}, "phase": {{"S": "planning"}}, "enginePolicyVersion": {{"N": "1"}},
        "createdAt": {{"S": "2026-09-25T20:00:00Z"}}, "version": {{"N": "1"}}}}, {{"PK": {{"S": "RUN#x"}}}}],
        "LastEvaluatedKey": {{"PK": {{"S": "RUN#{RUN}"}}, "SK": {{"S": "META"}}, "ownerPrincipalArn": {{"S": "{other}"}},
        "createdAt": {{"S": "2026-09-25T20:00:00Z"}}}}}}"#
    );
    let r = replay(vec![(200, &page1), (200, r#"{"Items": []}"#)]);
    let s = ddb(&r);
    let (runs, next) = s.scan_runs(OWNER, None).await.unwrap();
    assert_eq!(runs.len(), 1, "a Run item that does not parse is skipped");
    assert_eq!(runs[0].owner_principal_arn, other);
    let token = next.unwrap();
    assert!(!token.contains('"'), "opaque token: {token}");
    let (runs, next) = s.scan_runs(OWNER, Some(&token)).await.unwrap();
    assert!(runs.is_empty());
    assert_eq!(next, None);
    let b = bodies(&r);
    assert_eq!(b[0]["TableName"], "hamh-live-harness");
    assert_eq!(b[0]["IndexName"], "GSI1");
    assert_eq!(b[0]["Limit"], 100);
    for no in [
        "ExclusiveStartKey",
        "FilterExpression",
        "KeyConditionExpression",
        "Segment",
    ] {
        assert!(b[0].get(no).is_none(), "{no}: {}", b[0]);
    }
    assert_eq!(
        b[1]["ExclusiveStartKey"],
        json!({"PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": "META"}, "ownerPrincipalArn": {"S": other},
               "createdAt": {"S": "2026-09-25T20:00:00Z"}})
    );
    let targets: Vec<String> = r
        .actual_requests()
        .map(|q| {
            q.headers()
                .get("x-amz-target")
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    assert_eq!(
        targets,
        ["DynamoDB_20120810.Scan", "DynamoDB_20120810.Scan"]
    );

    // A token made up, a token of another caller and a token of the maintainers' own list are refused before any call.
    let (_, Some(owners)) = ddb(&replay(vec![(200, &page1.replace(other, OWNER))]))
        .list_runs(OWNER, None)
        .await
        .unwrap()
    else {
        panic!()
    };
    let r = replay(vec![]);
    for (caller, bad) in [
        (OWNER, "not base64 !!".to_string()),
        (OWNER, "e30".to_string()),
        (
            "arn:aws:sts::111122223333:assumed-role/Admin/someone",
            token.clone(),
        ),
    ] {
        assert_eq!(
            ddb(&r).scan_runs(caller, Some(&bad)).await.unwrap_err(),
            StoreError::BadCursor,
            "{caller} {bad}"
        );
    }
    // The maintainers' own list token names the same caller and a whole key: the scan takes it as a start, which reads no other caller's page.
    assert!(
        ddb(&replay(vec![(200, r#"{"Items": []}"#)]))
            .scan_runs(OWNER, Some(&owners))
            .await
            .is_ok()
    );
    assert_eq!(r.actual_requests().count(), 0);
}

/// Protocol 1.90.0 (issue 1393): the message calls of the store go through the real ledger over DynamoDB: an admission
/// with the staged branch, an admission with the stage pending (one transaction each, after the reads of the message, the control item and
/// the owner's counter), and the reads of a message's branch and stage from its item.
#[tokio::test]
async fn int_p190_566fix_the_message_calls_of_the_store_go_through_the_ledger_over_dynamodb() {
    use control_api::handler::Store;
    use harness_protocol::messages::{
        FetchStageState, MessageFetchStage, MessageMode, SendMessageRequest,
    };
    let mid = "01M5A2R7K3C9XJ4D8E6F000001";
    let req = SendMessageRequest {
        message_id: mid.into(),
        text: "merge origin/feature".into(),
        mode: MessageMode::Next,
        confirms: None,
        model: None,
        fetch_branch: Some("feature".into()),
        check: None,
    };
    let key = format!("runs/{RUN}/input/fetch/m-{mid}.bundle");
    let stage = MessageFetchStage {
        branch: "feature".into(),
        key: key.clone(),
        state: FetchStageState::Pending,
        detail: None,
    };
    // The admission with the stage: the message (absent), the control item (absent), the owner's counter (absent), the transaction.
    let r = replay(vec![(200, "{}"), (200, "{}"), (200, "{}"), (200, "{}")]);
    let a = ddb(&r)
        .message_admit_with_stage(RUN, OWNER, &req, stage.clone())
        .await
        .unwrap();
    assert_eq!(a.message.fetch_stage.as_ref(), Some(&stage));
    let tx = bodies(&r)[3]["TransactItems"].to_string();
    assert!(tx.contains("fetchStage") && tx.contains("pending"), "{tx}");
    // The admission with a staged branch writes it on the item.
    let r = replay(vec![(200, "{}"), (200, "{}"), (200, "{}"), (200, "{}")]);
    let staged = harness_protocol::messages::StagedMessageBranch {
        branch: "feature".into(),
        git_ref: "refs/heads/feature".into(),
        sha: "0123456789abcdef0123456789abcdef01234567".into(),
        key: key.clone(),
        size_bytes: 1,
        sha256: "ab".repeat(32),
    };
    ddb(&r)
        .message_admit_staged(RUN, OWNER, &req, Some(staged))
        .await
        .unwrap();
    assert!(
        bodies(&r)[3]["TransactItems"]
            .to_string()
            .contains("fetchBranch")
    );
    // The reads take the branch and the stage from the stored item; an item without them has neither.
    let item = json!({"Item": {
        "PK": {"S": format!("RUN#{RUN}")}, "SK": {"S": format!("MSG#{mid}")}, "runId": {"S": RUN}, "messageId": {"S": mid},
        "seq": {"N": "1"}, "principalArn": {"S": OWNER}, "text": {"S": "merge"}, "mode": {"S": "next"}, "epochNo": {"N": "0"},
        "state": {"S": "pending"}, "payloadSha256": {"S": "cd"}, "acceptedAt": {"S": "2026-12-16T10:00:00Z"},
        "updatedAt": {"S": "2026-12-16T10:00:00Z"}, "history": {"L": []}, "version": {"N": "1"}, "attempt": {"N": "0"},
        "fetchStage": {"M": {"branch": {"S": "feature"}, "key": {"S": key}, "state": {"S": "pending"}}}
    }})
    .to_string();
    let r = replay(vec![
        (200, item.as_str()),
        (200, item.as_str()),
        (200, "{}"),
    ]);
    let s = ddb(&r);
    assert_eq!(s.message_stage(RUN, mid).await.unwrap(), Some(stage));
    assert_eq!(s.message_staged_branch(RUN, mid).await.unwrap(), None);
    assert_eq!(s.message_stage(RUN, mid).await.unwrap(), None);
}

/// Protocol 1.90.0 (issue 1393): the failure text of a message's stage is written only where no object is: the PUT carries `If-None-Match: *`
/// and its content type, a 412 `PreconditionFailed` (an object is at the key, the gateway's bundle) is no error and writes nothing, and any
/// other refusal is unavailable.
#[tokio::test]
async fn int_p190_566fixfix_put_absent_sends_if_none_match_and_keeps_an_object_that_is_there() {
    let precondition = r#"<?xml version="1.0" encoding="UTF-8"?><Error><Code>PreconditionFailed</Code><Message>At least one of the pre-conditions you specified did not hold</Message></Error>"#;
    let slow = r#"<?xml version="1.0" encoding="UTF-8"?><Error><Code>SlowDown</Code><Message>Please reduce your request rate.</Message></Error>"#;
    let r = replay(vec![(200, ""), (412, precondition), (503, slow)]);
    let b = S3Blobs {
        client: client!(aws_sdk_s3, r),
        bucket: "hamh-test-harness-bucket".into(),
        credentials: None,
        signer: None,
    };
    let key = "runs/01K5ZQ4T8M3N6P7R9S0V1W2X3Y/input/fetch/m-01M5A2R7K3C9XJ4D8E6F000001.bundle";
    assert!(b.put_absent(key, b"# hamh\n", "text/plain").await.unwrap());
    assert!(!b.put_absent(key, b"# hamh\n", "text/plain").await.unwrap());
    assert!(matches!(
        b.put_absent(key, b"# hamh\n", "text/plain").await,
        Err(StoreError::Unavailable(_))
    ));
    let q = r.actual_requests().next().unwrap();
    assert_eq!(q.method(), "PUT");
    assert!(q.uri().contains(key), "{}", q.uri());
    assert_eq!(q.headers().get("if-none-match"), Some("*"));
    assert_eq!(q.headers().get("content-type"), Some("text/plain"));
    assert_eq!(q.body().bytes().unwrap(), b"# hamh\n");
}
