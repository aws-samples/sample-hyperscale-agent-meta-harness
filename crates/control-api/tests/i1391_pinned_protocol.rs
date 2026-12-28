//! Issue 1391: a run pinned to `v<N>` by a run-session older than issue 1247 part B has its pin (`runtimeEndpoint`, `runtimeVersion`) and no
//! `imageProtocol` until its next `start-session`. Issue 1281's check read that as this build, so `ham say --model` was taken while the
//! run's older worker would set the switch aside. control-api now reads the protocol the deploy recorded for that version, the SSM
//! parameter `<prefix>/<runtime>-protocol/v<N>` (`pinned_protocol`, `Execution::version_image_protocol`), only for a message that names a
//! model, only for a `v<N>` pin without `imageProtocol`. The route runs through the real handler over the real ledger on the in-memory
//! table, as `tests/messages.rs` runs it; the adapter runs over recorded SSM answers, as `tests/direct_compute_ssm.rs` does.
#![allow(clippy::unwrap_used)]

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use control_api::aws::SfnExecution;
use control_api::handler::{
    Blobs, DeployedAs, Deps, Execution, ObjectPrefix, RunUsage, Store, StoreError, V1Request,
    handle_logged,
};
use control_api::pinned_protocol::parameter_name;
use control_api::stage_reads::{StageReads, Tries};
use harness_protocol::api::internal::PendingControl;
use harness_protocol::api::v1::DownloadUrlResponse;
use harness_protocol::envelope::Envelope;
use harness_protocol::messages::MessagesPage;
use harness_protocol::model_choice::older_worker_switch_sentence;
use harness_protocol::store::{
    AgentItem, ArtifactItem, ControlItem, GoalItem, IdempotencyItem, RunItem,
};
use message_ledger::mem::MemTable;
use message_ledger::{Admitted, Ledger, LedgerError};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Made-up principal and ids, in the form of real ones.
const ME: &str = "arn:aws:sts::111122223333:assumed-role/Admin/coordinator";
const RUN: &str = "01K6A000000000000000001391";
const PREFIX: &str = "/hamh/direct";
const MICROVM_PARAMETER: &str = "/hamh/direct/worker-python-protocol/v40";
const INSTANCES_PARAMETER: &str = "/hamh/direct/worker-python-instances-protocol/v40";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const RETRY_WORDS: &str = "retry; the same message id is safe to send again";
/// A text SSM's own answer carries; no log line may hold it.
const SENTINEL: &str = "SENTINEL-ssm-detail-1391";

fn mid(n: u32) -> String {
    format!("01M5A2R7K3C9XJ4D8E6F{n:06}")
}

/// A run of `ME` in `status` pinned to the endpoint `endpoint`, with `runtimeVersion` 40 when it is pinned. `RunItem` does not type
/// `imageProtocol`: the store answers it from `Fake::image_protocol`.
fn run_item(endpoint: Option<&str>, status: &str) -> RunItem {
    let mut v = json!({
        "runId": RUN, "ownerPrincipalArn": ME, "promptSha256": "cd".repeat(32),
        "target": {"mode": "s3-only"}, "status": status, "phase": "green",
        "enginePolicyVersion": 0, "createdAt": "2026-12-14T09:00:00Z", "version": 3
    });
    if let Some(e) = endpoint {
        v["runtimeEndpoint"] = json!(e);
        v["runtimeVersion"] = json!("40");
    }
    serde_json::from_value(v).unwrap()
}

/// The live direct Agent item; `compute` is its recorded machine word (`None`: an item written before the member, the microVM).
fn agent(compute: Option<&str>) -> AgentItem {
    let mut v = json!({
        "runId": RUN, "agentId": "direct", "taskId": "root", "attempt": 1,
        "runtimeArn": "arn:aws:bedrock-agentcore:us-east-1:111122223333:runtime/hamh_direct_harness_worker_python-x",
        "runtimeSessionId": format!("{RUN}-direct-g1"), "generation": 1, "engine": "cline",
        "engineVersion": "3.0.71", "transport": "acp", "modelId": "us.anthropic.claude-opus-5-5",
        "pool": "direct", "status": "running", "harnessControls": ["message.next", "message.now"], "version": 1
    });
    if let Some(c) = compute {
        v["compute"] = json!(c);
    }
    serde_json::from_value(v).unwrap()
}

