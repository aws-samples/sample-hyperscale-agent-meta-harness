//! Issue 1329: a burst of a few hundred starts in the same seconds met Parameter Store throttling (its read throughput is shared by the
//! account and Region), and every start whose read was throttled answered 503 `unavailable`. `stage_reads::StageReads` sits in front of the
//! real Step Functions/SSM adapter: it tries a read that may pass again with jittered backoff inside the request, keeps the values that
//! change only at a deploy (the deployment read and the Instances runtime parameter) for a short time, and keeps the deploy lock for at most
//! `LOCK_KEEP`. These tests drive `POST /v1/direct/runs` and the reads through the real adapter over recorded exchanges, with a clock the
//! test moves by hand.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use chat_support::{ME, SONNET, World, request};
use control_api::aws::SfnExecution;
use control_api::handler::{Deps, Execution, StoreError, handle_logged};
use control_api::quota::{AccountQuota, QuotaRead};
use control_api::stage_reads::{
    DEPLOYMENT_KEEP, INSTANCES_ABSENT_KEEP, INSTANCES_KEEP, LOCK_KEEP, StageReads, Tries,
};
use harness_protocol::api::v1::PromptHelpResponse;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DEPLOYED: &str = r#"{"Parameters": [
    {"Name": "/hamh/direct/deployment-digest", "Type": "String", "Value": "ddd", "Version": 7},
    {"Name": "/hamh/direct/deployed-source-tree", "Type": "String", "Value": "eee", "Version": 7}],
    "InvalidParameters": []}"#;

const DEPLOYED_AGAIN: &str = r#"{"Parameters": [
    {"Name": "/hamh/direct/deployment-digest", "Type": "String", "Value": "fff", "Version": 8},
    {"Name": "/hamh/direct/deployed-source-tree", "Type": "String", "Value": "ggg", "Version": 8}],
    "InvalidParameters": []}"#;

const LOCK_PARAMETER: &str = "/hamh/direct/deploy-lock";
const DIGEST_PARAMETER: &str = "/hamh/direct/deployment-digest";
const INSTANCES_PARAMETER: &str = "/hamh/direct/worker-python-instances-runtime-arn";

/// The tries of the standard rule with pauses of a millisecond or two, so a test spends no time in them.
fn quick() -> Tries {
    Tries {
        first_pause: Duration::from_millis(1),
        max_pause: Duration::from_millis(2),
        ..Tries::STANDARD
    }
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
                        .header("content-type", "application/x-amz-json-1.1")
                        .body(SdkBody::from(body))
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

fn ssm_error(status: u16, kind: &str) -> (u16, String) {
    (
        status,
        json!({"__type": kind, "message": "SENTINEL-detail-1329"}).to_string(),
    )
}

fn throttled() -> (u16, String) {
    ssm_error(400, "ThrottlingException")
}

fn throttles(n: usize) -> Vec<(u16, String)> {
    (0..n).map(|_| throttled()).collect()
}

fn deployed() -> (u16, String) {
    (200, DEPLOYED.to_string())
}

fn no_lock() -> (u16, String) {
    ssm_error(400, "ParameterNotFound")
}

fn lock_written_now() -> (u16, String) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    (
        200,
        json!({"Parameter": {
            "Name": LOCK_PARAMETER, "Type": "String", "Version": 2,
            "Value": "token=tok-1329\nholder=laptop:4242\nroute=runner\nstarted=2026-12-12T16:00:00Z\nbuild=",
            "LastModifiedDate": now as f64}})
        .to_string(),
    )
}

fn runtime_arn() -> (u16, String) {
    (
        200,
        json!({"Parameter": {"Name": INSTANCES_PARAMETER, "Type": "String",
            "Value": "arn:aws:bedrock-agentcore:us-west-2:123456789012:runtime/hamh_direct_harness_worker_python_instances-XyZaBc"}})
        .to_string(),
    )
}

