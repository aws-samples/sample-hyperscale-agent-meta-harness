//! Issue 1257: a run the stage holds (`ham start --after` or `--start-at`: the Run item is `active` and holds `startWhen`, and no session
//! has an Agent item yet) refused every message with 409 `no-live-session`, so a coordinator could not correct a run that waits. The
//! message route now stores a `next` message to such a run: 202, `pending`, with no session (`epoch` absent), and the run's first session
//! adopts it (the ledger's rule for a message written before the first session). A `now` message to it is 409 with words that say the run
//! has not started and that `--next` queues the text for its first prompt; nothing is stored. A run with no Agent item and no hold keeps its
//! 409 `no-live-session`.
//!
//! The real handler over the real ledger on the in-memory table, as `tests/messages.rs` runs it.
#![allow(clippy::unwrap_used)]

use control_api::handler::{
    Blobs, DeployedAs, Deps, Execution, RunUsage, Store, StoreError, V1Request, handle,
};
use harness_protocol::api::v1::DownloadUrlResponse;
use harness_protocol::envelope::Envelope;
use harness_protocol::messages::{MessageState, MessagesPage, SendMessageResponse, SendOutcome};
use harness_protocol::store::{
    AgentItem, ArtifactItem, ControlItem, GoalItem, IdempotencyItem, RunItem,
};
use message_ledger::mem::MemTable;
use message_ledger::{Admitted, Ledger, LedgerError};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

/// Made-up principal and ids, in the form of real ones.
const ME: &str = "arn:aws:sts::111122223333:assumed-role/Admin/coordinator";
const RUN: &str = "01K6A0000000000000000012S7";
const BEFORE: &str = "01K6A0000000000000000012S8";

fn mid(n: u32) -> String {
    format!("01M5A2R7K3C9XJ4D8E6F{n:06}")
}

/// An `active` run of `ME`; `held` adds the start condition of a run started with `--after` another run.
fn run_item(held: bool) -> RunItem {
    let mut v = json!({
        "runId": RUN, "ownerPrincipalArn": ME, "promptSha256": "cd".repeat(32),
        "target": {"mode": "s3-only"}, "status": "active", "phase": "planning",
        "enginePolicyVersion": 0, "createdAt": "2026-12-09T07:30:00Z", "version": 1
    });
    if held {
        v["startWhen"] = json!({"afterRun": BEFORE});
    }
    serde_json::from_value(v).unwrap()
}

struct Fake {
    run: Mutex<RunItem>,
    agents: Mutex<Vec<AgentItem>>,
    table: MemTable,
}

impl Fake {
    fn new(held: bool) -> Fake {
        Fake {
            run: Mutex::new(run_item(held)),
            agents: Mutex::default(),
            table: MemTable::new(),
        }
    }
    fn ledger(&self) -> Ledger<MemTable> {
        Ledger::new(self.table.clone())
    }
}

