//! Issue 1527: the clean-checkout test report that runs after its turn-complete, at worker-api: what opens it (`reportFollows`), what keeps its
//! session alive (heartbeats and credentials of a delivered run) and what ends it (`report-complete`). The routes are driven over `DynamoStore`
//! and the in-memory stand-in of DynamoDB (no network).
#![allow(clippy::unwrap_used)]

use crate::i309_support::Fake;
use harness_protocol::api::internal::ProcessCredentials;
use harness_protocol::store::CredsBinding;
use serde_json::{Value, json};
use std::sync::Mutex;
use worker_api::aws::DynamoStore;
use worker_api::creds::MintPlan;
use worker_api::handler::{
    CallbackError, Callbacks, Deps, InternalRequest, InternalResponse, MintError, Minter,
    TokenContext, handle,
};

const RUN: &str = "01M9F0000000000000000000R4";
const ROLE: &str = "hamh-live-harness-worker-session";
const NONCE: &str = "n0";

struct Mint;
impl Minter for Mint {
    async fn mint(&self, _: &MintPlan) -> Result<ProcessCredentials, MintError> {
        Ok(ProcessCredentials {
            version: 1,
            access_key_id: "id".into(),
            secret_access_key: "s".into(),
            session_token: "t".into(),
            expiration: "2026-12-28T06:00:00Z".into(),
        })
    }
}

/// The calls to Step Functions: the ciphertext of the token and, for an end, the output.
#[derive(Default)]
struct Calls {
    done: Mutex<Vec<(String, Value)>>,
    alive: Mutex<Vec<String>>,
    fail: Mutex<Option<CallbackError>>,
}

impl Callbacks for Calls {
    async fn turn_done(&self, ct: &str, _: &TokenContext, out: &str) -> Result<(), CallbackError> {
        if let Some(e) = self.fail.lock().unwrap().take() {
            return Err(e);
        }
        let out = serde_json::from_str(out).unwrap();
        self.done.lock().unwrap().push((ct.into(), out));
        Ok(())
    }
    async fn turn_alive(&self, ct: &str, _: &TokenContext) -> Result<(), CallbackError> {
        self.alive.lock().unwrap().push(ct.into());
        Ok(())
    }
}

struct World {
    fake: Fake,
    deps: Deps<DynamoStore, Mint, Calls>,
}

fn pin() -> Value {
    json!({"sha256": "ab".repeat(32), "versionId": "v1"})
}

impl World {
    /// A run in session 1 with an open turn; `status` is its goal's.
    fn new(status: &str) -> Self {
        let fake = Fake::new();
        let key = CredsBinding::hash_completion_key(&CredsBinding::completion_key(NONCE));
        let item = |sk: &str, v: Value| {
            let mut a = av(&v)["M"].clone();
            a["PK"] = json!({"S": format!("RUN#{RUN}")});
            a["SK"] = json!({"S": sk});
            fake.put(a);
        };
        item(
            "AGENT#direct",
            json!({"runId": RUN, "agentId": "direct", "taskId": "direct", "attempt": 1, "runtimeArn": "a", "runtimeSessionId": "s1",
                   "generation": 1, "sessionGeneration": 1, "engine": "cline", "engineVersion": "1", "transport": "acp", "modelId": "m",
                   "pool": "direct", "status": "running", "version": 1,
                   "creds": {"nonceSha256": CredsBinding::hash_nonce(NONCE), "revoked": false, "tenant": "t", "mode": "repo", "sessionPolicy": "{}",
                             "completionKeySha256": key, "outputPinsRequired": true}}),
        );
        item(
            "TURN#direct#000001",
            json!({"runId": RUN, "agentId": "direct", "n": 1, "taskTokenCiphertext": "ct-turn", "startedAt": "2026-12-28T00:00:00Z",
                   "rulesDigest": "", "version": 1}),
        );
        item("GOAL#root", json!({"status": status}));
        let store = DynamoStore {
            client: fake.client(),
            table: "t".into(),
        };
        let deps = Deps {
            store,
            minter: Mint,
            callbacks: Calls::default(),
            role_name: ROLE.into(),
            bucket: "b".into(),
        };
        World { fake, deps }
    }

    async fn post(&self, op: &str, key: bool, body: Value) -> InternalResponse {
        let req = InternalRequest {
            method: "POST".into(),
            path: format!("/direct/internal/{op}"),
            caller_arn: Some(format!(
                "arn:aws:sts::111122223333:assumed-role/{ROLE}/{RUN}.direct"
            )),
            completion_key: key.then(|| CredsBinding::completion_key(NONCE)),
            body: body.to_string(),
        };
        handle(req, &self.deps).await
    }

