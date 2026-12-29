//! Issue 1383: a run that a 5.54 stage started keeps the run machine definition of release 5.54 while the stage is updated, and each of its states calls the
//! updated run-session. `fixtures/i1383/direct-5.54.asl.json` is that definition (`git show c745e8534760:statemachines/direct.asl.json`, blob 7c82110ea244).
//! The walk runs it over this run-session's ops with a worker fake of protocol 1.76.0: the image protocol of the run's version is recorded as 1.76.0 (the
//! parameter the deploy writes from the guard's learned protocol), and the fake refuses an invocation that names a member the 1.76.0 worker does not read, as
//! its strict types answer 400. What 1.76.0 reads comes from the frozen reader fixture `crates/harness-protocol/tests/fixtures/image-rows/1.76.0.json`, not from
//! the table run-session answers with. The run reaches delivery; without the record the fake refuses the session, so the fake can tell the two apart.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::gateway::GatewayRequest;
use delivery::packager::PackageRequest;
use delivery::validator::ValidateRequest;
use harness_protocol::direct::DirectOutcome;
use harness_protocol::goal::GoalStatus;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use support::asl::{Lambdas, Wait, definition, walk};
use support::fakes::*;

const PR: &str = "https://us-east-1.console.aws.amazon.com/codesuite/codecommit/repositories/hamh-e2e-python-calc/pull-requests/1/details";

fn definition_5_54() -> Value {
    definition(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/i1383/direct-5.54.asl.json"
    ))
}

/// The members of `type_name` that the 1.76.0 worker reads, from the frozen reader fixture of its protocol.
fn reads_1_76(type_name: &str) -> BTreeSet<String> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../harness-protocol/tests/fixtures/image-rows/1.76.0.json"
    );
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(doc["protocol"], "1.76.0");
    let t = &doc["invocation"][type_name];
    assert_eq!(
        t["additionalProperties"],
        json!(false),
        "{type_name} is strict in 1.76.0"
    );
    t["properties"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}

/// The members of an invocation body the 1.76.0 worker does not read: a top-level member by name, a member of the slice as `slice.<name>`.
fn unread_by_1_76(body: &Value) -> Vec<String> {
    let (top, slice) = (
        reads_1_76("DirectInvocationRequest"),
        reads_1_76("DirectSlice"),
    );
    let mut out: Vec<String> = body
        .as_object()
        .unwrap()
        .keys()
        .filter(|k| !top.contains(*k))
        .cloned()
        .collect();
    if let Some(s) = body.get("slice").and_then(Value::as_object) {
        out.extend(
            s.keys()
                .filter(|k| !slice.contains(*k))
                .map(|k| format!("slice.{k}")),
        );
    }
    out
}

struct World {
    mem: Mem,
    /// Every invocation body the 1.76.0 worker refused, with the members it does not read.
    refused: Vec<Vec<String>>,
    calls: Vec<(String, Value)>,
    builder: tokio::runtime::Handle,
}

impl World {
    fn new(mem: &Mem) -> World {
        World {
            mem: mem.clone(),
            refused: vec![],
            calls: vec![],
            builder: tokio::runtime::Handle::current(),
        }
    }

    fn run_op(&self, payload: Value) -> Result<Value, (String, String)> {
        let op: Op = serde_json::from_value(payload)
            .map_err(|e| ("RunSessionInvalid".to_string(), e.to_string()))?;
        let deps = self.mem.deps();
        let h = self.builder.clone();
        tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)))
            .map_err(|e| (e.error_type().to_string(), e.to_string()))
    }
}