fn started_executions(n: usize) -> StaticReplayClient {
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

/// A clock the test moves by hand.
#[derive(Clone)]
struct Clock {
    base: Instant,
    offset: Arc<Mutex<Duration>>,
}

impl Clock {
    fn new() -> Clock {
        Clock {
            base: Instant::now(),
            offset: Arc::new(Mutex::new(Duration::ZERO)),
        }
    }
    /// Sets the time to `at` after the start of the test.
    fn set(&self, at: Duration) {
        *self.offset.lock().unwrap() = at;
    }
    fn reader(&self) -> impl Fn() -> Instant + Send + Sync + 'static {
        let c = self.clone();
        move || c.base + *c.offset.lock().unwrap()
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

type Lines = Arc<Mutex<Vec<String>>>;

/// The reads in front of the real adapter, with the quick tries, the test's clock and the lines it logs.
fn reads(
    ssm: &StaticReplayClient,
    sfn: &StaticReplayClient,
    clock: &Clock,
) -> (StageReads<SfnExecution>, Lines) {
    let lines: Lines = Arc::default();
    let kept = lines.clone();
    let reads = StageReads::with(
        adapter(ssm, sfn),
        quick(),
        clock.reader(),
        move |l: &str| kept.lock().unwrap().push(l.to_string()),
    );
    (reads, lines)
}

type TestDeps<'a> = Deps<&'a World, &'a World, StageReads<SfnExecution>>;

fn deps(w: &World, execution: StageReads<SfnExecution>) -> TestDeps<'_> {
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

/// One start through `deps`, with `compute: instances` (which reads the Instances runtime parameter) and the Idempotency-Key `key`.
async fn start(deps: &TestDeps<'_>, key: &str) -> (u16, Value, Vec<String>) {
    let body = json!({
        "prompt": "Add percent_change(a, b) with tests",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": [],
        "compute": {"mode": "instances"}
    });
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &body.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let (out, diagnostics) = handle_logged(r, deps).await;
    let v = serde_json::from_str(&out.body).unwrap_or(Value::Null);
    (out.status, v, diagnostics)
}

/// The parameter each SSM request asked for: `Name` of a GetParameter, the first of `Names` of a GetParameters.
fn asked(r: &StaticReplayClient) -> Vec<String> {
    r.actual_requests()
        .map(|q| {
            let b: Value =
                serde_json::from_slice(q.body().bytes().unwrap_or_default()).unwrap_or_default();
            b["Name"]
                .as_str()
                .or_else(|| b["Names"][0].as_str())
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

/// The StartExecution calls the real adapter sent to Step Functions.
fn started(sfn: &StaticReplayClient) -> usize {
    sfn.actual_requests().count()
}

/// The JSON line of `lines` that names the read `read` (`ssmRead`).
fn line_of(lines: &Lines, read: &str) -> Option<Value> {
    lines
        .lock()
        .unwrap()
        .iter()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|l| l["ssmRead"] == read)
}

// A start with `compute: instances` reads the deployment, then the Instances runtime parameter, then (right before the write that creates the
// run) the deploy lock: the order of the recorded answers below.

#[tokio::test]
async fn i1329_a_read_throttled_twice_then_answered_gives_the_start() {
    let cases: [(&str, Vec<(u16, String)>); 3] = [
        (
            "deployment",
            vec![
                throttled(),
                throttled(),
                deployed(),
                runtime_arn(),
                no_lock(),
            ],
        ),
        (
            "instances-runtime",
            vec![
                deployed(),
                throttled(),
                throttled(),
                runtime_arn(),
                no_lock(),
            ],
        ),
        (
            "deploy-lock",
            vec![
                deployed(),
                runtime_arn(),
                throttled(),
                throttled(),
                no_lock(),
            ],
        ),
    ];
    for (read, events) in cases {
        let w = World::new();
        let ssm = replay(events);
        let sfn = started_executions(1);
        let clock = Clock::new();
        let (x, lines) = reads(&ssm, &sfn, &clock);
        let d = deps(&w, x);
        let (status, v, diag) = start(&d, "k-1329-twice").await;
        assert_eq!(status, 201, "{read}: {v} {diag:?}");
        assert_eq!(
            w.runs.lock().unwrap().len(),
            1,
            "{read}: the run was created"
        );
        assert_eq!(started(&sfn), 1, "{read}: its execution started");
        assert_eq!(asked(&ssm).len(), 5, "{read}: {:?}", asked(&ssm));
        let line = line_of(&lines, read).unwrap_or_else(|| {
            panic!("{read}: a line names the read that was tried again: {lines:?}")
        });
        assert_eq!(line["ssmReadTries"], 3, "{read}: {line}");
        assert_eq!(line["ssmReadOutcome"], "answered", "{read}: {line}");
        assert!(!line.to_string().contains("SENTINEL"), "{read}: {line}");
    }
}

#[tokio::test]
async fn i1329_a_read_throttled_past_the_retries_answers_unavailable() {
    let tries = Tries::STANDARD.tries as usize;
    assert!((3..=8).contains(&tries), "a few tries: {tries}");
    // Each read is throttled on every try. An answer waits after the throttles: a try beyond the last would take it, and the start would go on.
    let cases = [
        (
            "deployment",
            [throttles(tries), vec![deployed(), runtime_arn(), no_lock()]].concat(),
            tries,
            false,
        ),
        (
            "instances-runtime",
            [
                vec![deployed()],
                throttles(tries),
                vec![runtime_arn(), no_lock()],
            ]
            .concat(),
            1 + tries,
            false,
        ),
        (
            "deploy-lock",
            [
                vec![deployed(), runtime_arn()],
                throttles(tries),
                vec![no_lock()],
            ]
            .concat(),
            2 + tries,
            true,
        ),
    ];
    for (read, events, sent, claimed) in cases {
        let w = World::new();
        let ssm = replay(events);
        let sfn = started_executions(1);
        let clock = Clock::new();
        let (x, lines) = reads(&ssm, &sfn, &clock);
        let d = deps(&w, x);
        let (status, v, diag) = start(&d, "k-1329-past").await;
        assert_eq!(status, 503, "{read}: {v}");
        assert_eq!(v["code"], "unavailable", "{read}: {v}");
        assert_eq!(
            v["message"], "the harness is unavailable; retry with the same Idempotency-Key",
            "{read}: {v}"
        );
        assert!(
            diag.iter().any(|l| l.contains("ThrottlingException")),
            "{read}: the log names the cause: {diag:?}"
        );
        assert_eq!(
            asked(&ssm).len(),
            sent,
            "{read}: no try beyond the last: {:?}",
            asked(&ssm)
        );
        assert!(
            w.runs.lock().unwrap().is_empty(),
            "{read}: no run was created"
        );
        assert_eq!(started(&sfn), 0, "{read}: no execution started");
        assert_eq!(
            !w.idem.lock().unwrap().is_empty(),
            claimed,
            "{read}: the claim is written only by a start whose reads before it passed"
        );
        let line = line_of(&lines, read)
            .unwrap_or_else(|| panic!("{read}: a line names the read: {lines:?}"));
        assert_eq!(line["ssmReadTries"], tries, "{read}: {line}");
        assert_eq!(line["ssmReadOutcome"], "unavailable", "{read}: {line}");
    }
    // A refusal of the stage's own setup comes back the same every time: it is asked once and answers as before.
    let w = World::new();
    let ssm = replay(vec![
        deployed(),
        ssm_error(400, "AccessDeniedException"),
        runtime_arn(),
        no_lock(),
    ]);
    let sfn = started_executions(1);
    let clock = Clock::new();
    let (x, _) = reads(&ssm, &sfn, &clock);
    let d = deps(&w, x);
    let (status, v, _) = start(&d, "k-1329-denied").await;
    assert_eq!(
        (status, v["code"].as_str()),
        (422, Some("compute-not-set-up")),
        "{v}"
    );
    assert_eq!(asked(&ssm).len(), 2, "{:?}", asked(&ssm));
}

#[tokio::test]
async fn i1329_no_try_starts_after_the_time_bound_of_the_read() {
    // A clock that moves two seconds each time it is read: the tries stop when the bound of the read has passed, before the count does.
    let base = Instant::now();
    let ticks = Arc::new(Mutex::new(0u64));
    let clock = move || {
        let mut t = ticks.lock().unwrap();
        *t += 1;
        base + Duration::from_secs(2 * *t)
    };
    let tries = Tries::STANDARD.tries as usize;
    let ssm = replay(throttles(tries));
    let sfn = replay(vec![]);
    let x = StageReads::with(adapter(&ssm, &sfn), quick(), clock, |_: &str| {});
    let e = x.deploy_lock().await.unwrap_err();
    assert!(
        matches!(e, StoreError::Unavailable(ref m) if m.contains("ThrottlingException")),
        "{e:?}"
    );
    let sent = asked(&ssm).len();
    assert!((1..tries).contains(&sent), "{sent} tries");
    assert!(
        Tries::STANDARD.bound <= Duration::from_secs(8),
        "well under the 28 s of the function"
    );
}

#[tokio::test]
async fn i1329_a_kept_value_is_read_once_for_many_starts_within_its_time_and_again_after_it() {
    assert_eq!(DEPLOYMENT_KEEP, Duration::from_secs(30));
    assert_eq!(INSTANCES_KEEP, Duration::from_secs(30));
    let w = World::new();
    let ssm = replay(vec![
        deployed(),
        runtime_arn(),
        no_lock(),
        // 29 s: only the lock is read again
        no_lock(),
        // 31 s: every value is read again
        deployed(),
        runtime_arn(),
        no_lock(),
    ]);
    let sfn = started_executions(13);
    let clock = Clock::new();
    let (x, _) = reads(&ssm, &sfn, &clock);
    let d = deps(&w, x);
    // Ten starts in the same moment.
    for n in 0..10 {
        let (status, v, _) = start(&d, &format!("k-1329-burst-{n}")).await;
        assert_eq!(status, 201, "start {n}: {v}");
    }
    assert_eq!(
        asked(&ssm),
        [DIGEST_PARAMETER, INSTANCES_PARAMETER, LOCK_PARAMETER].map(String::from),
        "ten starts read each parameter once"
    );
    clock.set(LOCK_KEEP - Duration::from_millis(100));
    let (status, v, _) = start(&d, "k-1329-later").await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(
        asked(&ssm).len(),
        3,
        "within the time of each value: {:?}",
        asked(&ssm)
    );
    clock.set(Duration::from_secs(29));
    let (status, v, _) = start(&d, "k-1329-29s").await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(
        asked(&ssm)[3..],
        [LOCK_PARAMETER.to_string()],
        "only the lock is read again"
    );
    clock.set(Duration::from_secs(31));
    let (status, v, _) = start(&d, "k-1329-31s").await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(
        asked(&ssm)[4..],
        [DIGEST_PARAMETER, INSTANCES_PARAMETER, LOCK_PARAMETER].map(String::from),
        "after their time every value is read again"
    );
    assert_eq!(w.runs.lock().unwrap().len(), 13);
    assert_eq!(started(&sfn), 13);
}

#[tokio::test]
async fn i1329_the_deploy_lock_is_never_served_from_a_keep_older_than_its_bound() {
    assert!(LOCK_KEEP <= Duration::from_secs(2), "{LOCK_KEEP:?}");
    let ssm = replay(vec![no_lock(), lock_written_now()]);
    let sfn = replay(vec![]);
    let clock = Clock::new();
    let x = StageReads::with(adapter(&ssm, &sfn), quick(), clock.reader(), |_: &str| {});
    assert_eq!(x.deploy_lock().await.unwrap(), None);
    clock.set(LOCK_KEEP - Duration::from_millis(1));
    assert_eq!(
        x.deploy_lock().await.unwrap(),
        None,
        "kept within the bound"
    );
    assert_eq!(asked(&ssm).len(), 1);
    clock.set(LOCK_KEEP);
    let lock = x.deploy_lock().await.unwrap();
    assert!(
        lock.is_some_and(|l| l.value.contains("token=tok-1329")),
        "read again at the bound"
    );
    assert_eq!(asked(&ssm).len(), 2);
    // A read that failed is never kept: the next look reads again.
    let tries = Tries::STANDARD.tries as usize;
    let ssm = replay([throttles(tries), vec![no_lock()]].concat());
    let x = StageReads::with(adapter(&ssm, &sfn), quick(), clock.reader(), |_: &str| {});
    assert!(matches!(
        x.deploy_lock().await,
        Err(StoreError::Unavailable(_))
    ));
    assert_eq!(
        x.deploy_lock().await.unwrap(),
        None,
        "the failure was not kept"
    );
    assert_eq!(asked(&ssm).len(), tries + 1);
}

#[tokio::test]
async fn i1329_a_lock_that_is_seen_drops_the_kept_values() {
    // The deployment and the Instances answer are kept. A deploy then takes the lock: once a look sees it, both kept values are dropped,
    // and while the lock is there nothing is kept, so a value the deploy writes is read at once. A value read under the lock is not kept
    // after the lock is gone either: the deploy may have written the parameter after that read.
    let ssm = replay(vec![
        deployed(),
        runtime_arn(),
        lock_written_now(),
        (200, DEPLOYED_AGAIN.to_string()),
        runtime_arn(),
        (200, DEPLOYED_AGAIN.to_string()),
        no_lock(),
        deployed(),
        runtime_arn(),
    ]);
    let sfn = replay(vec![]);
    let clock = Clock::new();
    let x = StageReads::with(adapter(&ssm, &sfn), quick(), clock.reader(), |_: &str| {});
    assert_eq!(x.deployment().await.unwrap().digest.as_deref(), Some("ddd"));
    assert!(x.instances_available().await.unwrap());
    clock.set(Duration::from_secs(5));
    assert_eq!(
        x.deployment().await.unwrap().digest.as_deref(),
        Some("ddd"),
        "kept"
    );
    assert_eq!(asked(&ssm).len(), 2, "{:?}", asked(&ssm));
    assert!(
        x.deploy_lock().await.unwrap().is_some(),
        "a deploy holds the stage"
    );
    assert_eq!(
        x.deployment().await.unwrap().digest.as_deref(),
        Some("fff"),
        "the kept deployment was dropped when the lock was seen"
    );
    assert!(x.instances_available().await.unwrap());
    assert_eq!(
        asked(&ssm)[4],
        INSTANCES_PARAMETER,
        "the kept Instances answer was dropped too"
    );
    assert_eq!(
        x.deployment().await.unwrap().digest.as_deref(),
        Some("fff"),
        "read again while the lock is there"
    );
    assert_eq!(asked(&ssm).len(), 6, "{:?}", asked(&ssm));
    clock.set(Duration::from_secs(5) + LOCK_KEEP);
    assert_eq!(x.deploy_lock().await.unwrap(), None, "the deploy has ended");
    assert_eq!(
        x.deployment().await.unwrap().digest.as_deref(),
        Some("ddd"),
        "a deployment read under the lock was not kept"
    );
    assert!(x.instances_available().await.unwrap());
    assert_eq!(
        asked(&ssm)[7..],
        [DIGEST_PARAMETER, INSTANCES_PARAMETER].map(String::from),
        "an Instances answer read under the lock was not kept"
    );
    assert_eq!(
        x.deployment().await.unwrap().digest.as_deref(),
        Some("ddd"),
        "kept again"
    );
    assert!(x.instances_available().await.unwrap());
    assert_eq!(asked(&ssm).len(), 9, "{:?}", asked(&ssm));
}

#[tokio::test]
async fn i1329_a_stage_without_the_instances_runtime_is_asked_again_after_the_short_keep() {
    assert_eq!(INSTANCES_ABSENT_KEEP, Duration::from_secs(10));
    let ssm = replay(vec![
        ssm_error(400, "ParameterNotFound"),
        ssm_error(400, "ParameterNotFound"),
    ]);
    let sfn = replay(vec![]);
    let clock = Clock::new();
    let x = StageReads::with(adapter(&ssm, &sfn), quick(), clock.reader(), |_: &str| {});
    assert!(!x.instances_available().await.unwrap());
    clock.set(INSTANCES_ABSENT_KEEP - Duration::from_millis(1));
    assert!(!x.instances_available().await.unwrap());
    assert_eq!(asked(&ssm).len(), 1, "kept within its time");
    clock.set(INSTANCES_ABSENT_KEEP);
    assert!(!x.instances_available().await.unwrap());
    assert_eq!(
        asked(&ssm).len(),
        2,
        "asked again after it, sooner than a stage with the runtime"
    );
}

#[tokio::test]
async fn i1329_the_ssm_client_of_the_lambda_makes_one_attempt_per_call() {
    use aws_sdk_ssm::config::{Credentials, Region, SharedCredentialsProvider};
    // The Lambda's shared configuration has the SDK's standard retries (3 attempts). The client of the start's reads makes one attempt per
    // call, so StageReads alone decides the tries and they never multiply with the SDK's.
    let ssm = replay(throttles(3));
    let config = aws_config::SdkConfig::builder()
        .behavior_version(aws_config::BehaviorVersion::latest())
        .region(Region::new("us-west-2"))
        .credentials_provider(SharedCredentialsProvider::new(Credentials::for_tests()))
        .retry_config(
            aws_sdk_ssm::config::retry::RetryConfig::standard()
                .with_initial_backoff(Duration::from_millis(1)),
        )
        .http_client(ssm.clone())
        .build();
    let client = control_api::stage_reads::ssm_client(&config);
    let res = client.get_parameter().name(LOCK_PARAMETER).send().await;
    assert!(res.is_err(), "throttled");
    assert_eq!(asked(&ssm).len(), 1, "one attempt: {:?}", asked(&ssm));
}

#[tokio::test]
async fn i1329_a_read_tried_again_then_refused_by_the_setup_says_refused() {
    // The Instances read is throttled once, then refused by the stage's own setup: the refusal is answered at once (no third try), the
    // start answers what a refusal answers, and the one line of the read names the outcome `refused`, never the text SSM sent.
    let w = World::new();
    let ssm = replay(vec![
        deployed(),
        throttled(),
        ssm_error(400, "AccessDeniedException"),
        runtime_arn(),
        no_lock(),
    ]);
    let sfn = started_executions(1);
    let clock = Clock::new();
    let (x, lines) = reads(&ssm, &sfn, &clock);
    let d = deps(&w, x);
    let (status, v, _) = start(&d, "k-1329-refused").await;
    assert_eq!(
        (status, v["code"].as_str()),
        (422, Some("compute-not-set-up")),
        "{v}"
    );
    assert_eq!(asked(&ssm).len(), 3, "{:?}", asked(&ssm));
    assert_eq!(started(&sfn), 0, "no execution started");
    let line = line_of(&lines, "instances-runtime")
        .unwrap_or_else(|| panic!("a line names the read: {lines:?}"));
    assert_eq!(line["ssmReadTries"], 2, "{line}");
    assert_eq!(line["ssmReadOutcome"], "refused", "{line}");
    assert!(!line.to_string().contains("SENTINEL"), "{line}");
}

/// An execution client that records each call with its arguments and gives a distinct answer of its own for each method.
#[derive(Default)]
struct Recorder {
    calls: Mutex<Vec<String>>,
    /// The answers of `instances_available`, first to last; when none is left, `Ok(true)`.
    instances: Mutex<Vec<Result<bool, StoreError>>>,
}

/// A text no Debug of the reads may show: the recorder's own Debug and the kept deployment carry it.
const INNER_SENTINEL: &str = "SENTINEL-inner-1329";

impl std::fmt::Debug for Recorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Recorder({INNER_SENTINEL})")
    }
}

impl Recorder {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
    fn called(&self, call: String) {
        self.calls.lock().unwrap().push(call);
    }
}

fn deployed_as() -> control_api::handler::DeployedAs {
    control_api::handler::DeployedAs {
        digest: Some(INNER_SENTINEL.into()),
        source_tree: Some("tree-1329".into()),
        label: Some("5.66 tree-1329".into()),
    }
}

fn a_lock() -> control_api::handler::DeployLock {
    control_api::handler::DeployLock {
        value: "token=tok-1329\ndeploys=no".into(),
        written_epoch_s: Some(1_794_500_000),
    }
}

fn recorded(x: &StageReads<Recorder>) -> Vec<String> {
    x.inner().calls()
}

impl Execution for Recorder {
    async fn start(&self, name: &str, input: &Value) -> Result<(), StoreError> {
        self.called(format!("start {name} {input}"));
        Err(StoreError::Refused("start-answer".into()))
    }

    async fn deployment(&self) -> Result<control_api::handler::DeployedAs, StoreError> {
        self.called("deployment".into());
        Ok(deployed_as())
    }

    async fn instances_available(&self) -> Result<bool, StoreError> {
        self.called("instances_available".into());
        let mut answers = self.instances.lock().unwrap();
        if answers.is_empty() {
            Ok(true)
        } else {
            answers.remove(0)
        }
    }

    async fn deploy_lock(&self) -> Result<Option<control_api::handler::DeployLock>, StoreError> {
        self.called("deploy_lock".into());
        Ok(Some(a_lock()))
    }

    async fn tpm_quota(&self, region: &str, code: &str) -> QuotaRead {
        self.called(format!("tpm_quota {region} {code}"));
        QuotaRead::Value(11.0)
    }

    async fn tpm_use(&self, region: &str, model: &str, window_min: u32) -> QuotaRead {
        self.called(format!("tpm_use {region} {model} {window_min}"));
        QuotaRead::Unread("tpm-use-answer".into())
    }

    async fn account_quota(&self, service: &str, code: &str) -> QuotaRead {
        self.called(format!("account_quota {service} {code}"));
        QuotaRead::Value(13.0)
    }

    async fn account_quota_of(&self, service: &str, code: &str) -> AccountQuota {
        self.called(format!("account_quota_of {service} {code}"));
        AccountQuota::Value {
            value: 14.0,
            unit: Some("none".into()),
            period: Some((1, "minute".into())),
        }
    }

    async fn sessions_in_use(&self, window_min: u32) -> QuotaRead {
        self.called(format!("sessions_in_use {window_min}"));
        QuotaRead::Value(15.0)
    }

    fn region(&self) -> Option<String> {
        self.called("region".into());
        Some("region-answer".into())
    }

    async fn help_prompt(&self, prompt: &str) -> Result<PromptHelpResponse, StoreError> {
        self.called(format!("help_prompt {prompt}"));
        Ok(PromptHelpResponse {
            suggestion: Some("help-answer".into()),
            state: PromptHelpResponse::OK.into(),
        })
    }

    async fn request_tag_synonyms(&self, run_ids: &[String]) -> Result<bool, StoreError> {
        self.called(format!("request_tag_synonyms {}", run_ids.join(",")));
        Err(StoreError::Unavailable("synonyms-answer".into()))
    }

    async fn start_hold(&self, name: &str, input: &Value) -> Result<(), StoreError> {
        self.called(format!("start_hold {name} {input}"));
        Err(StoreError::NotSetUp("start-hold-answer".into()))
    }

    async fn stop_hold(&self, name: &str, cause: &str) -> Result<(), StoreError> {
        self.called(format!("stop_hold {name} {cause}"));
        Ok(())
    }

    async fn stop(&self, name: &str, cause: &str) -> Result<(), StoreError> {
        self.called(format!("stop {name} {cause}"));
        Err(StoreError::Unavailable("stop-answer".into()))
    }

    // Issue 1420: the end of a run's pause after its cancel.
    async fn end_pause(
        &self,
        token: &str,
        error: &str,
        cause: &str,
    ) -> Result<control_api::handler::PauseEnd, StoreError> {
        self.called(format!("end_pause {token} {error} {cause}"));
        Ok(control_api::handler::PauseEnd::Closed)
    }

    // Issue 1391: the protocol read of a pinned runtime version.
    async fn version_image_protocol(
        &self,
        instances: bool,
        version: &str,
    ) -> Result<Option<String>, StoreError> {
        self.called(format!("version_image_protocol {instances} {version}"));
        Ok(Some("1.85.0".into()))
    }

    async fn base_exists(
        &self,
        repo: &harness_protocol::target::RepoTarget,
        base_ref: &str,
    ) -> Result<control_api::handler::BaseRead, StoreError> {
        self.called(format!("base_exists {repo} {base_ref}"));
        Ok(control_api::handler::BaseRead::Missing(
            "base-answer".into(),
        ))
    }

    async fn commit_exists(
        &self,
        repo: &harness_protocol::target::RepoTarget,
        commit: &str,
        delivered: &str,
    ) -> Result<bool, StoreError> {
        self.called(format!("commit_exists {repo} {commit} {delivered}"));
        Ok(false)
    }

    async fn fetch_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &harness_protocol::target::RepoTarget,
        branch: &str,
    ) -> Result<control_api::handler::BranchStage, StoreError> {
        self.called(format!(
            "fetch_message_branch {run_id} {message_id} {repo} {branch}"
        ));
        Ok(control_api::handler::BranchStage::Refused(
            "branch-answer".into(),
        ))
    }

    async fn stage_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &harness_protocol::target::RepoTarget,
        branch: &str,
        base: Option<&str>,
    ) -> Result<control_api::handler::BranchStage, StoreError> {
        self.called(format!(
            "stage_message_branch {run_id} {message_id} {repo} {branch} {base:?}"
        ));
        Ok(control_api::handler::BranchStage::Enqueued)
    }

    async fn enqueue_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &harness_protocol::target::RepoTarget,
        branch: &str,
        base: Option<&str>,
    ) -> Result<control_api::handler::BranchStage, StoreError> {
        self.called(format!(
            "enqueue_message_branch {run_id} {message_id} {repo} {branch} {base:?}"
        ));
        Ok(control_api::handler::BranchStage::Enqueued)
    }
}

