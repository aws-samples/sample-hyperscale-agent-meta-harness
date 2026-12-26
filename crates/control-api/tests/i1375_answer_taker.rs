//! Issue 1375, points 2, 3, 5 and 6, at the service: an accepted answer writes one harness event (`run.waiting`, kind `answer-accepted`) in
//! the write that queues its control, so every reader of the events sees it from that moment; an answer no session can take is refused with
//! the way on; when the service cannot know, it accepts. The route runs over the real `DynamoStore` and the in-memory table (no network).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::i309_support;

use control_api::aws::DynamoStore;
use control_api::handler::{
    Blobs, DeployedAs, Deps, Execution, StoreError, V1Request, handle_logged,
};
use control_api::ids::rfc3339;
use harness_protocol::api::v1::DownloadUrlResponse;
use harness_protocol::store::{event_shard, keys};
use i309_support::{Fake, Hook};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
const REQ: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
const TEXT: &str = "Poll the log file instead.";

fn me() -> String {
    format!(
        "arn:aws:sts::{}:assumed-role/Admin/someone",
        harness_protocol::target::E2E_ACCOUNT
    )
}

/// RFC 3339 of now plus `delta` seconds.
fn at(delta: i64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    rfc3339(now.checked_add_signed(delta).unwrap())
}

/// A JSON value as an attribute value of the table's own JSON.
fn av(v: &Value) -> Value {
    match v {
        Value::Null => json!({"NULL": true}),
        Value::Bool(b) => json!({"BOOL": b}),
        Value::Number(n) => json!({"N": n.to_string()}),
        Value::String(s) => json!({"S": s}),
        Value::Array(a) => json!({"L": a.iter().map(av).collect::<Vec<_>>()}),
        Value::Object(o) => {
            json!({"M": o.iter().map(|(k, x)| (k.clone(), av(x))).collect::<serde_json::Map<_, _>>()})
        }
    }
}

fn put(table: &Fake, pk: String, sk: String, v: Value) {
    let mut item = av(&v)["M"].clone();
    item["PK"] = json!({"S": pk});
    item["SK"] = json!({"S": sk});
    table.put(item);
}

fn agent_shard() -> u8 {
    event_shard(harness_protocol::envelope::Authority::Agent, Some("direct"))
}

/// A stored event: of the direct agent, or of the harness when `kind` names a `run.waiting`.
fn put_event(table: &Fake, id: &str, harness: bool, value: Value) {
    let shard = if harness { 0 } else { agent_shard() };
    let mut e = json!({"schemaVersion": 1, "eventId": id, "runId": RUN, "seq": 1, "ts": at(-60),
        "type": if harness { "run.waiting" } else { "turn.progress" },
        "authority": if harness { "harness" } else { "agent" },
        "payload": {"kind": "inline", "value": value}});
    if !harness {
        e["agentId"] = json!("direct");
    }
    put(
        table,
        keys::event_pk(RUN, shard),
        id.to_string(),
        json!({"envelope": e}),
    );
}

fn put_run(table: &Fake, extra: Value) {
    let mut v = json!({"runId": RUN, "ownerPrincipalArn": me(), "promptSha256": "cd".repeat(32),
        "target": {"mode": "s3-only"}, "status": "active", "phase": "green", "enginePolicyVersion": 1,
        "createdAt": at(-3600), "version": 3});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    put(table, keys::run_pk(RUN), keys::META.to_string(), v);
}

fn put_agent(table: &Fake, extra: Value) {
    let mut v = json!({"runId": RUN, "agentId": "direct", "taskId": "root", "attempt": 1, "runtimeArn": "r",
        "runtimeSessionId": "s", "generation": 1, "engine": "cline", "engineVersion": "3.0.71", "transport": "acp",
        "modelId": "us.anthropic.claude-opus-5-5", "pool": "direct", "status": "running", "version": 1,
        "sessionGeneration": 1, "generationStartedAt": at(-3000), "heartbeatAt": at(-20)});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    put(table, keys::run_pk(RUN), keys::agent_sk("direct"), v);
}

/// An active run whose live session asked one question.
fn asked() -> Fake {
    let t = Fake::new();
    put_run(&t, json!({}));
    put_agent(&t, json!({}));
    put_event(
        &t,
        REQ,
        false,
        json!({"turn": 1, "kind": "needs-input", "requestId": REQ, "n": 1, "reason": "engine_stop", "title": "Cline stopped",
               "blocking": true, "options": ["continue_with_prompt", "finish"], "canContinue": true, "waitS": 1800,
               "expiresAt": at(1800), "reportsTaken": true}),
    );
    t
}

struct Stub;

impl Blobs for Stub {
    async fn put(&self, key: &str, _: &[u8]) -> Result<String, StoreError> {
        Ok(format!("s3://b/{key}"))
    }
    fn bucket(&self) -> &str {
        "b"
    }
    async fn presign_get(&self, _: &str, _: Duration) -> Result<DownloadUrlResponse, StoreError> {
        Err(StoreError::Unavailable("not used".into()))
    }
}

impl Execution for Stub {
    async fn start(&self, _: &str, _: &Value) -> Result<(), StoreError> {
        Ok(())
    }
    async fn deployment(&self) -> Result<DeployedAs, StoreError> {
        Ok(DeployedAs::default())
    }
}

