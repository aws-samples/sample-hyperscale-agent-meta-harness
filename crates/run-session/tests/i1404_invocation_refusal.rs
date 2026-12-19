//! Issue 1404: a start that the invocation check refuses (`validate_direct_invocation`, the words `invocation: <rule>`) is a refused start,
//! never a lost session. The check runs after the Turn item and the Agent item are written and the credentials are minted, so the run has an
//! Agent item and a Turn item that was never invoked. Every input of the first session's invocation is fixed for the run, so another start
//! would be refused the same way: the loop starts no further session, writes no session-lost event and counts none, and the run ends blocked
//! with the outcome of a start that failed before the prompt and the refusal's own words. A Codex run is not refused at all.
//!
//! The real `statemachines/direct.asl.json` is walked over the in-memory ports, as `tests/i1206_refused_start.rs` does.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectOutcome, banned_claim_word};
use harness_protocol::direct_input::SESSION_LOST_KIND;
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::AgentStatus;
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::asl::{Lambdas, Wait, direct_definition, walk};
use support::fakes::*;

/// One past the longest answer window the protocol allows: control-api refuses it, and a request stored by another version or changed in
/// the bucket reaches `start-session`, whose invocation check refuses it (`inputWaitS must be 1 to ...`).
const OVER_WAIT: u64 = 2_592_001;

/// The words of the refusal the issue saw on every Codex start.
const MODEL_ID_REFUSAL: &str = "invocation: model.id must be [A-Za-z0-9._:-]+";

const CODEX_MODEL: &str = "aws-mantle/openai.gpt-6.2-sol";

/// The fake Lambdas of the machine: run-session's real ops, a repo-gateway that stages the base, and a session that reports done.
struct World {
    mem: Mem,
    ops: Vec<String>,
    packaged: usize,
    builder: tokio::runtime::Handle,
}

impl Lambdas for World {
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)> {
        match function {
            "run-session" => {
                if let Some(op) = payload.get("op").and_then(Value::as_str) {
                    self.ops.push(op.to_string());
                }
                let op: Op = serde_json::from_value(payload)
                    .map_err(|e| ("RunSessionInvalid".into(), e.to_string()))?;
                let deps = self.mem.deps();
                let h = self.builder.clone();
                tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)))
                    .map_err(|e| (e.error_type().to_string(), e.to_string()))
            }
            "repo-gateway" => Ok(staged()),
            "bundle-validator" => Ok(json!({"pass": true, "violations": []})),
            "packager" => {
                self.packaged += 1;
                Ok(
                    json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096}),
                )
            }
            other => panic!("unknown function {other}"),
        }
    }

    fn event(&mut self, function: &str, payload: Value) -> Result<(), (String, String)> {
        assert_eq!(function, "run-session");
        let op: Op = serde_json::from_value(payload).unwrap();
        let deps = self.mem.deps();
        let h = self.builder.clone();
        let _ = tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)));
        Ok(())
    }

    fn wait(&mut self, _function: &str, _token: &str) -> Wait {
        self.mem.put_bundle_t(1);
        self.mem.put_summary_t(
            1,
            &summary(DirectOutcome::ReportedDone, Some("Added pct(a, b)."), true),
        );
        Wait::Success(turn_output(true))
    }
}

fn world(mem: &Mem) -> World {
    World {
        mem: mem.clone(),
        ops: vec![],
        packaged: 0,
        builder: tokio::runtime::Handle::current(),
    }
}

/// A run whose stored request names an answer window the invocation check refuses.
fn refused_run() -> Mem {
    let mem = Mem::default();
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"inputWaitS": OVER_WAIT}),
    );
    mem
}

fn session_lost_events(mem: &Mem) -> Vec<Value> {
    mem.events()
        .into_iter()
        .filter(|(t, v)| t == "run.waiting" && v["kind"] == SESSION_LOST_KIND)
        .map(|(_, v)| v)
        .collect()
}

fn blocked_reason(mem: &Mem) -> String {
    mem.events()
        .into_iter()
        .find(|(t, _)| t == "goal.blocked")
        .unwrap_or_else(|| panic!("a goal.blocked event: {:?}", mem.event_types()))
        .1["reason"]
        .as_str()
        .unwrap()
        .to_string()
}

