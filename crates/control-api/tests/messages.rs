//! Messages to a running Cline: `POST /v1/runs/{runId}/messages`, `GET.../messages`, `GET.../messages/{messageId}`
//! and `POST.../messages/{messageId}/withdraw` through the real handler over the real ledger on the in-memory table. The order of the
//! checks, the status and code of every refusal, the owner scoping, the idempotent retry, and the cancel that closes the run to messages.

#![allow(clippy::unwrap_used)]

use control_api::handler::{
    Blobs, DeployedAs, Deps, Execution, RunUsage, Store, StoreError, V1Request, handle,
    handle_logged,
};
use harness_protocol::api::v1::DownloadUrlResponse;
use harness_protocol::common::Engine;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::messages::{
    Admission, MessageOutcome, MessageState, MessagesPage, RejectReason, SendMessageResponse,
    SendOutcome,
};
use harness_protocol::store::{
    AgentItem, ArtifactItem, ControlItem, GoalItem, IdempotencyItem, RunItem, event_shard,
};
use message_ledger::mem::MemTable;
use message_ledger::{Admitted, CloseReason, Closed, Ledger, LedgerError, ManualClock};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

const ME: &str = "arn:aws:sts::444455556666:assumed-role/Admin/exampleuser";
const OTHER: &str = "arn:aws:sts::444455556666:assumed-role/Admin/someone";
const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
const REQ: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
const GEN: &str = "01M5G000000000000000000001";
/// 2026-10-16T14:02:11Z
const T0: i64 = 1_792_159_331;

fn mid(n: u32) -> String {
    format!("01M5A2R7K3C9XJ4D8E6F{n:06}")
}

fn run_item(status: &str) -> RunItem {
    run_item_of(RUN, status)
}

/// A run of `ME` with the id `id`.
fn run_item_of(id: &str, status: &str) -> RunItem {
    serde_json::from_value(json!({
        "runId": id, "ownerPrincipalArn": ME, "promptSha256": "cd".repeat(32),
        "target": {"mode": "s3-only"}, "status": status, "phase": "green",
        "enginePolicyVersion": 0, "createdAt": "2026-10-16T13:00:00Z", "version": 3
    }))
    .unwrap()
}

fn agent(status: &str, controls: &[&str]) -> AgentItem {
    serde_json::from_value(json!({
        "runId": RUN, "agentId": "direct", "taskId": "root", "attempt": 1,
        "runtimeArn": "arn:aws:bedrock-agentcore:us-east-1:444455556666:runtime/hamh_direct_harness_worker_python-x",
        "runtimeSessionId": format!("{RUN}-direct-g1"), "generation": 1, "engine": "cline",
        "engineVersion": "3.0.71", "transport": "acp", "modelId": "us.anthropic.claude-sonnet-5-5",
        "pool": "direct", "status": status, "harnessControls": controls, "version": 1
    }))
    .unwrap()
}

fn question(blocking: bool) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: REQ.into(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: Some("direct".into()),
        seq: 1,
        ts: "2026-10-16T14:00:00Z".into(),
        event_type: EventType::TurnProgress,
        authority: Authority::Agent,
        payload: Payload::Inline {
            value: json!({
                "turn": 1, "kind": "needs-input", "text": "Needs your input",
                "requestId": REQ, "n": 1, "reason": "engine_stop", "title": "Cline stopped its own prompt",
                "stopOutcome": "stopped_engine_cancelled",
                "evidence": {"attempts": 2, "toolCalls": 41, "filesChanged": 3, "identicalCalls": 5, "failedTurns": null,
                             "lastError": null, "runS": 412, "sessions": 1},
                "lastMessage": "I will keep polling.", "files": [], "filesTotal": 0, "blocking": blocking,
                "options": ["continue_with_prompt", "finish"], "models": [], "recommended": null,
                "canContinue": true, "waitS": 1800, "expiresAt": "2099-01-01T00:00:00Z"
            }),
        },
    }
}

struct Fake {
    runs: Mutex<BTreeMap<String, RunItem>>,
    agents: Mutex<Vec<AgentItem>>,
    events: Mutex<Vec<Envelope>>,
    controls: Mutex<Vec<ControlItem>>,
    /// For each Cancel control queued, whether the ledger was already closed to messages at that moment.
    closed_at_cancel: Mutex<Vec<bool>>,
    table: MemTable,
    clock: ManualClock,
    /// The store keeps no ledger (the trait defaults answer).
    no_ledger: bool,
    /// The ledger's table fails every transaction.
    table_down: bool,
    /// Reading the open question fails.
    tail_down: bool,
    /// Issue 1281: the stored requests of the runs (`runs/<run>/input/request.json`), by key.
    objects: Mutex<BTreeMap<String, Vec<u8>>>,
    /// Review of issue 1281: every `switchModel` put fails like a table that does not answer.
    switch_down: bool,
    /// Review of issue 1281: the ledger's admission alone fails (503), as a transaction that timed out; the reads still answer.
    admit_down: bool,
    /// Second review of issue 1281: the ledger commits the admission and its answer is lost (503), as a transaction that timed out after it applied.
    admit_lost: bool,
    /// Review of issue 1281: the image protocol run-session recorded on the Run item (`imageProtocol`); `None`: none recorded.
    image_protocol: Option<String>,
    /// Review of issue 1281: the read of the image protocol fails like a table that does not answer.
    image_protocol_down: bool,
    /// Second review of issue 1281: for each `switchModel` put, whether the ledger already held its message at that moment.
    admitted_at_switch: Mutex<Vec<bool>>,
    /// Issue 1281: taking a control back fails like a table that does not answer.
    retire_down: bool,
    /// Issue 1281: the ledger commits the admission, its answer is lost (503), and every later read of a message
    /// fails like a table that stopped answering (`lookups_down` is raised by that admission).
    admit_lost_then_down: bool,
    lookups_down: std::sync::atomic::AtomicBool,
    /// Issue 1393: the branches the repo-gateway's `fetch-branch` stages (any other is the gateway's refusal of a missing branch), and every
    /// call as `fetch_branch <run> <message> <branch>`.
    gateway_branches: Vec<String>,
    gateway_calls: Mutex<Vec<String>>,
    /// Protocol 1.90.0 (issue 1393): the Lambda's execution client, which hands the stage to the repo-gateway off the request path
    /// (`stage_message_branch` answers `Enqueued`). Off: the client stages at once (`fetch_message_branch`), as the fakes did before.
    stage_async: bool,
    /// How long the repo-gateway's stage itself takes; the asynchronous client never waits for it.
    stage_takes: Duration,
    /// The asynchronous invoke is not taken (a throttle, an outage): the on-failure path.
    stage_down: bool,
    /// The commit the run's first session started from (its Turn item's `baseSha`).
    base_sha: Option<String>,
    /// The read of the branch's ref (`base_exists`, the first call of the Lambda's client) fails like a gateway that does not answer.
    read_down: bool,
    /// How many of the next reads of a message's stage (`message_stage`) fail like a table that does not answer; each read takes one.
    stage_reads_failing: std::sync::atomic::AtomicU32,
    /// The gateway's staging work of the asynchronous client waits on this until a test releases it.
    stage_gate: std::sync::Arc<tokio::sync::Notify>,
    /// Set when the gateway's staging work has run to its end.
    stage_finished: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// How many times the repo-gateway was asked for the branch's ref (`base-exists`), by `base_exists` and by `stage_message_branch`, which
    /// reads the ref before it invokes, as the Lambda's client does.
    ref_reads: std::sync::atomic::AtomicU32,
    /// Every write of an object that may not replace one (`put_absent`) fails like a bucket that does not answer.
    objects_down: bool,
    /// Issue 1393: every ranged read of an object (`read_prefix`) fails like a role without the read grant.
    reads_down: bool,
}