async fn call(table: &Fake, method: &str, path: &str, body: Value) -> (u16, Value, Vec<String>) {
    let deps = Deps {
        store: DynamoStore {
            client: table.client(),
            table: "hamh-live-harness".into(),
        },
        blobs: Stub,
        execution: Stub,
        account: harness_protocol::target::E2E_ACCOUNT.into(),
        operators: vec![],
        controllers: vec![],
        repo_names: Default::default(),
        default_model: None,
        default_engine: None,
        opencode_default_model: None,
        workflow_files: false,
        test_authority: false,
    };
    let req = V1Request {
        method: method.into(),
        path: path.into(),
        caller_arn: Some(me()),
        source_ip: None,
        headers: BTreeMap::new(),
        query: BTreeMap::new(),
        body: if body.is_null() {
            String::new()
        } else {
            body.to_string()
        },
    };
    let (out, logs) = handle_logged(req, &deps).await;
    (out.status, serde_json::from_str(&out.body).unwrap(), logs)
}

async fn answer(table: &Fake, body: Value) -> (u16, Value) {
    let (s, v, _) = call(table, "POST", &format!("/v1/runs/{RUN}/input"), body).await;
    (s, v)
}

fn say() -> Value {
    json!({"requestId": REQ, "action": "continue_with_prompt", "text": TEXT})
}

/// The `answer-accepted` events of the harness shard, in the table's own JSON.
fn accepted(table: &Fake) -> Vec<Value> {
    table
        .partition(&keys::event_pk(RUN, 0))
        .into_iter()
        .filter_map(|i| i.get("envelope").cloned())
        .filter(|e| e["M"]["payload"]["M"]["value"]["M"]["kind"]["S"] == json!("answer-accepted"))
        .collect()
}

fn control(table: &Fake) -> bool {
    table
        .get(&keys::run_pk(RUN), &keys::control_sk("direct", REQ))
        .is_some()
}

#[tokio::test]
async fn i1375_an_accepted_answer_and_its_event_are_one_write() {
    let t = asked();
    let (status, v) = answer(&t, say()).await;
    assert_eq!((status, v["state"].as_str()), (202, Some("queued")), "{v}");
    assert!(control(&t));
    let events = accepted(&t);
    assert_eq!(events.len(), 1, "one event for one answer");
    let value = &events[0]["M"]["payload"]["M"]["value"]["M"];
    assert_eq!(value["requestId"]["S"], REQ);
    assert_eq!(value["action"]["S"], "continue_with_prompt");
    assert_eq!(events[0]["M"]["authority"]["S"], "harness");
    assert!(
        !events[0].to_string().contains(TEXT),
        "the text is in no event"
    );
    // A repeat is the same answer: no second control and no second event.
    let (status, v) = answer(&t, say()).await;
    assert_eq!(
        (status, v["state"].as_str()),
        (200, Some("already-queued")),
        "{v}"
    );
    assert_eq!(accepted(&t).len(), 1);
}

/// A write the table refuses stores neither half.
#[tokio::test]
async fn i1375_a_failed_write_accepts_nothing() {
    let t = asked();
    t.hook(|op, _, _| match op {
        "TransactWriteItems" | "PutItem" => Hook::Answer(
            500,
            json!({"__type": "InternalServerError", "message": "down"}),
        ),
        _ => Hook::Pass,
    });
    let (status, v) = answer(&t, say()).await;
    assert_eq!(status, 503, "{v}");
    assert!(!control(&t));
    assert!(accepted(&t).is_empty());
}

/// The run list and the run's own route: the question waits for nobody once it is answered, and the row says where the answer is.
#[tokio::test]
async fn i1375_the_summary_carries_the_answer_in_place_of_the_open_question() {
    let t = asked();
    let path = format!("/v1/runs/{RUN}");
    let (_, v, _) = call(&t, "GET", &path, Value::Null).await;
    assert_eq!(v["summary"]["needsInput"]["requestId"], REQ, "{v}");
    assert!(v["summary"].get("answeredInput").is_none(), "{v}");
    assert_eq!(answer(&t, say()).await.0, 202);
    let (_, v, _) = call(&t, "GET", &path, Value::Null).await;
    assert!(v["summary"].get("needsInput").is_none(), "{v}");
    // The newest event of the session is still the question, however long it waited: no reader may call that a run without progress.
    assert!(v["summary"].get("progress").is_none(), "{v}");
    let a = &v["summary"]["answeredInput"];
    assert_eq!(a["requestId"], REQ, "{v}");
    assert_eq!(a["action"], "continue_with_prompt");
    assert_eq!(a["state"], "waiting");
    assert!(a["acceptedAt"].is_string());
    put_event(
        &t,
        "01M5A2R7K3C9XJ4D8E6FQ0WT2A",
        false,
        json!({"turn": 1, "answerTaken": {"requestId": REQ, "action": "continue_with_prompt", "takenAt": at(0)}}),
    );
    let (_, v, _) = call(&t, "GET", &path, Value::Null).await;
    assert_eq!(v["summary"]["answeredInput"]["state"], "taken", "{v}");
    assert!(v["summary"]["progress"].is_object(), "{v}");
}