    async fn turn_complete(&self) -> InternalResponse {
        let body = json!({"runId": RUN, "agentId": "direct", "turn": 1, "finishReason": "end_turn", "outcome": "completed",
            "bundleUri": format!("s3://b/runs/{RUN}/agents/direct/turns/1/bundle"), "outputPins": {"bundle": pin(), "summary": pin()},
            "reportFollows": true});
        self.post("turn-complete", true, body).await
    }

    async fn report_complete(&self, key: bool, turn: u32, report: Value) -> InternalResponse {
        let mut body = json!({"runId": RUN, "agentId": "direct", "turn": turn});
        if !report.is_null() {
            body["report"] = report;
        }
        self.post("report-complete", key, body).await
    }

    async fn beat(&self) {
        let body = json!({"runId": RUN, "agentId": "direct", "turn": 1});
        assert_eq!(self.post("heartbeat", false, body).await.status, 200);
    }

    async fn creds(&self) -> InternalResponse {
        let body =
            json!({"runId": RUN, "agentId": "direct", "runtimeSessionId": "s1", "nonce": NONCE});
        self.post("creds", false, body).await
    }

    fn set(&self, sk: &str, name: &str, v: Value) {
        let mut i = self.fake.get(&format!("RUN#{RUN}"), sk).unwrap();
        i.insert(name.into(), v);
        self.fake.put(Value::Object(i));
    }

    fn turn(&self, name: &str) -> Option<Value> {
        let i = self.fake.get(&format!("RUN#{RUN}"), "TURN#direct#000001");
        i.unwrap().get(name).cloned()
    }

    fn report_open(&self) -> bool {
        let i = self.fake.get(&format!("RUN#{RUN}"), "AGENT#direct");
        i.unwrap().get("reportOpen") == Some(&json!({"BOOL": true}))
    }

    /// The state that waits for the report stored its token.
    fn waits(&self) {
        self.set(
            "TURN#direct#000001",
            "reportTokenCiphertext",
            json!({"S": "ct-report"}),
        );
    }

    fn ended(&self) -> Vec<String> {
        let done = self.deps.callbacks.done.lock().unwrap();
        done.iter().map(|(ct, _)| ct.clone()).collect()
    }
}

/// `v` as the service's attribute value.
fn av(v: &Value) -> Value {
    match v {
        Value::String(s) => json!({"S": s}),
        Value::Number(n) => json!({"N": n.to_string()}),
        Value::Bool(b) => json!({"BOOL": b}),
        Value::Object(m) => {
            let m: serde_json::Map<_, _> = m.iter().map(|(k, v)| (k.clone(), av(v))).collect();
            json!({"M": m})
        }
        other => panic!("{other}"),
    }
}

#[tokio::test]
async fn i1527_a_turn_whose_report_follows_opens_the_report_before_the_machine_is_told() {
    let w = World::new("active");
    // The machine could not be told: the report is open already, so no moment of a delivered run is without it.
    *w.deps.callbacks.fail.lock().unwrap() = Some(CallbackError::Unavailable("down".into()));
    assert_eq!(w.turn_complete().await.status, 503);
    assert!(w.report_open(), "the Agent item says reportOpen");
    assert_eq!(w.turn_complete().await.status, 200);
    let done = w.deps.callbacks.done.lock().unwrap().clone();
    assert_eq!(done.len(), 1);
    assert_eq!(
        (done[0].0.as_str(), &done[0].1["reportFollows"]),
        ("ct-turn", &json!(true))
    );
}

#[tokio::test]
async fn i1527_a_call_that_proved_no_key_opens_no_report() {
    let w = World::new("active");
    // An Agent item from before the completion key: the route takes the call as it was, and the engine could have made it.
    let mut creds = w.fake.get(&format!("RUN#{RUN}"), "AGENT#direct").unwrap()["creds"].clone();
    creds["M"]
        .as_object_mut()
        .unwrap()
        .remove("completionKeySha256");
    w.set("AGENT#direct", "creds", creds);
    assert_eq!(w.turn_complete().await.status, 200);
    assert!(!w.report_open());
    let done = w.deps.callbacks.done.lock().unwrap().clone();
    assert!(done[0].1.get("reportFollows").is_none(), "{}", done[0].1);
}

#[tokio::test]
async fn i1527_a_delivered_run_gets_credentials_only_while_its_report_is_open() {
    for (status, open, want) in [
        ("complete", true, 200),
        ("paused", true, 200),
        ("stalled", true, 200),
        ("complete", false, 403),
        ("blocked", true, 403),
        ("cleared", true, 403),
    ] {
        let w = World::new(status);
        if open {
            w.set("AGENT#direct", "reportOpen", json!({"BOOL": true}));
        }
        let r = w.creds().await;
        assert_eq!(r.status, want, "{status}, open {open}: {}", r.body);
    }
    // Never after the binding is revoked, which is how the report ends.
    let w = World::new("complete");
    w.set("AGENT#direct", "reportOpen", json!({"BOOL": true}));
    let mut creds = w.fake.get(&format!("RUN#{RUN}"), "AGENT#direct").unwrap()["creds"].clone();
    creds["M"]["revoked"] = json!({"BOOL": true});
    w.set("AGENT#direct", "creds", creds);
    assert_eq!(w.creds().await.status, 403);
}