impl Lambdas for World {
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)> {
        match function {
            "run-session" => {
                let start = payload["op"] == "start-session";
                let before = self.mem.invocations().len();
                let out = self.run_op(payload)?;
                if start {
                    // The worker of 1.76.0 reads the body it was invoked with: a member it does not know is a 400, and the session never starts.
                    if let Some(body) = self.mem.invocations().get(before) {
                        let unread = unread_by_1_76(body);
                        if !unread.is_empty() {
                            self.refused.push(unread.clone());
                            return Err((
                                "RunSessionInvalid".into(),
                                format!(
                                    "Received error (400) from runtime: unknown field(s) {unread:?}"
                                ),
                            ));
                        }
                    }
                }
                Ok(out)
            }
            "repo-gateway" => {
                let req: GatewayRequest = serde_json::from_value(payload.clone())
                    .expect("the gateway parses the payload");
                self.calls.push((function.into(), payload));
                match req {
                    GatewayRequest::Stage(_) => Ok(staged()),
                    GatewayRequest::NewRepo(_) => Ok(json!({"repo": "hamh-e2e-new-20261013"})),
                    GatewayRequest::PushPr(_) => Ok(json!({"url": PR})),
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
                serde_json::from_value::<ValidateRequest>(payload.clone())
                    .expect("the validator parses the payload");
                self.calls.push((function.into(), payload));
                Ok(json!({"pass": true, "violations": []}))
            }
            "packager" => {
                let req: PackageRequest = serde_json::from_value(payload.clone())
                    .expect("the packager parses the payload");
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
        let _ = self.run_op(payload);
        Ok(())
    }

    fn wait(&mut self, _function: &str, _token: &str) -> Wait {
        let n = self
            .mem
            .invocations()
            .last()
            .and_then(|b| b["turn"].as_u64())
            .map_or(1, |t| u32::try_from(t).unwrap());
        self.mem.put_bundle_t(n);
        self.mem.put_summary_t(
            n,
            &summary(DirectOutcome::ReportedDone, Some("Added pct(a, b)."), true),
        );
        Wait::Success(turn_output(true))
    }
}

fn seeded() -> Mem {
    let mem = Mem::default();
    mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    mem
}

#[tokio::test(flavor = "multi_thread")]
async fn i1383_the_5_54_definition_walks_to_delivery_over_this_run_session_with_a_1_76_0_worker() {
    let mem = seeded();
    // The deploy wrote the protocol the guard learned for the version `live` serves (7 in the fakes): the run's sessions are of 1.76.0.
    mem.image_protocol("7", "1.76.0");
    let mut w = World::new(&mem);
    let out = walk(&definition_5_54(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(
        w.refused,
        Vec::<Vec<String>>::new(),
        "the 1.76.0 worker read every invocation"
    );
    assert_eq!(
        out.trace,
        [
            "Name",
            "Prepare",
            "NeedsRepo",
            "StageRepo",
            "Init",
            "StartSession",
            "HasResult",
            "NextSlice",
            "SliceChoice",
            "Plan",
            "HasWork",
            "ValidateBundle",
            "ValidationOutcome",
            "HasPr",
            "PushPullRequest",
            "WithPrUrl",
            "Package",
            "Finalize"
        ]
    );
    assert!(out.caught.is_empty(), "{:?}", out.caught);
    assert_eq!(mem.run().status, GoalStatus::Complete);
    assert_eq!(
        mem.run_image_protocol().as_deref(),
        Some("1.76.0"),
        "run-session recorded the row it answered with"
    );
    assert_eq!(mem.invocations().len(), 1);
    assert!(
        mem.invocations()[0].get("contentFilterChain").is_none(),
        "no member of a later protocol"
    );
    let pkg: PackageRequest = serde_json::from_value(
        w.calls
            .iter()
            .find(|(f, _)| f == "packager")
            .unwrap()
            .1
            .clone(),
    )
    .unwrap();
    assert_eq!(pkg.pr_url.as_deref(), Some(PR));
    assert_eq!(mem.events().pop().unwrap().0, "run.completed");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1383_without_the_record_the_1_76_0_worker_refuses_the_session_of_the_same_definition() {
    let mem = seeded();
    mem.0.image_protocols.lock().unwrap().clear();
    let mut w = World::new(&mem);
    let out = walk(&definition_5_54(), json!({"runId": RUN}), &mut w);
    assert!(
        !w.refused.is_empty(),
        "this build's row names a member the 1.76.0 worker does not read: {:?}",
        out.trace
    );
    assert!(
        w.refused[0].iter().any(|m| m == "contentFilterChain"),
        "{:?}",
        w.refused
    );
    assert!(!out.trace.iter().any(|s| s == "Package"), "{:?}", out.trace);
    assert_ne!(mem.run().status, GoalStatus::Complete);
}