/// Another answer to an answered question: the refusal says that the first one waits, not that the question was answered.
#[tokio::test]
async fn i1375_another_answer_hears_that_the_first_one_waits() {
    let t = asked();
    assert_eq!(answer(&t, say()).await.0, 202);
    let finish = json!({"requestId": REQ, "action": "finish"});
    let (status, v) = answer(&t, finish.clone()).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some("already-answered"))
    );
    let words = v["message"].as_str().unwrap();
    assert!(
        words.contains("waiting for the session to take it"),
        "{words}"
    );
    assert!(!words.contains("already answered"), "{words}");
    // Once the session took it, the question was answered.
    put_event(
        &t,
        "01M5A2R7K3C9XJ4D8E6FQ0WT2A",
        false,
        json!({"turn": 1, "answerTaken": {"requestId": REQ, "action": "continue_with_prompt", "takenAt": at(0)}}),
    );
    let (_, v) = answer(&t, finish).await;
    assert_eq!(
        v["message"],
        "this question was already answered with continue_with_prompt"
    );
}

/// `answer` is refused with `code`, stores nothing, and names every word of `says`.
async fn refused(t: &Fake, code: &str, says: &[&str]) {
    let (status, v) = answer(t, say()).await;
    assert_eq!((status, v["code"].as_str()), (409, Some(code)), "{v}");
    let words = v["message"].as_str().unwrap();
    for w in says {
        assert!(words.contains(w), "{w:?} missing: {words}");
    }
    assert!(!control(t), "nothing is stored");
    assert!(accepted(t).is_empty());
}

#[tokio::test]
async fn i1375_an_answer_to_a_run_that_ended_is_refused_with_the_way_on() {
    for (status, says) in [
        ("complete", "ham continue"),
        ("paused", "ham continue"),
        ("stalled", "ham continue"),
        ("blocked", "--snapshot"),
        ("cleared", "--snapshot"),
    ] {
        let t = asked();
        put_run(&t, json!({"status": status}));
        refused(&t, "run-finished", &[status, says, RUN]).await;
    }
    // The run delivers what it has: its session is over although the Agent item still says `running`.
    let t = asked();
    put_run(&t, json!({"phase": "delivering"}));
    refused(&t, "no-live-session", &["delivering", "ham continue"]).await;
}

/// What the service stores says that the session is gone and no new one is planned: its own word that the run ends after the session, and a
/// session silent for longer than the rule of a lost session whose run takes no further one.
#[tokio::test]
async fn i1375_an_answer_to_a_session_that_is_gone_for_good_is_refused_with_the_way_on() {
    let way = [
        "no new one is planned",
        "ends by itself",
        "ham continue",
        RUN,
    ];
    for kind in ["session-lost", "session-ended"] {
        let t = asked();
        put_event(
            &t,
            "01M5A2R7K3C9XJ4D8E6FQ0WT2A",
            true,
            json!({"kind": kind, "session": 1, "decidedAt": at(-5), "then": "end"}),
        );
        refused(&t, "no-live-session", &way).await;
    }
    // No heartbeat for longer than the rule, and the run has used the total time it was given.
    let t = asked();
    put_run(&t, json!({"maxRunS": 3600}));
    put_agent(
        &t,
        json!({"heartbeatAt": at(-700), "generationStartedAt": at(-3700)}),
    );
    refused(&t, "no-live-session", &way).await;
    // The same silence on a run the user stopped: no session follows, and the run delivers by itself.
    let t = asked();
    put_run(&t, json!({"cancelRequestedAt": at(-650)}));
    put_agent(&t, json!({"heartbeatAt": at(-700)}));
    refused(
        &t,
        "no-live-session",
        &["no new one is planned", "ham continue"],
    )
    .await;
}

/// The service cannot know: it accepts, and the state tells the rest.
#[tokio::test]
async fn i1375_when_the_service_cannot_know_it_accepts() {
    // A silent session: a new one starts while the run has time left.
    let t = asked();
    put_agent(&t, json!({"heartbeatAt": at(-700)}));
    assert_eq!(answer(&t, say()).await.0, 202);
    // A cancelled run whose session still beats takes its answer.
    let t = asked();
    put_run(&t, json!({"cancelRequestedAt": at(-5)}));
    assert_eq!(answer(&t, say()).await.0, 202);
    // The word is about an earlier session than the one that runs.
    let t = asked();
    put_agent(&t, json!({"sessionGeneration": 2}));
    put_event(
        &t,
        "01M5A2R7K3C9XJ4D8E6FQ0WT0A",
        true,
        json!({"kind": "session-ended", "session": 1, "decidedAt": at(-900), "then": "end"}),
    );
    assert_eq!(answer(&t, say()).await.0, 202);
    // A session the service started again after its word that the run ends: the one repair attempt.
    let t = asked();
    for (id, v) in [
        (
            "01M5A2R7K3C9XJ4D8E6FQ0WT2A",
            json!({"kind": "session-ended", "session": 1, "decidedAt": at(-9), "then": "end"}),
        ),
        (
            "01M5A2R7K3C9XJ4D8E6FQ0WT2B",
            json!({"kind": "secret-repair", "session": 2, "findings": [], "leftOut": 1}),
        ),
    ] {
        put_event(&t, id, true, v);
    }
    assert_eq!(answer(&t, say()).await.0, 202);
    // The read of the service's words fails (once: the append that writes the answer reads the same shard).
    let t = asked();
    let mut failed = false;
    t.hook(move |op, b, _| {
        if !failed && op == "Query" && b.to_string().contains(&keys::event_pk(RUN, 0)) {
            failed = true;
            Hook::Answer(
                500,
                json!({"__type": "InternalServerError", "message": "down"}),
            )
        } else {
            Hook::Pass
        }
    });
    let (status, v) = answer(&t, say()).await;
    assert_eq!(status, 202, "{v}");
}