#[tokio::test]
async fn i1329_every_other_call_reaches_the_inner_client_with_its_arguments_and_its_answer_unchanged()
 {
    // StageReads changes only the three Parameter Store reads. Each other call of the execution client reaches the client it wraps once,
    // with the same arguments, and its answer comes back as that client gave it, values and errors alike. The three reads reach it too on
    // their first call, with the answer unchanged.
    let x = StageReads::with(Recorder::default(), quick(), Instant::now, |_: &str| {});
    let input = json!({"runId": "01K6A0000000000000000001329"});
    let mut want: Vec<String> = Vec::new();

    assert_eq!(
        x.start("exec-1", &input).await,
        Err(StoreError::Refused("start-answer".into()))
    );
    want.push(format!("start exec-1 {input}"));
    assert_eq!(x.deployment().await, Ok(deployed_as()));
    want.push("deployment".into());
    assert_eq!(x.instances_available().await, Ok(true));
    want.push("instances_available".into());
    assert_eq!(x.deploy_lock().await, Ok(Some(a_lock())));
    want.push("deploy_lock".into());
    assert_eq!(
        x.tpm_quota("us-west-2", "L-1329").await,
        QuotaRead::Value(11.0)
    );
    want.push("tpm_quota us-west-2 L-1329".into());
    assert_eq!(
        x.tpm_use("us-east-1", "model-1329", 7).await,
        QuotaRead::Unread("tpm-use-answer".into())
    );
    want.push("tpm_use us-east-1 model-1329 7".into());
    assert_eq!(
        x.account_quota("bedrock-agentcore", "L-A1").await,
        QuotaRead::Value(13.0)
    );
    want.push("account_quota bedrock-agentcore L-A1".into());
    assert_eq!(
        x.account_quota_of("ssm", "L-B2").await,
        AccountQuota::Value {
            value: 14.0,
            unit: Some("none".into()),
            period: Some((1, "minute".into())),
        }
    );
    want.push("account_quota_of ssm L-B2".into());
    assert_eq!(x.sessions_in_use(9).await, QuotaRead::Value(15.0));
    want.push("sessions_in_use 9".into());
    assert_eq!(x.region().as_deref(), Some("region-answer"));
    want.push("region".into());
    assert_eq!(
        x.help_prompt("make it clearer").await,
        Ok(PromptHelpResponse {
            suggestion: Some("help-answer".into()),
            state: PromptHelpResponse::OK.into(),
        })
    );
    want.push("help_prompt make it clearer".into());
    assert_eq!(
        x.start_hold("hold-1", &input).await,
        Err(StoreError::NotSetUp("start-hold-answer".into()))
    );
    want.push(format!("start_hold hold-1 {input}"));
    assert_eq!(x.stop_hold("hold-2", "cancelled").await, Ok(()));
    want.push("stop_hold hold-2 cancelled".into());
    assert_eq!(
        x.stop("exec-3", "superseded").await,
        Err(StoreError::Unavailable("stop-answer".into()))
    );
    want.push("stop exec-3 superseded".into());

    assert_eq!(recorded(&x), want, "one call each, in order, as sent");
    assert_eq!(want.len(), 14, "every method of the execution client");
    // Issue 1391 adds a fifteenth method after the fourteen above, the protocol read of a pinned runtime version: it reaches the inner
    // client the same way.
    assert_eq!(
        x.version_image_protocol(true, "40").await,
        Ok(Some("1.85.0".into()))
    );
    want.push("version_image_protocol true 40".into());
    assert_eq!(recorded(&x), want, "one call each, in order, as sent");
    assert_eq!(want.len(), 15, "every method of the execution client");
    // Issue 1336 adds a sixteenth, the start check's read of a base branch through the repo-gateway: it reaches the inner client the same way.
    assert_eq!(
        x.base_exists(&"cc:hamh-e2e-hamh".parse().unwrap(), "release/2")
            .await,
        Ok(control_api::handler::BaseRead::Missing(
            "base-answer".into()
        ))
    );
    want.push("base_exists cc:hamh-e2e-hamh release/2".into());
    assert_eq!(recorded(&x), want, "one call each, in order, as sent");
    assert_eq!(want.len(), 16, "every method of the execution client");
    // Issue 1393 adds a seventeenth, the stage of the branch a message brings in through the repo-gateway: it reaches the inner client the
    // same way.
    assert_eq!(
        x.fetch_message_branch(
            "run-1393",
            "m-1",
            &"cc:hamh-e2e-hamh".parse().unwrap(),
            "feature"
        )
        .await,
        Ok(control_api::handler::BranchStage::Refused(
            "branch-answer".into()
        ))
    );
    want.push("fetch_message_branch run-1393 m-1 cc:hamh-e2e-hamh feature".into());
    assert_eq!(recorded(&x), want, "one call each, in order, as sent");
    assert_eq!(want.len(), 17, "every method of the execution client");
    // Protocol 1.90.0 (issue 1393) adds an eighteenth, the stage of a message's branch off the request path: it reaches the inner client the
    // same way, with the base.
    assert_eq!(
        x.stage_message_branch(
            "run-1393",
            "m-2",
            &"cc:hamh-e2e-hamh".parse().unwrap(),
            "feature",
            Some("0123456789abcdef0123456789abcdef01234567")
        )
        .await,
        Ok(control_api::handler::BranchStage::Enqueued)
    );
    want.push(
        "stage_message_branch run-1393 m-2 cc:hamh-e2e-hamh feature Some(\"0123456789abcdef0123456789abcdef01234567\")"
            .into(),
    );
    assert_eq!(recorded(&x), want, "one call each, in order, as sent");
    assert_eq!(want.len(), 18, "every method of the execution client");
    // Issue 1420 adds a nineteenth, the end of a run's pause after its cancel: it reaches the inner client the same way.
    assert_eq!(
        x.end_pause("token-1420", "RunSessionCancelled", "cancelled")
            .await,
        Ok(control_api::handler::PauseEnd::Closed)
    );
    want.push("end_pause token-1420 RunSessionCancelled cancelled".into());
    assert_eq!(recorded(&x), want, "one call each, in order, as sent");
    assert_eq!(want.len(), 19, "every method of the execution client");
    // Protocol 1.90.0 (issue 1393) adds a twentieth, the asynchronous invoke alone, for a branch whose ref the caller has read: it reaches the
    // inner client the same way, with the base.
    assert_eq!(
        x.enqueue_message_branch(
            "run-1393",
            "m-3",
            &"cc:hamh-e2e-hamh".parse().unwrap(),
            "feature",
            None
        )
        .await,
        Ok(control_api::handler::BranchStage::Enqueued)
    );
    want.push("enqueue_message_branch run-1393 m-3 cc:hamh-e2e-hamh feature None".into());
    assert_eq!(recorded(&x), want, "one call each, in order, as sent");
    assert_eq!(want.len(), 20, "every method of the execution client");
    // Issue 569 adds a twenty-first, the asynchronous request for tag synonyms after a tag edit: it reaches the inner client the same way.
    assert_eq!(
        x.request_tag_synonyms(&["01K5ZQ4T8M3N6P7R9S0V1W2X4Y".to_string()])
            .await,
        Err(StoreError::Unavailable("synonyms-answer".into()))
    );
    want.push("request_tag_synonyms 01K5ZQ4T8M3N6P7R9S0V1W2X4Y".into());
    assert_eq!(recorded(&x), want, "one call each, in order, as sent");
    assert_eq!(want.len(), 21, "every method of the execution client");
    // Issue 1503 adds a twenty-second, the read of a commit through the repo-gateway for a refused review: it reaches the inner client the
    // same way.
    let repo = "cc:hamh-e2e-hamh".parse().unwrap();
    assert_eq!(x.commit_exists(&repo, "c-1503", "p-1503").await, Ok(false));
    want.push("commit_exists cc:hamh-e2e-hamh c-1503 p-1503".into());
    assert_eq!(recorded(&x), want, "one call each, in order, as sent");
    assert_eq!(want.len(), 22, "every method of the execution client");
    let called: std::collections::BTreeSet<String> = want
        .iter()
        .map(|c| c.split(' ').next().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        called,
        methods_of(HANDLER_SOURCE, "pub trait Execution: Send + Sync {"),
        "a new method of Execution gets a call in this test"
    );
}