impl Fake {
    /// Issue 1393: the repo-gateway's `fetch-branch`, answered as the gateway answers.
    async fn fetch_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &harness_protocol::target::RepoTarget,
        branch: &str,
    ) -> Result<control_api::handler::BranchStage, StoreError> {
        self.gateway_calls
            .lock()
            .unwrap()
            .push(format!("fetch_branch {run_id} {message_id} {branch}"));
        let name = match repo {
            harness_protocol::target::RepoTarget::CodeCommit { name } => name.clone(),
            other => other.to_string(),
        };
        if !self.gateway_branches.iter().any(|b| b == branch) {
            return Ok(control_api::handler::BranchStage::Refused(format!(
                "--fetch-branch {branch}: {branch} does not exist in cc:{name}"
            )));
        }
        Ok(control_api::handler::BranchStage::Staged(
            harness_protocol::messages::StagedMessageBranch {
                branch: branch.to_string(),
                git_ref: format!("refs/heads/{branch}"),
                sha: "0123456789abcdef0123456789abcdef01234567".into(),
                key: format!("runs/{run_id}/input/fetch/m-{message_id}.bundle"),
                size_bytes: 321,
                sha256: "ab".repeat(32),
            },
        ))
    }
    /// An active run of `ME` with a live direct agent that registered both message controls.
    fn new() -> Fake {
        Fake {
            runs: Mutex::new(BTreeMap::from([(RUN.to_string(), run_item("active"))])),
            agents: Mutex::new(vec![agent("running", &["message.next", "message.now"])]),
            events: Mutex::default(),
            controls: Mutex::default(),
            closed_at_cancel: Mutex::default(),
            table: MemTable::new(),
            clock: ManualClock::at(T0),
            no_ledger: false,
            table_down: false,
            tail_down: false,
            objects: Mutex::default(),
            switch_down: false,
            admit_down: false,
            admit_lost: false,
            image_protocol: None,
            image_protocol_down: false,
            admitted_at_switch: Mutex::default(),
            retire_down: false,
            admit_lost_then_down: false,
            lookups_down: std::sync::atomic::AtomicBool::new(false),
            gateway_branches: vec!["feature".into()],
            gateway_calls: Mutex::default(),
            stage_async: false,
            stage_takes: Duration::ZERO,
            stage_down: false,
            base_sha: None,
            read_down: false,
            stage_reads_failing: std::sync::atomic::AtomicU32::new(0),
            stage_gate: std::sync::Arc::default(),
            stage_finished: std::sync::Arc::default(),
            ref_reads: std::sync::atomic::AtomicU32::new(0),
            objects_down: false,
            reads_down: false,
        }
    }
    fn ledger(&self) -> Ledger<MemTable, ManualClock> {
        Ledger::with_clock(self.table.clone(), self.clock.clone())
    }
    fn set_status(&self, s: &str) {
        self.runs.lock().unwrap().insert(RUN.into(), run_item(s));
    }
    fn set_agents(&self, a: Vec<AgentItem>) {
        *self.agents.lock().unwrap() = a;
    }
    fn down(&self) -> Option<LedgerError> {
        if self.no_ledger {
            return Some(LedgerError::Unavailable(
                "this store keeps no messages".into(),
            ));
        }
        if self.table_down {
            return Some(LedgerError::Unavailable("table down".into()));
        }
        None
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
        Ok(self.runs.lock().unwrap().get(id).cloned())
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
    async fn run_usage(&self, run_id: &str) -> Result<RunUsage, StoreError> {
        // Protocol 1.90.0 (issue 1393): the first session's Turn item names the commit it started from.
        let Some(sha) = &self.base_sha else {
            return Ok(RunUsage::default());
        };
        let turn = serde_json::from_value(json!({
            "runId": run_id, "agentId": "direct", "n": 1, "taskTokenCiphertext": "x", "startedAt": "2026-10-16T13:00:00Z",
            "rulesDigest": "", "baseSha": sha, "version": 1
        }))
        .unwrap();
        Ok(RunUsage {
            turns: vec![turn],
            ..RunUsage::default()
        })
    }
    async fn list_agents(&self, _: &str) -> Result<Vec<AgentItem>, StoreError> {
        Ok(self.agents.lock().unwrap().clone())
    }
    /// A cancel that keeps the work is recorded on the Run item.
    async fn record_cancel(
        &self,
        run_id: &str,
        at: &str,
        _: &Envelope,
    ) -> Result<control_api::handler::CancelWrite, StoreError> {
        use control_api::handler::CancelWrite;
        let mut runs = self.runs.lock().unwrap();
        let Some(run) = runs.get_mut(run_id) else {
            return Ok(CancelWrite::NotActive);
        };
        if run.status != harness_protocol::goal::GoalStatus::Active {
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
        self.runs
            .lock()
            .unwrap()
            .insert(run.run_id.clone(), run.clone());
        Ok(())
    }
    async fn image_protocol_of(&self, _run_id: &str) -> Result<Option<String>, StoreError> {
        if self.image_protocol_down {
            return Err(StoreError::Unavailable(
                "image protocol read throttled".into(),
            ));
        }
        Ok(self.image_protocol.clone())
    }
    async fn put_control(&self, c: &ControlItem) -> Result<(), StoreError> {
        if matches!(
            c.control,
            harness_protocol::api::internal::PendingControl::Cancel
        ) {
            let closed = self
                .ledger()
                .list(RUN)
                .await
                .is_ok_and(|p| p.admission == Admission::Closed);
            self.closed_at_cancel.lock().unwrap().push(closed);
        }
        if let harness_protocol::api::internal::PendingControl::SwitchModel { message_id, .. } =
            &c.control
        {
            let admitted = self
                .ledger()
                .get_message(RUN, message_id)
                .await
                .is_ok_and(|m| m.is_some());
            self.admitted_at_switch.lock().unwrap().push(admitted);
        }
        if self.switch_down
            && matches!(
                c.control,
                harness_protocol::api::internal::PendingControl::SwitchModel { .. }
            )
        {
            return Err(StoreError::Unavailable("control table down".into()));
        }
        // As the table's condition `attribute_not_exists(PK)`: a control id that is there is a conflict.
        if self
            .controls
            .lock()
            .unwrap()
            .iter()
            .any(|x| x.control_id == c.control_id)
        {
            return Err(StoreError::Conflict);
        }
        self.controls.lock().unwrap().push(c.clone());
        Ok(())
    }
    /// Second review of issue 1281: the control is put whole, over one of the same id (handed out or not), as one PutItem without a condition.
    async fn replace_control(&self, c: &ControlItem) -> Result<(), StoreError> {
        if self.switch_down
            && matches!(
                c.control,
                harness_protocol::api::internal::PendingControl::SwitchModel { .. }
            )
        {
            return Err(StoreError::Unavailable("control table down".into()));
        }
        if let harness_protocol::api::internal::PendingControl::SwitchModel { message_id, .. } =
            &c.control
        {
            let admitted = self
                .ledger()
                .get_message(RUN, message_id)
                .await
                .is_ok_and(|m| m.is_some());
            self.admitted_at_switch.lock().unwrap().push(admitted);
        }
        let mut controls = self.controls.lock().unwrap();
        controls.retain(|x| x.control_id != c.control_id);
        controls.push(c.clone());
        Ok(())
    }
    /// Second review of issue 1281: a control taken back is marked handed out (`deliveredAt`), as the AWS store does, so worker-api never
    /// hands it out.
    async fn retire_control(
        &self,
        _run_id: &str,
        _agent_id: &str,
        control_id: &str,
    ) -> Result<bool, StoreError> {
        if self.retire_down {
            return Err(StoreError::Unavailable("control table down".into()));
        }
        let mut controls = self.controls.lock().unwrap();
        let Some(c) = controls.iter_mut().find(|c| c.control_id == control_id) else {
            return Ok(false);
        };
        c.delivered_at = Some("2026-12-11T15:00:00Z".into());
        Ok(true)
    }
    async fn latest_events(
        &self,
        run_id: &str,
        shard: u8,
        limit: usize,
    ) -> Result<Vec<Envelope>, StoreError> {
        if self.tail_down {
            return Err(StoreError::Unavailable("tail read throttled".into()));
        }
        let mut all: Vec<Envelope> = self
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| {
                e.run_id == run_id && event_shard(e.authority, e.agent_id.as_deref()) == shard
            })
            .cloned()
            .collect();
        all.sort_by(|a, b| a.event_id.cmp(&b.event_id));
        let skip = all.len().saturating_sub(limit);
        Ok(all.split_off(skip))
    }
    async fn message_admit(
        &self,
        run_id: &str,
        principal: &str,
        req: &harness_protocol::messages::SendMessageRequest,
    ) -> Result<Admitted, LedgerError> {
        if let Some(e) = self.down() {
            return Err(e);
        }
        if self.table_down {
            return Err(LedgerError::Unavailable("table down".into()));
        }
        if self.admit_down {
            return Err(LedgerError::Unavailable("admission timed out".into()));
        }
        let admitted = self.ledger().admit(run_id, principal, req).await;
        if self.admit_lost_then_down {
            self.lookups_down
                .store(true, std::sync::atomic::Ordering::SeqCst);
            return Err(LedgerError::Unavailable(
                "admission timed out after it applied".into(),
            ));
        }
        if self.admit_lost {
            return Err(LedgerError::Unavailable(
                "admission timed out after it applied".into(),
            ));
        }
        admitted
    }
    /// Issue 1393: the branch stored with a message, over the real ledger.
    async fn message_staged_branch(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<Option<harness_protocol::messages::StagedMessageBranch>, message_ledger::LedgerError>
    {
        Ok(self
            .ledger()
            .message_item(run_id, message_id)
            .await?
            .and_then(|m| m.fetch_branch))
    }
    /// Protocol 1.90.0 (issue 1393): the admission of a message whose branch is staged off the request path, over the real ledger.
    async fn message_admit_with_stage(
        &self,
        run_id: &str,
        principal: &str,
        req: &harness_protocol::messages::SendMessageRequest,
        stage: harness_protocol::messages::MessageFetchStage,
    ) -> Result<Admitted, LedgerError> {
        if let Some(e) = self.down() {
            return Err(e);
        }
        self.ledger()
            .admit_with_stage(run_id, principal, req, None, Some(stage))
            .await
    }
    async fn message_fail_stage(
        &self,
        run_id: &str,
        message_id: &str,
        reason: &str,
    ) -> Result<bool, LedgerError> {
        if let Some(e) = self.down() {
            return Err(e);
        }
        self.ledger().fail_stage(run_id, message_id, reason).await
    }
    async fn message_stage(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<Option<harness_protocol::messages::MessageFetchStage>, LedgerError> {
        use std::sync::atomic::Ordering::SeqCst;
        // A table that does not answer fails this read as it fails every other read of the ledger.
        if let Some(e) = self.down() {
            return Err(e);
        }
        if self
            .stage_reads_failing
            .fetch_update(SeqCst, SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(LedgerError::Unavailable("table down".into()));
        }
        Ok(self
            .ledger()
            .message_item(run_id, message_id)
            .await?
            .and_then(|m| m.fetch_stage))
    }
    /// Issue 1393: the admission of a message whose branch was staged, over the real ledger.
    async fn message_admit_staged(
        &self,
        run_id: &str,
        principal: &str,
        req: &harness_protocol::messages::SendMessageRequest,
        staged: Option<harness_protocol::messages::StagedMessageBranch>,
    ) -> Result<Admitted, LedgerError> {
        if let Some(e) = self.down() {
            return Err(e);
        }
        self.ledger()
            .admit_staged(run_id, principal, req, staged)
            .await
    }
    async fn message_get(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<Option<harness_protocol::messages::MessageView>, LedgerError> {
        if let Some(e) = self.down() {
            return Err(e);
        }
        if self.lookups_down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(LedgerError::Unavailable("table down".into()));
        }
        self.ledger().get_message(run_id, message_id).await
    }
    async fn message_list(&self, run_id: &str) -> Result<MessagesPage, LedgerError> {
        if let Some(e) = self.down() {
            return Err(e);
        }
        self.ledger().list(run_id).await
    }
    async fn message_withdraw(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<harness_protocol::messages::MessageView, LedgerError> {
        if let Some(e) = self.down() {
            return Err(e);
        }
        self.ledger().withdraw(run_id, message_id).await
    }
    async fn message_close(
        &self,
        run_id: &str,
        reason: CloseReason,
    ) -> Result<Closed, LedgerError> {
        if self.no_ledger {
            return Ok(Closed::default());
        }
        if let Some(e) = self.down() {
            return Err(e);
        }
        self.ledger().close(run_id, reason).await
    }
    async fn message_closed_at(&self, run_id: &str) -> Result<Option<String>, LedgerError> {
        self.ledger().closed_at(run_id).await
    }
}

impl Blobs for &Fake {
    async fn put(&self, key: &str, _: &[u8]) -> Result<String, StoreError> {
        Ok(format!("s3://b/{key}"))
    }
    fn bucket(&self) -> &str {
        "hamh-direct-harness-444455556666"
    }
    async fn presign_get(&self, _: &str, _: Duration) -> Result<DownloadUrlResponse, StoreError> {
        Err(StoreError::Unavailable("not used".into()))
    }
    /// Protocol 1.90.0 (issue 1393): an object written only where none is (S3's `If-None-Match: *`): `false` keeps the one there.
    async fn put_absent(&self, key: &str, body: &[u8], _: &str) -> Result<bool, StoreError> {
        if self.objects_down {
            return Err(StoreError::Unavailable("bucket down".into()));
        }
        let mut objects = self.objects.lock().unwrap();
        if objects.contains_key(key) {
            return Ok(false);
        }
        objects.insert(key.to_string(), body.to_vec());
        Ok(true)
    }
    /// Issue 1281: the stored request of a run, whole (S3 answers a ranged GET of a missing key with 404 `NoSuchKey`: `None`).
    async fn read_prefix(
        &self,
        key: &str,
        max_bytes: u64,
    ) -> Result<Option<control_api::handler::ObjectPrefix>, StoreError> {
        assert!(max_bytes >= 1, "a ranged GET needs at least one byte");
        if self.reads_down {
            return Err(StoreError::Unavailable("AccessDenied".into()));
        }
        Ok(self.objects.lock().unwrap().get(key).map(|b| {
            let take = b
                .len()
                .min(usize::try_from(max_bytes).unwrap_or(usize::MAX));
            control_api::handler::ObjectPrefix {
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
    /// Protocol 1.90.0 (issue 1393): the Lambda's client when `stage_async` is on. It reads the branch's ref (a missing branch is the
    /// gateway's refusal) and hands the stage to the gateway, which takes `stage_takes` in the background; the answer never waits for it.
    async fn stage_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &harness_protocol::target::RepoTarget,
        branch: &str,
        base: Option<&str>,
    ) -> Result<control_api::handler::BranchStage, StoreError> {
        if !self.stage_async {
            return self
                .fetch_message_branch(run_id, message_id, repo, branch)
                .await;
        }
        // The Lambda's client reads the branch's ref before it invokes.
        self.ref_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.enqueue_message_branch(run_id, message_id, repo, branch, base)
            .await
    }
    /// The asynchronous invoke alone: no read of the ref.
    async fn enqueue_message_branch(
        &self,
        run_id: &str,
        message_id: &str,
        repo: &harness_protocol::target::RepoTarget,
        branch: &str,
        base: Option<&str>,
    ) -> Result<control_api::handler::BranchStage, StoreError> {
        let _ = repo;
        if !self.stage_async {
            return self
                .fetch_message_branch(run_id, message_id, repo, branch)
                .await;
        }
        self.gateway_calls.lock().unwrap().push(format!(
            "stage_message_branch {run_id} {message_id} {branch} {}",
            base.unwrap_or("-")
        ));
        if !self.gateway_branches.iter().any(|b| b == branch) {
            return Ok(control_api::handler::BranchStage::Refused(format!(
                "--fetch-branch {branch}: {branch} does not exist in cc:hamh-e2e-hamh"
            )));
        }
        if self.stage_down {
            return Err(StoreError::Unavailable(
                "the repo-gateway could not be invoked (TooManyRequestsException)".into(),
            ));
        }
        let takes = self.stage_takes;
        let (gate, finished) = (self.stage_gate.clone(), self.stage_finished.clone());
        tokio::spawn(async move {
            tokio::time::sleep(takes).await;
            // The gateway's work ends when the test lets it: the answer of the send never waits for it.
            gate.notified().await;
            finished.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        Ok(control_api::handler::BranchStage::Enqueued)
    }
    /// The read of the branch's ref the Lambda's client makes first (`stage_async` on): the gateway's answer, or none when `read_down`.
    async fn base_exists(
        &self,
        _repo: &harness_protocol::target::RepoTarget,
        base_ref: &str,
    ) -> Result<control_api::handler::BaseRead, StoreError> {
        if !self.stage_async {
            return Ok(control_api::handler::BaseRead::NotAsked);
        }
        self.ref_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.read_down {
            return Err(StoreError::Unavailable(
                "the repo-gateway did not answer in time".into(),
            ));
        }
        let branch = base_ref.strip_prefix("refs/heads/").unwrap_or(base_ref);
        if self.gateway_branches.iter().any(|b| b == branch) {
            Ok(control_api::handler::BaseRead::Exists)
        } else {
            Ok(control_api::handler::BaseRead::Missing(format!(
                "baseRef {base_ref} does not exist in cc:hamh-e2e-hamh"
            )))
        }
    }
    async fn start(&self, _: &str, _: &Value) -> Result<(), StoreError> {
        Ok(())
    }
    async fn deployment(&self) -> Result<DeployedAs, StoreError> {
        Ok(DeployedAs::default())
    }
    async fn stop(&self, _: &str, _: &str) -> Result<(), StoreError> {
        Ok(())
    }
}

fn deps(f: &Fake) -> Deps<&Fake, &Fake, &Fake> {
    Deps {
        store: f,
        blobs: f,
        execution: f,
        account: "444455556666".into(),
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

fn request(caller: &str, method: &str, path: &str, body: &str) -> V1Request {
    V1Request {
        method: method.into(),
        path: path.into(),
        caller_arn: Some(caller.into()),
        source_ip: None,
        headers: BTreeMap::new(),
        query: BTreeMap::new(),
        body: body.into(),
    }
}

async fn call(f: &Fake, caller: &str, method: &str, path: &str, body: &Value) -> (u16, Value) {
    let b = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let out = handle(request(caller, method, path, &b), &deps(f)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

async fn post_message(f: &Fake, n: u32, text: &str) -> (u16, Value) {
    call(
        f,
        ME,
        "POST",
        &format!("/v1/runs/{RUN}/messages"),
        &json!({"messageId": mid(n), "text": text}),
    )
    .await
}

/// A message to the run `run`.
async fn post_to(f: &Fake, run: &str, n: u32, text: &str) -> (u16, Value) {
    call(
        f,
        ME,
        "POST",
        &format!("/v1/runs/{run}/messages"),
        &json!({"messageId": mid(n), "text": text}),
    )
    .await
}

/// Withdraws message `n` of the run `run` (it frees one of the three slots) and returns the status.
async fn withdraw_from(f: &Fake, run: &str, n: u32) -> u16 {
    call(
        f,
        ME,
        "POST",
        &format!("/v1/runs/{run}/messages/{}/withdraw", mid(n)),
        &Value::Null,
    )
    .await
    .0
}

fn code(v: &Value) -> &str {
    v["code"].as_str().unwrap_or_default()
}

// ---- send -----------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_message_is_accepted_with_202_and_is_pending() {
    let f = Fake::new();
    let (status, body) = post_message(&f, 1, "please add a README section").await;
    assert_eq!(status, 202, "{body}");
    let r: SendMessageResponse = serde_json::from_value(body).unwrap();
    assert_eq!(r.outcome, SendOutcome::Accepted);
    assert_eq!(
        (r.message.state, r.message.seq, r.message.message_id),
        (MessageState::Pending, 1, mid(1))
    );
    assert_eq!(r.message.text, "please add a README section");
}

#[tokio::test]
async fn an_identical_retry_is_200_already_accepted_and_the_same_id_with_other_text_is_409() {
    let f = Fake::new();
    post_message(&f, 1, "same").await;
    let (status, body) = post_message(&f, 1, "same").await;
    assert_eq!(status, 200);
    assert_eq!(body["outcome"], "already-accepted");
    let (status, body) = post_message(&f, 1, "other").await;
    assert_eq!((status, code(&body)), (409, "idempotency-conflict"));
    let page: MessagesPage = serde_json::from_value(
        call(
            &f,
            ME,
            "GET",
            &format!("/v1/runs/{RUN}/messages"),
            &Value::Null,
        )
        .await
        .1,
    )
    .unwrap();
    assert_eq!((page.messages.len(), page.watermark), (1, 1));
}

#[tokio::test]
async fn a_retry_after_the_run_finished_returns_the_stored_message_not_run_finished() {
    let f = Fake::new();
    post_message(&f, 1, "just before the end").await;
    f.set_status("complete");
    let (status, body) = post_message(&f, 1, "just before the end").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["outcome"], "already-accepted");
    // a new message is refused
    let (status, body) = post_message(&f, 2, "new").await;
    assert_eq!((status, code(&body)), (409, "run-finished"));
}

#[tokio::test]
async fn the_body_is_checked_before_anything_is_read() {
    let f = Fake::new();
    let path = format!("/v1/runs/{RUN}/messages");
    for (body, want_code) in [
        (
            json!({"messageId": mid(1), "text": "x", "priority": 3}),
            "bad-request",
        ),
        (
            json!({"messageId": mid(1), "text": "x", "colour": "blue"}),
            "bad-request",
        ),
        (
            json!({"messageId": mid(1), "text": "x", "mode": "steer"}),
            "bad-request",
        ),
        (json!({"messageId": mid(1)}), "bad-request"),
        (json!({"messageId": "nope", "text": "x"}), "bad-input"),
        (json!({"messageId": mid(1), "text": "   "}), "bad-input"),
        (
            json!({"messageId": mid(1), "text": "a".repeat(262_145)}),
            "bad-input",
        ),
        (
            json!({"messageId": mid(1), "text": "x", "confirms": {"messageId": mid(1), "epoch": "s"}}),
            "bad-input",
        ),
    ] {
        let (status, v) = call(&f, ME, "POST", &path, &body).await;
        assert_eq!((status, code(&v)), (400, want_code), "{body}");
    }
    let out = handle(request(ME, "POST", &path, "not json"), &deps(&f)).await;
    assert_eq!(out.status, 400);
    assert_eq!(f.table.stats().transactions, 0);
}

#[tokio::test]
async fn another_callers_run_and_messages_are_404() {
    let f = Fake::new();
    post_message(&f, 1, "mine").await;
    let id = mid(1);
    let msgs = format!("/v1/runs/{RUN}/messages");
    for (method, path, body) in [
        (
            "POST",
            msgs.clone(),
            json!({"messageId": mid(2), "text": "x"}),
        ),
        ("GET", msgs.clone(), Value::Null),
        ("GET", format!("{msgs}/{id}"), Value::Null),
        ("POST", format!("{msgs}/{id}/withdraw"), Value::Null),
    ] {
        let (status, v) = call(&f, OTHER, method, &path, &body).await;
        assert_eq!(status, 404, "{method} {path}: {v}");
    }
    // nothing of the owner's changed
    assert_eq!(
        f.ledger()
            .get_message(RUN, &id)
            .await
            .unwrap()
            .unwrap()
            .state,
        MessageState::Pending
    );
    // a run that does not exist
    let (status, _) = call(
        &f,
        ME,
        "GET",
        "/v1/runs/01K5ZQ4T8M3N6P7R9S0V1W2X9Z/messages",
        &Value::Null,
    )
    .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn a_finished_run_or_one_without_a_live_session_refuses_a_new_message() {
    let f = Fake::new();
    f.set_status("cleared");
    let (status, v) = post_message(&f, 1, "x").await;
    assert_eq!((status, code(&v)), (409, "run-finished"));
    f.set_status("active");
    f.set_agents(vec![agent("stopped", &["message.next"])]);
    let (status, v) = post_message(&f, 1, "x").await;
    assert_eq!((status, code(&v)), (409, "no-live-session"));
    // Issue 1257: an active run with no Agent item has a first session that is starting, and a `next` message to it waits for that
    // session's first prompt (`tests/i1257_held_run_message.rs`); the run without a live session here is one whose Agent failed.
    f.set_agents(vec![agent("failed", &["message.next"])]);
    let (status, v) = post_message(&f, 1, "x").await;
    assert_eq!((status, code(&v)), (409, "no-live-session"));
    assert_eq!(f.table.stats().committed, 0, "nothing was stored");
}

#[tokio::test]
async fn a_run_whose_agent_registered_no_message_control_refuses_and_stores_nothing() {
    let f = Fake::new();
    f.set_agents(vec![agent("running", &[])]);
    let (status, v) = post_message(&f, 1, "x").await;
    assert_eq!((status, code(&v)), (409, "no-message-control"));
    assert!(v["message"].as_str().unwrap().contains("/cancel"));
    // next registered, now not: a next message passes and a now message does not
    f.set_agents(vec![agent("running", &["message.next"])]);
    assert_eq!(post_message(&f, 1, "x").await.0, 202);
    let (status, v) = call(
        &f,
        ME,
        "POST",
        &format!("/v1/runs/{RUN}/messages"),
        &json!({"messageId": mid(2), "text": "now", "mode": "now"}),
    )
    .await;
    assert_eq!((status, code(&v)), (409, "no-message-control"));
    assert_eq!(f.ledger().list(RUN).await.unwrap().messages.len(), 1);
}

#[tokio::test]
async fn an_open_question_takes_the_text_as_its_answer_and_a_message_is_refused_with_its_request_id()
 {
    let f = Fake::new();
    f.events.lock().unwrap().push(question(true));
    let (status, v) = post_message(&f, 1, "x").await;
    assert_eq!((status, code(&v)), (409, "question-open"));
    assert!(v["message"].as_str().unwrap().contains(REQ));
    assert_eq!(f.table.stats().committed, 0);
    // a notice that is not a blocking question does not stop a message
    f.events.lock().unwrap().clear();
    f.events.lock().unwrap().push(question(false));
    assert_eq!(post_message(&f, 1, "x").await.0, 202);
}

#[tokio::test]
async fn a_failed_question_read_does_not_stop_the_message_and_is_logged() {
    let mut f = Fake::new();
    f.tail_down = true;
    let (out, logs) = handle_logged(
        request(
            ME,
            "POST",
            &format!("/v1/runs/{RUN}/messages"),
            &json!({"messageId": mid(1), "text": "x"}).to_string(),
        ),
        &deps(&f),
    )
    .await;
    assert_eq!(out.status, 202);
    assert!(
        logs.iter().any(|l| l.contains("question check")),
        "{logs:?}"
    );
}

#[tokio::test]
async fn the_limits_have_their_own_status_and_code() {
    let f = Fake::new();
    // the run's rate limit of ten a minute: each message is withdrawn after it is sent, so the count of waiting messages stays out of the way
    for n in 1..=10 {
        assert_eq!(post_message(&f, n, "m").await.0, 202, "message {n}");
        assert_eq!(withdraw_from(&f, RUN, n).await, 200, "withdraw {n}");
    }
    let (status, v) = post_message(&f, 11, "m").await;
    assert_eq!((status, code(&v)), (429, "rate-limited"));
    // the next minute admits again
    f.clock.advance(60);
    assert_eq!(post_message(&f, 11, "m").await.0, 202);
}

/// follow-up: twenty messages may wait for a running Cline. The clock moves so that the run's rate limit of ten a minute stays out of
/// the way while the twenty are sent.
#[tokio::test]
async fn b776w_the_twenty_first_waiting_message_is_409_too_many_pending_with_the_number_in_its_words()
 {
    let f = Fake::new();
    for n in 1..=20u32 {
        f.clock.set(T0 + i64::from(n / 5) * 60);
        assert_eq!(post_message(&f, n, "m").await.0, 202, "message {n}");
    }
    let (status, v) = post_message(&f, 21, "m").await;
    assert_eq!((status, code(&v)), (409, "too-many-pending"), "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("20 messages are waiting for Cline already"),
        "{v}"
    );
    // a refused message stores nothing, and a withdrawn one frees its slot
    assert_eq!(f.ledger().list(RUN).await.unwrap().watermark, 20);
    assert_eq!(withdraw_from(&f, RUN, 3).await, 200);
    assert_eq!(post_message(&f, 22, "m").await.0, 202);
}

/// The run limits and the owner limit through the real route, not only in the ledger (`message-ledger/tests/admit.rs` pins the
/// numbers). Each message is withdrawn after it is sent, which frees its slot of three; the clock moves so that the rate limit of ten a minute for the run
/// stays out of the way until a test asks for it.
#[tokio::test]
async fn the_101st_message_of_a_run_is_refused_with_409_run_limit() {
    let f = Fake::new();
    for n in 1..=100u32 {
        f.clock.set(T0 + i64::from(n / 5) * 60);
        assert_eq!(post_message(&f, n, "m").await.0, 202, "message {n}");
        assert_eq!(withdraw_from(&f, RUN, n).await, 200, "withdraw {n}");
    }
    f.clock.advance(60);
    let (status, v) = post_message(&f, 101, "the 101st").await;
    assert_eq!((status, code(&v)), (409, "run-limit"), "{v}");
    assert!(
        v["message"].as_str().unwrap_or_default().contains("100"),
        "the refusal does not name the limit: {v}"
    );
    // Nothing was stored for it: the run's count of admitted messages stays 100.
    assert_eq!(f.ledger().list(RUN).await.unwrap().watermark, 100);
}

#[tokio::test]
async fn a_message_that_takes_a_run_past_4_mib_is_refused_with_409_run_limit() {
    let f = Fake::new();
    let chunk = "x".repeat(131_000);
    // 32 messages of 131,000 bytes make 4,192,000 bytes; the 33rd would make 4,323,000, over 4,194,304 (4 MiB = 4096 KiB).
    for n in 1..=32u32 {
        f.clock.set(T0 + i64::from(n / 5) * 60);
        assert_eq!(post_message(&f, n, &chunk).await.0, 202, "message {n}");
        assert_eq!(withdraw_from(&f, RUN, n).await, 200, "withdraw {n}");
    }
    f.clock.advance(120);
    let (status, v) = post_message(&f, 33, &chunk).await;
    assert_eq!((status, code(&v)), (409, "run-limit"), "{v}");
    assert!(
        v["message"].as_str().unwrap_or_default().contains("4096"),
        "the refusal does not name the limit: {v}"
    );
    // The cap is on bytes and not on count: a short message still fits.
    assert_eq!(post_message(&f, 34, &"y".repeat(2_000)).await.0, 202);
}

#[tokio::test]
async fn the_31st_admission_of_an_owner_in_a_minute_is_refused_with_429_rate_limited() {
    let f = Fake::new();
    // Three runs of one owner take ten messages each in the same minute (the run limit is ten a minute); a fourth run takes the 31st.
    let runs = [
        RUN,
        "01M4ZHFBV5SDX7J92E6YRH4QT1",
        "01M4ZHFBV5SDX7J92E6YRH4QT2",
        "01M4ZHFBV5SDX7J92E6YRH4QT3",
    ];
    for run in &runs[1..] {
        f.runs
            .lock()
            .unwrap()
            .insert((*run).to_string(), run_item_of(run, "active"));
    }
    for (i, run) in runs[..3].iter().enumerate() {
        for k in 1..=10u32 {
            let n = i as u32 * 10 + k;
            assert_eq!(post_to(&f, run, n, "m").await.0, 202, "message {n}");
            assert_eq!(withdraw_from(&f, run, n).await, 200, "withdraw {n}");
        }
    }
    let (status, v) = post_to(&f, runs[3], 31, "the 31st").await;
    assert_eq!((status, code(&v)), (429, "rate-limited"), "{v}");
    // It is the owner's limit and not the run's: the fourth run holds no message yet.
    assert!(
        v["message"]
            .as_str()
            .unwrap_or_default()
            .contains("from you"),
        "the refusal is not the owner's: {v}"
    );
    assert_eq!(f.ledger().list(runs[3]).await.unwrap().watermark, 0);
    // The window moves with the clock: the next minute admits it.
    f.clock.advance(60);
    assert_eq!(post_to(&f, runs[3], 31, "the 31st").await.0, 202);
}

#[tokio::test]
async fn a_store_without_a_ledger_or_with_a_failing_table_is_503() {
    let mut f = Fake::new();
    f.no_ledger = true;
    let (out, logs) = handle_logged(
        request(
            ME,
            "POST",
            &format!("/v1/runs/{RUN}/messages"),
            &json!({"messageId": mid(1), "text": "x"}).to_string(),
        ),
        &deps(&f),
    )
    .await;
    assert_eq!(out.status, 503);
    assert!(out.body.contains("retry"), "{}", out.body);
    assert!(
        !out.body.contains("keeps no messages"),
        "the store's reason stays in the log"
    );
    assert!(
        logs.iter().any(|l| l.contains("keeps no messages")),
        "{logs:?}"
    );
    let mut f = Fake::new();
    f.table_down = true;
    let (status, _) = post_message(&f, 1, "x").await;
    assert_eq!(status, 503);
}

// ---- read and withdraw -----------------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_list_and_the_single_read_show_the_state_the_server_holds() {
    let f = Fake::new();
    post_message(&f, 1, "one").await;
    post_message(&f, 2, "two").await;
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    ledger
        .claim(RUN, GEN, "sess-1", Some(&mid(1)), 1, false)
        .await
        .unwrap();
    ledger
        .outcome(
            RUN,
            GEN,
            "sess-1",
            &mid(1),
            1,
            &MessageOutcome::Submitted { turn: 2 },
        )
        .await
        .unwrap();
    let (status, v) = call(
        &f,
        ME,
        "GET",
        &format!("/v1/runs/{RUN}/messages"),
        &Value::Null,
    )
    .await;
    assert_eq!(status, 200);
    let page: MessagesPage = serde_json::from_value(v).unwrap();
    assert_eq!(page.run_id, RUN);
    assert_eq!(
        page.messages.iter().map(|m| m.state).collect::<Vec<_>>(),
        [MessageState::Delivered, MessageState::Pending]
    );
    assert_eq!(
        (page.epoch.as_deref(), page.epoch_no, page.watermark),
        (Some("sess-1"), 1, 2)
    );
    let (status, v) = call(
        &f,
        ME,
        "GET",
        &format!("/v1/runs/{RUN}/messages/{}", mid(1)),
        &Value::Null,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(v["message"]["deliveredTurn"], 2);
    let (status, _) = call(
        &f,
        ME,
        "GET",
        &format!("/v1/runs/{RUN}/messages/{}", mid(9)),
        &Value::Null,
    )
    .await;
    assert_eq!(status, 404);
    let (status, _) = call(
        &f,
        ME,
        "GET",
        &format!("/v1/runs/{RUN}/messages/not-an-id"),
        &Value::Null,
    )
    .await;
    assert_eq!(status, 404);
    // a run that never had a message reads as an empty open page
    let f2 = Fake::new();
    let (status, v) = call(
        &f2,
        ME,
        "GET",
        &format!("/v1/runs/{RUN}/messages"),
        &Value::Null,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        (
            v["messages"].as_array().unwrap().len(),
            v["admission"].as_str(),
            v["watermark"].as_u64()
        ),
        (0, Some("open"), Some(0))
    );
}

#[tokio::test]
async fn a_withdrawal_answers_200_twice_and_is_refused_once_agentd_has_the_message() {
    let f = Fake::new();
    post_message(&f, 1, "withdraw me").await;
    post_message(&f, 2, "agentd takes me").await;
    let path = |n: u32| format!("/v1/runs/{RUN}/messages/{}/withdraw", mid(n));
    for _ in 0..2 {
        let (status, v) = call(&f, ME, "POST", &path(1), &Value::Null).await;
        assert_eq!(
            (status, v["message"]["state"].as_str()),
            (200, Some("withdrawn"))
        );
    }
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    ledger
        .claim(RUN, GEN, "sess-1", Some(&mid(2)), 1, false)
        .await
        .unwrap();
    let (status, v) = call(&f, ME, "POST", &path(2), &Value::Null).await;
    assert_eq!((status, code(&v)), (409, "already-dispatching"));
    let (status, v) = call(&f, ME, "POST", &path(9), &Value::Null).await;
    assert_eq!((status, code(&v)), (404, "not-found"));
}

#[tokio::test]
async fn a_held_message_is_confirmed_by_a_new_message_that_names_it_and_the_session_shown() {
    let f = Fake::new();
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    post_message(&f, 1, "carry on with the tests").await;
    ledger.report_session(RUN, GEN, "sess-2", 2).await.unwrap();
    let path = format!("/v1/runs/{RUN}/messages");
    let confirm = |n: u32, epoch: &str| {
        json!({"messageId": mid(n), "text": "carry on with the tests",
               "confirms": {"messageId": mid(1), "epoch": epoch}})
    };
    let (status, v) = call(&f, ME, "POST", &path, &confirm(2, "sess-1")).await;
    assert_eq!((status, code(&v)), (409, "epoch-changed"));
    let (status, v) = call(&f, ME, "POST", &path, &confirm(2, "sess-2")).await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(v["message"]["confirms"], mid(1));
    let (_, v) = call(&f, ME, "GET", &format!("{path}/{}", mid(1)), &Value::Null).await;
    assert_eq!(
        (
            v["message"]["state"].as_str(),
            v["message"]["supersededBy"].as_str().map(str::to_string)
        ),
        (Some("superseded"), Some(mid(2)))
    );
}

// ---- cancel ----------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_cancel_closes_the_run_to_messages_and_rejects_the_open_ones_as_cancelled() {
    let f = Fake::new();
    post_message(&f, 1, "pending when the user stops the run").await;
    let (status, _) = call(
        &f,
        ME,
        "POST",
        &format!("/v1/runs/{RUN}/cancel"),
        &Value::Null,
    )
    .await;
    assert_eq!(status, 200);
    let m = f.ledger().get_message(RUN, &mid(1)).await.unwrap().unwrap();
    assert_eq!(
        (m.state, m.reason),
        (MessageState::Rejected, Some(RejectReason::RunCancelled))
    );
    let (status, v) = post_message(&f, 2, "too late").await;
    assert_eq!((status, code(&v)), (409, "run-sealed"));
    assert!(v["message"].as_str().unwrap().contains("stopped"));
}

#[tokio::test]
async fn the_run_is_closed_to_messages_before_the_cancel_control_is_queued() {
    // review of 2026-10-16: with the Cancel queued first, agentd could claim a message between the two writes and send it to Cline
    for query in [None, Some(("discard", "true"))] {
        let f = Fake::new();
        post_message(&f, 1, "pending when the user stops the run").await;
        let mut req = request(ME, "POST", &format!("/v1/runs/{RUN}/cancel"), "");
        if let Some((k, v)) = query {
            req.query.insert(k.into(), v.into());
        }
        let out = handle(req, &deps(&f)).await;
        assert_eq!(out.status, 200, "{query:?}: {}", out.body);
        assert_eq!(
            *f.closed_at_cancel.lock().unwrap(),
            [true],
            "{query:?}: the Cancel control was queued while the run still took messages"
        );
    }
}

#[tokio::test]
async fn a_cancel_is_queued_even_when_the_messages_cannot_be_closed() {
    let mut f = Fake::new();
    f.table_down = true;
    let (out, logs) = handle_logged(
        request(ME, "POST", &format!("/v1/runs/{RUN}/cancel"), ""),
        &deps(&f),
    )
    .await;
    assert_eq!(out.status, 200, "{}", out.body);
    assert_eq!(
        f.controls.lock().unwrap().len(),
        1,
        "the Cancel is the user's safety action"
    );
    assert!(
        logs.iter().any(|l| l.contains("not closed by the cancel")),
        "{logs:?}"
    );
}

#[tokio::test]
async fn a_cancel_on_a_store_without_a_ledger_still_works() {
    let mut f = Fake::new();
    f.no_ledger = true;
    let (out, logs) = handle_logged(
        request(ME, "POST", &format!("/v1/runs/{RUN}/cancel"), ""),
        &deps(&f),
    )
    .await;
    assert_eq!(out.status, 200);
    assert!(logs.is_empty(), "{logs:?}");
}

#[tokio::test]
async fn the_routes_allow_only_their_methods() {
    let f = Fake::new();
    let msgs = format!("/v1/runs/{RUN}/messages");
    for (method, path) in [
        ("PUT", msgs.clone()),
        ("DELETE", msgs.clone()),
        ("POST", format!("{msgs}/{}", mid(1))),
        ("GET", format!("{msgs}/{}/withdraw", mid(1))),
    ] {
        let (status, v) = call(&f, ME, method, &path, &Value::Null).await;
        assert_eq!(
            (status, code(&v)),
            (405, "method-not-allowed"),
            "{method} {path}"
        );
    }
}

#[tokio::test]
async fn b788_the_refusals_of_a_message_name_the_engine_of_the_run() {
    let f = Fake::new();
    for (engine, name) in [(None, "Cline"), (Some(Engine::OPENCODE), "OpenCode")] {
        let mut run = run_item("active");
        run.engine = engine;
        f.runs.lock().unwrap().insert(RUN.into(), run);
        // Issue 1257: with no Agent item the run's first session is starting; the session that ended is an Agent that stopped.
        f.set_agents(vec![agent("stopped", &["message.next", "message.now"])]);
        let (status, v) = post_message(&f, 1, "x").await;
        assert_eq!((status, code(&v)), (409, "no-live-session"));
        assert_eq!(
            v["message"],
            format!("the run has no live {name} session to take a message")
        );
        // Issue 1257: a `now` message to a run whose first session is starting names the engine too.
        f.set_agents(vec![]);
        let (status, v) = call(
            &f,
            ME,
            "POST",
            &format!("/v1/runs/{RUN}/messages"),
            &json!({"messageId": mid(3), "text": "x", "mode": "now"}),
        )
        .await;
        assert_eq!((status, code(&v)), (409, "no-live-session"));
        let text = v["message"].as_str().unwrap();
        assert!(
            text.contains(&format!("there is no {name} turn to interrupt")),
            "{text}"
        );
        // An agent that registered no message control.
        f.set_agents(vec![agent("running", &[])]);
        let (status, v) = post_message(&f, 2, "x").await;
        assert_eq!(status, 409);
        let text = v["message"].as_str().unwrap();
        assert!(
            text.starts_with(&format!("this run's {name} cannot take messages")),
            "{text}"
        );
    }
}

/// Issue 1247 part B (design (b), the control-api row of "Tests that prove it"): the Agent item run-session writes for a run lists the
/// controls of its image's row (`harness_protocol::image_rows`). A run whose row lists no message control gets 409 `no-message-control`;
/// a run whose row lists them is answered. The refusal is the one control-api always had; what changes is where the list comes from.
#[tokio::test]
async fn i1247_a_run_whose_image_row_lists_no_message_control_is_refused_and_one_whose_row_lists_them_is_not()
 {
    use harness_protocol::image_rows::{ROWS, Row};
    let older = Row {
        protocol: "1.37.0",
        invocation: &[],
        slice: &[],
        request: &[],
        controls: &[],
        features: &[],
        output_pins: false,
    };
    let f = Fake::new();
    f.set_agents(vec![agent("running", older.controls)]);
    let (status, v) = post_message(&f, 1, "x").await;
    assert_eq!((status, code(&v)), (409, "no-message-control"));
    for (n, row) in ROWS.iter().enumerate() {
        let f = Fake::new();
        f.set_agents(vec![agent("running", row.controls)]);
        let id = u32::try_from(n).unwrap() + 2;
        assert_eq!(post_message(&f, id, "x").await.0, 202, "{}", row.protocol);
    }
}

// ---- issue 1281: a message that asks for a model -------------------------------------------------------------------------

/// The stored request of the run: a run on Opus, with the approved list `allowed` (empty: none).
fn store_request(f: &Fake, allowed: &[&str]) {
    let mut b = json!({"prompt": "Fix the parser", "target": {"mode": "s3-only"}, "model": "us.anthropic.claude-opus-5-5"});
    if !allowed.is_empty() {
        b["allowedModels"] = json!(allowed);
    }
    f.objects.lock().unwrap().insert(
        harness_protocol::store::s3::request_key(RUN),
        b.to_string().into_bytes(),
    );
}

async fn ask(f: &Fake, n: u32, model: &str) -> (u16, Value) {
    call(
        f,
        ME,
        "POST",
        &format!("/v1/runs/{RUN}/messages"),
        &json!({"messageId": mid(n), "text": "go on on the other model", "model": model}),
    )
    .await
}

#[tokio::test]
async fn i1281_a_message_for_an_approved_route_puts_the_switch_first_and_is_admitted() {
    let f = Fake::new();
    store_request(
        &f,
        &[
            "us.anthropic.claude-opus-5-5",
            "global.anthropic.claude-sonnet-5-5",
        ],
    );
    let (status, body) = ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await;
    assert_eq!(status, 202, "{body}");
    let controls = f.controls.lock().unwrap().clone();
    assert_eq!(controls.len(), 1, "{controls:?}");
    assert_eq!(controls[0].control_id, mid(1));
    assert_eq!(
        controls[0].control,
        harness_protocol::api::internal::PendingControl::SwitchModel {
            message_id: mid(1),
            model: "global.anthropic.claude-sonnet-5-5".into()
        }
    );
    // The retry of the same message is the same message, and the switch is not put twice in a way that matters: its control id is the
    // message id.
    let (status, _) = ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn i1281_a_message_for_a_model_outside_the_list_is_refused_and_the_ledger_never_sees_it() {
    let f = Fake::new();
    store_request(&f, &["us.anthropic.claude-opus-5-5"]);
    let (status, v) = ask(&f, 1, "us.openai.gpt-6.1-sol").await;
    assert_eq!((status, code(&v)), (422, "model-not-allowed"), "{v}");
    assert_eq!(f.table.stats().committed, 0, "nothing was stored");
    assert!(f.controls.lock().unwrap().is_empty());
}

/// A message that asks for a model while a question waits is refused with 409 `question-open`, and the switch is not put either: no
/// control may change the model for a message the service refused.
#[tokio::test]
async fn i1281_a_refused_message_puts_no_switch() {
    let f = Fake::new();
    store_request(&f, &[]);
    f.events.lock().unwrap().push(question(true));
    let (status, v) = ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await;
    assert_eq!((status, code(&v)), (409, "question-open"), "{v}");
    assert!(
        f.controls.lock().unwrap().is_empty(),
        "a refused message left a switch: {:?}",
        f.controls.lock().unwrap()
    );
}

// ---- second review of issue 1281: a switch only for a message the ledger admitted ----------------------------------

/// The `switchModel` controls of the run that worker-api can still hand out (none taken back), in the order they were put.
fn switches(f: &Fake) -> Vec<(String, String)> {
    f.controls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.delivered_at.is_none())
        .filter_map(|c| match &c.control {
            harness_protocol::api::internal::PendingControl::SwitchModel { message_id, model } => {
                Some((message_id.clone(), model.clone()))
            }
            _ => None,
        })
        .collect()
}

/// Finding 1: the ledger refuses the message (here the twenty-first waiting message, 409 `too-many-pending`); the user is told it was
/// refused, so no switch may be left for agentd to apply at its next prompt.
#[tokio::test]
async fn dnew_r45bfix_a_message_the_ledger_refuses_leaves_no_switch() {
    let f = Fake::new();
    store_request(&f, &[]);
    for n in 1..=20u32 {
        f.clock.set(T0 + i64::from(n / 5) * 60);
        assert_eq!(post_message(&f, n, "m").await.0, 202, "message {n}");
    }
    let (status, v) = ask(&f, 21, "global.anthropic.claude-sonnet-5-5").await;
    assert_eq!((status, code(&v)), (409, "too-many-pending"), "{v}");
    assert!(
        switches(&f).is_empty(),
        "a message the ledger refused left a switch: {:?}",
        switches(&f)
    );
}

/// Finding 1, the retry: the admission failed with 503 (the message was not stored), and the user sends the same message id again with
/// another model. The run must get the model of the message the ledger admitted, and only that one.
#[tokio::test]
async fn dnew_r45bfix_a_retry_after_a_503_with_another_model_switches_to_the_model_admitted() {
    let mut f = Fake::new();
    store_request(&f, &[]);
    f.admit_down = true;
    let (status, v) = ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await;
    assert_eq!(status, 503, "{v}");
    assert!(
        switches(&f).is_empty(),
        "a message the ledger did not store left a switch: {:?}",
        switches(&f)
    );
    f.admit_down = false;
    let (status, v) = ask(&f, 1, "global.anthropic.claude-opus-5-5").await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(
        switches(&f),
        [(mid(1), "global.anthropic.claude-opus-5-5".to_string())],
        "the run switches to the model of the admitted message"
    );
}

/// Finding 1, the other order: the put of the switch failed. The answer is 503 with words that say a retry of the same id is safe; the
/// ledger was not asked, so that retry is a new message (202 accepted) that puts the switch first.
#[tokio::test]
async fn dnew_r45bfix_a_switch_whose_put_failed_is_put_by_the_retry_of_the_same_message() {
    let mut f = Fake::new();
    store_request(&f, &[]);
    f.switch_down = true;
    let (status, v) = ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await;
    assert_eq!(status, 503, "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap_or_default()
            .contains("same message id"),
        "{v}"
    );
    f.switch_down = false;
    let (status, v) = ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await;
    assert_eq!(
        (status, v["outcome"].as_str()),
        (202, Some("accepted")),
        "{v}"
    );
    assert_eq!(
        switches(&f),
        [(mid(1), "global.anthropic.claude-sonnet-5-5".to_string())]
    );
}

// ---- second review of issue 1281, finding 1: the switch is stored before the message, so it is in agentd's hands first ----

/// A switch stored after the admission can miss the batch that hands out the message's notice, and agentd claims the message before its
/// switch exists. The switch is stored before the ledger admits the message, as at the base of the feature: worker-api reads the notices
/// before it takes the controls in one events answer, so the batch that first holds the notice holds the switch, or an earlier one did.
#[tokio::test]
async fn dnew_r45bfixfix_the_switch_is_stored_before_the_ledger_admits_its_message() {
    let f = Fake::new();
    store_request(&f, &[]);
    let (status, v) = ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(
        switches(&f),
        [(mid(1), "global.anthropic.claude-sonnet-5-5".to_string())]
    );
    assert_eq!(
        *f.admitted_at_switch.lock().unwrap(),
        [false],
        "the switch was stored after the ledger admitted its message"
    );
}

/// Second review of issue 1281: a message the ledger refuses (here the twenty-first waiting message, 409 `too-many-pending`) has the switch
/// stored before the admission taken back, so agentd never gets it.
#[tokio::test]
async fn dnew_r45bfixfix_the_switch_of_a_message_the_ledger_refuses_is_taken_back() {
    let f = Fake::new();
    store_request(&f, &[]);
    for n in 1..=20u32 {
        f.clock.set(T0 + i64::from(n / 5) * 60);
        assert_eq!(post_message(&f, n, "m").await.0, 202, "message {n}");
    }
    let (status, v) = ask(&f, 21, "global.anthropic.claude-sonnet-5-5").await;
    assert_eq!((status, code(&v)), (409, "too-many-pending"), "{v}");
    assert_eq!(
        *f.admitted_at_switch.lock().unwrap(),
        [false],
        "the switch was stored first"
    );
    assert!(
        switches(&f).is_empty(),
        "the switch was not taken back: {:?}",
        switches(&f)
    );
}

/// Second review of issue 1281: the admission failed (503, the message was not stored) after its switch was stored; the retry of the same
/// id with another model replaces that switch with the model of the message the ledger admits, and leaves one switch.
#[tokio::test]
async fn dnew_r45bfixfix_a_retry_with_another_model_replaces_the_switch_an_earlier_attempt_stored()
{
    let mut f = Fake::new();
    store_request(&f, &[]);
    f.admit_down = true;
    assert_eq!(
        ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await.0,
        503
    );
    f.admit_down = false;
    let (status, v) = ask(&f, 1, "global.anthropic.claude-opus-5-5").await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(
        switches(&f),
        [(mid(1), "global.anthropic.claude-opus-5-5".to_string())]
    );
}

/// Issue 1281: the ledger applied the admission and its answer was lost (503); control-api reads the message back and keeps the switch
/// stored before it. The retry of the same id is answered as already accepted and puts the switch again, which leaves one switch.
#[tokio::test]
async fn dnew_r45bfixfix_a_switch_taken_back_after_a_lost_admission_is_handed_out_by_the_retry() {
    let mut f = Fake::new();
    store_request(&f, &[]);
    f.admit_lost = true;
    assert_eq!(
        ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await.0,
        503
    );
    assert_eq!(
        switches(&f),
        [(mid(1), "global.anthropic.claude-sonnet-5-5".to_string())],
        "the switch of an admission whose answer was lost is kept"
    );
    f.admit_lost = false;
    let (status, v) = ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await;
    assert_eq!(
        (status, v["outcome"].as_str()),
        (200, Some("already-accepted")),
        "{v}"
    );
    assert_eq!(
        switches(&f),
        [(mid(1), "global.anthropic.claude-sonnet-5-5".to_string())],
        "the admitted message's switch is handed out again"
    );
}

// ---- second review of issue 1281, finding 5: a run on a worker that cannot switch models --------------------------

/// A run whose worker image predates protocol 1.86.0 would set the switch aside and keep its model, so control-api refuses a message that
/// names a model in one sentence and stores nothing: no message, no switch.
#[tokio::test]
async fn dnew_r45bfix_a_model_message_to_a_run_on_an_older_worker_is_refused_in_one_sentence() {
    let mut f = Fake::new();
    store_request(&f, &[]);
    f.image_protocol = Some("1.85.0".into());
    let (status, v) = ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await;
    assert_eq!((status, code(&v)), (409, "no-model-switch"), "{v}");
    let words = v["message"].as_str().unwrap_or_default();
    assert_eq!(
        words,
        harness_protocol::model_choice::older_worker_switch_sentence("Cline")
    );
    assert_eq!(f.table.stats().committed, 0, "nothing was stored");
    assert!(switches(&f).is_empty());
    // The same run takes a message that names no model, as before.
    assert_eq!(post_message(&f, 2, "go on").await.0, 202);
}

/// The guard of the refusal: a run on an image of 1.86.0 or later, or one whose image protocol was never recorded (a stage before the
/// record, read as this build), takes the message and its switch; a failed read of the record is a 503 that stores nothing.
#[tokio::test]
async fn dnew_r45bfix_a_model_message_to_a_run_on_a_worker_that_switches_is_admitted() {
    for image in [Some("1.86.0"), None] {
        let mut f = Fake::new();
        store_request(&f, &[]);
        f.image_protocol = image.map(str::to_string);
        let (status, v) = ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await;
        assert_eq!(status, 202, "{image:?}: {v}");
        assert_eq!(switches(&f).len(), 1, "{image:?}");
    }
    let mut f = Fake::new();
    store_request(&f, &[]);
    f.image_protocol_down = true;
    let (status, v) = ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await;
    assert_eq!(status, 503, "{v}");
    assert_eq!(f.table.stats().committed, 0);
    assert!(switches(&f).is_empty());
}

// ---- review of issue 1281, finding 7: a finished run answers that it is finished, before the worker check ---------------------------

/// A finished run whose worker image predates the switch: a message that names a model is refused as for any finished run (409
/// `run-finished`), not with the older-worker sentence, whose advice (send it again without `--model`) would only meet `run-finished`.
#[tokio::test]
async fn dnew_r45bfixfixfix_a_model_message_to_a_finished_run_on_an_older_worker_says_the_run_is_finished()
 {
    for status in ["complete", "cleared"] {
        let mut f = Fake::new();
        store_request(&f, &[]);
        f.image_protocol = Some("1.85.0".into());
        f.set_status(status);
        let (got, v) = ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await;
        assert_eq!((got, code(&v)), (409, "run-finished"), "{status}: {v}");
        assert_eq!(f.table.stats().committed, 0, "{status}: nothing was stored");
        assert!(f.controls.lock().unwrap().is_empty(), "{status}");
    }
}

/// Issue 1281: a message the ledger refuses whose switch cannot be taken back keeps its refusal (the user is told the ledger's words) and
/// the failed take-back is logged; agentd never gets a notice of that message, so the switch left behind never switches the run.
#[tokio::test]
async fn dnew_r45bfixfixfix_a_take_back_that_fails_is_logged_and_the_refusal_stands() {
    let mut f = Fake::new();
    store_request(&f, &[]);
    for n in 1..=20u32 {
        f.clock.set(T0 + i64::from(n / 5) * 60);
        assert_eq!(post_message(&f, n, "m").await.0, 202, "message {n}");
    }
    f.retire_down = true;
    let (out, logs) = handle_logged(
        request(
            ME,
            "POST",
            &format!("/v1/runs/{RUN}/messages"),
            &json!({"messageId": mid(21), "text": "go on on the other model", "model": "global.anthropic.claude-sonnet-5-5"})
                .to_string(),
        ),
        &deps(&f),
    )
    .await;
    let v: Value = serde_json::from_str(&out.body).unwrap();
    assert_eq!((out.status, code(&v)), (409, "too-many-pending"), "{v}");
    assert!(
        logs.iter().any(
            |l| l.contains(&format!("switch of refused message {}", mid(21)))
                && l.contains("not taken back")
        ),
        "{logs:?}"
    );
}

// ---- issue 1281: a 503 keeps what the ledger may hold, and a switch that is not stored stores no message ------

/// The ledger applied the admission and its answer was lost (503): the message is stored, so its switch, stored before the admission, is
/// kept for worker-api to hand out. Taking it back would let agentd claim the message without its switch until a retry put it again.
#[tokio::test]
async fn dnew_r45bfixfixfixfix_a_switch_whose_admission_answer_was_lost_is_kept() {
    let mut f = Fake::new();
    store_request(&f, &[]);
    f.admit_lost = true;
    let (status, v) = ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await;
    assert_eq!(status, 503, "{v}");
    assert!(
        f.ledger()
            .get_message(RUN, &mid(1))
            .await
            .unwrap()
            .is_some(),
        "the ledger holds the message"
    );
    assert_eq!(
        switches(&f),
        [(mid(1), "global.anthropic.claude-sonnet-5-5".to_string())],
        "the switch of a stored message was taken back"
    );
}

/// The admission answered 503 and the read that would tell whether the ledger stored the message fails too: the switch is kept, because
/// agentd applies a switch only before the prompt of its own message, so a switch of a message that was never stored never switches.
#[tokio::test]
async fn dnew_r45bfixfixfixfix_a_lost_admission_whose_read_back_fails_keeps_the_switch() {
    let mut f = Fake::new();
    store_request(&f, &[]);
    f.admit_lost_then_down = true;
    let (out, logs) = handle_logged(
        request(
            ME,
            "POST",
            &format!("/v1/runs/{RUN}/messages"),
            &json!({"messageId": mid(1), "text": "go on on the other model", "model": "global.anthropic.claude-sonnet-5-5"})
                .to_string(),
        ),
        &deps(&f),
    )
    .await;
    assert_eq!(out.status, 503, "{}", out.body);
    assert_eq!(
        switches(&f),
        [(mid(1), "global.anthropic.claude-sonnet-5-5".to_string())],
        "a switch whose message may be stored was taken back"
    );
    assert!(
        logs.iter()
            .any(|l| l.contains(&format!("switch of message {} kept", mid(1)))),
        "{logs:?}"
    );
}

/// The put of the switch fails: the answer is 503 and the ledger stores nothing, so the message cannot go out on the old model while ham
/// says the run did not take it, and the retry of the same id is a new message (202 accepted) that stores its switch first.
#[tokio::test]
async fn dnew_r45bfixfixfixfix_a_switch_whose_put_failed_stores_no_message() {
    let mut f = Fake::new();
    store_request(&f, &[]);
    f.switch_down = true;
    let (out, logs) = handle_logged(
        request(
            ME,
            "POST",
            &format!("/v1/runs/{RUN}/messages"),
            &json!({"messageId": mid(1), "text": "go on on the other model", "model": "global.anthropic.claude-sonnet-5-5"})
                .to_string(),
        ),
        &deps(&f),
    )
    .await;
    assert_eq!(out.status, 503, "{}", out.body);
    assert!(
        logs.iter()
            .any(|l| l.contains(&format!("switch of message {}", mid(1)))
                && l.contains("not admitted")),
        "{logs:?}"
    );
    assert_eq!(
        f.ledger().get_message(RUN, &mid(1)).await.unwrap(),
        None,
        "the ledger admitted a message whose switch was not stored"
    );
    assert_eq!(f.table.stats().committed, 0, "nothing was stored");
    f.switch_down = false;
    let (status, v) = ask(&f, 1, "global.anthropic.claude-sonnet-5-5").await;
    assert_eq!(
        (status, v["outcome"].as_str()),
        (202, Some("accepted")),
        "{v}"
    );
    assert_eq!(
        *f.admitted_at_switch.lock().unwrap(),
        [false],
        "the switch of the retry was stored before its admission"
    );
}

// ---- issue 1393: a message that brings in a branch of the run's own repository ------------------------------------------------

/// A run of `ME` on `cc:hamh-e2e-hamh`.
fn repo_run() -> RunItem {
    serde_json::from_value(json!({
        "runId": RUN, "ownerPrincipalArn": ME, "promptSha256": "cd".repeat(32),
        "target": {"mode": "repo", "repo": "cc:hamh-e2e-hamh"}, "status": "active", "phase": "green",
        "enginePolicyVersion": 0, "createdAt": "2026-10-16T13:00:00Z", "version": 3
    }))
    .unwrap()
}

fn branch_fake() -> Fake {
    let f = Fake::new();
    f.runs.lock().unwrap().insert(RUN.into(), repo_run());
    f.set_agents(vec![agent(
        "running",
        &["message.next", "message.now", "message.fetch-branch"],
    )]);
    f
}

async fn send_branch(f: &Fake, n: u32, branch: &str) -> (u16, Value) {
    call(
        f,
        ME,
        "POST",
        &format!("/v1/runs/{RUN}/messages"),
        &json!({"messageId": mid(n), "text": "merge origin/feature into the work", "fetchBranch": branch}),
    )
    .await
}

#[tokio::test]
async fn i1393_a_message_with_a_branch_is_staged_and_stored_with_the_staged_branch() {
    let f = branch_fake();
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(
        *f.gateway_calls.lock().unwrap(),
        vec![format!("fetch_branch {RUN} {} feature", mid(1))]
    );
    let item = f
        .ledger()
        .message_item(RUN, &mid(1))
        .await
        .unwrap()
        .unwrap();
    let staged = item
        .fetch_branch
        .expect("the stored message names the staged branch");
    assert_eq!(staged.branch, "feature");
    assert_eq!(staged.git_ref, "refs/heads/feature");
    assert_eq!(
        staged.key,
        format!("runs/{RUN}/input/fetch/m-{}.bundle", mid(1))
    );
    // A retry of the same id is the stored message, and the branch is not staged again.
    let (status, _) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 200);
    assert_eq!(f.gateway_calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn i1393_a_branch_the_repository_does_not_hold_is_refused_and_nothing_is_stored() {
    let f = branch_fake();
    let (status, v) = send_branch(&f, 1, "release/2").await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(
        v["message"], "--fetch-branch release/2: release/2 does not exist in cc:hamh-e2e-hamh",
        "{v}"
    );
    assert!(
        f.ledger()
            .message_item(RUN, &mid(1))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn i1393_a_branch_to_a_run_that_is_no_cc_run_is_refused_in_one_sentence() {
    let f = Fake::new();
    f.set_agents(vec![agent(
        "running",
        &["message.next", "message.now", "message.fetch-branch"],
    )]);
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 422, "{v}");
    assert!(v["message"].as_str().unwrap().contains("cc:"), "{v}");
    assert!(f.gateway_calls.lock().unwrap().is_empty());
    assert!(
        f.ledger()
            .message_item(RUN, &mid(1))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn i1393_a_branch_to_an_agent_without_the_control_names_the_older_worker_and_a_follow_on_run()
{
    let f = branch_fake();
    f.set_agents(vec![agent("running", &["message.next", "message.now"])]);
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 409, "{v}");
    assert_eq!(code(&v), "no-message-control", "{v}");
    let m = v["message"].as_str().unwrap();
    assert!(m.contains("older") && m.contains("--fetch-branch"), "{m}");
    assert!(f.gateway_calls.lock().unwrap().is_empty());
    assert!(
        f.ledger()
            .message_item(RUN, &mid(1))
            .await
            .unwrap()
            .is_none()
    );
}

/// A message that brought in a branch and is held after a session change is confirmed by a new message (the TUI's `x`,
/// `ham_core::messages::confirmation`), which repeats the text and the mode and names no branch: the message view carries none. The
/// confirmation still brings the branch in: the stage stages the original's branch again for the new id, and the new message is stored
/// with it; nothing of the branch is lost when the original is superseded.
#[tokio::test]
async fn i1393_a_confirmation_of_a_held_message_with_a_branch_brings_the_branch_in_again() {
    let f = branch_fake();
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 202, "{v}");
    ledger.report_session(RUN, GEN, "sess-2", 2).await.unwrap();
    let confirm = json!({"messageId": mid(2), "text": "merge origin/feature into the work",
        "confirms": {"messageId": mid(1), "epoch": "sess-2"}});
    let (status, v) = call(
        &f,
        ME,
        "POST",
        &format!("/v1/runs/{RUN}/messages"),
        &confirm,
    )
    .await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(v["message"]["confirms"], mid(1), "{v}");
    assert_eq!(
        *f.gateway_calls.lock().unwrap(),
        vec![
            format!("fetch_branch {RUN} {} feature", mid(1)),
            format!("fetch_branch {RUN} {} feature", mid(2)),
        ],
        "the original's branch is staged again for the confirmation"
    );
    let staged = ledger
        .message_item(RUN, &mid(2))
        .await
        .unwrap()
        .unwrap()
        .fetch_branch
        .expect("the confirmation is stored with the original's branch");
    assert_eq!(staged.branch, "feature");
    assert_eq!(
        staged.key,
        format!("runs/{RUN}/input/fetch/m-{}.bundle", mid(2))
    );
    assert_eq!(v["fetchBranch"]["branch"], "feature", "{v}");
    // A retry of the confirmation is the stored message, names the branch stored with it, and stages nothing again.
    let (status, v) = call(
        &f,
        ME,
        "POST",
        &format!("/v1/runs/{RUN}/messages"),
        &confirm,
    )
    .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["fetchBranch"]["branch"], "feature", "{v}");
    assert_eq!(f.gateway_calls.lock().unwrap().len(), 2);
    // A confirmation of a message without a branch stages nothing.
    let f = branch_fake();
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    post_message(&f, 1, "carry on").await;
    ledger.report_session(RUN, GEN, "sess-2", 2).await.unwrap();
    let confirm = json!({"messageId": mid(2), "text": "carry on",
        "confirms": {"messageId": mid(1), "epoch": "sess-2"}});
    let (status, v) = call(
        &f,
        ME,
        "POST",
        &format!("/v1/runs/{RUN}/messages"),
        &confirm,
    )
    .await;
    assert_eq!(status, 202, "{v}");
    assert!(f.gateway_calls.lock().unwrap().is_empty());
    assert!(v.get("fetchBranch").is_none(), "{v}");
}

/// A run whose first session has not started has no Agent item to say what its worker takes, so a `--next` message that brings in a
/// branch is judged by the image the run is recorded on (`imageProtocol`): one whose image row lacks `message.fetch-branch` would send the
/// text alone, so it is refused with the older-worker sentence and nothing is staged or stored. A run on an image that takes it, or on no
/// recorded image (this build's), takes the message.
#[tokio::test]
async fn i1393_a_branch_before_the_first_session_is_judged_by_the_runs_image() {
    let mut f = branch_fake();
    f.set_agents(vec![]);
    f.image_protocol = Some("1.89.0".into());
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 409, "{v}");
    assert_eq!(code(&v), "no-message-control", "{v}");
    let m = v["message"].as_str().unwrap();
    assert!(m.contains("older") && m.contains("--fetch-branch"), "{m}");
    assert!(f.gateway_calls.lock().unwrap().is_empty());
    assert!(
        f.ledger()
            .message_item(RUN, &mid(1))
            .await
            .unwrap()
            .is_none()
    );
    for image in [Some("1.90.0"), None] {
        let mut f = branch_fake();
        f.set_agents(vec![]);
        f.image_protocol = image.map(str::to_string);
        let (status, v) = send_branch(&f, 1, "feature").await;
        assert_eq!(status, 202, "{image:?}: {v}");
        assert_eq!(f.gateway_calls.lock().unwrap().len(), 1, "{image:?}");
    }
    // A message without a branch to the same older run is stored as before.
    let mut f = branch_fake();
    f.set_agents(vec![]);
    f.image_protocol = Some("1.89.0".into());
    assert_eq!(post_message(&f, 2, "go on").await.0, 202);
}

/// Issue 1393: a confirmation that names no branch brings in the branch stored with the message it confirms, so the run's
/// current Agent is held to `message.fetch-branch` for it as for a message that names the branch itself. A held message with a branch,
/// confirmed after the session moved to an Agent that lacks the control, is refused with the older-worker sentence; nothing is staged
/// and the confirmation is not stored. A confirmation of a message without a branch to the same Agent is stored as before.
#[tokio::test]
async fn int_p190_566fix_a_confirmation_that_inherits_a_branch_is_held_to_the_agents_control() {
    let f = branch_fake();
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 202, "{v}");
    let staged_before = f.gateway_calls.lock().unwrap().len();
    ledger.report_session(RUN, GEN, "sess-2", 2).await.unwrap();
    // The new session's worker is older: it takes messages, and no branch.
    f.set_agents(vec![agent("running", &["message.next", "message.now"])]);
    let confirm = json!({"messageId": mid(2), "text": "merge origin/feature into the work",
        "confirms": {"messageId": mid(1), "epoch": "sess-2"}});
    let (status, v) = call(
        &f,
        ME,
        "POST",
        &format!("/v1/runs/{RUN}/messages"),
        &confirm,
    )
    .await;
    assert_eq!(status, 409, "{v}");
    assert_eq!(code(&v), "no-message-control", "{v}");
    let m = v["message"].as_str().unwrap();
    assert!(m.contains("older") && m.contains("--fetch-branch"), "{m}");
    assert_eq!(
        f.gateway_calls.lock().unwrap().len(),
        staged_before,
        "nothing is staged for the refused confirmation"
    );
    assert!(
        ledger.message_item(RUN, &mid(2)).await.unwrap().is_none(),
        "the confirmation is not stored"
    );
    // TRIGGER ABSENT: a confirmation of a message without a branch to the same Agent is stored.
    let f = branch_fake();
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    post_message(&f, 1, "carry on").await;
    ledger.report_session(RUN, GEN, "sess-2", 2).await.unwrap();
    f.set_agents(vec![agent("running", &["message.next", "message.now"])]);
    let confirm = json!({"messageId": mid(2), "text": "carry on",
        "confirms": {"messageId": mid(1), "epoch": "sess-2"}});
    let (status, v) = call(
        &f,
        ME,
        "POST",
        &format!("/v1/runs/{RUN}/messages"),
        &confirm,
    )
    .await;
    assert_eq!(status, 202, "{v}");
}

// ---- Protocol 1.90.0 (issue 1393): the stage of a message's branch off the request path ----------------

const BASE: &str = "0123456789abcdef0123456789abcdef01234567";

fn async_fake() -> Fake {
    let mut f = branch_fake();
    f.stage_async = true;
    f.base_sha = Some(BASE.into());
    f
}

/// The answer comes at once, whatever the stage itself takes: 202 with the stage pending, and the message is stored with it in one
/// write keyed by its message id. The stage is asked once, with the run's base, which the bundle leaves out.
#[tokio::test]
async fn int_p190_566fix_the_answer_does_not_wait_on_the_stage_and_the_message_is_stored_pending() {
    let mut f = async_fake();
    f.stage_takes = Duration::from_secs(60);
    let t0 = std::time::Instant::now();
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
    assert_eq!(status, 202, "{v}");
    let key = format!("runs/{RUN}/input/fetch/m-{}.bundle", mid(1));
    assert_eq!(
        v["fetchStage"],
        json!({"branch": "feature", "key": key, "state": "pending"}),
        "{v}"
    );
    assert_eq!(v["message"]["fetchStage"]["state"], "pending", "{v}");
    assert!(v.get("fetchBranch").is_none(), "nothing is staged yet: {v}");
    assert_eq!(
        *f.gateway_calls.lock().unwrap(),
        vec![format!(
            "stage_message_branch {RUN} {} feature {BASE}",
            mid(1)
        )]
    );
    let item = f
        .ledger()
        .message_item(RUN, &mid(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        item.fetch_stage.unwrap().state,
        harness_protocol::messages::FetchStageState::Pending
    );
    assert_eq!(item.fetch_branch, None);
}

/// The same id with the same body answers the stored state (200, still pending) and asks for no second stage; a different body under the
/// same id keeps the id-reuse answer.
#[tokio::test]
async fn int_p190_566fix_a_duplicate_id_answers_the_stored_stage_and_stages_once() {
    let f = async_fake();
    f.ledger()
        .report_session(RUN, GEN, "sess-1", 1)
        .await
        .unwrap();
    assert_eq!(send_branch(&f, 1, "feature").await.0, 202);
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["outcome"], "already-accepted", "{v}");
    assert_eq!(v["fetchStage"]["state"], "pending", "{v}");
    assert_eq!(
        f.gateway_calls.lock().unwrap().len(),
        1,
        "one stage per message id"
    );
    let (status, v) = call(
        &f,
        ME,
        "POST",
        &format!("/v1/runs/{RUN}/messages"),
        &json!({"messageId": mid(1), "text": "another text", "fetchBranch": "feature"}),
    )
    .await;
    assert_eq!(status, 409, "{v}");
    assert_eq!(code(&v), "idempotency-conflict", "{v}");
    assert_eq!(f.gateway_calls.lock().unwrap().len(), 1);
    // Delivered once: agentd's claim takes the one message with its stage, and a second claim finds nothing more.
    let ledger = f.ledger();
    match ledger
        .claim(RUN, GEN, "sess-1", None, 3, false)
        .await
        .unwrap()
    {
        harness_protocol::messages::ClaimResponse::Claimed { messages, .. } => {
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].message_id, mid(1));
            assert_eq!(
                messages[0].fetch_stage.as_ref().unwrap().state,
                harness_protocol::messages::FetchStageState::Pending
            );
        }
        other => panic!("{other:?}"),
    }
    // The same agentd asking again gets the message it holds marked redelivered (it is never a second delivery); once its outcome is
    // posted, nothing is left to claim.
    match ledger
        .claim(RUN, GEN, "sess-1", None, 3, false)
        .await
        .unwrap()
    {
        harness_protocol::messages::ClaimResponse::Claimed {
            messages,
            redelivered,
        } => {
            assert!(redelivered);
            assert_eq!(messages.len(), 1);
        }
        other => panic!("{other:?}"),
    }
    ledger
        .outcome(
            RUN,
            GEN,
            "sess-1",
            &mid(1),
            1,
            &harness_protocol::messages::MessageOutcome::Submitted { turn: 2 },
        )
        .await
        .unwrap();
    assert!(matches!(
        ledger
            .claim(RUN, GEN, "sess-1", None, 3, false)
            .await
            .unwrap(),
        harness_protocol::messages::ClaimResponse::Nothing { .. }
    ));
}

/// A branch the repository does not hold is still refused 422 in the gateway's words, and nothing is stored; the 409 of an Agent without
/// the control comes before any stage is asked for.
#[tokio::test]
async fn int_p190_566fix_a_missing_branch_and_an_older_worker_keep_their_answers_and_store_nothing()
{
    let f = async_fake();
    let (status, v) = send_branch(&f, 1, "release/2").await;
    assert_eq!(status, 422, "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("release/2 does not exist"),
        "{v}"
    );
    assert!(
        f.ledger()
            .message_item(RUN, &mid(1))
            .await
            .unwrap()
            .is_none()
    );
    let f = async_fake();
    f.set_agents(vec![agent("running", &["message.next", "message.now"])]);
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 409, "{v}");
    assert!(f.gateway_calls.lock().unwrap().is_empty());
    assert!(
        f.ledger()
            .message_item(RUN, &mid(1))
            .await
            .unwrap()
            .is_none()
    );
}

/// The on-failure path: an invoke Lambda does not take stores the message with its stage failed and one sentence, so its text still
/// reaches the session with that sentence (agentd says it before the text).
#[tokio::test]
async fn int_p190_566fix_a_stage_that_cannot_be_asked_for_is_stored_failed_and_the_text_still_goes()
{
    let mut f = async_fake();
    f.stage_down = true;
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(v["fetchStage"]["state"], "failed", "{v}");
    let detail = v["fetchStage"]["detail"].as_str().unwrap();
    assert!(
        detail.contains("could not be asked to stage it"),
        "{detail}"
    );
    assert!(
        !detail.contains("TooManyRequests"),
        "the service's words stay in the log: {detail}"
    );
    let item = f
        .ledger()
        .message_item(RUN, &mid(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(item.text, "merge origin/feature into the work");
    assert_eq!(
        item.fetch_stage.unwrap().state,
        harness_protocol::messages::FetchStageState::Failed
    );
}

/// A run whose first session names no start commit asks for the stage with no base (the bundle then holds the whole history); a
/// confirmation of a message whose branch is staged off the request path stages it again for its own id.
#[tokio::test]
async fn int_p190_566fix_no_base_asks_with_none_and_a_confirmation_restages_the_pending_branch() {
    let mut f = async_fake();
    f.base_sha = None;
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    assert_eq!(send_branch(&f, 1, "feature").await.0, 202);
    ledger.report_session(RUN, GEN, "sess-2", 2).await.unwrap();
    let confirm = json!({"messageId": mid(2), "text": "merge origin/feature into the work",
        "confirms": {"messageId": mid(1), "epoch": "sess-2"}});
    let (status, v) = call(
        &f,
        ME,
        "POST",
        &format!("/v1/runs/{RUN}/messages"),
        &confirm,
    )
    .await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(v["fetchStage"]["branch"], "feature", "{v}");
    assert_eq!(
        *f.gateway_calls.lock().unwrap(),
        vec![
            format!("stage_message_branch {RUN} {} feature -", mid(1)),
            format!("stage_message_branch {RUN} {} feature -", mid(2)),
        ]
    );
}

/// The refusals of a message that brings in a branch that no test reached: a run of no `cc:` repository (422 `no-branch-to-fetch`), a
/// held run whose image cannot be read (503, nothing stored), a message the ledger cannot look up (503 before anything is staged), and a
/// stage that names no repo-gateway at all (the on-failure path: stored failed with the sentence that names it).
#[tokio::test]
async fn int_p190_566fix_the_refusals_of_a_branch_message_say_why_and_store_nothing() {
    // No cc: repository.
    let f = Fake::new();
    f.set_agents(vec![agent(
        "running",
        &["message.next", "message.now", "message.fetch-branch"],
    )]);
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(code(&v), "no-branch-to-fetch", "{v}");
    // A held run whose image read fails.
    let mut f = branch_fake();
    f.set_agents(vec![]);
    f.image_protocol_down = true;
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 503, "{v}");
    assert!(
        f.ledger()
            .message_item(RUN, &mid(1))
            .await
            .unwrap()
            .is_none()
    );
    // The ledger cannot be read: 503, and nothing is staged.
    let mut f = async_fake();
    f.table_down = true;
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 503, "{v}");
    assert!(f.gateway_calls.lock().unwrap().is_empty());
    // No repo-gateway: the stage names it and the text still goes.
    let f = branch_fake();
    let x = NoGateway(&f);
    let out = handle(
        request(
            ME,
            "POST",
            &format!("/v1/runs/{RUN}/messages"),
            &json!({"messageId": mid(1), "text": "merge", "fetchBranch": "feature"}).to_string(),
        ),
        &Deps {
            store: &f,
            blobs: &f,
            execution: x,
            account: deps(&f).account,
            operators: vec![],
            controllers: vec![],
            repo_names: Default::default(),
            default_model: None,
            default_engine: None,
            opencode_default_model: None,
            workflow_files: false,
            test_authority: false,
        },
    )
    .await;
    let v: Value = serde_json::from_str(&out.body).unwrap();
    assert_eq!(out.status, 202, "{v}");
    assert_eq!(v["fetchStage"]["state"], "failed", "{v}");
    assert!(
        v["fetchStage"]["detail"]
            .as_str()
            .unwrap()
            .contains("names no repo-gateway"),
        "{v}"
    );
}

/// Protocol 1.90.0 (issue 1393): the Lambda's client stages a branch off the request path, so the confirmed message holds a pending
/// `fetchStage` and no staged branch. A confirmation of it still inherits that branch and is held to the Agent's `message.fetch-branch`:
/// an Agent without the control refuses it with the older-worker sentence, stages nothing and stores nothing.
#[tokio::test]
async fn int_p190_566fix_a_confirmation_of_a_pending_stage_is_held_to_the_agents_control() {
    let f = async_fake();
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(v["fetchStage"]["state"], "pending", "{v}");
    let staged_before = f.gateway_calls.lock().unwrap().len();
    ledger.report_session(RUN, GEN, "sess-2", 2).await.unwrap();
    f.set_agents(vec![agent("running", &["message.next", "message.now"])]);
    let confirm = json!({"messageId": mid(2), "text": "merge origin/feature into the work",
        "confirms": {"messageId": mid(1), "epoch": "sess-2"}});
    let (status, v) = call(
        &f,
        ME,
        "POST",
        &format!("/v1/runs/{RUN}/messages"),
        &confirm,
    )
    .await;
    assert_eq!(status, 409, "{v}");
    assert_eq!(code(&v), "no-message-control", "{v}");
    assert!(
        v["message"].as_str().unwrap().contains("--fetch-branch"),
        "{v}"
    );
    assert_eq!(f.gateway_calls.lock().unwrap().len(), staged_before);
    assert!(ledger.message_item(RUN, &mid(2)).await.unwrap().is_none());
}

/// A confirmation whose inherited branch cannot be looked up (the ledger stopped answering) is answered 503 before any check reads a
/// branch: nothing is staged and nothing is stored.
#[tokio::test]
async fn int_p190_566fix_a_confirmation_whose_branch_cannot_be_read_is_503_and_stages_nothing() {
    let f = async_fake();
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    assert_eq!(send_branch(&f, 1, "feature").await.0, 202);
    let staged_before = f.gateway_calls.lock().unwrap().len();
    ledger.report_session(RUN, GEN, "sess-2", 2).await.unwrap();
    f.lookups_down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let confirm = json!({"messageId": mid(2), "text": "merge origin/feature into the work",
        "confirms": {"messageId": mid(1), "epoch": "sess-2"}});
    let (status, v) = call(
        &f,
        ME,
        "POST",
        &format!("/v1/runs/{RUN}/messages"),
        &confirm,
    )
    .await;
    assert_eq!(status, 503, "{v}");
    assert_eq!(f.gateway_calls.lock().unwrap().len(), staged_before);
    assert!(ledger.message_item(RUN, &mid(2)).await.unwrap().is_none());
}

/// An execution client with no repo-gateway: every call but the stage is the fake's.
struct NoGateway<'a>(&'a Fake);

impl Execution for NoGateway<'_> {
    async fn start(&self, n: &str, i: &Value) -> Result<(), StoreError> {
        self.0.start(n, i).await
    }
    async fn deployment(&self) -> Result<DeployedAs, StoreError> {
        Ok(DeployedAs::default())
    }
    async fn stop(&self, n: &str, c: &str) -> Result<(), StoreError> {
        self.0.stop(n, c).await
    }
}

/// Issue 1393: a read of the branch's ref that fails stored nothing and a retry is safe, so the answer is
/// 503 and no message is stored (a retry with the same id then stages it). Only an invoke of the stage that was refused keeps the message
/// with its stage failed (the test above).
#[tokio::test]
async fn int_p190_566fixfix_a_read_of_the_branch_that_fails_is_503_and_stores_nothing() {
    let mut f = async_fake();
    f.read_down = true;
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 503, "{v}");
    assert!(
        f.ledger()
            .message_item(RUN, &mid(1))
            .await
            .unwrap()
            .is_none(),
        "nothing is stored, so the same id may be sent again"
    );
    // The retry with the same id, once the gateway answers, is accepted and staged.
    f.read_down = false;
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(v["fetchStage"]["state"], "pending", "{v}");
}

/// Issue 1393: the answer does not wait on staging. The gateway's work in this fake is held on a barrier that the test
/// releases only after the answer has arrived, so an admission that waited for the stage would never answer and the test would fail on its
/// bound; the stage has not finished when the answer arrives, and finishes once the test lets it.
#[tokio::test]
async fn int_p190_566fixfix_the_answer_arrives_while_the_stage_is_held_on_a_barrier() {
    let f = async_fake();
    assert!(!f.stage_finished.load(std::sync::atomic::Ordering::SeqCst));
    let answered = tokio::time::timeout(Duration::from_secs(10), send_branch(&f, 1, "feature"))
        .await
        .expect("the answer waited for the stage");
    assert_eq!(answered.0, 202, "{}", answered.1);
    assert_eq!(answered.1["fetchStage"]["state"], "pending");
    assert!(
        !f.stage_finished.load(std::sync::atomic::Ordering::SeqCst),
        "the stage was still running when the answer arrived"
    );
    f.stage_gate.notify_one();
    for _ in 0..100 {
        if f.stage_finished.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the released stage never finished");
}

/// Issue 1393: a confirmation whose branch is read in two places (`effective_branch` before the checks, `admit` before the
/// stage) is answered 503 when only the first read fails: the error of `effective_branch` is not swallowed. The stand-in fails only the
/// first read of the message's stage; a version of `effective_branch` that treats the error as no branch would let the confirmation through
/// as a message without a branch (the second read answers) and store it.
#[tokio::test]
async fn int_p190_566fixfix_a_confirmation_whose_first_read_of_the_stage_fails_is_503() {
    let f = async_fake();
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    assert_eq!(send_branch(&f, 1, "feature").await.0, 202);
    ledger.report_session(RUN, GEN, "sess-2", 2).await.unwrap();
    let staged_before = f.gateway_calls.lock().unwrap().len();
    // Only the first read of a message's stage fails, the one `effective_branch` makes.
    f.stage_reads_failing
        .store(1, std::sync::atomic::Ordering::SeqCst);
    let confirm = json!({"messageId": mid(2), "text": "merge origin/feature into the work",
        "confirms": {"messageId": mid(1), "epoch": "sess-2"}});
    let (status, v) = call(
        &f,
        ME,
        "POST",
        &format!("/v1/runs/{RUN}/messages"),
        &confirm,
    )
    .await;
    assert_eq!(status, 503, "{v}");
    assert_eq!(f.gateway_calls.lock().unwrap().len(), staged_before);
    assert!(ledger.message_item(RUN, &mid(2)).await.unwrap().is_none());
}

// ---- the on-failure destination of the repo-gateway's asynchronous invoke (issue 1393) --------------------------------

/// The record Lambda sends to the on-failure destination of an asynchronous invoke that ran out of tries: `requestPayload` is the event the
/// caller sent, `responsePayload` what the function answered.
fn destination_record(operation: &str, run: &str, message: &str) -> String {
    json!({
        "version": "1.0", "timestamp": "2026-12-18T05:00:00.000Z",
        "requestContext": {
            "requestId": "e4b46cbf-b738-4880-a18c-df61200e0000",
            "functionArn": "arn:aws:lambda:us-west-2:123456789012:function:hamh-direct-repo-gateway:$LATEST",
            "condition": "RetriesExhausted", "approximateInvokeCount": 3
        },
        "requestPayload": {"operation": operation, "runId": run, "messageId": message, "target": "cc:hamh-e2e-hamh", "branch": "feature"},
        "responseContext": {"statusCode": 200, "executedVersion": "$LATEST", "functionError": "Unhandled"},
        "responsePayload": {"errorType": "Unavailable", "errorMessage": "unavailable: git fetch: fatal: unable to access the repository: Could not resolve host"}
    })
    .to_string()
}

/// A gateway that dies on every try leaves the message's stage pending for good, and the user would see the stage pending to the end. The
/// function's on-failure destination is control-api: the record moves the stored stage to failed with the error, so the text goes out with the
/// sentence and ham shows the failure. Another operation's record, a record with ids that are no ULIDs and a message with no stage change nothing.
#[tokio::test]
async fn int_p190_566fixfix_the_on_failure_record_of_the_gateway_marks_the_stage_failed() {
    let f = async_fake();
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    assert_eq!(send_branch(&f, 1, "feature").await.0, 202);
    let req =
        lambda_http::request::from_str(&destination_record("stage-message-branch", RUN, &mid(1)))
            .unwrap();
    let out = control_api::stage_failed::serve(&req, &deps(&f))
        .await
        .expect("a record of the destination is taken here")
        .unwrap();
    assert_eq!(out.status(), 200);
    let item = ledger.message_item(RUN, &mid(1)).await.unwrap().unwrap();
    let stage = item.fetch_stage.unwrap();
    assert_eq!(
        stage.state,
        harness_protocol::messages::FetchStageState::Failed
    );
    let detail = stage.detail.unwrap();
    assert!(detail.contains("RetriesExhausted"), "{detail}");
    assert!(detail.contains("Could not resolve host"), "{detail}");
    assert_eq!(
        item.state,
        MessageState::Pending,
        "the message itself still goes out"
    );
    // The view that ham shows says failed, and the claim carries the failed stage.
    let (_, v) = call(
        &f,
        ME,
        "GET",
        &format!("/v1/runs/{RUN}/messages/{}", mid(1)),
        &Value::Null,
    )
    .await;
    assert_eq!(v["message"]["fetchStage"]["state"], "failed", "{v}");
    // A second record changes nothing.
    let again = control_api::stage_failed::serve(&req, &deps(&f))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again.status(), 200);
    // Another operation's record, ids that are no ULIDs, and an event that is no destination record are not this module's to act on.
    for body in [
        destination_record("fetch-branch", RUN, &mid(1)),
        destination_record("stage-message-branch", "not a run", &mid(1)),
        destination_record("stage-message-branch", RUN, "m-1"),
    ] {
        let r = lambda_http::request::from_str(&body).unwrap();
        let out = control_api::stage_failed::serve(&r, &deps(&f))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(out.status(), 200);
    }
    let plain = lambda_http::request::from_str(r#"{"hello": "world"}"#).unwrap();
    let out = control_api::stage_failed::serve(&plain, &deps(&f))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.status(), 200);
    // A table that does not answer is an error of the invocation, so Lambda tries the destination again.
    let mut down = async_fake();
    down.table_down = true;
    let r =
        lambda_http::request::from_str(&destination_record("stage-message-branch", RUN, &mid(1)))
            .unwrap();
    assert!(
        control_api::stage_failed::serve(&r, &deps(&down))
            .await
            .unwrap()
            .is_err()
    );
}

/// Issue 1393: Lambda delivers the on-failure record again when the first delivery wrote the failure text and then could not move the stage
/// (the table did not answer). The retry finds its own text at the key: it reads the object's first bytes and, as it is the failure text, still
/// moves the stored stage to failed. Only a bundle at the key (the gateway's last try wrote it after all) keeps the stage pending, for agentd.
#[tokio::test]
async fn int_mqi_566fix_the_second_delivery_of_a_failure_record_moves_the_stage_to_failed() {
    let f = async_fake();
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    assert_eq!(send_branch(&f, 1, "feature").await.0, 202);
    let record = destination_record("stage-message-branch", RUN, &mid(1));
    let req = lambda_http::request::from_str(&record).unwrap();
    // What the first delivery left: its failure text at the key, and the stage still pending.
    let key = harness_protocol::store::s3::message_fetch_bundle_key(RUN, &mid(1));
    let reason =
        control_api::stage_failed::reason_of(&serde_json::from_str::<Value>(&record).unwrap());
    f.objects.lock().unwrap().insert(
        key.clone(),
        harness_protocol::messages::stage_failure_text(&reason).into_bytes(),
    );
    let out = control_api::stage_failed::serve(&req, &deps(&f))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.status(), 200);
    let stage = ledger
        .message_item(RUN, &mid(1))
        .await
        .unwrap()
        .unwrap()
        .fetch_stage
        .unwrap();
    assert_eq!(
        stage.state,
        harness_protocol::messages::FetchStageState::Failed,
        "the retry of the record moved the stage"
    );
    assert!(
        stage
            .detail
            .unwrap_or_default()
            .contains("RetriesExhausted"),
        "with the record's reason"
    );
    // A bundle at the key keeps the stage pending: agentd reads it and tells the ledger.
    let g = async_fake();
    let ledger = g.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    assert_eq!(send_branch(&g, 1, "feature").await.0, 202);
    g.objects
        .lock()
        .unwrap()
        .insert(key.clone(), b"# v2 git bundle\n".to_vec());
    control_api::stage_failed::serve(&req, &deps(&g))
        .await
        .unwrap()
        .unwrap();
    let stage = ledger
        .message_item(RUN, &mid(1))
        .await
        .unwrap()
        .unwrap()
        .fetch_stage
        .unwrap();
    assert_eq!(
        stage.state,
        harness_protocol::messages::FetchStageState::Pending
    );
}

/// Issue 1393: a retried failure record whose read of the object at the key fails (a role without the read grant) keeps the stage pending and
/// answers the record: it never guesses that the object is its own text.
#[tokio::test]
async fn int_mqi_566fix_a_failure_record_whose_read_of_the_key_fails_keeps_the_stage_pending() {
    let mut f = async_fake();
    f.reads_down = true;
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    assert_eq!(send_branch(&f, 1, "feature").await.0, 202);
    let record = destination_record("stage-message-branch", RUN, &mid(1));
    let req = lambda_http::request::from_str(&record).unwrap();
    let key = harness_protocol::store::s3::message_fetch_bundle_key(RUN, &mid(1));
    let reason =
        control_api::stage_failed::reason_of(&serde_json::from_str::<Value>(&record).unwrap());
    f.objects.lock().unwrap().insert(
        key,
        harness_protocol::messages::stage_failure_text(&reason).into_bytes(),
    );
    let out = control_api::stage_failed::serve(&req, &deps(&f))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.status(), 200);
    let stage = ledger
        .message_item(RUN, &mid(1))
        .await
        .unwrap()
        .unwrap()
        .fetch_stage
        .unwrap();
    assert_eq!(
        stage.state,
        harness_protocol::messages::FetchStageState::Pending,
        "a read that failed moved the stage"
    );
}

/// An API Gateway event is not a destination record: the module leaves it to the API (`None`).
#[tokio::test]
async fn int_p190_566fixfix_an_api_event_is_not_a_destination_record() {
    let f = async_fake();
    let event = r#"{"resource": "/v1/whoami", "path": "/v1/whoami", "httpMethod": "GET", "headers": {}, "multiValueHeaders": {},
        "queryStringParameters": null, "multiValueQueryStringParameters": null, "pathParameters": null, "stageVariables": null,
        "isBase64Encoded": false, "body": null, "requestContext": {"accountId": "1", "resourceId": "a", "stage": "live", "requestId": "r",
        "resourcePath": "/v1/whoami", "httpMethod": "GET", "apiId": "x", "path": "/live/v1/whoami", "identity": {}}}"#;
    let req = lambda_http::request::from_str(event).unwrap();
    assert!(
        control_api::stage_failed::serve(&req, &deps(&f))
            .await
            .is_none()
    );
}

/// Protocol 1.90.0 (issue 1393): the request path asks the gateway for the branch's ref once. A message that brings in a branch reads the ref
/// in `admit` (`base_exists`) and then only invokes the stage (`enqueue_message_branch`); an `admit` that called `stage_message_branch` after
/// its own read would read the ref twice, two calls of up to 20 s on a function that has 28 s.
#[tokio::test]
async fn int_p190_566fixfix_a_message_with_a_branch_reads_the_ref_once() {
    let f = async_fake();
    let (status, v) = send_branch(&f, 1, "feature").await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(f.ref_reads.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(f.gateway_calls.lock().unwrap().len(), 1);
}

/// Protocol 1.90.0 (issue 1393): the on-failure record also writes the failure text at the message's bundle key, the object agentd reads, so a
/// gateway that died on every try still lets the text go out with the sentence even when agentd reads the key before it reads the stored stage.
/// The text is written only where no object is (a bundle the gateway wrote in a race is kept), and a bucket that does not answer is the error
/// of the invocation, so Lambda tries the destination again and the stored stage is not moved before the text is there.
#[tokio::test]
async fn int_p190_566fixfix_the_on_failure_record_writes_the_failure_text_agentd_reads() {
    let f = async_fake();
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    assert_eq!(send_branch(&f, 1, "feature").await.0, 202);
    let key = harness_protocol::store::s3::message_fetch_bundle_key(RUN, &mid(1));
    let req =
        lambda_http::request::from_str(&destination_record("stage-message-branch", RUN, &mid(1)))
            .unwrap();
    let out = control_api::stage_failed::serve(&req, &deps(&f))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.status(), 200);
    let text = f
        .objects
        .lock()
        .unwrap()
        .get(&key)
        .cloned()
        .expect("the failure text is at the message's bundle key");
    let why = harness_protocol::messages::stage_object_of(&text).unwrap_err();
    assert!(why.contains("RetriesExhausted"), "{why}");
    assert!(why.contains("Could not resolve host"), "{why}");
    // A bundle already at the key (the gateway's last try wrote it after all) is kept.
    let bundle = b"# v2 git bundle\n".to_vec();
    f.objects
        .lock()
        .unwrap()
        .insert(key.clone(), bundle.clone());
    control_api::stage_failed::serve(&req, &deps(&f))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(f.objects.lock().unwrap().get(&key), Some(&bundle));
    // A bucket that does not answer: the invocation's error, and the stage stays pending until the text is written.
    let mut down = async_fake();
    down.objects_down = true;
    let ledger = down.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    assert_eq!(send_branch(&down, 1, "feature").await.0, 202);
    assert!(
        control_api::stage_failed::serve(&req, &deps(&down))
            .await
            .unwrap()
            .is_err()
    );
    let stage = ledger
        .message_item(RUN, &mid(1))
        .await
        .unwrap()
        .unwrap()
        .fetch_stage
        .unwrap();
    assert_eq!(
        stage.state,
        harness_protocol::messages::FetchStageState::Pending
    );
}

/// Protocol 1.90.0 (issue 1393): an object already at the message's bundle key (the gateway's bundle, when its last try wrote it and then
/// died) is kept, and the stored stage stays pending, so agentd reads that object and reports what it found. A stage marked failed beside a
/// bundle would make agentd say the branch was not staged without reading the key.
#[tokio::test]
async fn int_p190_566fixfix_a_bundle_at_the_key_keeps_the_stage_pending_for_agentd_to_read() {
    let f = async_fake();
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    assert_eq!(send_branch(&f, 1, "feature").await.0, 202);
    let key = harness_protocol::store::s3::message_fetch_bundle_key(RUN, &mid(1));
    let bundle = b"# v2 git bundle\n".to_vec();
    f.objects
        .lock()
        .unwrap()
        .insert(key.clone(), bundle.clone());
    let req =
        lambda_http::request::from_str(&destination_record("stage-message-branch", RUN, &mid(1)))
            .unwrap();
    let out = control_api::stage_failed::serve(&req, &deps(&f))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.status(), 200);
    assert_eq!(f.objects.lock().unwrap().get(&key), Some(&bundle));
    let stage = ledger
        .message_item(RUN, &mid(1))
        .await
        .unwrap()
        .unwrap()
        .fetch_stage
        .unwrap();
    assert_eq!(
        stage.state,
        harness_protocol::messages::FetchStageState::Pending,
        "the object at the key is agentd's to read"
    );
}

