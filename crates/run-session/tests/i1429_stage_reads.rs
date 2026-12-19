//! Issue 1429: a 5.74 update of a stage with about 371 active runs met Parameter Store throttling; in the minutes of the update nearly every
//! GetParameter came from run-session, whose deploy lock, runtime ARN and image protocol reads each made one uncached call and answered
//! `RunSessionUnavailable` on a throttle, which the state machines retried. These tests drive the reads of the wired Lambda (`wiring::wire`
//! over recorded exchanges, as `tests/aws_adapters.rs` does; a throttle is an HTTP 400 `ThrottlingException`) through the `Sessions` calls
//! alone: a read that may pass on a retry is tried again inside the call, an answer is kept for a short time, a look at the lock of a deploy
//! at work drops what was kept, and the SSM clients make one attempt per try. The tries pause for real (at most 3.1 s for six tries).
#![allow(clippy::unwrap_used)]

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use run_session::ports::{Sessions, StageLock};
use run_session::wiring::{LambdaDeps, wire};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const RUNTIME_PARAMETER: &str = "/hamh/direct/worker-python-runtime-arn";
pub const INSTANCES_PARAMETER: &str = "/hamh/direct/worker-python-instances-runtime-arn";
pub const PROVIDER_PARAMETER: &str = "/hamh/direct/instances-capacity-provider-id";
pub const LOCK_PARAMETER: &str = "/hamh/direct/deploy-lock";
pub const ARN: &str = "arn:aws:bedrock-agentcore:us-west-2:123456789012:runtime/hamh_direct_harness_worker_python-AbCdEf";
pub const INSTANCES_ARN: &str = "arn:aws:bedrock-agentcore:us-west-2:123456789012:runtime/hamh_direct_harness_worker_python_instances-XyZaBc";
pub const PROVIDER: &str = "hamh_direct_instances-AbCdEfGhIj";