const HANDLER_SOURCE: &str = include_str!("../src/handler.rs");
const STAGE_READS_SOURCE: &str = include_str!("../src/stage_reads.rs");

/// The names of the methods of the block that opens with the line `head` in `source` (a trait or an impl, closed by a `}` at the start of a
/// line): each line `    fn <name>(` or `    async fn <name>(` inside it.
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
fn i1329_the_reads_define_every_method_of_the_execution_client() {
    // A method of Execution that StageReads does not define answers the trait's default in the Lambda, not the adapter's answer.
    let of_trait = methods_of(HANDLER_SOURCE, "pub trait Execution: Send + Sync {");
    assert!(
        of_trait.len() >= 14,
        "the reader finds the trait: {of_trait:?}"
    );
    assert!(
        of_trait.contains("stop") && of_trait.contains("region"),
        "{of_trait:?}"
    );
    assert_eq!(
        methods_of(
            STAGE_READS_SOURCE,
            "impl<E: Execution> Execution for StageReads<E> {"
        ),
        of_trait,
        "StageReads defines each method of Execution"
    );
}

#[tokio::test]
async fn i1329_the_debug_text_of_the_reads_names_the_tries_and_nothing_it_holds() {
    let x = StageReads::with(Recorder::default(), quick(), Instant::now, |_: &str| {});
    // A kept deployment whose digest carries the sentinel, and an inner client whose own Debug carries it.
    assert_eq!(x.deployment().await, Ok(deployed_as()));
    assert!(format!("{:?}", x.inner()).contains(INNER_SENTINEL));
    let text = format!("{x:?}");
    assert_eq!(
        text,
        format!("StageReads {{ tries: {:?}, .. }}", quick()),
        "{text}"
    );
    assert!(text.contains("tries: 6"), "{text}");
    assert!(!text.contains(INNER_SENTINEL), "{text}");
    assert!(!text.contains("tree-1329"), "{text}");
}