/// A run that ends by itself delivers its saved copy without help. A cancel there would label it as stopped by its user and switch off the
/// repair of a found secret, so no refusal of such a run advises one; it is the way on only where nothing stored ends the run.
#[tokio::test]
async fn i1375_a_cancel_is_the_way_on_only_where_nothing_else_ends_the_run() {
    let word = |kind: &str, then: &str| json!({"kind": kind, "session": 1, "decidedAt": at(-5), "then": then});
    async fn words(t: &Fake) -> String {
        let (status, v) = answer(t, say()).await;
        assert_eq!(
            (status, v["code"].as_str()),
            (409, Some("no-live-session")),
            "{v}"
        );
        v["message"].as_str().unwrap().to_string()
    }
    for agent in ["running", "stopped"] {
        for kind in ["session-lost", "session-ended"] {
            let t = asked();
            put_agent(&t, json!({"status": agent}));
            put_event(&t, "01M5A2R7K3C9XJ4D8E6FQ0WT2A", true, word(kind, "end"));
            let said = words(&t).await;
            assert!(said.contains("ends by itself"), "{agent} {kind}: {said}");
            assert!(!said.contains("ham cancel"), "{agent} {kind}: {said}");
        }
    }
    // The run saved no copy: nothing is promised.
    let t = asked();
    let mut none = word("session-lost", "end");
    none["delivers"] = json!("nothing");
    put_event(&t, "01M5A2R7K3C9XJ4D8E6FQ0WT2A", true, none);
    let said = words(&t).await;
    assert!(said.contains("saved no copy"), "{said}");
    assert!(!said.contains("ham continue"), "{said}");
    // The session has ended and the service starts another one: a cancel would stop a run that goes on.
    let t = asked();
    put_agent(&t, json!({"status": "stopped"}));
    put_event(
        &t,
        "01M5A2R7K3C9XJ4D8E6FQ0WT2A",
        true,
        word("session-lost", "restart"),
    );
    let said = words(&t).await;
    assert!(said.contains("asks again"), "{said}");
    assert!(!said.contains("ham cancel"), "{said}");
    // A session that is gone and no word of the service on what follows.
    let t = asked();
    put_agent(&t, json!({"status": "stopped"}));
    let said = words(&t).await;
    assert!(said.contains(&format!("ham cancel {RUN}")), "{said}");
}

/// The worker's word that it took the answer.
fn put_taken(t: &Fake) {
    put_event(
        t,
        "01M5A2R7K3C9XJ4D8E6FQ0WT1P",
        false,
        json!({"turn": 1, "answerTaken": {"requestId": REQ, "action": "continue_with_prompt", "takenAt": at(0)}}),
    );
}

/// The same answer again, after the session took it, is the same answer whatever became of the run since: a retry of a client that lost the
/// reply never hears that no session can take it. One no session took is refused, and so is another answer.
#[tokio::test]
async fn i1375_the_same_answer_after_the_session_took_it_is_one_answer() {
    type Change = fn(&Fake);
    let changes: [(&str, Change); 5] = [
        ("complete", |t| put_run(t, json!({"status": "complete"}))),
        ("blocked", |t| put_run(t, json!({"status": "blocked"}))),
        ("delivering", |t| put_run(t, json!({"phase": "delivering"}))),
        ("stopped", |t| put_agent(t, json!({"status": "stopped"}))),
        ("ending", |t| {
            put_event(
                t,
                "01M5A2R7K3C9XJ4D8E6FQ0WT2A",
                true,
                json!({"kind": "session-lost", "session": 1, "decidedAt": at(-5), "then": "end"}),
            );
        }),
    ];
    for (label, change) in changes {
        for took in [true, false] {
            let t = asked();
            assert_eq!(answer(&t, say()).await.0, 202);
            if took {
                put_taken(&t);
            }
            change(&t);
            let (status, v) = answer(&t, say()).await;
            if took {
                assert_eq!(
                    (status, v["state"].as_str()),
                    (200, Some("already-queued")),
                    "{label}: {v}"
                );
            } else {
                assert_eq!(status, 409, "{label}: {v}");
            }
            let (status, v) = answer(&t, json!({"requestId": REQ, "action": "finish"})).await;
            assert_eq!(status, 409, "{label}, another answer: {v}");
            assert_eq!(accepted(&t).len(), 1, "{label}: one answer");
        }
    }
}

/// The run's last session makes only the test report: no turn follows it, so an answer is refused in the words of that case, before and
/// after that session has started, and after another one took its place.
#[tokio::test]
async fn i1375_an_answer_to_a_run_that_makes_its_test_report_is_refused() {
    let ended = json!({"kind": "session-ended", "session": 1, "decidedAt": at(-90), "reason": "engine-stop",
        "then": "restart", "nextSession": 2});
    for (session, lost) in [(1, false), (2, false), (3, true)] {
        let t = asked();
        put_agent(&t, json!({"sessionGeneration": session}));
        put_event(&t, "01M5A2R7K3C9XJ4D8E6FQ0WT2A", true, ended.clone());
        if lost {
            let word = json!({"kind": "session-lost", "session": 2, "decidedAt": at(-5), "cause": "no-heartbeat", "silenceS": 600,
                "lostInARow": 1, "then": "restart", "nextSession": 3});
            put_event(&t, "01M5A2R7K3C9XJ4D8E6FQ0WT2B", true, word);
        }
        refused(
            &t,
            "no-live-session",
            &[
                "making its test report",
                "no turn follows to take an answer",
            ],
        )
        .await;
    }
}