/// Protocol 1.90.0 (issue 1393): a record whose message has no pending stage (no such message, or a stage that has its result) writes no
/// object: the failure text is written only for a stage the ledger holds pending.
#[tokio::test]
async fn int_p190_566fixfix_a_record_without_a_pending_stage_writes_no_object() {
    let f = async_fake();
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    let req =
        lambda_http::request::from_str(&destination_record("stage-message-branch", RUN, &mid(9)))
            .unwrap();
    let out = control_api::stage_failed::serve(&req, &deps(&f))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.status(), 200);
    let key = harness_protocol::store::s3::message_fetch_bundle_key(RUN, &mid(9));
    assert!(
        !f.objects.lock().unwrap().contains_key(&key),
        "no object for a message without a pending stage"
    );
}

/// Protocol 1.90.0 (issue 1393): a read of the message's stage that fails is the error of the invocation, so Lambda tries the destination
/// again, and no object is written: a failure text written without knowing the stage could hide a branch agentd is about to get.
#[tokio::test]
async fn int_p190_566fixfix_a_record_whose_stage_cannot_be_read_is_an_error_and_writes_nothing() {
    let f = async_fake();
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    assert_eq!(send_branch(&f, 1, "feature").await.0, 202);
    f.stage_reads_failing
        .store(1, std::sync::atomic::Ordering::SeqCst);
    let req =
        lambda_http::request::from_str(&destination_record("stage-message-branch", RUN, &mid(1)))
            .unwrap();
    assert!(
        control_api::stage_failed::serve(&req, &deps(&f))
            .await
            .unwrap()
            .is_err(),
        "a stage that cannot be read is the invocation's error"
    );
    let key = harness_protocol::store::s3::message_fetch_bundle_key(RUN, &mid(1));
    assert!(!f.objects.lock().unwrap().contains_key(&key));
    // The next delivery of the record reads the stage and acts.
    control_api::stage_failed::serve(&req, &deps(&f))
        .await
        .unwrap()
        .unwrap();
    assert!(f.objects.lock().unwrap().contains_key(&key));
}

