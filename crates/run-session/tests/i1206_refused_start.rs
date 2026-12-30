//! Issue 1206: an explicit `instances` start that the container check of the staged repository refuses. `start-session` refuses it
//! before it writes the Agent item; the machine catches the error into `$.session.failure` and goes on to `NextSlice`. Such a start is no
//! lost session: the loop starts no further session, writes no session-lost event, and the run ends blocked with the outcome of a start
//! that failed before the prompt (`stopped_setup_failed`, "Cline did not start") and the refusal's own words as its reason. The same
//! start with nothing found starts its session.
//!
//! The real `statemachines/direct.asl.json` is walked over the in-memory ports, as `tests/machine.rs` does.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::gateway::GatewayRequest;
use delivery::packager::PackageRequest;
use delivery::validator::ValidateRequest;
use harness_protocol::direct::{DirectOutcome, banned_claim_word};
use harness_protocol::direct_input::SESSION_LOST_KIND;
use harness_protocol::goal::{GoalPhase, GoalStatus};
use run_session::compute::ComputePolicy;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::asl::{Lambdas, Wait, direct_definition, walk};
use support::fakes::*;

/// The path of the reporter's run (an upstream file for visual regression tests).
const PATH: &str = "webview-ui/docker-compose.visual.yml";

/// The fake Lambdas of the machine: run-session's real ops, a repo-gateway that stages the base with `check` as its container check,
/// and a session that reports done when it is started.
struct World {
    mem: Mem,
    check: Value,
    /// Every op the run-session function received, by name.
    ops: Vec<String>,
    calls: Vec<(String, Value)>,
    builder: tokio::runtime::Handle,
}

impl World {
    fn new(mem: &Mem, check: Value) -> World {
        World {
            mem: mem.clone(),
            check,
            ops: vec![],
            calls: vec![],
            builder: tokio::runtime::Handle::current(),
        }
    }

    fn op_count(&self, op: &str) -> usize {
        self.ops.iter().filter(|o| *o == op).count()
    }

    fn called(&self, function: &str) -> usize {
        self.calls.iter().filter(|(f, _)| f == function).count()
    }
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
            "repo-gateway" => {
                let req: GatewayRequest = serde_json::from_value(payload.clone()).unwrap();
                self.calls.push((function.into(), payload));
                match req {
                    GatewayRequest::Stage(_) => {
                        let mut st = staged();
                        // `null` is a repo-gateway that predates the check: it reports no `containerCheck` at all.
                        if self.check.is_null() {
                            st.as_object_mut().unwrap().remove("containerCheck");
                        } else {
                            st["containerCheck"] = self.check.clone();
                        }
                        Ok(st)
                    }
                    GatewayRequest::NewRepo(_) => Ok(json!({"repo": "hamh-e2e-new-20261207"})),
                    GatewayRequest::PushPr(_) => Ok(json!({"url": "https://example.invalid/pr/1"})),
                    // Issues 1336 and 1393: control-api invokes these three; the run machine never does.
                    GatewayRequest::BaseExists(_)
                    | GatewayRequest::FetchBranch(_)
                    | GatewayRequest::StageMessageBranch(_)
                    | GatewayRequest::PostReport(_) => {
                        panic!("the run machine invokes no base-exists or fetch-branch")
                    }
                    // Issue 1471: the pull request check machine asks pr-check; the run machine never does.
                    GatewayRequest::PrCheck(_) => panic!("the run machine invokes no pr-check"),
                }
            }
            "bundle-validator" => {
                serde_json::from_value::<ValidateRequest>(payload.clone()).unwrap();
                self.calls.push((function.into(), payload));
                Ok(json!({"pass": true, "violations": []}))
            }
            "packager" => {
                let req: PackageRequest = serde_json::from_value(payload.clone()).unwrap();
                self.calls.push((function.into(), payload));
                Ok(
                    json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096, "prUrl": req.pr_url}),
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

fn found() -> Value {
    json!({"found": {"signal": "docker-compose.yml, docker-compose.yaml, docker-compose.*.yml", "path": PATH}})
}

/// A repository run that asks for the Instances machine, on a stage that has it and keeps the microVM as its policy.
fn seeded() -> Mem {
    let mem = Mem::default();
    mem.seed_with_members(
        repo_target(),
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"compute": {"mode": "instances"}}),
    );
    mem.instances_stage(ComputePolicy::Microvm, Some(4));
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

