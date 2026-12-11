//! Issue 1247 part B (design (b) of the design of issue 1247): a stored request that the image of the stage's `live` cannot read holds the
//! run. A run created by the newer control-api during an update names `watchSession` (protocol 1.82.0); while `live` serves an image of
//! 1.81.0, which refuses that member, the hold's look keeps the run waiting and `start-session` never invokes it. Once `live` serves an
//! image of 1.82.0 the same look starts the run, and its session is invoked.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use dispatcher::endpoints::EndpointState;
use harness_protocol::api::v1::StartWhen;
use harness_protocol::common::parse_utc_unix;
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const NOW: &str = "2026-12-10T00:00:00Z";

/// `live` serves `version` with `v<version>` READY, and the deploy recorded the protocol of each image.
fn live_on(mem: &Mem, version: &str) {
    let mut eps = mem.0.endpoints.lock().unwrap();
    for name in ["live".to_string(), format!("v{version}")] {
        eps.insert(
            name.clone(),
            EndpointState {
                name,
                status: "READY".into(),
                live_version: Some(version.into()),
            },
        );
    }
}

/// A run queued by the newer control-api: its request names a watch session, and its condition (a time already reached) holds.
fn queued_watch_run() -> Mem {
    set_clock(u64::try_from(parse_utc_unix(NOW).unwrap()).unwrap() * 1_000);
    let mem = Mem::default();
    mem.seed_with_members(
        RunTarget::S3Only,
        "Watch the fleet",
        MODEL,
        json!({"watchSession": "fleet-1"}),
    );
    mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().start_when = Some(Box::new(StartWhen {
        at: Some("2026-12-09T23:59:00Z".into()),
        after_run: None,
    }));
    mem.image_protocol("1", "1.81.0");
    mem.image_protocol("2", "1.82.0");
    live_on(&mem, "1");
    mem
}

async fn look(mem: &Mem) -> Value {
    let op: Op =
        serde_json::from_value(json!({"op": "hold-check", "runId": RUN, "checks": 1})).unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

async fn start(mem: &Mem) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .unwrap();
    handle(&mem.deps(), &op).await
}

#[tokio::test]
async fn i1247_a_request_the_live_image_cannot_read_holds_the_run_until_live_serves_one_that_reads_it()
 {
    let mem = queued_watch_run();
    let out = look(&mem).await;
    assert_eq!(out["state"], "wait", "{out}");
    assert!(
        mem.run().start_when.is_some(),
        "the condition stays on the run"
    );
    assert!(mem.run_starts().is_empty());
    // The run machine, should it start the run anyway, invokes nothing and pins nothing.
    mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().start_when = None;
    let e = start(&mem).await.unwrap_err();
    assert!(matches!(e, RunSessionError::Unavailable(_)), "{e:?}");
    assert!(e.to_string().contains("watchSession"), "{e}");
    assert!(mem.invocations().is_empty(), "never invoked");
    assert_eq!(
        mem.run().runtime_endpoint,
        None,
        "not pinned to the image that cannot read it"
    );
    // The update moves `live` to version 2, an image of 1.82.0: the look starts the run and its session is invoked on v2.
    mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().start_when = Some(Box::new(StartWhen {
        at: Some("2026-12-09T23:59:00Z".into()),
        after_run: None,
    }));
    live_on(&mem, "2");
    let out = look(&mem).await;
    assert_eq!(out["state"], "start", "{out}");
    assert!(mem.run().start_when.is_none());
    start(&mem).await.unwrap();
    assert_eq!(mem.invoke_targets()[0].1, "v2");
    assert_eq!(mem.run_image_protocol().as_deref(), Some("1.82.0"));
}

#[tokio::test]
async fn i1247_a_request_every_image_reads_is_not_held() {
    set_clock(u64::try_from(parse_utc_unix(NOW).unwrap()).unwrap() * 1_000);
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, "Add a test", MODEL);
    mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().start_when = Some(Box::new(StartWhen {
        at: Some("2026-12-09T23:59:00Z".into()),
        after_run: None,
    }));
    mem.image_protocol("1", "1.76.0");
    live_on(&mem, "1");
    assert_eq!(look(&mem).await["state"], "start");
}