// ---- issue 1507: a run of several sessions ------------------------------------------------------------------------------------------

/// The service's word about session `n` (`run.waiting`), as run-session writes it.
fn session_word(seq: u32, v: Value) -> Envelope {
    Envelope {
        event_id: format!("01M5A2R7K3C9XJ4D8E70{seq:06}"),
        agent_id: None,
        event_type: EventType::RunWaiting,
        authority: Authority::Harness,
        payload: Payload::Inline { value: v },
        ..question(false)
    }
}

/// The refusal of a run whose engine is done and whose last session makes only the test report says what the run is doing. Every other end
/// keeps today's words, and so does a run whose events cannot be read.
#[tokio::test]
async fn i1507_a_refusal_during_the_report_session_says_what_the_run_is_doing() {
    let at = "2026-12-23T10:00:00Z";
    let report = json!({"kind": "session-ended", "session": 1, "decidedAt": at, "reason": "engine-stop", "then": "restart", "nextSession": 2});
    let over = json!({"kind": "session-ended", "session": 2, "decidedAt": at, "reason": "test-report", "then": "end"});
    let ending = json!({"kind": "session-ended", "session": 1, "decidedAt": at, "reason": "run-time", "then": "end"});
    for (events, tail_down, says_report) in [
        (vec![report.clone()], false, true),
        (vec![report.clone(), over], false, false),
        (vec![ending], false, false),
        (vec![report], true, false),
    ] {
        let mut f = Fake::new();
        f.tail_down = tail_down;
        for (n, v) in (1..).zip(events) {
            f.events.lock().unwrap().push(session_word(n, v));
        }
        f.ledger().close(RUN, CloseReason::Finalize).await.unwrap();
        let (status, v) = post_message(&f, 1, "m").await;
        assert_eq!((status, code(&v)), (409, "run-sealed"), "{v}");
        let words = v["message"].as_str().unwrap();
        assert_eq!(
            words.contains("making its test report"),
            says_report,
            "{words}"
        );
        assert_eq!(
            words.contains("the run is ending and takes no more"),
            !says_report,
            "{words}"
        );
    }
}