#[tokio::test]
async fn i1329_the_reads_of_the_lambda_try_again_on_the_system_clock_and_keep_the_answer() {
    // `StageReads::new` is what main.rs builds: the standard tries, the system clock and the lines on standard output. An Instances read
    // that may pass on a retry is tried again and answered; the next read is served from the keep, so the inner client is asked twice in
    // all. The pause before the second try is at most 100 ms.
    let inner = Recorder::default();
    inner
        .instances
        .lock()
        .unwrap()
        .push(Err(StoreError::Unavailable("throttled-1329".into())));
    let x = StageReads::new(inner);
    assert_eq!(
        format!("{x:?}"),
        format!("StageReads {{ tries: {:?}, .. }}", Tries::STANDARD)
    );
    assert_eq!(x.instances_available().await, Ok(true));
    assert_eq!(x.instances_available().await, Ok(true), "kept");
    assert_eq!(
        recorded(&x),
        ["instances_available", "instances_available"].map(String::from),
        "one try again, then the kept answer"
    );
}

// Issue 1329, the follow-ups of the review: (A) a deployment read the stage's own setup refuses is asked once, as the other two reads are;
// (B) the kept values stay kept under a lock that marks no deploy at work (`deploys=no`, or a lock nobody renewed).

/// The Unix seconds of the system clock now.
fn epoch_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// A GetParameter answer of the deploy lock with the lines `lines` after the holder's own, written by SSM at `written` (Unix seconds; `None`:
/// the answer names no write time).
fn lock_answer(lines: &str, written: Option<u64>) -> (u16, String) {
    let mut parameter = json!({
        "Name": LOCK_PARAMETER, "Type": "String", "Version": 3,
        "Value": format!("token=tok-1329b\nholder=laptop:4242\nroute=runner{lines}"),
    });
    if let Some(at) = written {
        parameter["LastModifiedDate"] = json!(at as f64);
    }
    (200, json!({ "Parameter": parameter }).to_string())
}