/// Review of issue 1247: a stage whose deploy recorded no protocol for the version `live` serves (a version made by a deploy before the parameter
/// existed, or a plain update) is answered as before the change: by this build's row. A request that names a member newer than 1.76.0 is neither
/// held nor refused, and the run starts and is invoked.
#[tokio::test]
async fn i1247_a_version_with_no_recorded_protocol_is_answered_by_this_builds_row() {
    set_clock(u64::try_from(parse_utc_unix(NOW).unwrap()).unwrap() * 1_000);
    let mem = Mem::default();
    mem.seed_with_members(
        RunTarget::S3Only,
        "Fetch a branch",
        MODEL,
        json!({"fetchBranches": ["feature"]}),
    );
    mem.0.image_protocols.lock().unwrap().clear();
    mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().start_when = Some(Box::new(StartWhen {
        at: Some("2026-12-09T23:59:00Z".into()),
        after_run: None,
    }));
    assert_eq!(look(&mem).await["state"], "start", "not held");
    start(&mem).await.unwrap();
    assert_eq!(mem.invoke_targets()[0].1, "v7");
}

// ---- Review of issue 1247 part B, finding 2: a repair slice refused for an older worker ends the run as without the repair -----------

mod repair_refused {
    use super::*;
    use delivery::gateway::GatewayRequest;
    use delivery::packager::PackageRequest;
    use delivery::validator::ValidateRequest;
    use harness_protocol::direct::{DirectOutcome, s3};
    use harness_protocol::direct_input::SESSION_LOST_KIND;
    use harness_protocol::goal::GoalStatus;
    use support::asl::{Lambdas, Wait, direct_definition, walk};

    fn sha(c: char) -> String {
        c.to_string().repeat(40)
    }

    /// The validator's answer that refused `head` for one secret finding alone.
    fn refused_for_secret(head: &str) -> Value {
        json!({"pass": false, "runId": RUN, "baseSha": BASE, "headSha": head, "changedFiles": 1,
            "violations": [{"rule": "secret", "path": "docs/notes.md", "detail": "gitleaks rule generic-api-key at docs/notes.md line 3"}],
            "secretFindings": [{"ruleId": "generic-api-key", "path": "docs/notes.md", "line": 3, "commit": head}]})
    }