/// Between two sessions a `now` message has no turn to interrupt: it is stored as a `next` one and waits for the next session.
#[tokio::test]
async fn i1507_a_message_between_two_sessions_is_stored_for_the_next_one() {
    let f = Fake::new();
    let ledger = f.ledger();
    ledger.report_session(RUN, GEN, "sess-1", 1).await.unwrap();
    let run = json!({"PK": format!("RUN#{RUN}"), "SK": "META", "status": "active"});
    f.table.put_raw(run.as_object().unwrap().clone());
    ledger.next_session(RUN, Some(GEN)).await.unwrap();
    let path = format!("/v1/runs/{RUN}/messages");
    let now = json!({"messageId": mid(1), "text": "stop that", "mode": "now"});
    let (status, v) = call(&f, ME, "POST", &path, &now).await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(v["message"]["mode"], "next");
    assert_eq!(v["message"]["state"], "pending");
    // The retry of the same id is the same message, not a conflict.
    let (status, v) = call(&f, ME, "POST", &path, &now).await;
    assert_eq!(status, 200, "{v}");
}

/// The start of the running session could not reach the ledger, so admission is still closed although the run goes on: the refusal says so
/// and when messages are taken again. A later session's end, or the run's, takes these words back.
#[tokio::test]
async fn i1507_a_refusal_while_the_ledger_was_not_reached_says_when_messages_are_taken_again() {
    let at = "2026-12-23T10:00:00Z";
    let shut = json!({"kind": "messages-closed", "session": 2, "decidedAt": at});
    let over = |n: u32| json!({"kind": "session-ended", "session": n, "decidedAt": at, "reason": "run-time", "then": "end"});
    for (events, says) in [
        (vec![shut.clone()], true),
        (vec![shut.clone(), over(2)], false),
        (vec![over(1), shut], true),
    ] {
        let f = Fake::new();
        for (n, v) in (1..).zip(events) {
            f.events.lock().unwrap().push(session_word(n, v));
        }
        f.ledger().close(RUN, CloseReason::Finalize).await.unwrap();
        let (status, v) = post_message(&f, 1, "m").await;
        assert_eq!((status, code(&v)), (409, "run-sealed"), "{v}");
        let words = v["message"].as_str().unwrap();
        assert_eq!(words.contains("next session starts"), says, "{words}");
        let ending = words.contains("the run is ending");
        assert_eq!(ending, !says, "{words}");
    }
}