#[tokio::test]
async fn d1329b_a_start_whose_deployment_read_is_refused_by_the_setup_asks_once() {
    // The GetParameters of the deployment is refused for good. Answers wait behind the refusals: a try again would ask SSM more than once.
    let tries = Tries::STANDARD.tries as usize;
    let w = World::new();
    let ssm = replay(
        [
            (0..tries)
                .map(|_| ssm_error(400, "AccessDeniedException"))
                .collect::<Vec<_>>(),
            vec![deployed(), runtime_arn(), no_lock()],
        ]
        .concat(),
    );
    let sfn = started_executions(1);
    let clock = Clock::new();
    let (x, lines) = reads(&ssm, &sfn, &clock);
    let d = deps(&w, x);
    let (status, v, diag) = start(&d, "k-1329b-denied").await;
    assert_eq!(
        asked(&ssm),
        [DIGEST_PARAMETER.to_string()],
        "a refusal of the setup is asked once"
    );
    assert_eq!(status, 503, "the start answers as before: {v}");
    assert_eq!(v["code"], "unavailable", "{v}");
    assert!(
        diag.iter()
            .any(|l| l.contains("not set up") && l.contains("AccessDeniedException")),
        "the log names the refusal: {diag:?}"
    );
    assert_eq!(started(&sfn), 0, "no execution started");
    assert!(w.runs.lock().unwrap().is_empty(), "no run was written");
    assert!(w.idem.lock().unwrap().is_empty(), "no claim was written");
    assert_eq!(
        line_of(&lines, "deployment"),
        None,
        "one try writes no line"
    );
}