/// No text of an answer leaves the control that carries it: not in an event, the run's summary, a reply or a log line, whether the answer is
/// accepted, repeated, refused or fails.
#[tokio::test]
async fn i1375_the_service_writes_no_text_of_an_answer() {
    let t = asked();
    let input = format!("/v1/runs/{RUN}/input");
    let mut seen = Vec::new();
    let mut post = async |t: &Fake| {
        let (_, v, logs) = call(t, "POST", &input, say()).await;
        seen.push(v.to_string());
        seen.extend(logs);
    };
    post(&t).await;
    post(&t).await;
    put_taken(&t);
    put_run(&t, json!({"status": "complete"}));
    post(&t).await;
    let failing = asked();
    failing.hook(|op, _, _| {
        if op == "TransactWriteItems" {
            Hook::Answer(
                500,
                json!({"__type": "InternalServerError", "message": "down"}),
            )
        } else {
            Hook::Pass
        }
    });
    post(&failing).await;
    let (_, v, logs) = call(&t, "GET", &format!("/v1/runs/{RUN}"), Value::Null).await;
    seen.push(v.to_string());
    seen.extend(logs);
    for shard in [0, agent_shard()] {
        let stored = t.partition(&keys::event_pk(RUN, shard));
        assert!(!stored.is_empty());
        seen.extend(stored.into_iter().map(|i| Value::Object(i).to_string()));
    }
    for s in seen {
        assert!(!s.contains(TEXT), "{s}");
    }
}

/// Another answer to a question whose session was lost: the first one waits for no session any more, and the refusal does not say that it does.
#[tokio::test]
async fn i1375_another_answer_after_a_lost_session_hears_that_it_was_lost() {
    let t = asked();
    assert_eq!(answer(&t, say()).await.0, 202);
    put_event(
        &t,
        "01M5A2R7K3C9XJ4D8E6FQ0WT2A",
        true,
        json!({"kind": "session-lost", "session": 1, "decidedAt": at(-5), "then": "restart", "nextSession": 2}),
    );
    let (status, v) = answer(&t, json!({"requestId": REQ, "action": "finish"})).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some("already-answered")),
        "{v}"
    );
    let words = v["message"].as_str().unwrap();
    assert!(!words.contains("waiting for the session"), "{words}");
    assert!(
        words.contains("its session was lost before it used your answer"),
        "{words}"
    );
}

/// The window closed and the run ends without a session that took the answer: the same answer again is refused, never called queued.
#[tokio::test]
async fn i1375_a_repeat_after_the_window_is_not_queued_for_a_run_that_ends() {
    let t = asked();
    assert_eq!(answer(&t, say()).await.0, 202);
    put_event(
        &t,
        REQ,
        false,
        json!({"turn": 1, "kind": "needs-input", "requestId": REQ, "n": 1, "reason": "engine_stop", "title": "Cline stopped",
               "blocking": true, "options": ["continue_with_prompt", "finish"], "canContinue": true, "waitS": 1800,
               "expiresAt": at(-600), "reportsTaken": true}),
    );
    put_event(
        &t,
        "01M5A2R7K3C9XJ4D8E6FQ0WT2A",
        true,
        json!({"kind": "session-lost", "session": 1, "decidedAt": at(-5), "then": "end"}),
    );
    let (status, v) = answer(&t, say()).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some("no-live-session")),
        "{v}"
    );
}

/// Another answer to a question that closed at the time limit while the first one waited: it waits no more. When the events cannot be read the
/// refusal says only that the question has an answer.
#[tokio::test]
async fn i1375_another_answer_never_hears_that_a_closed_question_waits() {
    let finish = json!({"requestId": REQ, "action": "finish"});
    let t = asked();
    assert_eq!(answer(&t, say()).await.0, 202);
    put_event(
        &t,
        "01M5A2R7K3C9XJ4D8E6FQ0WT2A",
        false,
        json!({"turn": 1, "kind": "input-closed", "requestId": REQ, "how": "deadline", "waitedS": 60}),
    );
    let (_, v) = answer(&t, finish.clone()).await;
    let closed = v["message"].as_str().unwrap().to_string();
    let t = asked();
    assert_eq!(answer(&t, say()).await.0, 202);
    t.hook(|op, b, _| {
        if op == "Query" && b.to_string().contains(&keys::event_pk(RUN, agent_shard())) {
            Hook::Answer(
                500,
                json!({"__type": "InternalServerError", "message": "down"}),
            )
        } else {
            Hook::Pass
        }
    });
    let (status, v) = answer(&t, finish).await;
    assert_eq!(status, 409, "{v}");
    let unread = v["message"].as_str().unwrap().to_string();
    for said in [&closed, &unread] {
        assert!(
            !said.contains("waiting for the session"),
            "{closed} | {unread}"
        );
    }
    assert!(closed.contains("your answer was not used"), "{closed}");
}