/// The start of session 2 could not reach the ledger, which was open all the same, and session 2 then sealed the run at its own end. The
/// service cannot tell this from a run that stayed closed, so the words promise no next session.
#[tokio::test]
async fn i1507_the_words_after_a_start_that_missed_the_ledger_promise_no_next_session() {
    let f = Fake::new();
    let shut =
        json!({"kind": "messages-closed", "session": 2, "decidedAt": "2026-12-23T10:00:00Z"});
    f.events.lock().unwrap().push(session_word(1, shut));
    f.ledger().close(RUN, CloseReason::Finalize).await.unwrap();
    let (_, v) = post_message(&f, 1, "m").await;
    let words = v["message"].as_str().unwrap();
    assert!(
        words.contains("if the run's next session starts"),
        "{words}"
    );
}

/// Issue 1375: an accepted `finish` ends the run, whether or not a session has taken it, so no turn follows to take a message. Another answer
/// ends nothing, and neither does a `finish` that was lost with its session while a new one follows.
#[tokio::test]
async fn i1375_a_message_behind_an_accepted_finish_is_refused() {
    let at = "2026-12-23T10:00:00Z";
    let accepted = |action: &str| json!({"kind": "answer-accepted", "requestId": REQ, "action": action, "acceptedAt": at});
    let lost = json!({"kind": "session-lost", "session": 1, "decidedAt": at, "then": "restart", "nextSession": 2});
    for (words, refused) in [
        (vec![accepted("finish")], true),
        (vec![accepted("continue_with_prompt")], false),
        (vec![accepted("finish"), lost], false),
    ] {
        let f = Fake::new();
        let mut asked = question(true);
        if let Payload::Inline { value } = &mut asked.payload {
            value["reportsTaken"] = json!(true);
        }
        f.events.lock().unwrap().push(asked);
        for (n, v) in (1..).zip(words.clone()) {
            f.events.lock().unwrap().push(session_word(n, v));
        }
        let (status, v) = post_message(&f, 1, "also handle b = 0").await;
        if !refused {
            assert_eq!(status, 202, "{words:?}: {v}");
            continue;
        }
        assert_eq!((status, code(&v)), (409, "run-sealed"), "{v}");
        let said = v["message"].as_str().unwrap();
        assert!(said.contains("answered with finish"), "{said}");
        assert!(f.ledger().list(RUN).await.unwrap().messages.is_empty());
    }
}

