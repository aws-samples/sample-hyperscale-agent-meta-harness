//! Issue 1354: control-api's side of a message that carries a check result (protocol 1.90.0) and of the start member `checkWaitS`.
//!
//! * A check that breaks a rule of `validate_check` is 400 `bad-input` in one sentence; a member the nested type does not name is 400 in one
//!   sentence that names it; a run whose Agent registered no `message.check` is 409 `no-check-control` in one sentence; a run before its
//!   first session has named no head and refuses a check. In each case the real ledger (on the in-memory table) holds no message after it.
//! * A start with `checkWaitS` out of range is 400 in one sentence; `checkWaitS: 0` is stored as no member, as `inputWaitS: 0` is.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use control_api::handler::{
    Blobs, DeployedAs, Deps, Execution, RunUsage, Store, StoreError, V1Request, handle,
};
use harness_protocol::api::v1::DownloadUrlResponse;
use harness_protocol::direct::MAX_INPUT_WAIT_S;
use harness_protocol::envelope::Envelope;
use harness_protocol::messages::MessagesPage;
use harness_protocol::messages::codes::NO_CHECK_CONTROL;
use harness_protocol::store::{
    AgentItem, ArtifactItem, ControlItem, GoalItem, IdempotencyItem, RunItem,
};
use message_ledger::mem::MemTable;
use message_ledger::{Admitted, Ledger, LedgerError};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;

/// Made-up principal and ids, in the form of real ones.
const ME: &str = "arn:aws:sts::111122223333:assumed-role/Admin/coordinator";
const RUN: &str = "01K6A0000000000000000013S7";
const HEAD: &str = "3b1f0c9d2e4a6b8c0d1e2f3a4b5c6d7e8f901234";
const THIS_BUILD: &[&str] = &["message.next", "message.now", "message.check"];

fn mid(n: u32) -> String {
    format!("01M5A2R7K3C9XJ4D8E6F{n:06}")
}

fn run_item() -> RunItem {
    serde_json::from_value(json!({
        "runId": RUN, "ownerPrincipalArn": ME, "promptSha256": "cd".repeat(32),
        "target": {"mode": "s3-only"}, "status": "active", "phase": "planning",
        "enginePolicyVersion": 0, "createdAt": "2026-12-17T07:30:00Z", "version": 1
    }))
    .unwrap()
}

fn agent(controls: &[&str]) -> AgentItem {
    serde_json::from_value(json!({
        "runId": RUN, "agentId": "direct", "taskId": "root", "attempt": 1,
        "runtimeArn": "arn:aws:bedrock-agentcore:us-east-1:111122223333:runtime/hamh_direct_harness_worker_python-x",
        "runtimeSessionId": format!("{RUN}-direct-g1"), "generation": 1, "engine": "cline",
        "engineVersion": "3.0.71", "transport": "acp", "modelId": "us.anthropic.claude-opus-5-5",
        "pool": "direct", "status": "running", "harnessControls": controls, "version": 1
    }))
    .unwrap()
}

/// An active run of `ME` over the real ledger; `agents` is empty for a run before its first session.
struct Fake {
    run: RunItem,
    agents: Vec<AgentItem>,
    table: MemTable,
}

impl Fake {
    fn new(controls: Option<&[&str]>) -> Fake {
        Fake {
            run: run_item(),
            agents: controls.map(|c| vec![agent(c)]).unwrap_or_default(),
            table: MemTable::new(),
        }
    }
    fn ledger(&self) -> Ledger<MemTable> {
        Ledger::new(self.table.clone())
    }
    async fn stored(&self) -> usize {
        self.ledger()
            .list(RUN)
            .await
            .map_or(0, |p| p.messages.len())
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
        Ok((self.run.run_id == id).then(|| self.run.clone()))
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
        Ok(self.agents.clone())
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
        controllers: vec![],
        repo_names: Default::default(),
        default_model: None,
        default_engine: None,
        opencode_default_model: None,
        workflow_files: false,
        test_authority: false,
    }
}