pub fn replay(responses: Vec<(u16, String)>) -> StaticReplayClient {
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

pub fn ssm_error(status: u16, kind: &str) -> (u16, String) {
    (
        status,
        json!({"__type": kind, "message": "SENTINEL-detail-1429"}).to_string(),
    )
}

pub fn throttled() -> (u16, String) {
    ssm_error(400, "ThrottlingException")
}

pub fn throttles(n: usize) -> Vec<(u16, String)> {
    (0..n).map(|_| throttled()).collect()
}

pub fn not_found() -> (u16, String) {
    ssm_error(400, "ParameterNotFound")
}

pub fn value(name: &str, v: &str) -> (u16, String) {
    (
        200,
        json!({"Parameter": {"Name": name, "Type": "String", "Value": v, "Version": 1}})
            .to_string(),
    )
}

pub fn now_epoch_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// The deploy lock as SSM holds it: `text`, written at `written` (Unix seconds).
pub fn lock_text(text: &str, written: u64) -> (u16, String) {
    (
        200,
        json!({"Parameter": {"Name": LOCK_PARAMETER, "Type": "String", "Version": 2, "Value": text,
            "LastModifiedDate": written as f64}})
        .to_string(),
    )
}

/// The lock of a deploy at work: written now, it closes the stage.
pub fn lock_at_work() -> (u16, String) {
    lock_text(
        "token=tok-1429\nholder=laptop:4242\nroute=runner\nbuild=",
        now_epoch_s(),
    )
}

pub fn env() -> BTreeMap<&'static str, &'static str> {
    BTreeMap::from([
        ("HAMH_STAGE", "direct"),
        ("TABLE_NAME", "hamh-direct-harness"),
        ("BUCKET_NAME", "hamh-direct-harness-123456789012"),
        (
            "DATA_KEY_ARN",
            "arn:aws:kms:us-west-2:123456789012:key/data",
        ),
        (
            "WORKER_SESSION_ROLE_ARN",
            "arn:aws:iam::123456789012:role/hamh-direct-harness-worker-session",
        ),
        ("RUNTIME_ARN_PARAMETER", RUNTIME_PARAMETER),
        ("DEPLOY_LOCK_PARAMETER", LOCK_PARAMETER),
        (
            "INTERNAL_API_URL",
            "https://abc.execute-api.us-west-2.amazonaws.com/direct",
        ),
        ("TENANT", "example"),
        ("WORKER_MAX_LIFETIME_S", "28800"),
        (
            "RUN_STATE_MACHINE_ARN",
            "arn:aws:states:us-west-2:123456789012:stateMachine:hamh-direct-run",
        ),
        ("COMPUTE_POLICY", "instances"),
        ("COMPUTE_MAX_ACTIVE", "4"),
        ("INSTANCES_RUNTIME_ARN_PARAMETER", INSTANCES_PARAMETER),
        ("CAPACITY_PROVIDER_ID_PARAMETER", PROVIDER_PARAMETER),
    ])
}

fn config(r: &StaticReplayClient, retry: aws_config::retry::RetryConfig) -> aws_config::SdkConfig {
    aws_config::SdkConfig::builder()
        .behavior_version(aws_config::BehaviorVersion::latest())
        .region(aws_config::Region::new("us-west-2"))
        .credentials_provider(
            aws_credential_types::provider::SharedCredentialsProvider::new(
                aws_credential_types::Credentials::for_tests(),
            ),
        )
        .retry_config(retry)
        .http_client(r.clone())
        .build()
}

async fn wired_with(r: &StaticReplayClient, retry: aws_config::retry::RetryConfig) -> LambdaDeps {
    let e = env();
    wire(&config(r, retry), move |k| {
        e.get(k).map(|v| (*v).to_string())
    })
    .await
    .unwrap()
}

/// The Lambda's dependencies over `r`, built as the function builds them, from a shared configuration that makes no retries of its own.
async fn wired(r: &StaticReplayClient) -> LambdaDeps {
    wired_with(r, aws_config::retry::RetryConfig::disabled()).await
}

/// The `Name` of every request, in order.
fn names(r: &StaticReplayClient) -> Vec<String> {
    r.actual_requests()
        .map(|q| {
            serde_json::from_slice::<Value>(q.body().bytes().unwrap_or_default())
                .ok()
                .and_then(|b| b["Name"].as_str().map(str::to_string))
                .unwrap_or_default()
        })
        .collect()
}

fn count(r: &StaticReplayClient) -> usize {
    r.actual_requests().count()
}

fn with_throttles(n: usize, last: (u16, String)) -> Vec<(u16, String)> {
    let mut v = throttles(n);
    v.push(last);
    v
}

// ---- tried again inside the call ------------------------------------------------------------------------------------------------

#[tokio::test]
async fn i1429_a_throttled_deploy_lock_read_answers_on_a_later_try() {
    let r = replay(with_throttles(2, lock_at_work()));
    let deps = wired(&r).await;
    assert!(matches!(
        deps.sessions.deploy_lock().await.unwrap(),
        StageLock::Held(_)
    ));
    assert_eq!(count(&r), 3);
    assert!(names(&r).iter().all(|n| n == LOCK_PARAMETER));
}

#[tokio::test]
async fn i1429_a_throttled_runtime_arn_read_answers_on_a_later_try() {
    let r = replay(with_throttles(2, value(RUNTIME_PARAMETER, ARN)));
    let deps = wired(&r).await;
    assert_eq!(
        deps.sessions.runtime_arn().await.unwrap().as_deref(),
        Some(ARN)
    );
    assert_eq!(count(&r), 3);
}

#[tokio::test]
async fn i1429_a_throttled_image_protocol_read_answers_on_a_later_try() {
    let r = replay(with_throttles(
        3,
        value("/hamh/direct/worker-python-protocol/v7", "1.81.0"),
    ));
    let deps = wired(&r).await;
    assert_eq!(
        deps.sessions
            .image_protocol(false, "7")
            .await
            .unwrap()
            .as_deref(),
        Some("1.81.0")
    );
    assert_eq!(count(&r), 4);
    assert!(
        names(&r)
            .iter()
            .all(|n| n == "/hamh/direct/worker-python-protocol/v7")
    );
}

#[tokio::test]
async fn i1429_a_5xx_of_the_instances_runtime_arn_and_a_throttle_of_the_capacity_provider_are_tried_again()
 {
    let mut v = vec![ssm_error(500, "InternalServerError")];
    v.push(value(INSTANCES_PARAMETER, INSTANCES_ARN));
    v.push(throttled());
    v.push(value(PROVIDER_PARAMETER, PROVIDER));
    let r = replay(v);
    let deps = wired(&r).await;
    assert_eq!(
        deps.sessions
            .instances_runtime_arn()
            .await
            .unwrap()
            .as_deref(),
        Some(INSTANCES_ARN)
    );
    assert_eq!(
        deps.sessions
            .capacity_provider_id()
            .await
            .unwrap()
            .as_deref(),
        Some(PROVIDER)
    );
    assert_eq!(
        names(&r),
        [
            INSTANCES_PARAMETER,
            INSTANCES_PARAMETER,
            PROVIDER_PARAMETER,
            PROVIDER_PARAMETER
        ]
    );
}

#[tokio::test]
async fn i1429_a_read_throttled_on_all_six_tries_answers_unavailable() {
    let r = replay(throttles(6));
    let deps = wired(&r).await;
    let e = deps.sessions.deploy_lock().await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
    assert_eq!(count(&r), 6, "six tries in all");
    let r = replay(throttles(6));
    let deps = wired(&r).await;
    let e = deps.sessions.runtime_arn().await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
    assert_eq!(count(&r), 6);
}

#[tokio::test]
async fn i1429_not_found_and_access_denied_are_answered_after_one_call() {
    // The refused look comes first: it is not kept, so the next look asks SSM again (an answer of no lock is then kept for 2 s).
    let r = replay(vec![
        ssm_error(400, "AccessDeniedException"),
        not_found(),
        not_found(),
        ssm_error(400, "AccessDeniedException"),
        value(RUNTIME_PARAMETER, "arn:aws:s3:::bucket"),
    ]);
    let deps = wired(&r).await;
    assert!(matches!(
        deps.sessions.deploy_lock().await.unwrap(),
        StageLock::Unreadable(_)
    ));
    assert_eq!(
        deps.sessions.deploy_lock().await.unwrap(),
        StageLock::Absent
    );
    assert_eq!(
        deps.sessions.runtime_arn().await.unwrap_err().error_type(),
        "RunSessionInvalid"
    );
    let denied = deps.sessions.runtime_arn().await.unwrap_err();
    assert_eq!(
        denied.error_type(),
        "RunSessionUnavailable",
        "as before: {denied}"
    );
    let e = deps.sessions.runtime_arn().await.unwrap_err();
    assert!(e.to_string().contains("holds no runtime ARN"), "{e}");
    assert_eq!(count(&r), 5, "one call each");
}

// ---- kept for a short time ----------------------------------------------------------------------------------------------------

#[tokio::test]
async fn i1429_two_lock_reads_inside_its_keep_make_one_request_and_one_after_it_makes_two() {
    let r = replay(vec![not_found(), not_found()]);
    let deps = wired(&r).await;
    assert_eq!(
        deps.sessions.deploy_lock().await.unwrap(),
        StageLock::Absent
    );
    assert_eq!(
        deps.sessions.deploy_lock().await.unwrap(),
        StageLock::Absent
    );
    assert_eq!(count(&r), 1, "the second look is inside the 2 s keep");
    tokio::time::sleep(control_api::stage_reads::LOCK_KEEP + std::time::Duration::from_millis(100))
        .await;
    assert_eq!(
        deps.sessions.deploy_lock().await.unwrap(),
        StageLock::Absent
    );
    assert_eq!(count(&r), 2);
}

#[tokio::test]
async fn i1429_two_runtime_arn_reads_and_two_protocol_reads_inside_the_keep_make_one_request_each()
{
    let r = replay(vec![
        value(RUNTIME_PARAMETER, ARN),
        value("/hamh/direct/worker-python-protocol/v7", "1.81.0"),
        value(INSTANCES_PARAMETER, INSTANCES_ARN),
    ]);
    let deps = wired(&r).await;
    for _ in 0..2 {
        assert_eq!(
            deps.sessions.runtime_arn().await.unwrap().as_deref(),
            Some(ARN)
        );
        assert_eq!(
            deps.sessions
                .image_protocol(false, "7")
                .await
                .unwrap()
                .as_deref(),
            Some("1.81.0")
        );
        assert_eq!(
            deps.sessions
                .instances_runtime_arn()
                .await
                .unwrap()
                .as_deref(),
            Some(INSTANCES_ARN)
        );
    }
    assert_eq!(
        names(&r),
        [
            RUNTIME_PARAMETER,
            "/hamh/direct/worker-python-protocol/v7",
            INSTANCES_PARAMETER
        ]
    );
}

#[tokio::test]
async fn i1429_a_not_found_answer_is_not_kept_and_the_capacity_provider_is_read_every_time() {
    let r = replay(vec![
        not_found(),
        not_found(),
        not_found(),
        not_found(),
        value(PROVIDER_PARAMETER, PROVIDER),
        value(PROVIDER_PARAMETER, PROVIDER),
    ]);
    let deps = wired(&r).await;
    for _ in 0..2 {
        assert_eq!(
            deps.sessions.runtime_arn().await.unwrap_err().error_type(),
            "RunSessionInvalid"
        );
    }
    for _ in 0..2 {
        assert_eq!(
            deps.sessions.image_protocol(false, "8").await.unwrap(),
            None
        );
    }
    for _ in 0..2 {
        assert_eq!(
            deps.sessions
                .capacity_provider_id()
                .await
                .unwrap()
                .as_deref(),
            Some(PROVIDER)
        );
    }
    assert_eq!(count(&r), 6);
}

#[tokio::test]
async fn i1429_a_lock_of_a_deploy_at_work_drops_the_kept_runtime_arn_and_protocol_until_a_look_finds_none()
 {
    let p7 = "/hamh/direct/worker-python-protocol/v7";
    let r = replay(vec![
        value(RUNTIME_PARAMETER, ARN),
        value(p7, "1.81.0"),
        lock_at_work(),
        value(RUNTIME_PARAMETER, ARN),
        value(p7, "1.81.0"),
        value(RUNTIME_PARAMETER, ARN),
        not_found(),
        value(RUNTIME_PARAMETER, ARN),
    ]);
    let deps = wired(&r).await;
    for _ in 0..2 {
        deps.sessions.runtime_arn().await.unwrap();
        deps.sessions.image_protocol(false, "7").await.unwrap();
    }
    assert_eq!(count(&r), 2, "kept");
    assert!(matches!(
        deps.sessions.deploy_lock().await.unwrap(),
        StageLock::Held(_)
    ));
    // Under the lock of a deploy at work every read goes to SSM, and nothing is kept.
    deps.sessions.runtime_arn().await.unwrap();
    deps.sessions.image_protocol(false, "7").await.unwrap();
    deps.sessions.runtime_arn().await.unwrap();
    assert_eq!(count(&r), 6);
    // A look that finds no lock lets values be kept again.
    tokio::time::sleep(control_api::stage_reads::LOCK_KEEP + std::time::Duration::from_millis(100))
        .await;
    assert_eq!(
        deps.sessions.deploy_lock().await.unwrap(),
        StageLock::Absent
    );
    deps.sessions.runtime_arn().await.unwrap();
    deps.sessions.runtime_arn().await.unwrap();
    assert_eq!(count(&r), 8);
    assert_eq!(names(&r)[2], LOCK_PARAMETER);
}

#[tokio::test]
async fn i1429_a_lock_that_deploys_nothing_keeps_the_values() {
    let r = replay(vec![
        value(RUNTIME_PARAMETER, ARN),
        lock_text("token=tok-1429\ndeploys=no", now_epoch_s()),
    ]);
    let deps = wired(&r).await;
    deps.sessions.runtime_arn().await.unwrap();
    assert!(matches!(
        deps.sessions.deploy_lock().await.unwrap(),
        StageLock::Held(_)
    ));
    deps.sessions.runtime_arn().await.unwrap();
    assert_eq!(count(&r), 2);
}

// ---- one attempt per try -------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn i1429_the_wired_ssm_clients_make_one_attempt_per_call_whatever_the_shared_configuration_says()
 {
    // The shared configuration of the function has the SDK's standard retries (three attempts). Six throttles and then an answer: with
    // three attempts in each try the third try would get the answer; with one attempt each the six tries are all throttled.
    let mut v = throttles(6);
    v.push(value(RUNTIME_PARAMETER, ARN));
    let r = replay(v);
    let deps = wired_with(
        &r,
        aws_config::retry::RetryConfig::standard()
            .with_max_attempts(3)
            .with_initial_backoff(std::time::Duration::from_millis(1)),
    )
    .await;
    let e = deps.sessions.runtime_arn().await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
    assert_eq!(count(&r), 6, "one request per try");
    for read in [INSTANCES_PARAMETER, PROVIDER_PARAMETER, LOCK_PARAMETER] {
        let r = replay(throttles(6));
        let deps = wired_with(
            &r,
            aws_config::retry::RetryConfig::standard().with_max_attempts(3),
        )
        .await;
        let e = match read {
            INSTANCES_PARAMETER => deps.sessions.instances_runtime_arn().await.map(|_| ()),
            PROVIDER_PARAMETER => deps.sessions.capacity_provider_id().await.map(|_| ()),
            _ => deps.sessions.deploy_lock().await.map(|_| ()),
        }
        .unwrap_err();
        assert_eq!(e.error_type(), "RunSessionUnavailable", "{read}: {e}");
        assert_eq!(count(&r), 6, "{read}");
    }
}

// ---- every other call passes through --------------------------------------------------------------------------------------------

const PORTS_SOURCE: &str = include_str!("../src/ports.rs");
const STAGE_READS_SOURCE: &str = include_str!("../src/stage_reads.rs");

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
fn i1429_the_reads_define_every_method_of_the_sessions_port() {
    // A method of Sessions that StageReads does not define answers the trait's default in the Lambda, not the adapter's answer.
    let of_trait = methods_of(PORTS_SOURCE, "pub trait Sessions: Send + Sync {");
    assert!(
        of_trait.len() >= 11,
        "the reader finds the trait: {of_trait:?}"
    );
    assert!(
        of_trait.contains("invoke") && of_trait.contains("delete_provider_session"),
        "{of_trait:?}"
    );
    assert_eq!(
        methods_of(STAGE_READS_SOURCE, "impl Sessions for StageReads {"),
        of_trait,
        "StageReads defines each method of Sessions"
    );
}

fn refused() -> (u16, String) {
    ssm_error(403, "AccessDeniedException")
}

#[tokio::test]
async fn i1429_every_other_call_reaches_the_adapter_once_and_answers_what_the_adapter_answers() {
    // The same recorded answers to the wrapped adapter and to the bare one: each call outside the stage reads makes one request through
    // each and both give the same answer.
    let wrapped = replay((0..7).map(|_| refused()).collect());
    let bare = replay((0..7).map(|_| refused()).collect());
    let w = wired(&wrapped).await;
    let b = wired(&bare).await;
    let (w, b) = (&w.sessions, b.sessions.inner());
    let input = json!({"runId": "01K6A0000000000000000001429"});
    let machine = "arn:aws:states:us-west-2:123456789012:stateMachine:hamh-direct-run";
    let session = "01K6A0000000000000000001429-direct-g1";
    assert_eq!(
        w.start_run(machine, "run-1429", &input).await,
        b.start_run(machine, "run-1429", &input).await
    );
    assert_eq!(
        w.start_hold(machine, "hold-1429", &input).await,
        b.start_hold(machine, "hold-1429", &input).await
    );
    assert_eq!(w.endpoint(ARN, "live").await, b.endpoint(ARN, "live").await);
    assert_eq!(
        w.invoke(ARN, "live", session, b"{}").await,
        b.invoke(ARN, "live", session, b"{}").await
    );
    assert_eq!(
        w.stop(ARN, "live", session).await,
        b.stop(ARN, "live", session).await
    );
    assert_eq!(
        w.delete_provider_session(PROVIDER, session).await,
        b.delete_provider_session(PROVIDER, session).await
    );
    assert_eq!(count(&wrapped), count(&bare));
    assert_eq!(count(&wrapped), 6, "one request per call");
    let uris = |r: &StaticReplayClient| {
        r.actual_requests()
            .map(|q| q.uri().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(uris(&wrapped), uris(&bare), "the same requests");
}

#[tokio::test]
async fn i1429_a_read_tried_more_than_once_logs_one_line_with_its_short_name_and_never_the_text_ssm_sent()
 {
    use std::sync::{Arc, Mutex};
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let r = replay(vec![
        throttled(),
        value(RUNTIME_PARAMETER, ARN),
        throttled(),
        ssm_error(400, "AccessDeniedException"),
        value("/hamh/direct/worker-python-protocol/v7", "1.81.0"),
    ]);
    let deps = wired(&r).await;
    let sink = Arc::clone(&lines);
    let s = run_session::stage_reads::StageReads::with(
        deps.sessions.inner().clone(),
        run_session::stage_reads::Tries::STANDARD,
        std::time::Instant::now,
        move |line: &str| sink.lock().unwrap().push(line.to_string()),
    );
    assert_eq!(s.runtime_arn().await.unwrap().as_deref(), Some(ARN));
    assert!(matches!(
        s.deploy_lock().await.unwrap(),
        StageLock::Unreadable(_)
    ));
    s.image_protocol(false, "7").await.unwrap();
    let lines = lines.lock().unwrap().clone();
    assert_eq!(
        lines.len(),
        2,
        "one line per read tried more than once: {lines:?}"
    );
    let first: Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(first["ssmRead"], "worker-python-runtime-arn");
    assert_eq!(first["ssmReadTries"], 2);
    assert_eq!(first["ssmReadOutcome"], "answered");
    let second: Value = serde_json::from_str(&lines[1]).unwrap();
    assert_eq!(second["ssmRead"], "deploy-lock");
    assert_eq!(second["ssmReadOutcome"], "refused");
    assert!(
        lines.iter().all(|l| !l.contains("SENTINEL-detail-1429")),
        "{lines:?}"
    );
    // Six throttles: the last outcome is unavailable.
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let r = replay(throttles(6));
    let deps = wired(&r).await;
    let sink = Arc::clone(&lines);
    let s = run_session::stage_reads::StageReads::with(
        deps.sessions.inner().clone(),
        run_session::stage_reads::Tries::STANDARD,
        std::time::Instant::now,
        move |line: &str| sink.lock().unwrap().push(line.to_string()),
    );
    assert!(s.deploy_lock().await.is_err());
    let lines = lines.lock().unwrap().clone();
    let only: Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(
        (
            only["ssmReadTries"].as_u64(),
            only["ssmReadOutcome"].as_str()
        ),
        (Some(6), Some("unavailable"))
    );
    // The wrapper's Debug names the adapter and the tries, nothing it keeps.
    let text = format!("{s:?}");
    assert!(
        text.starts_with("StageReads { inner: AgentCoreSessions"),
        "{text}"
    );
    assert!(text.contains("tries: Tries { tries: 6"), "{text}");
    // The adapter's fields read through the wrapper.
    assert_eq!(
        deps.sessions.runtime_parameter.as_ref().unwrap().name,
        RUNTIME_PARAMETER
    );
}

#[tokio::test]
async fn i1429_the_instances_protocol_is_read_beside_its_runtime_and_a_wrapper_without_parameters_reads_nothing()
 {
    let p = "/hamh/direct/worker-python-instances-protocol/v3";
    let r = replay(vec![
        ssm_error(429, "TooManyRequestsException"),
        ssm_error(400, "ExpiredTokenException"),
        value(p, "1.88.0"),
    ]);
    let deps = wired(&r).await;
    assert_eq!(
        deps.sessions
            .image_protocol(true, "3")
            .await
            .unwrap()
            .as_deref(),
        Some("1.88.0")
    );
    assert_eq!(
        names(&r),
        [p, p, p],
        "a 429 and an expired token are tried again"
    );
    assert_eq!(
        deps.sessions
            .image_protocol(true, "3")
            .await
            .unwrap()
            .as_deref(),
        Some("1.88.0")
    );
    assert_eq!(
        deps.sessions.image_protocol(false, "07").await.unwrap(),
        None,
        "no version, no read"
    );
    assert_eq!(count(&r), 3);
    // A wrapper around an adapter that names no parameter makes no read at all.
    let none = replay(vec![]);
    let bare = run_session::stage_reads::StageReads::new(run_session::aws::AgentCoreSessions {
        runtime_parameter: None,
        instances_parameter: None,
        capacity_provider_parameter: None,
        deploy_lock_parameter: None,
        ..wired(&none).await.sessions.inner().clone()
    });
    assert_eq!(bare.runtime_arn().await.unwrap(), None);
    assert_eq!(bare.instances_runtime_arn().await.unwrap(), None);
    assert_eq!(bare.capacity_provider_id().await.unwrap(), None);
    assert_eq!(bare.deploy_lock().await.unwrap(), StageLock::Absent);
    assert_eq!(bare.image_protocol(false, "7").await.unwrap(), None);
    assert_eq!(count(&none), 0);
}

#[tokio::test]
async fn i1429_a_read_with_no_answer_is_tried_again_and_a_lock_answer_without_a_parameter_is_no_lock()
 {
    // The replay client has no answer: every try gets none (a dispatch failure, which may pass), and the read answers the last error.
    let r = replay(vec![]);
    let deps = wired(&r).await;
    let e = deps.sessions.capacity_provider_id().await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
    // An answer of 200 with no `Parameter` member is no lock, as before.
    let r = replay(vec![(200, "{}".to_string())]);
    let deps = wired(&r).await;
    assert_eq!(
        deps.sessions.deploy_lock().await.unwrap(),
        StageLock::Absent
    );
    assert_eq!(count(&r), 1);
}

/// A clock the test moves by hand.
#[derive(Clone)]
struct HandClock(std::sync::Arc<std::sync::Mutex<std::time::Instant>>);

impl HandClock {
    fn new() -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(
            std::time::Instant::now(),
        )))
    }
    fn now(&self) -> std::time::Instant {
        *self.0.lock().unwrap()
    }
    fn move_on(&self, by: std::time::Duration) {
        *self.0.lock().unwrap() += by;
    }
}