/// The start of session 2 could not reach the ledger. Two states follow, and the ledger's own time tells them apart: the run was closed
/// before that start and stayed so, or it was open all the same and session 2 closed it later. Each refusal is true of its state.
#[tokio::test]
async fn i1510_the_refusal_after_a_start_that_missed_the_ledger_is_true_of_a_run_that_was_open() {
    // The ledger's clock stands at 2026-10-16T14:02:11Z when the run is closed.
    for (missed_at, stayed_closed) in [
        ("2026-10-16T14:05:00Z", true),
        ("2026-10-16T14:00:00Z", false),
    ] {
        let f = Fake::new();
        let shut = json!({"kind": "messages-closed", "session": 2, "decidedAt": missed_at});
        f.events.lock().unwrap().push(session_word(1, shut));
        f.ledger().close(RUN, CloseReason::Finalize).await.unwrap();
        let (status, v) = post_message(&f, 1, "m").await;
        assert_eq!((status, code(&v)), (409, "run-sealed"), "{v}");
        let words = v["message"].as_str().unwrap();
        let not_opened = words.contains("could not open the run to messages");
        assert_eq!(not_opened, stayed_closed, "{missed_at}: {words}");
        assert!(
            words.contains("if the run's next session starts"),
            "{words}"
        );
        assert!(!words.contains("the run is ending"), "{words}");
    }
}
