//! Issue 1329, part c: a run start makes no Parameter Store call on a stage whose deploy ran this change. The values that change only at a
//! deploy (the deployment digest, the source tree, the release label and the Instances answer) come from the control-api function's variable
//! `HAMH_STAGE_DEPLOYED`, which the deploy writes; the deploy lock the start checks is the harness table item `STAGE#deploy-lock` / `META`,
//! read with one consistent GetItem. Without the variable the start reads what it read before, through the SSM adapter, and each such call
//! writes one line. These tests drive `POST /v1/direct/runs` and the reads through the real adapters over fake HTTP clients.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient, infallible_client_fn};
use aws_smithy_types::body::SdkBody;
use chat_support::{ME, SONNET, World, request};
use control_api::aws::{SfnExecution, SsmReleaseLabel};
use control_api::handler::{DeployLock, DeployedAs, Deps, Execution, StoreError, handle_logged};
use control_api::stage_reads::{StageReads, Tries};
use control_api::stage_values::{
    DynamoLockItem, LOCK_ITEM_PK, LOCK_ITEM_SK, LockItem as _, STAGE_DEPLOYED_VARIABLE,
    StageDeployed, StageLabel, StageValues,
};
use control_api::version::{
    FALLBACK_TTL, LABEL_TTL, READ_TIMEOUT, ReleaseLabel, VERSION, reported_version,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TABLE: &str = "hamh-direct-harness";
const TREE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const DIGEST_PARAMETER: &str = "/hamh/direct/deployment-digest";
const INSTANCES_PARAMETER: &str = "/hamh/direct/worker-python-instances-runtime-arn";
const LOCK_PARAMETER: &str = "/hamh/direct/deploy-lock";
const LOCK_TEXT: &str =
    "token=tok-1329c\nholder=laptop:4242\nroute=runner\nstarted=2026-12-14T10:00:00Z\nbuild=";

/// The tries of the standard rule with pauses of a millisecond or two, so a test spends no time in them.
fn quick() -> Tries {
    Tries {
        first_pause: Duration::from_millis(1),
        max_pause: Duration::from_millis(2),
        ..Tries::STANDARD
    }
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

fn aws_error(status: u16, kind: &str) -> (u16, String) {
    (
        status,
        json!({"__type": kind, "message": "SENTINEL-detail-1329c"}).to_string(),
    )
}

/// The body of each request a replay client was sent.
fn bodies(r: &StaticReplayClient) -> Vec<Value> {
    r.actual_requests()
        .map(|q| serde_json::from_slice(q.body().bytes().unwrap_or_default()).unwrap_or_default())
        .collect()
}

/// The parameter each SSM request asked for (`Name`, or the first of `Names`).
fn asked(r: &StaticReplayClient) -> Vec<String> {
    bodies(r)
        .iter()
        .map(|b| {
            b["Name"]
                .as_str()
                .or_else(|| b["Names"][0].as_str())
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}
/// A fake HTTP client that answers every request with one status and body and keeps each request's body: a counter of the calls of a burst.
#[derive(Clone, Default)]
struct Counted {
    seen: Arc<Mutex<Vec<Value>>>,
}

impl Counted {
    fn client(&self, status: u16, body: Value) -> aws_sdk_ssm::config::SharedHttpClient {
        let seen = self.seen.clone();
        infallible_client_fn(move |req: http::Request<SdkBody>| {
            let b: Value =
                serde_json::from_slice(req.body().bytes().unwrap_or_default()).unwrap_or_default();
            seen.lock().unwrap().push(b);
            http::Response::builder()
                .status(status)
                .header("content-type", "application/x-amz-json-1.1")
                .body(body.to_string())
                .unwrap()
        })
    }
    fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
    fn seen(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }
}

fn throttle_body() -> Value {
    json!({"__type": "ThrottlingException", "message": "Rate exceeded"})
}

/// The variable a deploy of this change writes.
fn the_variable(instances: bool) -> String {
    json!({"v": 1, "digest": "ddd", "sourceTree": TREE, "label": format!("9.99 {TREE}"), "instances": instances})
        .to_string()
}

fn deployed(instances: bool) -> StageDeployed {
    StageDeployed::parse(&the_variable(instances)).expect("the deploy's variable parses")
}

fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// A GetItem answer with the lock item: its text and, when given, the write time of the parameter it copies.
fn item_answer(text: &str, written: Option<u64>) -> Value {
    let mut item = json!({"lockText": {"S": text}});
    if let Some(at) = written {
        item["writtenEpochS"] = json!({"N": at.to_string()});
    }
    json!({ "Item": item })
}

type Lines = Arc<Mutex<Vec<String>>>;

fn logger(lines: &Lines) -> impl Fn(&str) + Send + Sync + 'static {
    let kept = lines.clone();
    move |l: &str| kept.lock().unwrap().push(l.to_string())
}

type Reads = StageReads<StageValues<SfnExecution, DynamoLockItem>>;

/// The services of a burst, each a client that counts its requests: SSM throttles every call.
#[derive(Default)]
struct Fakes {
    ssm: Counted,
    sfn: Counted,
    quotas: Counted,
    dynamo: Counted,
}

impl Fakes {
    /// One cold container: a fresh execution client with its own `StageReads`, the deploy's variable and a table that answers `item`.
    fn container(&self, item: &Value, lines: &Lines) -> Reads {
        let ssm = self.ssm.client(400, throttle_body());
        let sfn = self.sfn.client(
            200,
            json!({"executionArn": "arn:aws:states:us-west-2:123456789012:execution:hamh-direct-run:x", "startDate": 1794500000.0}),
        );
        let quotas = self.quotas.client(
            400,
            json!({"__type": "NoSuchResourceException", "message": "none"}),
        );
        let dynamo = self.dynamo.client(200, item.clone());
        let inner = SfnExecution {
            client: client!(aws_sdk_sfn, sfn),
            state_machine_arn: "arn:aws:states:us-west-2:123456789012:stateMachine:hamh-direct-run"
                .into(),
            ssm: client!(aws_sdk_ssm, ssm),
            quotas: client!(aws_sdk_servicequotas, quotas),
            metrics: None,
            deployment_prefix: "/hamh/direct".into(),
            helper: None,
            gateway: None,
        };
        let values = StageValues::with(
            inner,
            Some(deployed(true)),
            DynamoLockItem {
                client: client!(aws_sdk_dynamodb, dynamo),
                table: TABLE.into(),
            },
            logger(lines),
        );
        let at = Instant::now();
        StageReads::of_stage_values_with(values, quick(), move || at, logger(lines))
    }
}

type TestDeps<'a, E> = Deps<&'a World, &'a World, E>;

fn deps<E: Execution>(w: &World, execution: E) -> TestDeps<'_, E> {
    Deps {
        store: w,
        blobs: w,
        execution,
        account: "123456789012".into(),
        operators: vec![],
        controllers: vec![],
        repo_names: Default::default(),
        default_model: None,
        default_engine: None,
        opencode_default_model: None,
        workflow_files: false,
        test_authority: false,
    }
}

/// One start through `d` with the Idempotency-Key `key`; `instances` adds `compute: instances`.
async fn start<E: Execution>(
    d: &TestDeps<'_, E>,
    key: &str,
    instances: bool,
) -> (u16, Value, Vec<String>) {
    let mut body = json!({
        "prompt": "Add percent_change(a, b) with tests",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": [],
    });
    if instances {
        body["compute"] = json!({"mode": "instances"});
    }
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &body.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let (out, diagnostics) = handle_logged(r, d).await;
    let v = serde_json::from_str(&out.body).unwrap_or(Value::Null);
    (out.status, v, diagnostics)
}

/// No line of `lines` or `diag` names a Parameter Store read.
fn no_parameter_store_line(lines: &Lines, diag: &[String]) {
    for l in lines.lock().unwrap().iter().chain(diag.iter()) {
        assert!(
            !l.contains("ssmRead")
                && !l.contains("stageValuesFrom")
                && !l.contains("Parameter Store"),
            "a line names a Parameter Store read: {l}"
        );
    }
}
#[tokio::test]
async fn d1329c_a_burst_of_starts_makes_no_parameter_store_call() {
    // 250 starts over 25 cold containers, half of them with `compute: instances`, against an SSM that throttles every call. No item: no lock.
    let fakes = Fakes::default();
    let w = World::new();
    let lines: Lines = Arc::default();
    let mut diag_all = Vec::new();
    for copy in 0..25 {
        let x = fakes.container(&json!({}), &lines);
        let d = deps(&w, x);
        for n in 0..10 {
            let (status, v, diag) = start(&d, &format!("k-1329c-{copy}-{n}"), n % 2 == 0).await;
            assert_eq!(status, 201, "start {copy}/{n}: {v} {diag:?}");
            diag_all.extend(diag);
        }
    }
    assert_eq!(
        fakes.ssm.count(),
        0,
        "no Parameter Store call: {:?}",
        fakes.ssm.seen()
    );
    assert_eq!(
        w.runs.lock().unwrap().len(),
        250,
        "every start created its run"
    );
    assert_eq!(fakes.sfn.count(), 250, "every start started its execution");
    let reads = fakes.dynamo.seen();
    assert_eq!(
        reads.len(),
        25,
        "each cold container read the lock item once: {reads:?}"
    );
    for r in &reads {
        assert_eq!(r["ConsistentRead"], true, "{r}");
        assert_eq!(r["TableName"], TABLE, "{r}");
        assert_eq!(
            r["Key"],
            json!({"PK": {"S": LOCK_ITEM_PK}, "SK": {"S": LOCK_ITEM_SK}}),
            "{r}"
        );
    }
    no_parameter_store_line(&lines, &diag_all);

    // The same burst while the item holds the lock of a deploy at work (`judge` Closed): every start is refused, and SSM still sees nothing.
    let fakes = Fakes::default();
    let w = World::new();
    let lines: Lines = Arc::default();
    let item = item_answer(LOCK_TEXT, Some(now_s()));
    let now = i64::try_from(now_s()).unwrap();
    let lock = DeployLock {
        value: LOCK_TEXT.into(),
        written_epoch_s: Some(now),
    };
    assert!(control_api::admission::closes_the_stage(&lock, now));
    for copy in 0..25 {
        let x = fakes.container(&item, &lines);
        let d = deps(&w, x);
        for n in 0..10 {
            let (status, v, _) = start(&d, &format!("k-1329c-closed-{copy}-{n}"), n % 2 == 0).await;
            assert_eq!(status, 409, "start {copy}/{n}: {v}");
            assert_eq!(v["code"], "stage-updating", "{v}");
        }
    }
    assert_eq!(
        fakes.ssm.count(),
        0,
        "no Parameter Store call under the lock: {:?}",
        fakes.ssm.seen()
    );
    assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
    assert_eq!(fakes.sfn.count(), 0, "no execution started");
    assert_eq!(
        fakes.dynamo.count(),
        25,
        "one consistent read of the item per container: the look is kept for LOCK_KEEP"
    );
    assert!(
        fakes
            .dynamo
            .seen()
            .iter()
            .all(|r| r["ConsistentRead"] == true)
    );
}

#[test]
fn d1329c_the_variable_parses_only_in_its_one_form() {
    let d = deployed(true);
    assert_eq!(d.digest.as_deref(), Some("ddd"));
    assert_eq!(d.source_tree.as_deref(), Some(TREE));
    assert_eq!(d.label, Some(format!("9.99 {TREE}")));
    assert!(d.instances);
    assert!(!deployed(false).instances);
    let nulls = StageDeployed::parse(
        r#"{"v":1,"digest":null,"sourceTree":null,"label":null,"instances":false}"#,
    )
    .expect("null members parse");
    assert_eq!(
        (nulls.digest, nulls.source_tree, nulls.label),
        (None, None, None)
    );
    for bad in [
        "",
        "not json",
        "[]",
        r#"{"v":2,"digest":"d","sourceTree":"t","label":"l","instances":true}"#,
        r#"{"v":"1","digest":"d","sourceTree":"t","label":"l","instances":true}"#,
        r#"{"v":1,"digest":5,"sourceTree":"t","label":"l","instances":true}"#,
        r#"{"v":1,"digest":"d","sourceTree":["t"],"label":"l","instances":true}"#,
        r#"{"v":1,"digest":"d","sourceTree":"t","label":{},"instances":true}"#,
        r#"{"v":1,"digest":"d","sourceTree":"t","label":"l","instances":"yes"}"#,
        r#"{"v":1,"digest":"d","sourceTree":"t","label":"l"}"#,
        r#"{"v":1,"sourceTree":"t","label":"l","instances":true}"#,
    ] {
        assert_eq!(StageDeployed::parse(bad), None, "{bad:?} is no value");
    }
    assert_eq!(STAGE_DEPLOYED_VARIABLE, "HAMH_STAGE_DEPLOYED");
    // At the start of the function: a value that parses says nothing; no value, or one that does not parse, says so in one line.
    let (got, note) =
        StageDeployed::from_lookup(|k| (k == STAGE_DEPLOYED_VARIABLE).then(|| the_variable(true)));
    assert_eq!(got, Some(deployed(true)));
    assert_eq!(note, None);
    for value in [None, Some("{".to_string()), Some(r#"{"v":1}"#.to_string())] {
        let v = value.clone();
        let (got, note) = StageDeployed::from_lookup(move |_| v.clone());
        assert_eq!(got, None, "{value:?}");
        let note: Value = serde_json::from_str(&note.expect("one line says so")).unwrap();
        assert_eq!(note["stageValuesFrom"], "parameter-store", "{note}");
        assert!(
            note["diagnostic"]
                .as_str()
                .unwrap()
                .contains(STAGE_DEPLOYED_VARIABLE),
            "{note}"
        );
    }
}
fn adapter(ssm: &StaticReplayClient, sfn: &StaticReplayClient) -> SfnExecution {
    SfnExecution {
        client: client!(aws_sdk_sfn, sfn),
        state_machine_arn: "arn:aws:states:us-west-2:123456789012:stateMachine:hamh-direct-run"
            .into(),
        ssm: client!(aws_sdk_ssm, ssm),
        quotas: client!(aws_sdk_servicequotas, replay(vec![])),
        metrics: None,
        deployment_prefix: "/hamh/direct".into(),
        helper: None,
        gateway: None,
    }
}

/// A lock item reader over the recorded answers `responses`, and the replay client that counts its calls.
fn dynamo_reader(responses: Vec<(u16, String)>) -> (DynamoLockItem, StaticReplayClient) {
    let r = replay(responses);
    (
        DynamoLockItem {
            client: client!(aws_sdk_dynamodb, r),
            table: TABLE.into(),
        },
        r,
    )
}

fn ssm_deployed() -> (u16, String) {
    (
        200,
        json!({"Parameters": [
            {"Name": DIGEST_PARAMETER, "Type": "String", "Value": "ddd", "Version": 7},
            {"Name": "/hamh/direct/deployed-source-tree", "Type": "String", "Value": "eee", "Version": 7}],
            "InvalidParameters": []})
        .to_string(),
    )
}

fn ssm_runtime_arn() -> (u16, String) {
    (
        200,
        json!({"Parameter": {"Name": INSTANCES_PARAMETER, "Type": "String",
            "Value": "arn:aws:bedrock-agentcore:us-west-2:123456789012:runtime/hamh_direct_harness_worker_python_instances-XyZaBc"}})
        .to_string(),
    )
}

fn ssm_no_lock() -> (u16, String) {
    aws_error(400, "ParameterNotFound")
}

fn sfn_started(n: usize) -> StaticReplayClient {
    replay(
        (0..n)
            .map(|_| {
                (
                    200,
                    json!({"executionArn": "arn:aws:states:us-west-2:123456789012:execution:hamh-direct-run:x", "startDate": 1794500000.0})
                        .to_string(),
                )
            })
            .collect(),
    )
}

/// The `read` member of each `stageValuesFrom` line, in order.
fn fallback_reads(lines: &Lines) -> Vec<String> {
    lines
        .lock()
        .unwrap()
        .iter()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|l| l["stageValuesFrom"] == "parameter-store")
        .filter_map(|l| l["read"].as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn d1329c_the_stage_values_come_from_the_variable_the_deploy_wrote() {
    // With the variable: digest, source tree, label and both Instances answers come from it, with no call.
    for instances in [true, false] {
        let ssm = replay(vec![]);
        let sfn = replay(vec![]);
        let (item, dynamo) = dynamo_reader(vec![]);
        let lines: Lines = Arc::default();
        let x = StageValues::with(
            adapter(&ssm, &sfn),
            Some(deployed(instances)),
            item,
            logger(&lines),
        );
        let d = x.deployment().await.unwrap();
        assert_eq!(d.digest.as_deref(), Some("ddd"));
        assert_eq!(d.source_tree.as_deref(), Some(TREE));
        assert_eq!(d.label, Some(format!("9.99 {TREE}")));
        assert_eq!(x.instances_available().await, Ok(instances));
        assert_eq!(asked(&ssm), Vec::<String>::new(), "no call");
        assert_eq!(dynamo.actual_requests().count(), 0);
        assert!(fallback_reads(&lines).is_empty(), "{lines:?}");
    }
    // A null member answers None.
    let ssm = replay(vec![]);
    let sfn = replay(vec![]);
    let (item, _) = dynamo_reader(vec![]);
    let nulls = StageDeployed::parse(
        r#"{"v":1,"digest":null,"sourceTree":null,"label":null,"instances":false}"#,
    );
    let x = StageValues::with(adapter(&ssm, &sfn), nulls, item, |_: &str| {});
    assert_eq!(x.deployment().await.unwrap(), DeployedAs::default());
    assert_eq!(x.instances_available().await, Ok(false));
    assert_eq!(asked(&ssm).len(), 0);

    // A missing, malformed or mistyped value is no value: the deployment, the Instances answer and the lock go to the SSM reads, one line per call.
    for value in [
        None,
        Some("{"),
        Some(r#"{"v":1,"digest":1,"sourceTree":null,"label":null,"instances":true}"#),
    ] {
        let ssm = replay(vec![ssm_deployed(), ssm_runtime_arn(), ssm_no_lock()]);
        let sfn = replay(vec![]);
        let (item, dynamo) = dynamo_reader(vec![]);
        let lines: Lines = Arc::default();
        let x = StageValues::with(
            adapter(&ssm, &sfn),
            value.and_then(StageDeployed::parse),
            item,
            logger(&lines),
        );
        assert_eq!(
            x.deployment().await.unwrap().digest.as_deref(),
            Some("ddd"),
            "{value:?}"
        );
        assert_eq!(x.instances_available().await, Ok(true), "{value:?}");
        assert_eq!(x.deploy_lock().await, Ok(None), "{value:?}");
        assert_eq!(
            asked(&ssm),
            [DIGEST_PARAMETER, INSTANCES_PARAMETER, LOCK_PARAMETER].map(String::from),
            "{value:?}"
        );
        assert_eq!(
            dynamo.actual_requests().count(),
            0,
            "the item is trusted only with the variable"
        );
        assert_eq!(
            fallback_reads(&lines),
            ["deployment", "instances-runtime", "deploy-lock"].map(String::from),
            "{value:?}"
        );
    }
    // Without the variable, the start's reads and answers are today's, against the same SSM answers as the i1329 tests.
    let w = World::new();
    let ssm = replay(vec![ssm_deployed(), ssm_runtime_arn(), ssm_no_lock()]);
    let sfn = sfn_started(1);
    let (item, dynamo) = dynamo_reader(vec![]);
    let lines: Lines = Arc::default();
    let values = StageValues::with(adapter(&ssm, &sfn), None, item, logger(&lines));
    let x = StageReads::of_stage_values_with(values, quick(), Instant::now, logger(&lines));
    let d = deps(&w, x);
    let (status, v, diag) = start(&d, "k-1329c-fallback", true).await;
    assert_eq!(status, 201, "{v} {diag:?}");
    assert_eq!(
        asked(&ssm),
        [DIGEST_PARAMETER, INSTANCES_PARAMETER, LOCK_PARAMETER].map(String::from)
    );
    assert_eq!(dynamo.actual_requests().count(), 0);
    assert_eq!(
        fallback_reads(&lines),
        ["deployment", "instances-runtime", "deploy-lock"].map(String::from)
    );
    let run = w.runs.lock().unwrap().values().next().cloned().unwrap();
    assert_eq!(run.deployment_digest.as_deref(), Some("ddd"));
    assert_eq!(run.source_tree.as_deref(), Some("eee"));

    // A throttled fallback read is tried again and writes the SSM line of today, member for member.
    let ssm = replay(vec![
        aws_error(400, "ThrottlingException"),
        aws_error(400, "ThrottlingException"),
        ssm_deployed(),
    ]);
    let sfn = replay(vec![]);
    let (item, _) = dynamo_reader(vec![]);
    let lines: Lines = Arc::default();
    let values = StageValues::with(adapter(&ssm, &sfn), None, item, logger(&lines));
    let x = StageReads::of_stage_values_with(values, quick(), Instant::now, logger(&lines));
    assert_eq!(x.deployment().await.unwrap().digest.as_deref(), Some("ddd"));
    let line = lines
        .lock()
        .unwrap()
        .iter()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|l| l["ssmRead"] == "deployment")
        .expect("the SSM line of a read tried again");
    assert_eq!(
        line,
        json!({"diagnostic": "the Parameter Store read deployment of a run start was tried 3 times: answered",
               "ssmRead": "deployment", "ssmReadTries": 3, "ssmReadOutcome": "answered"})
    );
    assert_eq!(
        fallback_reads(&lines).len(),
        3,
        "one line per call: {lines:?}"
    );
}
#[tokio::test]
async fn d1329c_the_lock_item_is_read_once_with_a_consistent_read() {
    let written = now_s();
    let (item, r) = dynamo_reader(vec![
        (200, item_answer(LOCK_TEXT, Some(written)).to_string()),
        (200, "{}".into()),
        (200, item_answer("token=t\ndeploys=no", None).to_string()),
    ]);
    assert_eq!(
        item.read().await,
        Ok(Some(DeployLock {
            value: LOCK_TEXT.into(),
            written_epoch_s: Some(i64::try_from(written).unwrap())
        }))
    );
    assert_eq!(item.read().await, Ok(None), "no item is no lock");
    assert_eq!(
        item.read().await,
        Ok(Some(DeployLock {
            value: "token=t\ndeploys=no".into(),
            written_epoch_s: None
        })),
        "an item without writtenEpochS is an undated lock"
    );
    let sent = bodies(&r);
    assert_eq!(sent.len(), 3, "one call per read");
    for b in &sent {
        assert_eq!(b["TableName"], TABLE, "{b}");
        assert_eq!(
            b["Key"],
            json!({"PK": {"S": "STAGE#deploy-lock"}, "SK": {"S": "META"}}),
            "{b}"
        );
        assert_eq!(b["ConsistentRead"], true, "{b}");
        let projection = b["ProjectionExpression"].as_str().unwrap_or_default();
        let names: Vec<&str> = projection.split(',').map(str::trim).collect();
        assert_eq!(names, ["lockText", "writtenEpochS"], "{b}");
        for (k, v) in b.as_object().unwrap() {
            if k.ends_with("Expression") {
                for word in v
                    .as_str()
                    .unwrap()
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .filter(|w| !w.is_empty())
                {
                    assert!(
                        !ham_core::runtag::dynamo::is_reserved(word),
                        "{word} is a reserved word in {k}: {b}"
                    );
                }
            }
        }
    }
    // The classes of a failed read: a missing table is the stage's setup; every other failure may pass on a retry, so it never opens the stage.
    let (item, _) = dynamo_reader(vec![aws_error(
        400,
        "com.amazonaws.dynamodb.v20120810#ResourceNotFoundException",
    )]);
    let e = item.read().await.unwrap_err();
    assert!(matches!(e, StoreError::NotSetUp(_)), "{e:?}");
    for (status, kind) in [
        (400, "com.amazonaws.dynamodb.v20120810#ThrottlingException"),
        (
            400,
            "com.amazonaws.dynamodb.v20120810#ProvisionedThroughputExceededException",
        ),
        (500, "com.amazonaws.dynamodb.v20120810#InternalServerError"),
        (400, "com.amazon.coral.service#AccessDeniedException"),
        (400, "com.amazon.coral.validate#ValidationException"),
        (400, "com.amazon.coral.service#ExpiredTokenException"),
        (400, "KMSAccessDeniedException"),
    ] {
        let (item, _) = dynamo_reader(vec![aws_error(status, kind)]);
        let e = item.read().await.unwrap_err();
        assert!(matches!(e, StoreError::Unavailable(_)), "{kind}: {e:?}");
    }
    // An item whose time is no whole number, or that has no text, is no answer either: it never opens the stage. An Item map that holds neither
    // attribute under the projection (review of issue 1329, part c) is an item at the lock key without its text: never taken for no lock.
    for bad in [
        json!({"Item": {"lockText": {"S": LOCK_TEXT}, "writtenEpochS": {"S": "soon"}}}),
        json!({"Item": {"writtenEpochS": {"N": "1"}}}),
        json!({"Item": {}}),
    ] {
        let (item, _) = dynamo_reader(vec![(200, bad.to_string())]);
        let got = item.read().await;
        assert!(
            matches!(got, Err(StoreError::Unavailable(_))),
            "{bad}: {got:?}"
        );
        if bad["Item"].as_object().is_some_and(|m| m.is_empty()) {
            assert_eq!(
                got,
                Err(StoreError::Unavailable(
                    "the deploy lock item has no text".into()
                )),
                "{bad}"
            );
        }
    }
}
#[tokio::test]
async fn d1329c_a_lock_item_read_still_failing_answers_the_503_with_the_retry_words() {
    let tries = Tries::STANDARD.tries as usize;
    for (kind, said) in [
        (
            "com.amazonaws.dynamodb.v20120810#ThrottlingException",
            ": DynamoDB asked to slow down (too many requests at once); wait a minute, then try again",
        ),
        ("com.amazon.coral.service#AccessDeniedException", ""),
    ] {
        let w = World::new();
        let ssm = replay(vec![]);
        let sfn = replay(vec![]);
        let (item, dynamo) = dynamo_reader((0..tries + 1).map(|_| aws_error(400, kind)).collect());
        let lines: Lines = Arc::default();
        let values = StageValues::with(
            adapter(&ssm, &sfn),
            Some(deployed(true)),
            item,
            logger(&lines),
        );
        let x = StageReads::of_stage_values_with(values, quick(), Instant::now, logger(&lines));
        let d = deps(&w, x);
        let (status, v, diag) = start(&d, "k-1329c-item-fails", true).await;
        assert_eq!(status, 503, "{kind}: {v}");
        assert_eq!(v["code"], "unavailable", "{kind}: {v}");
        assert_eq!(
            v["message"],
            format!("the harness is unavailable{said}; retry with the same Idempotency-Key"),
            "{kind}: {v}"
        );
        assert_eq!(
            dynamo.actual_requests().count(),
            tries,
            "{kind}: tried by the standard rule"
        );
        assert_eq!(asked(&ssm).len(), 0, "{kind}: no Parameter Store call");
        assert!(
            w.runs.lock().unwrap().is_empty(),
            "{kind}: no run was created"
        );
        assert_eq!(
            sfn.actual_requests().count(),
            0,
            "{kind}: no execution started"
        );
        let all: Vec<String> = lines.lock().unwrap().clone();
        let line = all
            .iter()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|l| l["stageRead"] == "deploy-lock-item")
            .unwrap_or_else(|| panic!("{kind}: a line names the item read: {all:?}"));
        assert_eq!(line["stageReadStore"], "dynamodb", "{line}");
        assert_eq!(line["stageReadTries"], tries, "{line}");
        assert_eq!(line["stageReadOutcome"], "unavailable", "{line}");
        assert!(!line.to_string().contains("SENTINEL"), "{line}");
        no_parameter_store_line(&lines, &diag);
    }
}
#[tokio::test]
async fn d1329c_the_version_header_comes_from_the_variable() {
    let ssm = Counted::default();
    let lines: Lines = Arc::default();
    let store = StageLabel::with(
        Some(deployed(true)),
        SsmReleaseLabel {
            client: client!(aws_sdk_ssm, ssm.client(400, throttle_body())),
            prefix: "/hamh/direct".into(),
        },
        logger(&lines),
    );
    let label = ReleaseLabel::with_times(store, LABEL_TTL, FALLBACK_TTL, READ_TIMEOUT);
    let want = reported_version(Some(&format!("9.99 {TREE}")), Some(TREE), VERSION);
    assert_eq!(want, "9.99");
    assert_eq!(label.current().await, want);
    assert_eq!(ssm.count(), 0, "no SSM call");
    assert!(lines.lock().unwrap().is_empty(), "{lines:?}");
    // Without the variable the header reads the two parameters as before, with one line for the call.
    let ssm = Counted::default();
    let lines: Lines = Arc::default();
    let answer = json!({"Parameters": [
        {"Name": "/hamh/direct/release-version", "Type": "String", "Value": format!("9.99 {TREE}")},
        {"Name": "/hamh/direct/deployed-source-tree", "Type": "String", "Value": TREE}],
        "InvalidParameters": []});
    let store = StageLabel::with(
        None,
        SsmReleaseLabel {
            client: client!(aws_sdk_ssm, ssm.client(200, answer)),
            prefix: "/hamh/direct".into(),
        },
        logger(&lines),
    );
    let label = ReleaseLabel::with_times(store, LABEL_TTL, FALLBACK_TTL, READ_TIMEOUT);
    assert_eq!(label.current().await, "9.99");
    assert_eq!(ssm.count(), 1);
    assert_eq!(fallback_reads(&lines), ["release-label"].map(String::from));
}

const HANDLER_SOURCE: &str = include_str!("../src/handler.rs");
const STAGE_VALUES_SOURCE: &str = include_str!("../src/stage_values.rs");

/// The names of the methods of the block that opens with the line `head` in `source` (closed by a `}` at the start of a line).
fn methods_of(source: &str, head: &str) -> std::collections::BTreeSet<String> {
    let start = source
        .find(head)
        .unwrap_or_else(|| panic!("no block {head:?}"));
    let body = &source[start + head.len()..];
    let body = &body[..body.find("\n}\n").unwrap_or(body.len())];
    body.lines()
        .filter_map(|l| {
            l.strip_prefix("    fn ")
                .or_else(|| l.strip_prefix("    async fn "))
        })
        .map(|l| l[..l.find(['(', '<']).unwrap_or(l.len())].to_string())
        .collect()
}

#[test]
fn d1329c_the_stage_values_define_every_method_of_the_execution_client() {
    // A method of Execution that StageValues does not define answers the trait's default in the Lambda, not the adapter's answer.
    let of_trait = methods_of(HANDLER_SOURCE, "pub trait Execution: Send + Sync {");
    assert!(of_trait.len() >= 14, "{of_trait:?}");
    assert_eq!(
        methods_of(
            STAGE_VALUES_SOURCE,
            "impl<E: Execution, L: LockItem> Execution for StageValues<E, L> {"
        ),
        of_trait,
        "StageValues defines each method of Execution"
    );
}