#[tokio::test]
async fn i1429_on_a_hand_moved_clock_a_runtime_arn_is_kept_under_30_s_and_read_again_at_30_s() {
    use run_session::stage_reads::{DEPLOYMENT_KEEP, LOCK_KEEP, StageReads, Tries};
    use std::time::Duration;
    let r = replay(vec![
        value(RUNTIME_PARAMETER, ARN),
        value(RUNTIME_PARAMETER, ARN),
        not_found(),
        not_found(),
    ]);
    let deps = wired(&r).await;
    let clock = HandClock::new();
    let c = clock.clone();
    let s = StageReads::with(
        deps.sessions.inner().clone(),
        Tries::STANDARD,
        move || c.now(),
        |_: &str| {},
    );
    s.runtime_arn().await.unwrap();
    clock.move_on(DEPLOYMENT_KEEP - Duration::from_millis(1));
    s.runtime_arn().await.unwrap();
    assert_eq!(count(&r), 1, "kept just under 30 s");
    clock.move_on(Duration::from_millis(1));
    s.runtime_arn().await.unwrap();
    assert_eq!(count(&r), 2, "read again at 30 s");
    assert_eq!(s.deploy_lock().await.unwrap(), StageLock::Absent);
    clock.move_on(LOCK_KEEP - Duration::from_millis(1));
    assert_eq!(s.deploy_lock().await.unwrap(), StageLock::Absent);
    assert_eq!(count(&r), 3, "the lock answer is kept just under 2 s");
    clock.move_on(Duration::from_millis(1));
    assert_eq!(s.deploy_lock().await.unwrap(), StageLock::Absent);
    assert_eq!(count(&r), 4, "and read again at 2 s");
}