    /// Session 1 ends done on `head`; the validator refuses every head for the secret; nothing is ever packaged.
    struct World {
        mem: Mem,
        head: String,
        ops: Vec<String>,
        validations: Vec<Value>,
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
                        .map_err(|e| ("RunSessionInvalid".to_string(), e.to_string()))?;
                    let deps = self.mem.deps();
                    let h = self.builder.clone();
                    tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)))
                        .map_err(|e| (e.error_type().to_string(), e.to_string()))
                }
                "repo-gateway" => {
                    match serde_json::from_value::<GatewayRequest>(payload).unwrap() {
                        GatewayRequest::Stage(_) => Ok(staged()),
                        other => panic!("a refused run asked the gateway for {other:?}"),
                    }
                }
                "bundle-validator" => {
                    serde_json::from_value::<ValidateRequest>(payload.clone()).unwrap();
                    self.validations.push(payload);
                    Ok(refused_for_secret(&self.head))
                }
                "packager" => {
                    let _: PackageRequest = serde_json::from_value(payload).unwrap();
                    panic!("a run refused for a secret is not packaged")
                }
                other => panic!("unknown function {other}"),
            }
        }

        fn event(&mut self, _function: &str, payload: Value) -> Result<(), (String, String)> {
            let op: Op = serde_json::from_value(payload).unwrap();
            let deps = self.mem.deps();
            let h = self.builder.clone();
            let _ = tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)));
            Ok(())
        }

        fn wait(&mut self, _function: &str, _token: &str) -> Wait {
            let body = self.mem.invocations().last().cloned().unwrap();
            let n = u32::try_from(body["turn"].as_u64().unwrap()).unwrap();
            assert_eq!(n, 1, "only session 1 is ever invoked");
            self.mem.put_bundle_t(n);
            let mut s =
                serde_json::to_value(summary(DirectOutcome::ReportedDone, Some("Done."), true))
                    .unwrap();
            s["turn"] = json!(n);
            s["git"]["headSha"] = json!(self.head);
            s["git"]["bundleUri"] = json!(format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, n)));
            self.mem
                .put_summary_t(n, &serde_json::from_value(s).unwrap());
            Wait::Success(json!({
                "summary": "Done.", "runId": RUN, "agentId": "direct", "turn": n,
                "finishReason": "end_turn", "outcome": "completed",
                "bundleUri": format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, n)), "lastCommitSha": self.head,
            }))
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn d1247cfix_a_repair_slice_an_older_worker_cannot_take_ends_the_run_as_without_the_repair()
     {
        let a = sha('a');
        let mem = Mem::default();
        mem.set_now_ms(T0);
        mem.seed_with_members(
            repo_target(),
            "Add percent_change(a, b) with tests",
            MODEL,
            json!({}),
        );
        // `live` serves version 1, whose image is of 1.80.0: the run pins v1 with that protocol.
        mem.image_protocol("1", "1.80.0");
        live_on(&mem, "1");
        let mut w = World {
            mem: mem.clone(),
            head: a.clone(),
            ops: vec![],
            validations: vec![],
            builder: tokio::runtime::Handle::current(),
        };
        let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
        assert!(out.failed.is_none(), "{:?}", out.failed);
        let count = |state: &str| out.trace.iter().filter(|s| s.as_str() == state).count();
        assert_eq!(mem.run_image_protocol().as_deref(), Some("1.80.0"));
        // The repair was planned once and its session was never started: one session in all, one repair decision, no third slice.
        assert!(mem.blob(&run_session::repair::repair_key(RUN)).is_some());
        assert_eq!(
            count("Repair"),
            2,
            "the second refusal gets no second attempt: {:?}",
            out.trace
        );
        assert_eq!(
            count("StartSession"),
            2,
            "session 1 and the refused repair slice: {:?}",
            out.trace
        );
        assert_eq!(mem.invocations().len(), 1, "no repair session was invoked");
        assert!(
            mem.blob(&s3::slice_record_key(RUN, 3)).is_none(),
            "no replacement repair slice"
        );
        assert_eq!(
            out.trace.last().map(String::as_str),
            Some("Blocked"),
            "{:?}",
            out.trace
        );
        assert_eq!(mem.run().status, GoalStatus::Blocked);
        // No session was lost: no session-lost word, no lost count, and the end of the repair slice is a refused start.
        let lost: Vec<_> = mem
            .events()
            .into_iter()
            .filter(|(t, v)| t == "run.waiting" && v["kind"] == SESSION_LOST_KIND)
            .collect();
        assert!(lost.is_empty(), "{lost:?}");
        let end: Value =
            serde_json::from_slice(&mem.blob(&format!("runs/{RUN}/slices/2-end.json")).unwrap())
                .unwrap();
        assert_eq!(end["refusedStart"], json!(true), "{end}");
        assert_eq!(end["continue"], json!(false), "{end}");
        assert_eq!(end["lost"], json!(0), "{end}");
        // The older-worker words, once.
        let said: Vec<_> = mem
            .events()
            .into_iter()
            .filter(|(t, v)| t == "run.waiting" && v["kind"] == "older-worker")
            .collect();
        assert_eq!(said.len(), 1, "{:?}", mem.event_types());
        // As without the repair: the same head is judged again with no flattened export, the outcome is session 1's, and the reason is the
        // refusal of the secret with the note that no repair attempt ran.
        assert_eq!(w.validations.len(), 2, "{:?}", w.validations);
        assert!(
            w.validations
                .iter()
                .all(|v| v["headSha"] == json!(a) && v.get("flatten").is_none()),
            "{:?}",
            w.validations
        );
        assert_eq!(
            w.validations[0], w.validations[1],
            "the second validation is the first one again"
        );
        let evidence: Value =
            serde_json::from_slice(&mem.blob(&s3::evidence_key(RUN)).unwrap()).unwrap();
        assert_eq!(evidence["outcome"], json!("reported_done"), "{evidence}");
        assert_eq!(evidence["slice"], json!(1), "{evidence}");
        let reason = mem
            .events()
            .into_iter()
            .find(|(t, _)| t == "goal.blocked")
            .unwrap()
            .1["reason"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            reason.starts_with("bundle validation failed: secret docs/notes.md"),
            "{reason}"
        );
        assert!(reason.contains("No repair attempt ran."), "{reason}");
        assert!(
            !reason.contains("session"),
            "no session was lost or ended: {reason}"
        );
        assert_eq!(
            w.ops.iter().filter(|o| *o == "recover").count(),
            1,
            "the refused start is read back at most once: {:?}",
            w.ops
        );
    }
}