#[tokio::test]
async fn d1329b_the_deployment_adapter_has_the_error_classes_of_the_other_reads() {
    let ssm = replay(vec![
        throttled(),
        ssm_error(500, "InternalServerError"),
        ssm_error(400, "AccessDeniedException"),
        ssm_error(400, "ValidationException"),
    ]);
    let sfn = replay(vec![]);
    let x = adapter(&ssm, &sfn);
    for code in ["ThrottlingException", "InternalServerError"] {
        let e = x.deployment().await.unwrap_err();
        assert!(
            matches!(e, StoreError::Unavailable(ref m) if m.contains(code)),
            "{code} may pass on a retry: {e:?}"
        );
    }
    for code in ["AccessDeniedException", "ValidationException"] {
        let e = x.deployment().await.unwrap_err();
        assert!(
            matches!(e, StoreError::NotSetUp(ref m) if m.contains(code)),
            "{code} is a refusal of the stage's setup: {e:?}"
        );
    }
    assert_eq!(asked(&ssm).len(), 4);
}

#[tokio::test]
async fn d1329b_a_throttled_or_failing_deployment_read_is_still_tried_again() {
    let ssm = replay(vec![
        throttled(),
        ssm_error(500, "InternalServerError"),
        deployed(),
    ]);
    let sfn = replay(vec![]);
    let clock = Clock::new();
    let (x, lines) = reads(&ssm, &sfn, &clock);
    assert_eq!(x.deployment().await.unwrap().digest.as_deref(), Some("ddd"));
    assert_eq!(asked(&ssm).len(), 3, "{:?}", asked(&ssm));
    let line =
        line_of(&lines, "deployment").unwrap_or_else(|| panic!("a line names the read: {lines:?}"));
    assert_eq!(line["ssmReadTries"], 3, "{line}");
    assert_eq!(line["ssmReadOutcome"], "answered", "{line}");
}