/// The user stopped the run after the service said that a new session follows: none does, and no refusal promises one.
#[tokio::test]
async fn i1375_a_cancelled_run_promises_no_new_session() {
    let t = asked();
    put_run(&t, json!({"cancelRequestedAt": at(-5)}));
    put_agent(&t, json!({"status": "stopped"}));
    put_event(
        &t,
        "01M5A2R7K3C9XJ4D8E6FQ0WT2A",
        true,
        json!({"kind": "session-lost", "session": 1, "decidedAt": at(-9), "then": "restart", "nextSession": 2}),
    );
    let (status, v) = answer(&t, say()).await;
    assert_eq!(status, 409, "{v}");
    let said = v["message"].as_str().unwrap();
    assert!(said.contains("Your cancel is recorded"), "{said}");
    assert!(!said.contains("asks again"), "{said}");
}

/// The service said that a new session follows the lost one. That word is newer than what the lease of the lost session tells, so a run whose
/// first session used the whole time the lease rule counts is not called ending.
#[tokio::test]
async fn i1375_the_word_that_a_session_follows_wins_over_the_lease() {
    let t = asked();
    put_run(&t, json!({"maxRunS": 3600}));
    put_agent(
        &t,
        json!({"status": "stopped", "heartbeatAt": at(-700), "generationStartedAt": at(-3700)}),
    );
    put_event(
        &t,
        "01M5A2R7K3C9XJ4D8E6FQ0WT2A",
        true,
        json!({"kind": "session-lost", "session": 1, "decidedAt": at(-30), "then": "restart", "nextSession": 2}),
    );
    let (status, v) = answer(&t, say()).await;
    assert_eq!(status, 409, "{v}");
    let said = v["message"].as_str().unwrap();
    assert!(said.contains("asks again"), "{said}");
    assert!(!said.contains("ends by itself"), "{said}");
}

/// The Run item holds the cancel before its event is read: a run that was to make its test report hears of the cancel too.
#[tokio::test]
async fn i1375_a_cancelled_run_makes_no_test_report() {
    let t = asked();
    put_run(&t, json!({"cancelRequestedAt": at(-5)}));
    put_event(
        &t,
        "01M5A2R7K3C9XJ4D8E6FQ0WT2A",
        true,
        json!({"kind": "session-ended", "session": 1, "decidedAt": at(-9), "reason": "engine-stop", "then": "restart", "nextSession": 2}),
    );
    let (status, v) = answer(&t, say()).await;
    assert_eq!(status, 409, "{v}");
    let said = v["message"].as_str().unwrap();
    assert!(said.contains("Your cancel is recorded"), "{said}");
    assert!(!said.contains("test report"), "{said}");
}

/// Each call of `op` whose request names `part` fails; the others reach the table.
fn fail(t: &Fake, op: &'static str, part: String) {
    t.hook(move |called, b, _| {
        if called == op && b.to_string().contains(&part) {
            let down = json!({"__type": "InternalServerError", "message": "down"});
            Hook::Answer(500, down)
        } else {
            Hook::Pass
        }
    });
}

/// What was read says that no session can take the answer. A later read that fails (the question, or the stored answer while the worker's
/// events say that no session took one) changes nothing about that: the refusal stands, and no 503 asks for a retry.
#[tokio::test]
async fn i1375_a_failed_read_does_not_undo_a_certain_refusal() {
    // The question cannot be read, and the run ends.
    let t = asked();
    let word = json!({"kind": "session-ended", "session": 1, "decidedAt": at(-5), "reason": "run-time", "then": "end"});
    put_event(&t, "01M5A2R7K3C9XJ4D8E6FQ0WT2A", true, word);
    fail(&t, "GetItem", keys::event_pk(RUN, agent_shard()));
    let (status, v) = answer(&t, say()).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some("no-live-session")),
        "{v}"
    );
    // The stored answer cannot be read, and the run has ended.
    let t = asked();
    put_run(&t, json!({"status": "complete"}));
    fail(&t, "GetItem", keys::control_sk("direct", REQ));
    let (status, v) = answer(&t, say()).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some("run-finished")),
        "{v}"
    );
}

/// What stays: when no refusal is certain, a failed read is a 503. The question of a run that goes on; and, on a run that ended, one of the
/// two reads that tell the same answer again from another one, once a session took an answer or this very answer is stored.
#[tokio::test]
async fn i1375_a_failed_read_that_decides_nothing_asks_for_a_retry() {
    let t = asked();
    fail(&t, "GetItem", keys::event_pk(RUN, agent_shard()));
    assert_eq!(answer(&t, say()).await.0, 503);
    for (op, part) in [
        ("GetItem", keys::control_sk("direct", REQ)),
        ("Query", keys::event_pk(RUN, agent_shard())),
    ] {
        let t = asked();
        assert_eq!(answer(&t, say()).await.0, 202);
        put_taken(&t);
        put_run(&t, json!({"status": "complete"}));
        fail(&t, op, part);
        assert_eq!(answer(&t, say()).await.0, 503, "{op}");
    }
}

/// Session 2 is bound and works: the question of session 1 is older than that session.
fn next_session_works(t: &Fake) {
    put_agent(
        t,
        json!({"sessionGeneration": 2, "generation": 2, "generationStartedAt": at(-30), "heartbeatAt": at(-5)}),
    );
}

