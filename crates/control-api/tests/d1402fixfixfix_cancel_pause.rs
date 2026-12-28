//! Issue 1420, the review of run D1402fixfix: a keep-the-work cancel ends the pause the run waits in at once.
//!
//! While a run waits a pause before a new session, the Run item holds the pause (`pauseWait`: the session the pause comes before, when it
//! ends and the task token of the run machine's wait). The cancel records the flag as before (one write with its event), reads the Run
//! item again, and ends the wait of the token it read with the error `RunSessionCancelled`, which the run machine takes to its next start;
//! that start reads the flag and starts nothing. A wait that has ended already (`TaskTimedOut`, `InvalidToken`, `TaskDoesNotExist`) is
//! done; a throttle is tried again; any other failure is one log line, and the run then ends its pause at its time. A run without a pause,
//! and a discard, make no such call.
#![allow(clippy::unwrap_used)]

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use control_api::aws::SfnExecution;
use control_api::handler::{Blobs, CancelWrite, Deps, Store, StoreError, V1Request, handle_logged};
use harness_protocol::api::v1::DownloadUrlResponse;
use harness_protocol::envelope::Envelope;
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::{
    AgentItem, ArtifactItem, ControlItem, GoalItem, IdempotencyItem, RunItem,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

const ME: &str = "arn:aws:sts::123456789012:assumed-role/Admin/tester";
const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X4A";
const TOKEN: &str = "AQCEAAAAKgAAAAMAAAAAAAAAAd1402fixfixfixtoken";
const MACHINE: &str = "arn:aws:states:us-east-1:123456789012:stateMachine:hamh-direct-run";

struct Fake {
    run: Mutex<RunItem>,
    agents: Vec<AgentItem>,
}

fn run_item(extra: Value) -> RunItem {
    let mut v = json!({
        "runId": RUN, "ownerPrincipalArn": ME, "promptSha256": "cd".repeat(32),
        "target": {"mode": "s3-only"}, "status": "active", "phase": "green",
        "enginePolicyVersion": 0, "createdAt": "2026-12-17T08:00:00Z", "version": 3
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

/// A run paused before session 2: the start of session 1 never ran.
fn paused() -> Value {
    json!({"slice": 1, "pauseWait": {"session": 2, "endsAt": "2026-12-17T08:35:00Z", "taskToken": TOKEN}})
}

fn agent() -> AgentItem {
    serde_json::from_value(json!({
        "runId": RUN, "agentId": "direct", "taskId": "root", "attempt": 1,
        "runtimeArn": "arn:aws:bedrock-agentcore:us-east-1:123456789012:runtime/hamh_direct_harness_worker_python-x",
        "runtimeSessionId": format!("{RUN}-direct-g1"), "generation": 1, "engine": "cline",
        "engineVersion": "3.0.71", "transport": "acp", "modelId": "us.anthropic.claude-opus-5-5",
        "pool": "direct", "status": "failed", "version": 1, "sessionGeneration": 1,
    }))
    .unwrap()
}

impl Fake {
    fn new(extra: Value) -> Fake {
        Fake {
            run: Mutex::new(run_item(extra)),
            agents: vec![agent()],
        }
    }
}

impl Store for &Fake {
    async fn decisions_of(
        &self,
        _: &str,
    ) -> Result<Option<harness_protocol::decisions::DecisionsItem>, StoreError> {
        Ok(None)
    }
    async fn claim_idempotency(&self, c: &IdempotencyItem) -> Result<IdempotencyItem, StoreError> {
        Ok(c.clone())
    }
    async fn create_run(&self, _: &RunItem, _: &GoalItem, _: &Envelope) -> Result<(), StoreError> {
        Ok(())
    }
    async fn get_run(&self, _: &str) -> Result<Option<RunItem>, StoreError> {
        Ok(Some(self.run.lock().unwrap().clone()))
    }
    async fn get_root_goal(&self, _: &str) -> Result<Option<GoalItem>, StoreError> {
        Ok(None)
    }
    async fn list_runs(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<(Vec<RunItem>, Option<String>), StoreError> {
        Ok((vec![], None))
    }
    async fn events(
        &self,
        _: &str,
        _: u8,
        _: Option<&str>,
        _: usize,
    ) -> Result<Vec<Envelope>, StoreError> {
        Ok(vec![])
    }
    async fn list_artifacts(&self, _: &str) -> Result<Vec<ArtifactItem>, StoreError> {
        Ok(vec![])
    }
    async fn get_artifact(&self, _: &str, _: &str) -> Result<Option<ArtifactItem>, StoreError> {
        Ok(None)
    }
    async fn put_control(&self, _: &ControlItem) -> Result<(), StoreError> {
        Ok(())
    }
    async fn list_agents(&self, _: &str) -> Result<Vec<AgentItem>, StoreError> {
        Ok(self.agents.clone())
    }
    /// The table's rule: the time is written once, and only for a run that is active.
    async fn record_cancel(
        &self,
        _: &str,
        at: &str,
        _: &Envelope,
    ) -> Result<CancelWrite, StoreError> {
        let mut run = self.run.lock().unwrap();
        if run.status != GoalStatus::Active {
            return Ok(CancelWrite::NotActive);
        }
        if let Some(first) = &run.cancel_requested_at {
            return Ok(CancelWrite::Already(first.clone()));
        }
        run.cancel_requested_at = Some(at.to_string());
        Ok(CancelWrite::Recorded)
    }
    async fn update_run(
        &self,
        run: &RunItem,
        _: Option<&GoalItem>,
        _: Option<&Envelope>,
    ) -> Result<(), StoreError> {
        *self.run.lock().unwrap() = run.clone();
        Ok(())
    }
}

impl Blobs for &Fake {
    async fn put(&self, key: &str, _: &[u8]) -> Result<String, StoreError> {
        Ok(format!("s3://b/{key}"))
    }
    fn bucket(&self) -> &str {
        "hamh-direct-harness-123456789012"
    }
    async fn presign_get(&self, _: &str, _: Duration) -> Result<DownloadUrlResponse, StoreError> {
        Err(StoreError::Unavailable("not used".into()))
    }
}

/// The Step Functions adapter over recorded answers (`(status, body)` in order); no network.
fn replay(answers: &[(u16, &str)]) -> StaticReplayClient {
    StaticReplayClient::new(
        answers
            .iter()
            .map(|(status, body)| {
                ReplayEvent::new(
                    http::Request::builder()
                        .uri("https://example.invalid/")
                        .body(SdkBody::empty())
                        .unwrap(),
                    http::Response::builder()
                        .status(*status)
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
                .region($sdk::config::Region::new("us-east-1"))
                .credentials_provider($sdk::config::Credentials::for_tests())
                .retry_config($sdk::config::retry::RetryConfig::disabled())
                .http_client($replay.clone())
                .build(),
        )
    };
}

fn sfn(r: &StaticReplayClient) -> SfnExecution {
    SfnExecution {
        client: client!(aws_sdk_sfn, r),
        state_machine_arn: MACHINE.into(),
        ssm: client!(aws_sdk_ssm, replay(&[])),
        quotas: client!(aws_sdk_servicequotas, replay(&[])),
        metrics: None,
        deployment_prefix: "/hamh/direct".into(),
        helper: None,
        gateway: None,
    }
}

/// The Step Functions calls the adapter sent: the target of each and its JSON body.
fn sent(r: &StaticReplayClient) -> Vec<(String, Value)> {
    r.actual_requests()
        .map(|q| {
            let target = q
                .headers()
                .get("x-amz-target")
                .unwrap_or_default()
                .to_string();
            let body =
                serde_json::from_slice(q.body().bytes().unwrap_or_default()).unwrap_or(Value::Null);
            (target, body)
        })
        .collect()
}

const THROTTLED: &str = r#"{"__type":"ThrottlingException","message":"Rate exceeded"}"#;
const TIMED_OUT: &str = r#"{"__type":"TaskTimedOut","message":"Task Timed Out"}"#;

fn deps<'a>(f: &'a Fake, r: &StaticReplayClient) -> Deps<&'a Fake, &'a Fake, SfnExecution> {
    Deps {
        store: f,
        blobs: f,
        execution: sfn(r),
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

/// `POST /v1/runs/<run>/cancel`: the status, the body and the lines the function logs.
async fn cancel(
    f: &Fake,
    r: &StaticReplayClient,
    query: &[(&str, &str)],
) -> (u16, Value, Vec<String>) {
    let req = V1Request {
        method: "POST".into(),
        path: format!("/v1/runs/{RUN}/cancel"),
        caller_arn: Some(ME.into()),
        source_ip: None,
        headers: BTreeMap::new(),
        query: query
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        body: String::new(),
    };
    let (out, logs) = handle_logged(req, &deps(f, r)).await;
    (out.status, serde_json::from_str(&out.body).unwrap(), logs)
}

#[tokio::test]
async fn d1402fixfixfix_a_cancel_records_the_flag_and_then_ends_the_pause_with_the_named_cancel_error()
 {
    let f = Fake::new(paused());
    let r = replay(&[(200, "{}")]);
    let (status, v, logs) = cancel(&f, &r, &[]).await;
    assert_eq!(status, 200, "{v}");
    assert!(logs.is_empty(), "{logs:?}");
    assert!(
        f.run.lock().unwrap().cancel_requested_at.is_some(),
        "the flag is the authority"
    );
    let calls = sent(&r);
    assert_eq!(calls.len(), 1, "one end of the stored wait: {calls:?}");
    let (target, body) = &calls[0];
    assert_eq!(target, "AWSStepFunctions.SendTaskFailure");
    assert_eq!(body["taskToken"], json!(TOKEN));
    assert_eq!(
        body["error"],
        json!("RunSessionCancelled"),
        "a named cancel error, never a catch-all"
    );
    assert_eq!(v["status"], json!("active"), "the run delivers what it has");
}

#[tokio::test]
async fn d1402fixfixfix_a_pause_that_has_ended_already_is_done_and_a_throttle_is_tried_again() {
    let f = Fake::new(paused());
    let r = replay(&[(400, TIMED_OUT)]);
    let (status, v, logs) = cancel(&f, &r, &[]).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(sent(&r).len(), 1);
    assert!(logs.is_empty(), "a wait that ended is no failure: {logs:?}");
    let f = Fake::new(paused());
    let r = replay(&[(400, THROTTLED), (200, "{}")]);
    let (status, v, logs) = cancel(&f, &r, &[]).await;
    assert_eq!(status, 200, "{v}");
    assert!(logs.is_empty(), "{logs:?}");
    assert_eq!(sent(&r).len(), 2, "the throttled end was tried again");
}

#[tokio::test]
async fn d1402fixfixfix_a_pause_that_cannot_be_ended_is_one_log_line_and_the_cancel_stands() {
    let f = Fake::new(paused());
    let r = replay(&[(400, THROTTLED), (400, THROTTLED), (400, THROTTLED)]);
    let (status, v, logs) = cancel(&f, &r, &[]).await;
    assert_eq!(status, 200, "the cancel did not fail: {v}");
    assert!(f.run.lock().unwrap().cancel_requested_at.is_some());
    assert_eq!(sent(&r).len(), 3, "three tries");
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert!(logs[0].contains("the pause of run"), "{logs:?}");
    assert!(
        !logs[0].contains(TOKEN),
        "the token is never logged: {logs:?}"
    );
}

#[tokio::test]
async fn d1402fixfixfix_a_run_without_a_pause_ends_no_wait_and_a_repeat_cancel_ends_it_again() {
    let f = Fake::new(json!({"slice": 1}));
    let r = replay(&[]);
    let (status, v, _) = cancel(&f, &r, &[]).await;
    assert_eq!(status, 200, "{v}");
    assert!(sent(&r).is_empty());
    // A cancel of a paused run whose cancel is recorded already ends the stored wait as well: the first signal may have been lost.
    let f = Fake::new(paused());
    f.run.lock().unwrap().cancel_requested_at = Some("2026-12-17T08:25:00Z".into());
    let r = replay(&[(200, "{}")]);
    let (status, v, _) = cancel(&f, &r, &[]).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(sent(&r).len(), 1);
}

#[tokio::test]
async fn d1402fixfixfix_the_run_list_row_says_the_pause_and_never_the_token() {
    let summary = control_api::handler::run_summary(run_item(paused()));
    let v = serde_json::to_value(&summary).unwrap();
    assert_eq!(
        v["pause"],
        json!({"session": 2, "endsAt": "2026-12-17T08:35:00Z"}),
        "{v}"
    );
    assert!(!v.to_string().contains(TOKEN), "{v}");
    // A cancelled or ended run carries no pause, and a run without one is the summary it always was.
    let mut cancelled = paused();
    cancelled["cancelRequestedAt"] = json!("2026-12-17T08:25:00Z");
    let v = serde_json::to_value(control_api::handler::run_summary(run_item(cancelled))).unwrap();
    assert!(v.get("pause").is_none(), "{v}");
    let mut ended = paused();
    ended["status"] = json!("blocked");
    let v = serde_json::to_value(control_api::handler::run_summary(run_item(ended))).unwrap();
    assert!(v.get("pause").is_none(), "{v}");
}