struct Fake {
    run: Mutex<RunItem>,
    agents: Mutex<Vec<AgentItem>>,
    controls: Mutex<Vec<ControlItem>>,
    objects: Mutex<BTreeMap<String, Vec<u8>>>,
    table: MemTable,
    /// The `imageProtocol` of the Run item; `None`: none recorded.
    image_protocol: Mutex<Option<String>>,
    /// What the pinned version's parameter answers.
    ssm: Mutex<Result<Option<String>, StoreError>>,
    /// The parameters the execution client was asked for, in order.
    asked: Mutex<Vec<String>>,
}

impl Fake {
    /// A run pinned to `v40` without `imageProtocol`, on the microVM (its Agent item names no machine), whose version's protocol the stage
    /// recorded as `ssm`.
    fn pinned(ssm: Option<&str>) -> Fake {
        let f = Fake {
            run: Mutex::new(run_item(Some("v40"), "active")),
            agents: Mutex::new(vec![agent(None)]),
            controls: Mutex::default(),
            objects: Mutex::default(),
            table: MemTable::new(),
            image_protocol: Mutex::new(None),
            ssm: Mutex::new(Ok(ssm.map(str::to_string))),
            asked: Mutex::default(),
        };
        // The stored request of the run: a run on Opus, whose failover routes include Sonnet.
        f.objects.lock().unwrap().insert(
            harness_protocol::store::s3::request_key(RUN),
            json!({"prompt": "Fix the parser", "target": {"mode": "s3-only"}, "model": "us.anthropic.claude-opus-5-5"})
                .to_string()
                .into_bytes(),
        );
        f
    }
    fn ledger(&self) -> Ledger<MemTable> {
        Ledger::new(self.table.clone())
    }
    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
    fn switches(&self) -> Vec<ControlItem> {
        self.controls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| matches!(c.control, PendingControl::SwitchModel { .. }))
            .cloned()
            .collect()
    }
    fn committed(&self) -> usize {
        self.table.stats().committed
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
    async fn get_run(&self, id: &str) -> Result<Option<RunItem>, StoreError> {
        let run = self.run.lock().unwrap().clone();
        Ok((run.run_id == id).then_some(run))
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
    async fn put_control(&self, c: &ControlItem) -> Result<(), StoreError> {
        self.controls.lock().unwrap().push(c.clone());
        Ok(())
    }
    async fn replace_control(&self, c: &ControlItem) -> Result<(), StoreError> {
        let mut controls = self.controls.lock().unwrap();
        controls.retain(|x| x.control_id != c.control_id);
        controls.push(c.clone());
        Ok(())
    }
    async fn retire_control(&self, _: &str, _: &str, id: &str) -> Result<bool, StoreError> {
        let mut controls = self.controls.lock().unwrap();
        let before = controls.len();
        controls.retain(|x| x.control_id != id);
        Ok(controls.len() != before)
    }
    async fn image_protocol_of(&self, _: &str) -> Result<Option<String>, StoreError> {
        Ok(self.image_protocol.lock().unwrap().clone())
    }
    async fn run_usage(&self, _: &str) -> Result<RunUsage, StoreError> {
        Ok(RunUsage::default())
    }
    async fn list_agents(&self, _: &str) -> Result<Vec<AgentItem>, StoreError> {
        Ok(self.agents.lock().unwrap().clone())
    }
    /// No question is open: the tail of the run is empty.
    async fn latest_events(&self, _: &str, _: u8, _: usize) -> Result<Vec<Envelope>, StoreError> {
        Ok(vec![])
    }
    async fn message_admit(
        &self,
        run_id: &str,
        principal: &str,
        req: &harness_protocol::messages::SendMessageRequest,
    ) -> Result<Admitted, LedgerError> {
        self.ledger().admit(run_id, principal, req).await
    }
    async fn message_get(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<Option<harness_protocol::messages::MessageView>, LedgerError> {
        self.ledger().get_message(run_id, message_id).await
    }
    async fn message_list(&self, run_id: &str) -> Result<MessagesPage, LedgerError> {
        self.ledger().list(run_id).await
    }
}

impl Blobs for &Fake {
    async fn put(&self, key: &str, _: &[u8]) -> Result<String, StoreError> {
        Ok(format!("s3://b/{key}"))
    }
    fn bucket(&self) -> &str {
        "hamh-direct-harness-111122223333"
    }
    async fn presign_get(&self, _: &str, _: Duration) -> Result<DownloadUrlResponse, StoreError> {
        Err(StoreError::Unavailable("not used".into()))
    }
    async fn read_prefix(
        &self,
        key: &str,
        max_bytes: u64,
    ) -> Result<Option<ObjectPrefix>, StoreError> {
        Ok(self.objects.lock().unwrap().get(key).map(|b| {
            let take = b
                .len()
                .min(usize::try_from(max_bytes).unwrap_or(usize::MAX));
            ObjectPrefix {
                bytes: b[..take].to_vec(),
                size: b.len() as u64,
                etag: None,
                version_id: None,
                last_modified: None,
            }
        }))
    }
}

impl Execution for &Fake {
    async fn start(&self, _: &str, _: &Value) -> Result<(), StoreError> {
        Ok(())
    }
    async fn deployment(&self) -> Result<DeployedAs, StoreError> {
        Ok(DeployedAs::default())
    }
    /// Answers by name: records the parameter the adapter would read on the stage `/hamh/direct`.
    async fn version_image_protocol(
        &self,
        instances: bool,
        version: &str,
    ) -> Result<Option<String>, StoreError> {
        self.asked
            .lock()
            .unwrap()
            .push(parameter_name(PREFIX, instances, version));
        self.ssm.lock().unwrap().clone()
    }
}

fn deps(f: &Fake) -> Deps<&Fake, &Fake, &Fake> {
    Deps {
        store: f,
        blobs: f,
        execution: f,
        account: "111122223333".into(),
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

/// Message `n` to the run, with `model` when it names one: the status, the body and the lines for the log.
async fn send(f: &Fake, n: u32, model: Option<&str>) -> (u16, Value, Vec<String>) {
    let mut body = json!({"messageId": mid(n), "text": "go on on the other model"});
    if let Some(m) = model {
        body["model"] = json!(m);
    }
    let req = V1Request {
        method: "POST".into(),
        path: format!("/v1/runs/{RUN}/messages"),
        caller_arn: Some(ME.into()),
        source_ip: None,
        headers: BTreeMap::new(),
        query: BTreeMap::new(),
        body: body.to_string(),
    };
    let (out, logs) = handle_logged(req, &deps(f)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
        logs,
    )
}

fn code(v: &Value) -> &str {
    v["code"].as_str().unwrap_or_default()
}

// ---- the route ------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn i1391_a_model_message_to_a_pinned_run_whose_protocol_is_older_only_in_ssm_is_refused() {
    for older in ["1.76.0", "1.85.0"] {
        let f = Fake::pinned(Some(older));
        let (status, v, _) = send(&f, 1, Some(SONNET)).await;
        assert_eq!((status, code(&v)), (409, "no-model-switch"), "{older}: {v}");
        assert_eq!(
            v["message"].as_str().unwrap_or_default(),
            older_worker_switch_sentence("Cline"),
            "{older}"
        );
        assert_eq!(f.committed(), 0, "{older}: nothing was stored");
        assert!(f.switches().is_empty(), "{older}: no switch");
        assert_eq!(f.asked(), [MICROVM_PARAMETER], "{older}: one read");
        // The same run takes a message that names no model, and that message reads no parameter.
        let (status, v, _) = send(&f, 2, None).await;
        assert_eq!(status, 202, "{older}: {v}");
        assert_eq!(
            f.asked().len(),
            1,
            "{older}: no read for a message without a model"
        );
    }
}

#[tokio::test]
async fn i1391_a_model_message_to_a_pinned_run_whose_protocol_switches_is_admitted_with_its_switch()
{
    for newer in ["1.86.0", "1.88.0"] {
        let f = Fake::pinned(Some(newer));
        let (status, v, _) = send(&f, 1, Some(SONNET)).await;
        assert_eq!(status, 202, "{newer}: {v}");
        let switches = f.switches();
        assert_eq!(switches.len(), 1, "{newer}");
        assert_eq!(
            switches[0].control,
            PendingControl::SwitchModel {
                message_id: mid(1),
                model: SONNET.into()
            }
        );
        assert_eq!(f.asked(), [MICROVM_PARAMETER], "{newer}: one read");
    }
}

#[tokio::test]
async fn i1391_a_run_with_neither_record_keeps_todays_answer() {
    // A `v<N>` pin whose version the stage recorded no protocol for: the parameter is asked once and answers none.
    let f = Fake::pinned(None);
    let (status, v, _) = send(&f, 1, Some(SONNET)).await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(f.switches().len(), 1);
    assert_eq!(f.asked(), [MICROVM_PARAMETER]);
    // A pin that is no `v<N>` (`live`, AgentCore's `DEFAULT`, a word that is not a version, no pin at all) reads nothing, whatever the
    // parameter of version 40 would say.
    for endpoint in [
        Some("live"),
        Some("DEFAULT"),
        Some("v040"),
        Some("vx"),
        None,
    ] {
        let f = Fake::pinned(Some("1.76.0"));
        *f.run.lock().unwrap() = run_item(endpoint, "active");
        let (status, v, _) = send(&f, 1, Some(SONNET)).await;
        assert_eq!(status, 202, "{endpoint:?}: {v}");
        assert_eq!(f.switches().len(), 1, "{endpoint:?}");
        assert!(f.asked().is_empty(), "{endpoint:?}: no SSM read");
    }
    // An Agent item whose machine word this build does not know, and a run without a direct Agent item, read nothing either.
    for agents in [vec![agent(Some("quantum"))], vec![]] {
        let f = Fake::pinned(Some("1.76.0"));
        *f.agents.lock().unwrap() = agents.clone();
        let (status, v, _) = send(&f, 1, Some(SONNET)).await;
        assert_eq!(status, 202, "{} agents: {v}", agents.len());
        assert!(f.asked().is_empty(), "{} agents: no SSM read", agents.len());
    }
}

#[tokio::test]
async fn i1391_a_recorded_image_protocol_answers_and_ssm_is_not_read() {
    // The Run item's own record decides, whatever the parameter says.
    for (image, ssm, want) in [("1.85.0", "1.86.0", 409), ("1.86.0", "1.76.0", 202)] {
        let f = Fake::pinned(Some(ssm));
        *f.image_protocol.lock().unwrap() = Some(image.into());
        let (status, v, _) = send(&f, 1, Some(SONNET)).await;
        assert_eq!(status, want, "{image}: {v}");
        assert!(f.asked().is_empty(), "{image}: no SSM read");
    }
    // A finished run is refused as finished, before any read.
    let f = Fake::pinned(Some("1.76.0"));
    *f.run.lock().unwrap() = run_item(Some("v40"), "complete");
    let (status, v, _) = send(&f, 1, Some(SONNET)).await;
    assert_eq!((status, code(&v)), (409, "run-finished"), "{v}");
    assert!(f.asked().is_empty(), "a finished run: no SSM read");
    // The same run without the record and active reads the parameter once.
    let f = Fake::pinned(Some("1.76.0"));
    let (status, _, _) = send(&f, 1, Some(SONNET)).await;
    assert_eq!(status, 409);
    assert_eq!(f.asked(), [MICROVM_PARAMETER]);
}

#[tokio::test]
async fn i1391_the_parameter_is_the_one_of_the_runs_machine() {
    assert_eq!(parameter_name(PREFIX, false, "40"), MICROVM_PARAMETER);
    assert_eq!(parameter_name(PREFIX, true, "40"), INSTANCES_PARAMETER);
    for (compute, want) in [
        (Some("instances"), INSTANCES_PARAMETER),
        (Some("microvm"), MICROVM_PARAMETER),
        (None, MICROVM_PARAMETER),
    ] {
        let f = Fake::pinned(Some("1.85.0"));
        *f.agents.lock().unwrap() = vec![agent(compute)];
        let (status, v, _) = send(&f, 1, Some(SONNET)).await;
        assert_eq!(
            (status, code(&v)),
            (409, "no-model-switch"),
            "{compute:?}: {v}"
        );
        assert_eq!(f.asked(), [want], "{compute:?}");
    }
}

#[tokio::test]
async fn i1391_a_read_that_may_pass_is_a_503_and_a_refused_read_keeps_todays_answer() {
    let f = Fake::pinned(None);
    *f.ssm.lock().unwrap() = Err(StoreError::Unavailable(format!("throttled {SENTINEL}")));
    let (status, v, _) = send(&f, 1, Some(SONNET)).await;
    assert_eq!((status, code(&v)), (503, "unavailable"), "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap_or_default()
            .contains(RETRY_WORDS),
        "{v}"
    );
    assert_eq!(f.committed(), 0, "nothing was stored");
    assert!(f.switches().is_empty());
    // A role without the grant (a function newer than its role): the message is taken as before, and one log line names the parameter and
    // the class, never SSM's text.
    let f = Fake::pinned(None);
    *f.ssm.lock().unwrap() = Err(StoreError::NotSetUp(format!("AccessDenied {SENTINEL}")));
    let (status, v, logs) = send(&f, 1, Some(SONNET)).await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(f.switches().len(), 1);
    let lines: Vec<&String> = logs
        .iter()
        .filter(|l| l.contains("worker-python-protocol/v40"))
        .collect();
    assert_eq!(lines.len(), 1, "{logs:?}");
    assert!(lines[0].contains("not_set_up"), "{logs:?}");
    assert!(logs.iter().all(|l| !l.contains(SENTINEL)), "{logs:?}");
}

// ---- the adapter ----------------------------------------------------------------------------------------------------------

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

fn adapter(ssm: &StaticReplayClient) -> SfnExecution {
    SfnExecution {
        client: client!(aws_sdk_sfn, replay(vec![])),
        state_machine_arn: "arn:aws:states:us-west-2:111122223333:stateMachine:hamh-direct-run"
            .into(),
        ssm: client!(aws_sdk_ssm, ssm),
        quotas: client!(aws_sdk_servicequotas, replay(vec![])),
        metrics: None,
        deployment_prefix: PREFIX.into(),
        helper: None,
        gateway: None,
    }
}

fn value(v: &str) -> (u16, String) {
    (
        200,
        json!({"Parameter": {"Name": "p", "Type": "String", "Value": v, "Version": 1}}).to_string(),
    )
}

fn ssm_error(status: u16, kind: &str) -> (u16, String) {
    (
        status,
        json!({"__type": kind, "message": SENTINEL}).to_string(),
    )
}

/// The `Name` of each GetParameter the adapter sent.
fn names(r: &StaticReplayClient) -> Vec<String> {
    r.actual_requests()
        .map(|q| {
            let b: Value =
                serde_json::from_slice(q.body().bytes().unwrap_or_default()).unwrap_or_default();
            b["Name"].as_str().unwrap_or_default().to_string()
        })
        .collect()
}

#[tokio::test]
async fn i1391_the_adapter_reads_the_one_parameter_and_classes_its_answers() {
    for (instances, name) in [(false, MICROVM_PARAMETER), (true, INSTANCES_PARAMETER)] {
        let r = replay(vec![value("1.85.0")]);
        assert_eq!(
            adapter(&r).version_image_protocol(instances, "40").await,
            Ok(Some("1.85.0".into())),
            "{name}"
        );
        assert_eq!(names(&r), [name]);
    }
    let r = replay(vec![ssm_error(400, "ParameterNotFound")]);
    assert_eq!(
        adapter(&r).version_image_protocol(false, "40").await,
        Ok(None)
    );
    assert_eq!(names(&r), [MICROVM_PARAMETER]);
    let r = replay(vec![value("not-a-version")]);
    assert_eq!(
        adapter(&r).version_image_protocol(false, "40").await,
        Ok(None)
    );
    for (status, kind) in [(400, "ThrottlingException"), (500, "InternalServerError")] {
        let r = replay(vec![ssm_error(status, kind)]);
        let got = adapter(&r).version_image_protocol(false, "40").await;
        assert!(
            matches!(got, Err(StoreError::Unavailable(_))),
            "{kind}: {got:?}"
        );
    }
    for status in [400, 403] {
        let r = replay(vec![ssm_error(status, "AccessDeniedException")]);
        let got = adapter(&r).version_image_protocol(false, "40").await;
        assert!(
            matches!(got, Err(StoreError::NotSetUp(_))),
            "{status}: {got:?}"
        );
        assert_eq!(names(&r).len(), 1, "one call, no retry in the adapter");
    }
}

// ---- the reads of the Lambda ----------------------------------------------------------------------------------------------

/// An execution client that records the protocol reads it is asked and answers each with `answer`.
struct Inner {
    asked: Mutex<Vec<String>>,
    answer: Result<Option<String>, StoreError>,
}

impl Execution for Inner {
    async fn start(&self, _: &str, _: &Value) -> Result<(), StoreError> {
        Ok(())
    }
    async fn version_image_protocol(
        &self,
        instances: bool,
        version: &str,
    ) -> Result<Option<String>, StoreError> {
        self.asked
            .lock()
            .unwrap()
            .push(format!("{instances} {version}"));
        self.answer.clone()
    }
}

#[tokio::test]
async fn i1391_the_reads_of_the_lambda_pass_the_protocol_read_through_unchanged() {
    for answer in [
        Ok(Some("1.85.0".to_string())),
        Ok(None),
        Err(StoreError::Unavailable("throttled".into())),
        Err(StoreError::NotSetUp("denied".into())),
    ] {
        let x = StageReads::with(
            Inner {
                asked: Mutex::default(),
                answer: answer.clone(),
            },
            Tries::STANDARD,
            Instant::now,
            |_: &str| {},
        );
        assert_eq!(x.version_image_protocol(true, "40").await, answer);
        // Once, with its arguments: no try again and nothing kept.
        assert_eq!(*x.inner().asked.lock().unwrap(), ["true 40"], "{answer:?}");
        assert_eq!(x.version_image_protocol(false, "41").await, answer);
        assert_eq!(
            *x.inner().asked.lock().unwrap(),
            ["true 40", "false 41"],
            "{answer:?}"
        );
    }
}

/// Review of issue 1391: the log line of a refused read is written whatever the later checks answer, also when the run's session stopped
/// (409 `no-live-session`) or its worker takes no messages (409 `no-message-control`).
#[tokio::test]
async fn i1391_a_refused_read_is_logged_also_when_a_later_check_refuses_the_message() {
    let stopped = {
        let mut a = agent(None);
        a.status = harness_protocol::store::AgentStatus::Stopped;
        a
    };
    let no_controls = {
        let mut a = agent(None);
        a.harness_controls.clear();
        a
    };
    for (a, want) in [
        (stopped, "no-live-session"),
        (no_controls, "no-message-control"),
    ] {
        let f = Fake::pinned(None);
        *f.agents.lock().unwrap() = vec![a];
        *f.ssm.lock().unwrap() = Err(StoreError::NotSetUp(format!("AccessDenied {SENTINEL}")));
        let (status, v, logs) = send(&f, 1, Some(SONNET)).await;
        assert_eq!((status, code(&v)), (409, want), "{v}");
        let lines = logs
            .iter()
            .filter(|l| l.contains("worker-python-protocol/v40") && l.contains("not_set_up"))
            .count();
        assert_eq!(lines, 1, "{want}: {logs:?}");
        assert!(logs.iter().all(|l| !l.contains(SENTINEL)), "{logs:?}");
    }
}
