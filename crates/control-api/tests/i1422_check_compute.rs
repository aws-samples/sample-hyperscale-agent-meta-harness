//! Issue 1422: `POST /v1/direct/runs/check` of a start that asks for `compute: instances` answers what the start of the same body answers about
//! the stage's Instances worker runtime, through the one rule both share. On a stage without the runtime the check is the start's own 422
//! `compute-unavailable` (same code and message), writes nothing and asks the stage once; with the runtime the check says admissible; a failed
//! lookup is the start's 503. `microvm`, `auto` and a request with no member are never refused, also while its lookup is down. The check's log
//! line starts with `start check for <target>:`, never with the line of a refused start.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

const REPO: &str = "cc:hamh-e2e-hamh";

fn body(target: Value, compute: Option<Value>) -> Value {
    let mut b = json!({
        "prompt": "Print the Python version",
        "target": target,
        "model": SONNET,
        "rules": []
    });
    if let Some(c) = compute {
        b["compute"] = c;
    }
    b
}

fn repo(name: &str) -> Value {
    json!({"mode": "repo", "repo": name})
}

fn instances() -> Option<Value> {
    Some(json!({"mode": "instances"}))
}

async fn send(w: &World, r: control_api::handler::V1Request) -> (u16, Value, Vec<String>) {
    let (out, logs) = control_api::handler::handle_logged(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
        logs,
    )
}

/// The check, with no Idempotency-Key.
async fn check(w: &World, b: &Value) -> (u16, Value, Vec<String>) {
    send(
        w,
        request(ME, "POST", "/v1/direct/runs/check", &[], &b.to_string()),
    )
    .await
}

async fn start(w: &World, key: &str, b: &Value) -> (u16, Value, Vec<String>) {
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    send(w, r).await
}

/// Nothing was written: no claim, no run, no goal, no event, no object, no execution, no hold, no search item and the allowlist as it was.
fn wrote_nothing(w: &World, allow_before: usize) {
    assert!(w.idem.lock().unwrap().is_empty(), "no idempotency claim");
    assert_eq!(w.count("claim_idempotency"), 0, "no idempotency claim");
    assert!(w.runs.lock().unwrap().is_empty(), "no run record");
    assert!(w.goals.lock().unwrap().is_empty(), "no goal record");
    assert!(w.events.lock().unwrap().is_empty(), "no event");
    assert_eq!(w.count("blob_put"), 0, "no object");
    assert_eq!(w.count("presign_put"), 0, "no upload URL");
    assert!(w.started.lock().unwrap().is_empty(), "no execution");
    assert!(w.held.lock().unwrap().is_empty(), "no hold");
    assert!(w.index.lock().unwrap().is_empty(), "no search item");
    assert_eq!(w.count("put_run_index"), 0, "no search item");
    assert_eq!(w.count("create_run"), 0, "no run written");
    assert_eq!(
        w.allow.lock().unwrap().len(),
        allow_before,
        "no allowlist entry"
    );
}

/// The check's own log line, and never the line of a refused start.
fn check_logged(logs: &[String], word: &str) {
    assert!(
        logs.iter()
            .any(|l| l.starts_with(&format!("start check for {word}:"))),
        "{logs:?}"
    );
    assert!(
        !logs.iter().any(|l| l.contains("start refused for")),
        "{logs:?}"
    );
}

#[tokio::test]
async fn i1422_a_check_of_instances_without_the_runtime_is_the_starts_own_422_and_writes_nothing() {
    let w = World::new();
    w.allow(REPO);
    let b = body(repo(REPO), instances());
    let (status, v, logs) = check(&w, &b).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], "compute-unavailable", "{v}");
    assert_eq!(
        w.count("instances_available"),
        1,
        "the stage was asked once"
    );
    wrote_nothing(&w, 1);
    check_logged(&logs, REPO);
    let message = v["message"].as_str().unwrap();
    assert!(
        logs.iter()
            .any(|l| l == &format!("start check for {REPO}: refused: {message}")),
        "{logs:?}"
    );
    // The start of the same body gives the same answer.
    let (s_status, s, _) = start(&w, "k-1", &b).await;
    assert_eq!(s_status, status, "{s}");
    assert_eq!(s["code"], v["code"], "{s} vs {v}");
    assert_eq!(s["message"], v["message"], "{s} vs {v}");
    assert!(w.runs.lock().unwrap().is_empty(), "the start wrote no run");
}

#[tokio::test]
async fn i1422_the_compute_refusal_comes_before_the_repository_reasons_as_in_the_start() {
    // A repository off the allowlist: the start refuses on the compute first, so the check gives that answer and no repository reason.
    let w = World::new();
    let b = body(repo(REPO), instances());
    let (status, v, logs) = check(&w, &b).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], "compute-unavailable", "{v}");
    assert!(v.get("reasons").is_none(), "{v}");
    wrote_nothing(&w, 0);
    check_logged(&logs, REPO);
    let (s_status, s, _) = start(&w, "k-1", &b).await;
    assert_eq!((s_status, &s["code"]), (status, &v["code"]), "{s}");
    assert_eq!(s["message"], v["message"], "{s} vs {v}");
    // An s3-only start names its own word in the log line.
    let (status, _, logs) = check(&w, &body(json!({"mode": "s3-only"}), instances())).await;
    assert_eq!(status, 422);
    check_logged(&logs, "s3-only");
}