#[tokio::test]
async fn i1527_heartbeats_reach_the_state_that_waits_for_the_report_and_a_repeated_turn_complete_does_not()
 {
    let w = World::new("active");
    assert_eq!(w.turn_complete().await.status, 200);
    w.beat().await;
    assert!(
        w.deps.callbacks.alive.lock().unwrap().is_empty(),
        "no state waits yet"
    );
    w.waits();
    w.beat().await;
    assert_eq!(*w.deps.callbacks.alive.lock().unwrap(), ["ct-report"]);
    // agentd repeats a turn-complete whose answer was lost: the wait for the report goes on.
    assert_eq!(w.turn_complete().await.status, 200);
    assert_eq!(w.ended(), ["ct-turn"]);
}

#[tokio::test]
async fn i1527_the_end_of_the_report_is_kept_and_ends_the_wait_in_both_orders() {
    // The state waits already.
    let w = World::new("complete");
    assert_eq!(w.turn_complete().await.status, 200);
    w.waits();
    let r = w.report_complete(true, 1, pin()).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(w.ended(), ["ct-turn", "ct-report"]);
    assert_eq!(
        w.turn("reportPin").unwrap()["M"]["versionId"],
        json!({"S": "v1"})
    );
    assert!(w.turn("reportEndedAt").is_some());
    // Nothing keeps a wait alive that has ended.
    w.beat().await;
    assert!(w.deps.callbacks.alive.lock().unwrap().is_empty());

    // The report ends first: it is on the Turn item, where the state that waits looks after it stored its token.
    let w = World::new("active");
    assert_eq!(w.turn_complete().await.status, 200);
    assert_eq!(w.report_complete(true, 1, Value::Null).await.status, 200);
    assert_eq!(w.ended(), ["ct-turn"]);
    assert!(w.turn("reportEndedAt").is_some() && w.turn("reportPin").is_none());
}

#[tokio::test]
async fn i1527_a_repeated_end_changes_nothing_and_a_failed_wake_up_is_asked_again() {
    let w = World::new("complete");
    assert_eq!(w.turn_complete().await.status, 200);
    w.waits();
    *w.deps.callbacks.fail.lock().unwrap() = Some(CallbackError::Unavailable("down".into()));
    assert_eq!(w.report_complete(true, 1, pin()).await.status, 503);
    let first = w.turn("reportEndedAt");
    assert!(first.is_some(), "kept before the wake-up");
    let mut other = pin();
    other["versionId"] = json!("v2");
    assert_eq!(w.report_complete(true, 1, other).await.status, 200);
    assert_eq!(w.ended(), ["ct-turn", "ct-report"]);
    assert_eq!(
        w.turn("reportPin").unwrap()["M"]["versionId"],
        json!({"S": "v1"})
    );
    // The state is gone: its own time ended the wait.
    *w.deps.callbacks.fail.lock().unwrap() = Some(CallbackError::Closed("gone".into()));
    assert_eq!(w.report_complete(true, 1, pin()).await.status, 200);
}

#[tokio::test]
async fn i1527_a_delivered_run_gets_no_credentials_after_its_report_ended_though_the_wake_up_failed()
 {
    let w = World::new("complete");
    assert_eq!(w.turn_complete().await.status, 200);
    w.waits();
    *w.deps.callbacks.fail.lock().unwrap() = Some(CallbackError::Unavailable("down".into()));
    assert_eq!(w.report_complete(true, 1, pin()).await.status, 503);
    let r = w.creds().await;
    assert_eq!(r.status, 403, "{}", r.body);
    // The wake-up is still asked again.
    assert_eq!(w.report_complete(true, 1, pin()).await.status, 200);
}

#[tokio::test]
async fn i1527_a_report_complete_without_the_key_of_another_session_or_with_a_bad_record_writes_nothing()
 {
    let w = World::new("complete");
    let mut bad = pin();
    bad["sha256"] = json!("x");
    for (key, turn, report, want) in [
        (false, 1, pin(), 403),
        (true, 2, pin(), 409),
        (true, 1, bad, 400),
    ] {
        let r = w.report_complete(key, turn, report).await;
        assert_eq!(r.status, want, "{}", r.body);
    }
    assert!(w.turn("reportEndedAt").is_none() && w.turn("reportPin").is_none());
}