/// The deployment and the Instances answer are kept, a look finds `lock`, and both are still served from the keep within their time: SSM
/// is asked only for the lock. Answers that differ wait behind it, so a read again would show.
async fn kept_under(lock: (u16, String), what: &str) {
    let ssm = replay(vec![
        deployed(),
        runtime_arn(),
        lock.clone(),
        lock,
        (200, DEPLOYED_AGAIN.to_string()),
        runtime_arn(),
    ]);
    let sfn = replay(vec![]);
    let clock = Clock::new();
    let x = StageReads::with(adapter(&ssm, &sfn), quick(), clock.reader(), |_: &str| {});
    assert_eq!(x.deployment().await.unwrap().digest.as_deref(), Some("ddd"));
    assert!(x.instances_available().await.unwrap());
    clock.set(Duration::from_secs(5));
    assert!(x.deploy_lock().await.unwrap().is_some(), "{what}: a lock");
    assert_eq!(
        x.deployment().await.unwrap().digest.as_deref(),
        Some("ddd"),
        "{what}: the deployment stays kept"
    );
    assert!(x.instances_available().await.unwrap());
    assert_eq!(
        asked(&ssm),
        [DIGEST_PARAMETER, INSTANCES_PARAMETER, LOCK_PARAMETER].map(String::from),
        "{what}: the Instances answer stays kept"
    );
    // A later look finds the same lock: what was kept is still served within its time.
    clock.set(Duration::from_secs(5) + LOCK_KEEP);
    assert!(x.deploy_lock().await.unwrap().is_some(), "{what}: a lock");
    clock.set(DEPLOYMENT_KEEP - Duration::from_millis(1));
    assert_eq!(
        x.deployment().await.unwrap().digest.as_deref(),
        Some("ddd"),
        "{what}: kept within its time"
    );
    assert!(x.instances_available().await.unwrap());
    assert_eq!(asked(&ssm).len(), 4, "{what}: {:?}", asked(&ssm));
    // After its time the deployment is read again, and what is read under such a lock is kept.
    clock.set(DEPLOYMENT_KEEP);
    assert_eq!(
        x.deployment().await.unwrap().digest.as_deref(),
        Some("fff"),
        "{what}: read again after its time"
    );
    assert_eq!(
        x.deployment().await.unwrap().digest.as_deref(),
        Some("fff"),
        "{what}: a read under the lock is kept"
    );
    assert_eq!(asked(&ssm).len(), 5, "{what}: {:?}", asked(&ssm));
}

#[tokio::test]
async fn d1329b_values_stay_kept_under_a_lock_that_deploys_nothing() {
    kept_under(
        lock_answer("\ndeploys=no", Some(epoch_now())),
        "a lock written now that says deploys=no",
    )
    .await;
}

#[tokio::test]
async fn d1329b_values_stay_kept_under_a_stale_lock() {
    let stale = control_api::admission::STALE_AFTER_S + 60;
    kept_under(
        lock_answer("", Some(epoch_now() - stale)),
        "a lock nobody renewed",
    )
    .await;
    kept_under(lock_answer("", None), "a lock with no write time").await;
}

#[tokio::test]
async fn d1329b_a_lock_of_a_deploy_at_work_drops_the_kept_values() {
    // A deploy at work whose update lets runs start (`starts=yes`, written now) may write the values: once a look sees its lock, both kept
    // values are dropped and nothing is kept while it is there. The lock with no such line is `i1329_a_lock_that_is_seen_drops_the_kept_values`.
    let ssm = replay(vec![
        deployed(),
        runtime_arn(),
        lock_answer("\nstarts=yes", Some(epoch_now())),
        (200, DEPLOYED_AGAIN.to_string()),
        runtime_arn(),
        (200, DEPLOYED_AGAIN.to_string()),
    ]);
    let sfn = replay(vec![]);
    let clock = Clock::new();
    let x = StageReads::with(adapter(&ssm, &sfn), quick(), clock.reader(), |_: &str| {});
    assert_eq!(x.deployment().await.unwrap().digest.as_deref(), Some("ddd"));
    assert!(x.instances_available().await.unwrap());
    clock.set(Duration::from_secs(5));
    assert!(x.deploy_lock().await.unwrap().is_some());
    assert_eq!(
        x.deployment().await.unwrap().digest.as_deref(),
        Some("fff"),
        "the kept deployment was dropped"
    );
    assert!(x.instances_available().await.unwrap());
    assert_eq!(
        asked(&ssm)[4],
        INSTANCES_PARAMETER,
        "the Instances answer too"
    );
    assert_eq!(
        x.deployment().await.unwrap().digest.as_deref(),
        Some("fff"),
        "read again while the lock is there"
    );
    assert_eq!(asked(&ssm).len(), 6, "{:?}", asked(&ssm));
}