fn end_of_slice_1(mem: &Mem) -> Value {
    serde_json::from_slice(
        &mem.blob(&format!("runs/{RUN}/slices/1-end.json"))
            .expect("the end record of slice 1"),
    )
    .unwrap()
}

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// The issue's runs: a Codex run on the catalog's Mantle route is invoked once and ends as its session reported, with no refusal and no
/// lost session.
#[tokio::test(flavor = "multi_thread")]
async fn i1404_a_codex_run_on_its_catalog_route_is_not_refused() {
    let codex = harness_protocol::common::Engine::new("codex").unwrap();
    let mem = Mem::default();
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        CODEX_MODEL,
        json!({"engine": "codex"}),
    );
    mem.set_run_engine(codex);
    struct Codex(World);
    impl Lambdas for Codex {
        fn invoke(&mut self, f: &str, p: Value) -> Result<Value, (String, String)> {
            self.0.invoke(f, p)
        }
        fn event(&mut self, f: &str, p: Value) -> Result<(), (String, String)> {
            self.0.event(f, p)
        }
        fn wait(&mut self, _f: &str, _t: &str) -> Wait {
            let codex = harness_protocol::common::Engine::new("codex").unwrap();
            let mut s = summary(DirectOutcome::ReportedDone, Some("Added pct(a, b)."), true);
            s.engine.name = "codex".into();
            s.label = DirectOutcome::ReportedDone.label_for_engine(codex, None);
            self.0.mem.put_bundle_t(1);
            self.0.mem.put_summary_t(1, &s);
            Wait::Success(turn_output(true))
        }
    }
    let mut w = Codex(world(&mem));
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert_eq!(out.failed, None, "{:?}", out.trace);
    let sent = mem.invocations();
    assert_eq!(sent.len(), 1, "one session: {:?}", out.trace);
    assert_eq!(sent[0]["model"]["id"], json!(CODEX_MODEL));
    assert_eq!(sent[0]["engine"], json!("codex"));
    assert_eq!(session_lost_events(&mem), Vec::<Value>::new());
    assert_eq!(end_of_slice_1(&mem)["lost"], json!(0));
    assert_eq!(mem.run().status, GoalStatus::Complete, "{:?}", out.trace);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1404_an_invocation_refusal_ends_the_run_after_one_start_as_a_refused_start() {
    let mem = refused_run();
    let mut w = world(&mem);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert_eq!(out.failed, None, "{:?}", out.trace);
    let starts = w.ops.iter().filter(|o| *o == "start-session").count();
    assert_eq!(
        starts, 1,
        "the refused start is not tried again: {:?}",
        out.trace
    );
    assert!(mem.invocations().is_empty(), "no session was invoked");
    assert!(
        mem.agent().is_some(),
        "the check runs after the Agent item is written"
    );
    assert_eq!(
        session_lost_events(&mem),
        Vec::<Value>::new(),
        "a refused start is no lost session"
    );
    let end = end_of_slice_1(&mem);
    assert_eq!(end["refusedStart"], json!(true), "{end}");
    assert_eq!(end["continue"], json!(false), "{end}");
    assert_eq!(end["lost"], json!(0), "{end}");
    assert!(end.get("lostCause").is_none(), "{end}");
    assert!(
        mem.blob(&format!("runs/{RUN}/slices/2.json")).is_none(),
        "no plan of a second session"
    );
    assert_eq!(out.trace.last().map(String::as_str), Some("Blocked"));
    assert_eq!(w.packaged, 0, "nothing is delivered");
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    // The Agent item and the credentials minted for the refused start are ended.
    let agent = mem.agent().unwrap();
    assert_eq!(agent.status, AgentStatus::Stopped);
    assert!(
        agent.creds.is_some_and(|c| c.revoked),
        "the credentials are revoked"
    );

    let plan: Value = serde_json::from_slice(
        &mem.blob(&format!("runs/{RUN}/evidence/direct.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(plan["outcome"], json!("stopped_setup_failed"), "{plan}");
    assert_eq!(plan["label"], json!("Cline did not start"));
    let detail = plan["detail"].as_str().unwrap();
    assert!(
        detail.starts_with("invocation: inputWaitS must be"),
        "{detail}"
    );
    let reason = blocked_reason(&mem);
    assert!(
        reason.starts_with(run_session::plan_delivery::REFUSED_START_REASON),
        "{reason}"
    );
    assert!(reason.contains("invocation: inputWaitS"), "{reason}");
    assert!(
        !reason.contains("the session ended before any work was saved"),
        "{reason}"
    );
    assert!(!reason.contains("session was lost"), "{reason}");
    assert_eq!(banned_claim_word(&reason), None, "{reason}");
}

/// The issue's own words, `invocation: model.id must be [A-Za-z0-9._:-]+`, after a start that wrote the Agent item and a Turn item it never
/// invoked (what every invocation refusal leaves): `next-slice` ends the loop as a refused start, a repeated `next-slice` decides the same
/// and announces nothing, and `plan-delivery` gives the outcome of a start that did not start, with the refusal's words.
#[tokio::test]
async fn i1404_the_model_id_refusal_of_the_issue_is_a_refused_start() {
    let mem = refused_run();
    let e = call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.error_type(), "RunSessionInvalid", "{e}");
    assert!(mem.agent().is_some());
    assert!(mem.turn().is_some_and(|t| t.invoked_at.is_none()));
    let cause =
        json!({"errorType": "RunSessionInvalid", "errorMessage": MODEL_ID_REFUSAL}).to_string();
    let session = json!({"turn": {}, "failure": {"Error": "RunSessionInvalid", "Cause": cause}});
    let next = json!({"op": "next-slice", "runId": RUN, "staged": staged(), "session": session,
        "loop": {"slice": 1, "lost": 0, "empty": 0, "continue": false}});
    for _ in 0..2 {
        let out = call(&mem, next.clone()).await.unwrap();
        assert_eq!(out["continue"], json!(false), "{out}");
        assert_eq!(out["lost"], json!(0), "{out}");
    }
    assert_eq!(end_of_slice_1(&mem)["refusedStart"], json!(true));
    assert_eq!(session_lost_events(&mem), Vec::<Value>::new());
    let loop_state = json!({"slice": 1, "lost": 0, "empty": 0, "continue": false});
    let p = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": session, "loop": loop_state}),
    )
    .await
    .unwrap();
    assert_eq!(p["outcome"], json!("stopped_setup_failed"), "{p}");
    assert_eq!(p["deliver"], json!(false), "{p}");
    assert_eq!(p["detail"], json!(MODEL_ID_REFUSAL), "{p}");
    assert_eq!(
        p["reason"],
        json!(run_session::plan_delivery::REFUSED_START_REASON),
        "{p}"
    );
    assert_eq!(p["sessions"], json!(0), "no session ran: {p}");
    assert_eq!(mem.agent().unwrap().status, AgentStatus::Stopped);
}

/// The start the invocation check refused, then `next-slice` with `failure`: its answer.
async fn decide(error: &str, message: &str, invoked: bool) -> (Mem, Value) {
    decide_at(1, error, message, invoked).await
}

/// [`decide`] with the loop at `slice`: a later slice whose start the invocation check refused, with its own Turn item never written.
async fn decide_at(slice: u32, error: &str, message: &str, invoked: bool) -> (Mem, Value) {
    let mem = refused_run();
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap_err();
    if invoked {
        let mut turns = mem.0.turns.lock().unwrap();
        let t = turns.get_mut(&("direct".to_string(), 1)).unwrap();
        t.invoked_at = Some("2026-12-16T00:00:01Z".into());
    }
    let cause = json!({"errorType": error, "errorMessage": message}).to_string();
    let session = json!({"turn": {}, "failure": {"Error": error, "Cause": cause}});
    let out = call(
        &mem,
        json!({"op": "next-slice", "runId": RUN, "staged": staged(), "session": session,
            "loop": {"slice": slice, "lost": 0, "empty": 0, "continue": false}}),
    )
    .await
    .unwrap();
    (mem, out)
}

/// Only the invocation check's own refusal of a start that was never invoked is a refused start by the rule of issue 1404. The same words on a
/// session that was invoked and another error name with those words keep the path of a lost session: one session is counted as lost and the
/// run goes on. Since issue 1402 every other `RunSessionInvalid` start that was never invoked is a refused start too
/// (`slices::never_invoked_refusal`, after the check of issue 1404): other words of that error name, the words without their prefix and a
/// later slice end the run at once.
#[tokio::test]
async fn i1404_every_other_failure_of_the_first_start_keeps_the_lost_session_path() {
    for (what, error, message, invoked) in [
        (
            "an invoked session",
            "RunSessionInvalid",
            MODEL_ID_REFUSAL,
            true,
        ),
        (
            "another error name",
            "RunSessionUnavailable",
            MODEL_ID_REFUSAL,
            false,
        ),
    ] {
        let (mem, out) = decide(error, message, invoked).await;
        assert_eq!(out["lost"], json!(1), "{what}: {out}");
        let end = end_of_slice_1(&mem);
        assert!(
            end.get("refusedStart").is_none_or(|v| v == &json!(false)),
            "{what}: {end}"
        );
    }
    // Issue 1402: other words of the error name, the words without their prefix and a later slice, each never invoked, are refused starts
    // by the rule of issue 1402, which follows the check of issue 1404: no session is counted as lost and the end record says so.
    for (what, message, slice) in [
        ("other words", "no worker runtime is deployed", 1),
        (
            "the words without their prefix",
            "model.id must be [A-Za-z0-9._:-]+",
            1,
        ),
        ("a later slice", MODEL_ID_REFUSAL, 2),
    ] {
        let (mem, out) = decide_at(slice, "RunSessionInvalid", message, false).await;
        assert_eq!(out["lost"], json!(0), "{what}: {out}");
        let end: Value = serde_json::from_slice(
            &mem.blob(&format!("runs/{RUN}/slices/{slice}-end.json"))
                .expect("the end record of the slice"),
        )
        .unwrap();
        assert_eq!(end["refusedStart"], json!(true), "{what}: {end}");
    }
    // The control: the same start with the refusal's own words is a refused start.
    let (mem, out) = decide("RunSessionInvalid", MODEL_ID_REFUSAL, false).await;
    assert_eq!(out["lost"], json!(0), "{out}");
    assert_eq!(end_of_slice_1(&mem)["refusedStart"], json!(true));
}