#[tokio::test]
async fn i1429_no_try_starts_when_its_pause_would_end_at_the_bound_or_later() {
    use run_session::stage_reads::{StageReads, Tries};
    use std::time::Duration;
    // A clock that moves 5 s on each look: the pause after the first try would end past the bound, so the read is asked once.
    let r = replay(throttles(6));
    let deps = wired(&r).await;
    let clock = HandClock::new();
    let c = clock.clone();
    let s = StageReads::with(
        deps.sessions.inner().clone(),
        Tries::STANDARD,
        move || {
            let now = c.now();
            c.move_on(Duration::from_secs(5));
            now
        },
        |_: &str| {},
    );
    let e = s.runtime_arn().await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
    assert_eq!(
        count(&r),
        1,
        "one try: the second could not start within 5 s of the first"
    );
    // Tries of one: a throttle is answered after one call.
    let r = replay(throttles(2));
    let deps = wired(&r).await;
    let s = StageReads::with(
        deps.sessions.inner().clone(),
        Tries {
            tries: 1,
            ..Tries::STANDARD
        },
        std::time::Instant::now,
        |_: &str| {},
    );
    assert!(s.deploy_lock().await.is_err());
    assert_eq!(count(&r), 1);
}

#[tokio::test]
async fn i1429_a_refused_look_at_the_lock_leaves_a_deploy_at_work_in_force() {
    use run_session::stage_reads::{LOCK_KEEP, StageReads, Tries};
    // A look finds a deploy at work; a later look is refused (AccessDenied), which says nothing about the deploy: nothing is kept until a
    // look finds no such lock, so both runtime ARN reads after the refused look go to SSM.
    let r = replay(vec![
        lock_at_work(),
        ssm_error(400, "AccessDeniedException"),
        value(RUNTIME_PARAMETER, ARN),
        value(RUNTIME_PARAMETER, ARN),
    ]);
    let deps = wired(&r).await;
    let clock = HandClock::new();
    let c = clock.clone();
    let s = StageReads::with(
        deps.sessions.inner().clone(),
        Tries::STANDARD,
        move || c.now(),
        |_: &str| {},
    );
    assert!(matches!(s.deploy_lock().await.unwrap(), StageLock::Held(_)));
    clock.move_on(LOCK_KEEP);
    assert!(matches!(
        s.deploy_lock().await.unwrap(),
        StageLock::Unreadable(_)
    ));
    s.runtime_arn().await.unwrap();
    s.runtime_arn().await.unwrap();
    assert_eq!(
        count(&r),
        4,
        "no ARN is kept while the last answered look found a deploy at work"
    );
}