#[tokio::test]
async fn i1422_a_check_of_instances_with_the_runtime_is_admissible_after_asking_the_stage() {
    let w = World::new();
    w.instances.store(true, Ordering::SeqCst);
    w.allow(REPO);
    let (status, v, logs) = check(&w, &body(repo(REPO), instances())).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["admissible"], true, "{v}");
    assert_eq!(
        w.count("instances_available"),
        1,
        "the stage was asked once"
    );
    wrote_nothing(&w, 1);
    assert!(
        logs.iter()
            .any(|l| l == &format!("start check for {REPO}: admissible")),
        "{logs:?}"
    );
}

#[tokio::test]
async fn i1422_microvm_auto_and_no_member_are_admissible_whatever_the_stage_answers() {
    // Issue 637: the check of a start that leaves the machine to the stage asks it once, for the sentence about the machine, and refuses nothing.
    for down in [false, true] {
        for compute in [
            Some(json!({"mode": "microvm"})),
            Some(json!({"mode": "auto"})),
            None,
        ] {
            let w = World::new();
            w.instances_down.store(down, Ordering::SeqCst);
            w.allow(REPO);
            let (status, v, _) = check(&w, &body(repo(REPO), compute.clone())).await;
            assert_eq!(status, 200, "{compute:?}, down {down}: {v}");
            assert_eq!(v["admissible"], true, "{compute:?}, down {down}: {v}");
            assert_eq!(
                w.count("instances_available"),
                usize::from(compute != Some(json!({"mode": "microvm"}))),
                "{compute:?}, down {down}"
            );
            wrote_nothing(&w, 1);
        }
    }
}

#[tokio::test]
async fn i1422_a_failed_lookup_is_what_the_start_answers() {
    let w = World::new();
    w.instances_down.store(true, Ordering::SeqCst);
    w.allow(REPO);
    let b = body(repo(REPO), instances());
    let (status, v, logs) = check(&w, &b).await;
    wrote_nothing(&w, 1);
    let (s_status, s, _) = start(&w, "k-1", &b).await;
    assert_eq!(status, s_status, "check {v} and start {s}");
    assert_eq!(v["code"], s["code"], "check {v} and start {s}");
    assert_eq!(
        (status, v["code"].as_str()),
        (503, Some("unavailable")),
        "{v}"
    );
    check_logged(&logs, REPO);
    // The store's reason stays in the log, as the start keeps it.
    assert!(
        logs.iter()
            .any(|l| l.contains("the parameter read is throttled")),
        "{logs:?}"
    );
}

/// The check of an `instances` start through the real SSM adapter, whose one parameter read answers `answer` (the check reads no deployment).
async fn check_through_ssm(answer: (u16, String)) -> (World, u16, Value, Vec<String>) {
    use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
    use aws_smithy_types::body::SdkBody;
    let replay = |responses: Vec<(u16, String)>| {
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
    };
    macro_rules! client {
        ($sdk:ident, $replay:expr) => {
            $sdk::Client::from_conf(
                $sdk::Config::builder()
                    .behavior_version_latest()
                    .region($sdk::config::Region::new("us-west-2"))
                    .credentials_provider($sdk::config::Credentials::for_tests())
                    .retry_config($sdk::config::retry::RetryConfig::disabled())
                    .http_client($replay)
                    .build(),
            )
        };
    }
    let w = World::new();
    w.allow(REPO);
    let deps = control_api::handler::Deps {
        store: &w,
        blobs: &w,
        execution: control_api::aws::SfnExecution {
            client: client!(aws_sdk_sfn, replay(vec![])),
            state_machine_arn: "arn:aws:states:us-west-2:123456789012:stateMachine:hamh-direct-run"
                .into(),
            ssm: client!(aws_sdk_ssm, replay(vec![answer])),
            quotas: client!(aws_sdk_servicequotas, replay(vec![])),
            metrics: None,
            deployment_prefix: "/hamh/direct".into(),
            helper: None,
            gateway: None,
        },
        account: "123456789012".into(),
        operators: vec![],
        controllers: vec![],
        repo_names: Default::default(),
        default_model: None,
        default_engine: None,
        opencode_default_model: None,
        workflow_files: false,
        test_authority: false,
    };
    let b = body(repo(REPO), instances());
    let r = request(ME, "POST", "/v1/direct/runs/check", &[], &b.to_string());
    let (out, logs) = control_api::handler::handle_logged(r, &deps).await;
    let v = serde_json::from_str(&out.body).unwrap_or(Value::Null);
    (w, out.status, v, logs)
}

#[tokio::test]
async fn i1422_a_stage_whose_setup_for_instances_is_incomplete_gets_the_starts_compute_not_set_up()
{
    // AccessDenied on the Instances parameter is the stage's own setup: the start answers 422 `compute-not-set-up` (direct_compute_ssm.rs), and
    // so does the check, with SSM's own words in the log only.
    let detail = format!("SENTINEL-{}", "detail-1422");
    let denied = (
        400,
        json!({"__type": "AccessDeniedException", "message": detail}).to_string(),
    );
    let (w, status, v, logs) = check_through_ssm(denied).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], "compute-not-set-up", "{v}");
    assert!(!v.to_string().contains("SENTINEL"), "{v}");
    check_logged(&logs, REPO);
    assert!(
        logs.iter().any(|l| l.contains("AccessDeniedException")),
        "the log names the cause: {logs:?}"
    );
    wrote_nothing(&w, 1);
    // ParameterNotFound is a stage without the runtime: the check's 422 `compute-unavailable` through the real adapter too.
    let missing = (
        400,
        json!({"__type": "ParameterNotFound", "message": "none"}).to_string(),
    );
    let (_, status, v, _) = check_through_ssm(missing).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (422, Some("compute-unavailable")),
        "{v}"
    );
}