async fn post(f: &Fake, body: &Value) -> (u16, Value) {
    let req = V1Request {
        method: "POST".into(),
        path: format!("/v1/runs/{RUN}/messages"),
        caller_arn: Some(ME.into()),
        source_ip: None,
        headers: BTreeMap::new(),
        query: BTreeMap::new(),
        body: body.to_string(),
    };
    let out = handle(req, &deps(f)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

fn merged(mut v: Value, extra: Value) -> Value {
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

fn check(extra: Value) -> Value {
    merged(
        json!({"roundId": "R-17", "headSha": HEAD, "outcome": "failed", "failingTests": ["scripts.tests.test_x::test_y"],
               "uncoveredLines": ["crates/a/src/lib.rs:12-14"], "logRefs": ["log-17"]}),
        extra,
    )
}

async fn say(f: &Fake, n: u32, c: Value) -> (u16, Value) {
    post(
        f,
        &json!({"messageId": mid(n), "text": "Round R-17 failed; fix it.", "check": c}),
    )
    .await
}

fn one_sentence(s: &str) {
    assert!(
        !s.contains(". ") && !s.contains('\n') && !s.trim().is_empty(),
        "one sentence: {s}"
    );
}

#[tokio::test]
async fn i1354_each_bad_check_is_refused_in_one_sentence_and_never_reaches_the_ledger() {
    let w = Fake::new(Some(THIS_BUILD));
    let cases: Vec<(Value, &str)> = vec![
        (check(json!({"roundId": "  "})), "roundId"),
        (check(json!({"headSha": "abc123"})), "headSha"),
        (check(json!({"headSha": HEAD.to_uppercase()})), "headSha"),
        (check(json!({"failingTests": ["a\u{0}b"]})), "failing test"),
        (check(json!({"logRefs": [""]})), "log reference"),
        (
            check(json!({"uncoveredLines": ["../x.rs:1"]})),
            "uncovered line",
        ),
        (
            check(json!({"uncoveredLines": ["x.rs:5-2"]})),
            "uncovered line",
        ),
    ];
    for (n, (c, word)) in cases.into_iter().enumerate() {
        let (status, v) = say(&w, u32::try_from(n).unwrap() + 1, c.clone()).await;
        assert_eq!(
            (status, v["code"].as_str()),
            (400, Some("bad-input")),
            "TRIGGER: {c} is refused: {v}"
        );
        let words = v["message"].as_str().unwrap();
        assert!(words.contains(word), "{c}: {words}");
        one_sentence(words);
    }
    // The text with the check's bytes keeps the limit of a message.
    let big = json!({"messageId": mid(40), "text": "x".repeat(harness_protocol::messages::MAX_MESSAGE_TEXT_BYTES - 10),
        "check": check(json!({}))});
    let (status, v) = post(&w, &big).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (400, Some("bad-input")),
        "{v}"
    );
    assert!(v["message"].as_str().unwrap().contains("check result"));
    assert_eq!(w.stored().await, 0, "the ledger holds no refused message");
    // A good check is admitted.
    let (status, v) = say(&w, 50, check(json!({}))).await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(v["message"]["check"], check(json!({})));
    assert_eq!(w.stored().await, 1);
}

#[tokio::test]
async fn i1354_a_check_with_a_member_the_type_does_not_name_is_refused_and_names_it() {
    let w = Fake::new(Some(THIS_BUILD));
    let (status, v) = say(&w, 1, check(json!({"shardOutcomes": {"lint": "passed"}}))).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (400, Some("bad-input")),
        "TRIGGER: an unknown nested member is refused: {v}"
    );
    let words = v["message"].as_str().unwrap();
    assert!(words.contains("shardOutcomes"), "{words}");
    one_sentence(words);
    assert_eq!(w.stored().await, 0);
}

#[tokio::test]
async fn i1354_a_run_whose_agent_takes_no_check_results_refuses_a_check_and_stores_nothing() {
    let w = Fake::new(Some(&["message.next", "message.now"]));
    let (status, v) = say(&w, 1, check(json!({}))).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some(NO_CHECK_CONTROL)),
        "TRIGGER: an older agent refuses a check result: {v}"
    );
    let words = v["message"].as_str().unwrap();
    assert!(
        words.contains("older version") && words.contains("check result"),
        "{words}"
    );
    one_sentence(words);
    assert_eq!(w.stored().await, 0);
    // A message without a check is admitted as before.
    let (status, v) = post(
        &w,
        &json!({"messageId": mid(2), "text": "Go on with the parser."}),
    )
    .await;
    assert_eq!(status, 202, "{v}");
    assert!(v["message"].get("check").is_none(), "{v}");
}

#[tokio::test]
async fn i1354_a_run_before_its_first_session_refuses_a_check_and_stores_nothing() {
    let w = Fake::new(None);
    let (status, v) = say(&w, 1, check(json!({}))).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some("no-live-session")),
        "TRIGGER: {v}"
    );
    one_sentence(v["message"].as_str().unwrap());
    assert_eq!(w.stored().await, 0);
}

async fn start(w: &chat_support::World, body: &Value) -> (u16, Value) {
    let mut r = chat_support::request(
        chat_support::ME,
        "POST",
        "/v1/direct/runs",
        &[],
        &body.to_string(),
    );
    r.headers.insert("idempotency-key".into(), "k-1354".into());
    let out = handle(r, &chat_support::deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

fn start_body(extra: Value) -> Value {
    merged(
        json!({"prompt": "Add percent_change(a, b) with tests", "target": {"mode": "s3-only"}, "model": "us.anthropic.claude-opus-5-5", "rules": []}),
        extra,
    )
}

fn stored_request(w: &chat_support::World) -> Value {
    let o = w.objects.lock().unwrap();
    let (_, b) = o
        .iter()
        .find(|(k, _)| k.ends_with("input/request.json"))
        .unwrap();
    serde_json::from_slice(b).unwrap()
}

#[tokio::test]
async fn i1354_a_start_with_check_wait_s_out_of_range_is_refused_in_one_sentence() {
    let w = chat_support::World::new();
    let body = start_body(json!({ "checkWaitS": u64::from(MAX_INPUT_WAIT_S) + 1 }));
    let (status, v) = start(&w, &body).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (400, Some("bad-request")),
        "TRIGGER: {v}"
    );
    let words = v["message"].as_str().unwrap();
    assert!(words.contains("checkWaitS"), "{words}");
    one_sentence(words);
    assert!(w.runs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn i1354_a_start_stores_check_wait_s_and_drops_0() {
    let w = chat_support::World::new();
    let (status, v) = start(&w, &start_body(json!({"checkWaitS": 7200}))).await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(stored_request(&w)["checkWaitS"], 7200);
    let w = chat_support::World::new();
    let (status, v) = start(&w, &start_body(json!({"checkWaitS": 0}))).await;
    assert_eq!(status, 201, "{v}");
    assert!(
        stored_request(&w).get("checkWaitS").is_none(),
        "TRIGGER: 0 is stored as no member: {}",
        stored_request(&w)
    );
}