/// An answer with the request id of an earlier session's question: the session that works knows no such question, so the answer is refused in
/// the words of a closed question and stored nowhere, before and after that session wrote its start, and whatever word of the end was read.
#[tokio::test]
async fn i1375_an_answer_to_a_question_of_an_earlier_session_is_refused() {
    let word = |kind: &str| json!({"kind": kind, "session": 1, "decidedAt": at(-40), "reason": "time-limit", "then": "restart", "nextSession": 2});
    for (told, says) in [
        (Some("session-lost"), "closed when its session was lost"),
        (Some("session-ended"), "closed when its session ended"),
        (None, "closed when its session was lost"),
    ] {
        for wrote_its_start in [false, true] {
            let t = asked();
            if let Some(kind) = told {
                put_event(&t, "01M5A2R7K3C9XJ4D8E6FQ0WT2A", true, word(kind));
            }
            next_session_works(&t);
            if wrote_its_start {
                put_start(&t, "01M5A2R7K3C9XJ4D8E6FQ0WT2B", 2);
            }
            let (status, v) = answer(&t, say()).await;
            let label = format!("{told:?}, start {wrote_its_start}: {v}");
            assert_eq!(
                (status, v["code"].as_str()),
                (410, Some("request-expired")),
                "{label}"
            );
            let words = v["message"].as_str().unwrap();
            for w in [
                says,
                "a new session asks again when it needs your answer",
                "was not sent",
            ] {
                assert!(words.contains(w), "{w:?} missing: {label}");
            }
            assert!(
                !control(&t) && accepted(&t).is_empty(),
                "{label}: nothing is stored"
            );
        }
    }
}

/// The start of session `n`, as its worker writes it.
fn put_start(t: &Fake, id: &str, n: u32) {
    let e = json!({"schemaVersion": 1, "eventId": id, "runId": RUN, "seq": 1, "ts": at(-20), "type": "turn.started",
        "authority": "agent", "agentId": "direct",
        "payload": {"kind": "inline", "value": {"turn": 1, "engine": "cline", "session": n}}});
    let pk = keys::event_pk(RUN, agent_shard());
    put(t, pk, id.to_string(), json!({"envelope": e}));
}

/// The repeat of an answer that its lost session never took: it is not queued for the session that works now, which does not know the
/// question. One the session took is that one answer, and another answer hears what became of the first one: both pin what stays.
#[tokio::test]
async fn i1375_a_repeat_is_not_queued_for_a_later_session() {
    for took in [false, true] {
        let t = asked();
        assert_eq!(answer(&t, say()).await.0, 202);
        let key = (keys::run_pk(RUN), keys::control_sk("direct", REQ));
        let mut handed = Value::Object(t.get(&key.0, &key.1).unwrap());
        handed["deliveredAt"] = json!({"S": at(-60)});
        t.put(handed);
        if took {
            put_taken(&t);
        }
        let lost = json!({"kind": "session-lost", "session": 1, "decidedAt": at(-40), "then": "restart", "nextSession": 2});
        put_event(&t, "01M5A2R7K3C9XJ4D8E6FQ0WT2A", true, lost);
        next_session_works(&t);
        let (status, v) = answer(&t, say()).await;
        if took {
            assert_eq!(
                (status, v["state"].as_str()),
                (200, Some("already-queued")),
                "{v}"
            );
        } else {
            assert_eq!(
                (status, v["code"].as_str()),
                (410, Some("request-expired")),
                "{v}"
            );
            let words = v["message"].as_str().unwrap();
            assert!(
                words.contains("its session was lost before it used your answer"),
                "{words}"
            );
        }
        let item = Value::Object(t.get(&key.0, &key.1).unwrap());
        assert!(
            item.get("deliveredAt").is_some(),
            "took {took}: queued again: {item}"
        );
        let (status, v) = answer(&t, json!({"requestId": REQ, "action": "finish"})).await;
        assert_eq!(
            (status, v["code"].as_str()),
            (409, Some("already-answered")),
            "{v}"
        );
    }
}

/// The worker's own words close a question for the same session too: it closed it, or it asked a newer one.
#[tokio::test]
async fn i1375_an_answer_to_a_question_the_worker_closed_is_refused() {
    let newer = "01M5A2R7K3C9XJ4D8E6FQ0WT2A";
    for (v, says) in [
        (
            json!({"turn": 1, "kind": "input-closed", "requestId": REQ, "how": "cancelled", "waitedS": 60}),
            "closed by your cancel",
        ),
        (
            json!({"turn": 1, "kind": "needs-input", "requestId": newer, "n": 2, "reason": "engine_stop", "title": "t", "blocking": true,
                   "options": ["continue_with_prompt", "finish"], "canContinue": true, "waitS": 1800, "reportsTaken": true}),
            "replaced by a newer question",
        ),
    ] {
        let t = asked();
        put_event(&t, newer, false, v);
        let (status, v) = answer(&t, say()).await;
        assert_eq!(
            (status, v["code"].as_str()),
            (410, Some("request-expired")),
            "{v}"
        );
        let words = v["message"].as_str().unwrap();
        assert!(words.contains(says), "{words}");
        assert!(!control(&t) && accepted(&t).is_empty());
    }
}