impl Store for &Fake {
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
    async fn put_control(&self, _: &ControlItem) -> Result<(), StoreError> {
        Ok(())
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
    async fn message_withdraw(
        &self,
        run_id: &str,
        message_id: &str,
    ) -> Result<harness_protocol::messages::MessageView, LedgerError> {
        self.ledger().withdraw(run_id, message_id).await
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
}

impl Execution for &Fake {
    async fn start(&self, _: &str, _: &Value) -> Result<(), StoreError> {
        Ok(())
    }
    async fn deployment(&self) -> Result<DeployedAs, StoreError> {
        Ok(DeployedAs::default())
    }
}

fn deps(f: &Fake) -> Deps<&Fake, &Fake, &Fake> {
    Deps {
        store: f,
        blobs: f,
        execution: f,
        account: "111122223333".into(),
        operators: vec![],
        repo_names: Default::default(),
        default_model: None,
        default_engine: None,
        opencode_default_model: None,
    }
}

async fn post(f: &Fake, n: u32, text: &str, mode: &str) -> (u16, Value) {
    let req = V1Request {
        method: "POST".into(),
        path: format!("/v1/runs/{RUN}/messages"),
        caller_arn: Some(ME.into()),
        source_ip: None,
        headers: BTreeMap::new(),
        query: BTreeMap::new(),
        body: json!({"messageId": mid(n), "text": text, "mode": mode}).to_string(),
    };
    let out = handle(req, &deps(f)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

fn code(v: &Value) -> &str {
    v["code"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn i1257_a_held_run_with_no_agent_takes_a_next_message_as_pending_with_no_session() {
    let f = Fake::new(true);
    let (status, body) = post(&f, 1, "Delete the stale fixture first.", "next").await;
    assert_eq!(status, 202, "{body}");
    let r: SendMessageResponse = serde_json::from_value(body).unwrap();
    assert_eq!(r.outcome, SendOutcome::Accepted);
    assert_eq!(r.message.state, MessageState::Pending);
    assert_eq!(r.message.epoch, None, "no session has started");
    assert_eq!(r.message.epoch_no, 0);
    // The ledger holds it the same way, and a retry of the same id is answered from the ledger.
    let stored = f.ledger().get_message(RUN, &mid(1)).await.unwrap().unwrap();
    assert_eq!(
        (stored.state, stored.epoch.as_deref(), stored.text.as_str()),
        (
            MessageState::Pending,
            None,
            "Delete the stale fixture first."
        )
    );
    let (status, _) = post(&f, 1, "Delete the stale fixture first.", "next").await;
    assert_eq!(status, 200, "the same id again is already accepted");
    // A second correction joins the first.
    let (status, body) = post(&f, 2, "And keep the red record.", "next").await;
    assert_eq!(status, 202, "{body}");
    assert_eq!(f.ledger().list(RUN).await.unwrap().messages.len(), 2);
}

#[tokio::test]
async fn i1257_a_now_message_to_a_held_run_is_refused_names_next_and_stores_nothing() {
    let f = Fake::new(true);
    let (status, v) = post(&f, 1, "Stop.", "now").await;
    assert_eq!(status, 409, "{v}");
    let words = v["message"].as_str().unwrap_or_default();
    assert!(words.contains("has not started"), "{v}");
    assert!(words.contains("--next"), "{v}");
    assert!(words.contains("first prompt"), "{v}");
    assert_eq!(f.table.stats().committed, 0, "nothing was stored");
}

#[tokio::test]
async fn i1257_a_run_with_no_agent_and_no_hold_keeps_409_no_live_session() {
    let f = Fake::new(false);
    for mode in ["next", "now"] {
        let (status, v) = post(&f, 1, "x", mode).await;
        assert_eq!((status, code(&v)), (409, "no-live-session"), "{mode}: {v}");
        assert_eq!(
            v["message"].as_str(),
            Some("the run has no live Cline session to take a message"),
            "{v}"
        );
    }
    assert_eq!(f.table.stats().committed, 0, "nothing was stored");
}

/// A held run that never starts closes its messages: run-session's end of the run (a `Finalize` close) and a cancel (a `Cancel` close)
/// end a message stored for the first prompt `rejected`, so it never waits for a session that will not come.
#[tokio::test]
async fn i1257_a_message_of_a_held_run_that_never_starts_ends_rejected() {
    use harness_protocol::messages::RejectReason;
    use message_ledger::CloseReason;
    for (close, why) in [
        (CloseReason::Finalize, RejectReason::RunSealed),
        (CloseReason::Cancel, RejectReason::RunCancelled),
    ] {
        let f = Fake::new(true);
        let (status, body) = post(&f, 1, "Delete the stale fixture first.", "next").await;
        assert_eq!(status, 202, "{body}");
        f.ledger().close(RUN, close).await.unwrap();
        let m = f.ledger().get_message(RUN, &mid(1)).await.unwrap().unwrap();
        assert_eq!(
            (m.state, m.reason),
            (MessageState::Rejected, Some(why)),
            "{close:?}"
        );
    }
}

/// A held run whose stage has written an Agent item already is not a run without a session: the checks of a session apply, so an Agent
/// that stopped still refuses.
#[tokio::test]
async fn i1257_a_held_run_with_a_stopped_agent_keeps_its_refusal() {
    let f = Fake::new(true);
    *f.agents.lock().unwrap() = vec![
        serde_json::from_value(json!({
            "runId": RUN, "agentId": "direct", "taskId": "root", "attempt": 1,
            "runtimeArn": "arn:aws:bedrock-agentcore:us-east-1:111122223333:runtime/hamh_direct_harness_worker-x",
            "runtimeSessionId": format!("{RUN}-direct-g1"), "generation": 1, "engine": "cline",
            "engineVersion": "3.0.71", "transport": "acp", "modelId": "us.anthropic.claude-sonnet-5-5",
            "pool": "direct", "status": "stopped", "harnessControls": ["message.next", "message.now"], "version": 1
        }))
        .unwrap(),
    ];
    let (status, v) = post(&f, 1, "x", "next").await;
    assert_eq!((status, code(&v)), (409, "no-live-session"), "{v}");
}

/// The message of a held run keeps its withdrawal: `POST .../withdraw` before the run starts ends it `withdrawn`.
#[tokio::test]
async fn i1257_a_message_of_a_held_run_can_be_withdrawn() {
    let f = Fake::new(true);
    let (status, body) = post(&f, 1, "Never mind.", "next").await;
    assert_eq!(status, 202, "{body}");
    let req = V1Request {
        method: "POST".into(),
        path: format!("/v1/runs/{RUN}/messages/{}/withdraw", mid(1)),
        caller_arn: Some(ME.into()),
        source_ip: None,
        headers: BTreeMap::new(),
        query: BTreeMap::new(),
        body: String::new(),
    };
    let out = handle(req, &deps(&f)).await;
    assert_eq!(out.status, 200, "{}", out.body);
    let m = f.ledger().get_message(RUN, &mid(1)).await.unwrap().unwrap();
    assert_eq!(m.state, MessageState::Withdrawn);
}