#[tokio::test(flavor = "multi_thread")]
async fn i1206_an_instances_start_the_container_check_refuses_ends_at_once_as_a_start_that_did_not_start()
 {
    let mem = seeded();
    let mut w = World::new(&mem, found());
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert_eq!(out.failed, None, "{:?}", out.trace);
    assert_eq!(
        w.op_count("start-session"),
        1,
        "the refused start is not tried again: {:?}",
        out.trace
    );
    assert!(mem.invocations().is_empty(), "no session was invoked");
    assert!(mem.agent().is_none(), "no Agent item was written");
    assert_eq!(
        session_lost_events(&mem),
        Vec::<Value>::new(),
        "a refused start is no lost session"
    );
    assert_eq!(out.trace.last().map(String::as_str), Some("Blocked"));
    assert_eq!(w.called("packager"), 0, "nothing is delivered");
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    // Issue 1504: with this phase `ham` says that the run did not start.
    assert_eq!(mem.run().phase, GoalPhase::Planning);

    // The plan: the outcome of a start that failed before the prompt, with the refusal's words.
    let plan: Value = serde_json::from_slice(
        &mem.blob(&format!("runs/{RUN}/evidence/direct.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(plan["outcome"], json!("stopped_setup_failed"), "{plan}");
    assert_eq!(plan["label"], json!("Cline did not start"));
    let detail = plan["detail"].as_str().unwrap();
    assert!(
        detail.contains(PATH) && detail.contains("cannot run containers"),
        "{detail}"
    );

    // The reason of the blocked run names the file and why the machine cannot run it; no session ran, so none ended or was lost.
    // The decision of the loop is stored once, with the slice: a refused start, not a lost session.
    let end: Value = serde_json::from_slice(
        &mem.blob(&format!("runs/{RUN}/slices/1-end.json"))
            .expect("the end record of slice 1"),
    )
    .unwrap();
    assert_eq!(end["refusedStart"], json!(true), "{end}");
    assert_eq!(end["continue"], json!(false), "{end}");
    assert_eq!(end["lost"], json!(0), "{end}");
    assert!(end.get("lostCause").is_none(), "{end}");
    let reason = blocked_reason(&mem);
    assert!(
        reason.starts_with(run_session::plan_delivery::REFUSED_START_REASON),
        "{reason}"
    );
    for part in [PATH, "cannot run containers", "--container-signals none"] {
        assert!(reason.contains(part), "{part}: {reason}");
    }
    assert!(
        !reason.contains("the session ended before any work was saved"),
        "no session ran: {reason}"
    );
    assert!(!reason.contains("session was lost"), "{reason}");
    assert_eq!(banned_claim_word(&reason), None, "{reason}");
    let status_reason = mem.run().status_reason.unwrap_or_default();
    assert!(status_reason.contains(PATH), "{status_reason}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1206_the_same_instances_start_with_nothing_found_starts_its_session_on_instances() {
    let mem = seeded();
    let mut w = World::new(&mem, json!({}));
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert_eq!(out.failed, None, "{:?}", out.trace);
    assert_eq!(w.op_count("start-session"), 1);
    assert_eq!(mem.invoke_targets()[0].0, INSTANCES);
    assert_eq!(mem.agent().unwrap().compute.as_deref(), Some("instances"));
    assert_eq!(out.trace.last().map(String::as_str), Some("Delivered"));
    assert_eq!(mem.run().status, GoalStatus::Complete);
}

/// The rule that tells a refused start from a lost session answers the refusal only for the error name and the very words the same
/// choice gives again, while no Agent item exists. Every other failure keeps the path of a lost session.
#[test]
fn i1206_only_the_same_refusal_with_no_agent_item_is_a_refused_start() {
    use harness_protocol::direct::ComputeOptions;
    use run_session::compute::refused_start;
    let asked: ComputeOptions = serde_json::from_value(json!({"mode": "instances"})).unwrap();
    let mut st = staged();
    st["containerCheck"] = found();
    let words = ham_core::container_signals::instances_refusal(
        &serde_json::from_value(found()["found"].clone()).unwrap(),
    );
    let rule = |error: Option<&str>, message: &str, agent: bool, staged: &Value| {
        refused_start(
            error,
            message,
            agent,
            Some(&asked),
            ComputePolicy::Microvm,
            staged,
        )
    };
    assert_eq!(
        rule(Some("RunSessionInvalid"), &words, false, &st),
        Some(words.clone())
    );
    // Another error name, other words of the same name, an Agent item, or a check that found nothing: no refused start.
    assert_eq!(
        rule(Some("RunSessionUnavailable"), &words, false, &st),
        None
    );
    assert_eq!(
        rule(Some("States.HeartbeatTimeout"), &words, false, &st),
        None
    );
    assert_eq!(
        rule(
            Some("RunSessionInvalid"),
            "no worker runtime is deployed",
            false,
            &st
        ),
        None
    );
    assert_eq!(rule(Some("RunSessionInvalid"), &words, true, &st), None);
    assert_eq!(
        rule(Some("RunSessionInvalid"), &words, false, &staged()),
        None
    );
}

/// A repeated `next-slice` (the machine retries the state) reads the stored decision back and writes its word to the events again: a
/// refused start still announces no lost session and still starts nothing.
#[tokio::test(flavor = "multi_thread")]
async fn i1206_a_repeated_next_slice_of_a_refused_start_announces_no_lost_session() {
    let mem = seeded();
    let mut w = World::new(&mem, found());
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    let (_, state) = out
        .entered
        .iter()
        .find(|(name, _)| name == "NextSlice")
        .unwrap()
        .clone();
    let op: Op = serde_json::from_value(json!({
        "op": "next-slice", "runId": RUN, "staged": state["staged"]["result"],
        "session": state["session"], "loop": state["loop"],
    }))
    .unwrap();
    let again = handle(&mem.deps(), &op).await.unwrap();
    assert_eq!(again["continue"], json!(false), "{again}");
    assert_eq!(again["lost"], json!(0), "{again}");
    assert_eq!(session_lost_events(&mem), Vec::<Value>::new());
    assert!(mem.invocations().is_empty());
}

/// The other refusal of the same choice: an explicit `instances` request whose stage reported no check of the repository. The same
/// words come back from the same inputs, so it is a refused start too, and the run ends at once with those words.
#[tokio::test(flavor = "multi_thread")]
async fn i1206_an_instances_start_on_a_stage_that_reported_no_check_ends_at_once_too() {
    let mem = seeded();
    let mut w = World::new(&mem, Value::Null);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert_eq!(out.failed, None, "{:?}", out.trace);
    assert_eq!(w.op_count("start-session"), 1, "{:?}", out.trace);
    assert_eq!(session_lost_events(&mem), Vec::<Value>::new());
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    let reason = blocked_reason(&mem);
    assert!(
        reason.contains(&ham_core::container_signals::not_checked_refusal()),
        "{reason}"
    );
}