/// What stays: the question of the session that works is open, whatever sessions came before it, and a failed read of what the worker said
/// after it is no knowledge.
#[tokio::test]
async fn i1375_an_answer_to_the_open_question_of_a_later_session_is_taken() {
    for fails in [false, true] {
        let t = asked();
        put_agent(
            &t,
            json!({"sessionGeneration": 2, "generationStartedAt": at(-90)}),
        );
        let lost = json!({"kind": "session-lost", "session": 1, "decidedAt": at(-100), "then": "restart", "nextSession": 2});
        // The two writers have two clocks: the word on session 1 can sort after the question of session 2.
        put_event(&t, "01M5A2R7K3C9XJ4D8E6FQ0WT2A", true, lost);
        put_start(&t, "01M5A2R7K3C9XJ4D8E6FQ0WT0B", 2);
        if fails {
            fail(&t, "Query", keys::event_pk(RUN, agent_shard()));
        }
        let (status, v) = answer(&t, say()).await;
        assert_eq!(
            (status, v["state"].as_str()),
            (202, Some("queued")),
            "fails {fails}: {v}"
        );
    }
}

/// The question of an earlier session is closed by what was read before: a read that fails after that, of the stored answer or of what the
/// worker said, changes nothing about it, and the answer is neither stored nor queued again for the session that works.
#[tokio::test]
async fn i1375_a_failed_read_queues_no_answer_for_a_later_session() {
    for (op, part) in [
        ("GetItem", keys::control_sk("direct", REQ)),
        ("Query", keys::event_pk(RUN, agent_shard())),
    ] {
        for stored in [false, true] {
            let t = asked();
            let key = (keys::run_pk(RUN), keys::control_sk("direct", REQ));
            if stored {
                assert_eq!(answer(&t, say()).await.0, 202);
                let mut handed = Value::Object(t.get(&key.0, &key.1).unwrap());
                handed["deliveredAt"] = json!({"S": at(-60)});
                t.put(handed);
            }
            next_session_works(&t);
            // The read fails until the refusal is made; what is asked after it can be read again.
            let mut failed = false;
            let wanted = part.clone();
            t.hook(move |called, b, _| {
                // The read of the events before the question goes backwards; what a failure of it means has a test of its own.
                let forward = b["ScanIndexForward"] != json!(false);
                if !failed && called == op && forward && b.to_string().contains(&wanted) {
                    failed = true;
                    let down = json!({"__type": "InternalServerError", "message": "down"});
                    Hook::Answer(500, down)
                } else {
                    Hook::Pass
                }
            });
            let (status, v) = answer(&t, say()).await;
            assert_eq!(
                (status, v["code"].as_str()),
                (410, Some("request-expired")),
                "{op}, stored {stored}: {v}"
            );
            assert_eq!(control(&t), stored, "{op}");
            if stored {
                let item = Value::Object(t.get(&key.0, &key.1).unwrap());
                assert!(
                    item.get("deliveredAt").is_some(),
                    "{op}: queued again: {item}"
                );
            }
        }
    }
}

/// The clock of the worker is behind the service's: its question reads as older than its own session. The start that session wrote before the
/// question says whose it is.
#[tokio::test]
async fn i1375_a_worker_with_a_late_clock_gets_its_answer() {
    let t = asked();
    next_session_works(&t);
    put_start(&t, "01M5A2R7K3C9XJ4D8E6FQ0WT0B", 2);
    let (status, v) = answer(&t, say()).await;
    assert_eq!((status, v["state"].as_str()), (202, Some("queued")), "{v}");
}

/// The question reads as older than the session that works, and whether that session asked it cannot be read: that decides nothing, so nothing
/// is stored and the client is asked to try again. The next try is taken.
#[tokio::test]
async fn i1375_an_unread_start_of_the_session_asks_for_a_retry() {
    let t = asked();
    next_session_works(&t);
    put_start(&t, "01M5A2R7K3C9XJ4D8E6FQ0WT0B", 2);
    let shard = keys::event_pk(RUN, agent_shard());
    let mut failed = false;
    // The read of the events before the question goes backwards.
    t.hook(move |called, b, _| {
        if !failed
            && called == "Query"
            && b["ScanIndexForward"] == json!(false)
            && b.to_string().contains(&shard)
        {
            failed = true;
            let down = json!({"__type": "InternalServerError", "message": "down"});
            Hook::Answer(500, down)
        } else {
            Hook::Pass
        }
    });
    let (status, v) = answer(&t, say()).await;
    assert_eq!(status, 503, "{v}");
    assert!(!control(&t) && accepted(&t).is_empty());
    assert_eq!(answer(&t, say()).await.0, 202);
}

/// Issue 1519: the session that asked ended before it took the answer, and the next one said that it did not use it. The same answer again is no
/// repeat of one a session took: it is refused with what became of the question.
#[tokio::test]
async fn i1519_an_answer_a_later_session_did_not_use_was_taken_by_none() {
    let t = asked();
    assert_eq!(answer(&t, say()).await.0, 202);
    put_agent(
        &t,
        json!({"sessionGeneration": 2, "generationStartedAt": at(-5)}),
    );
    put_event(
        &t,
        "01M5A2R7K3C9XJ4D8E6FQ0WT2A",
        true,
        json!({"kind": "session-ended", "session": 1, "decidedAt": at(-8), "reason": "time-limit", "then": "restart", "nextSession": 2}),
    );
    put_event(
        &t,
        "01M5A2R7K3C9XJ4D8E6FQ0WT2B",
        false,
        json!({"turn": 1, "kind": "input-ignored", "text": "t", "requestId": REQ, "why": "unknown-request"}),
    );
    let (status, v) = answer(&t, say()).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (410, Some("request-expired")),
        "{v}"
    );
    assert!(
        v["message"].as_str().unwrap().contains("was not used"),
        "{v}"
    );
}
