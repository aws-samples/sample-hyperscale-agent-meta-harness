//! Issue 1226, F1: an attempt of the secret repair counts only when its session started. A cancel that
//! is recorded between `plan-repair` and the start of the repair session makes `start-session` refuse the slice; no repair session ran,
//! so no text of the run may say that one did: not the detail of the delivery plan ("The outcome is the repair session's: the harness
//! started it"), not the blocked reason ("The harness's repair attempt ran"), and the validator is not asked for the flattened export
//! that follows a repair. F2: a delivery that left flagged text out says so in `run.completed`. F4: push-pr's `StillFlagged` is not retried. The real `statemachines/direct.asl.json`
//! is walked over in-process fakes.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::gateway::GatewayRequest;
use delivery::packager::PackageRequest;
use delivery::validator::ValidateRequest;
use harness_protocol::direct::{DirectOutcome, s3};
use harness_protocol::goal::GoalStatus;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::asl::{Lambdas, Wait, direct_definition, walk};
use support::fakes::*;

/// After the fake store's time of every invoke, so the cancel is the newest fact of the run.
const CANCEL_AT: &str = "2026-10-13T18:55:22Z";

fn sha(c: char) -> String {
    c.to_string().repeat(40)
}

/// A validator's answer that refused `head` for one secret finding alone.
fn refused_for_secret(head: &str) -> Value {
    json!({"pass": false, "runId": RUN, "baseSha": BASE, "headSha": head, "changedFiles": 1,
        "violations": [{"rule": "secret", "path": "docs/notes.md", "detail": "gitleaks rule generic-api-key at docs/notes.md line 3"}],
        "secretFindings": [{"ruleId": "generic-api-key", "path": "docs/notes.md", "line": 3, "commit": head}]})
}

/// Session 1 ends on `head`; the user's cancel is recorded when the machine asks for the start of session 2, the repair session.
struct CancelBeforeRepair {
    mem: Mem,
    head: String,
    cancelled: bool,
    validations: Vec<Value>,
    builder: tokio::runtime::Handle,
}

impl Lambdas for CancelBeforeRepair {
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)> {
        match function {
            "run-session" => {
                let op: Op = serde_json::from_value(payload)
                    .map_err(|e| ("RunSessionInvalid".to_string(), e.to_string()))?;
                if let Op::StartSession { slice: Some(2), .. } = &op
                    && !self.cancelled
                {
                    self.mem.set_cancel(CANCEL_AT);
                    self.cancelled = true;
                }
                let deps = self.mem.deps();
                let h = self.builder.clone();
                tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)))
                    .map_err(|e| (e.error_type().to_string(), e.to_string()))
            }
            "repo-gateway" => match serde_json::from_value::<GatewayRequest>(payload).unwrap() {
                GatewayRequest::Stage(_) => Ok(staged()),
                other => panic!("a refused run asked the gateway for {other:?}"),
            },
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
        let mut s = serde_json::to_value(summary(DirectOutcome::ReportedDone, Some("Done."), true))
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
async fn i1226_a_cancel_before_the_repair_session_starts_leaves_no_claim_that_a_repair_ran() {
    let a = sha('a');
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.seed_with_members(
        repo_target(),
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({}),
    );
    let mut w = CancelBeforeRepair {
        mem: mem.clone(),
        head: a.clone(),
        cancelled: false,
        validations: vec![],
        builder: tokio::runtime::Handle::current(),
    };
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert!(
        w.cancelled,
        "TRIGGER PRESENT: the machine asked for the repair session: {:?}",
        out.trace
    );
    // The repair was planned, and its session was refused: nothing invoked it.
    assert!(mem.blob(&run_session::repair::repair_key(RUN)).is_some());
    assert_eq!(mem.invocations().len(), 1, "no repair session was invoked");
    assert!(
        mem.turn_n(2).is_none_or(|t| t.invoked_at.is_none()),
        "the repair slice was never invoked"
    );
    assert_eq!(mem.run().status, GoalStatus::Blocked, "{:?}", out.trace);

    // The validator is not asked for the export that follows a repair: no repair ran.
    assert!(
        w.validations.iter().all(|v| v.get("flatten").is_none()),
        "no repair ran, so no validation asks for the flattened export: {:?}",
        w.validations
    );
    // The detail of the plan does not say that the outcome is the repair session's.
    let details: Vec<String> = out
        .entered
        .iter()
        .filter_map(|(_, data)| {
            data["plan"]["result"]["detail"]
                .as_str()
                .map(str::to_string)
        })
        .collect();
    assert!(
        details
            .iter()
            .all(|d| !d.contains(run_session::repair::REPAIR_OUTCOME_SENTENCE)),
        "no repair session ran, so no detail names its outcome: {details:?}"
    );
    if let Some(e) = mem.blob(&s3::evidence_key(RUN)) {
        let evidence: Value = serde_json::from_slice(&e).unwrap();
        let detail = evidence["detail"].as_str().unwrap_or_default();
        assert!(
            !detail.contains(run_session::repair::REPAIR_OUTCOME_SENTENCE),
            "{evidence}"
        );
    }
    // The blocked reason says that no repair attempt ran, never that one did.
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
        !reason.contains("repair attempt ran and"),
        "no repair session ran, so the reason does not say one did: {reason}"
    );
    assert!(reason.contains("No repair attempt ran."), "{reason}");
}

/// F2: a delivery that left flagged text out says so in `run.completed`. push-pr and the packager answer the places they left out
/// (`leftOut`: the count and the fields, never the value); the machine hands both answers to `finalize`, whose detail then has one
/// sentence with the count and the fields, so the user of a run that ends complete learns that text was left out.
struct LeftOutWorld {
    mem: Mem,
    builder: tokio::runtime::Handle,
}

impl Lambdas for LeftOutWorld {
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)> {
        match function {
            "run-session" => {
                let op: Op = serde_json::from_value(payload)
                    .map_err(|e| ("RunSessionInvalid".to_string(), e.to_string()))?;
                let deps = self.mem.deps();
                let h = self.builder.clone();
                tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)))
                    .map_err(|e| (e.error_type().to_string(), e.to_string()))
            }
            "repo-gateway" => match serde_json::from_value::<GatewayRequest>(payload).unwrap() {
                GatewayRequest::Stage(_) => Ok(staged()),
                GatewayRequest::PushPr(_) => Ok(json!({
                    "url": "https://example.invalid/pr/1",
                    "leftOut": {"count": 2, "fields": ["pull request description", "pull request comment 1"]},
                })),
                other => panic!("unexpected {other:?}"),
            },
            "bundle-validator" => Ok(json!({"pass": true, "violations": []})),
            "packager" => {
                let req: PackageRequest = serde_json::from_value(payload).unwrap();
                Ok(json!({
                    "artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096,
                    "prUrl": req.pr_url,
                    "leftOut": {"count": 1, "fields": ["evidence/direct.json"]},
                }))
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
        let head = sha('b');
        self.mem.put_bundle_t(1);
        let mut s = serde_json::to_value(summary(DirectOutcome::ReportedDone, Some("Done."), true))
            .unwrap();
        s["turn"] = json!(1);
        s["git"]["headSha"] = json!(head);
        s["git"]["bundleUri"] = json!(format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, 1)));
        self.mem
            .put_summary_t(1, &serde_json::from_value(s).unwrap());
        Wait::Success(json!({
            "summary": "Done.", "runId": RUN, "agentId": "direct", "turn": 1,
            "finishReason": "end_turn", "outcome": "completed",
            "bundleUri": format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, 1)), "lastCommitSha": head,
        }))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1226_a_delivery_that_left_text_out_says_so_in_run_completed() {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.seed_with_members(
        repo_target(),
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({}),
    );
    let mut w = LeftOutWorld {
        mem: mem.clone(),
        builder: tokio::runtime::Handle::current(),
    };
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(mem.run().status, GoalStatus::Complete, "{:?}", out.trace);
    let completed = mem
        .events()
        .into_iter()
        .rev()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1;
    let detail = completed["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains("The harness left out 3 places of text that its secret scan flagged"),
        "the count of the places: {completed}"
    );
    for field in [
        "pull request description",
        "pull request comment 1",
        "evidence/direct.json",
    ] {
        assert!(detail.contains(field), "names {field}: {completed}");
    }
    assert!(
        detail.contains("rotate"),
        "says what to do about a real credential: {completed}"
    );
    // The label keeps its frozen words.
    assert_eq!(
        completed["label"],
        json!("Cline reported done"),
        "{completed}"
    );
}

/// F1, the other way a repair slice runs nothing: `start-session` wrote the slice's Turn item, and the invoke failed on every try, so
/// the Turn item has no `invokedAt`. The attempt did not run: the blocked reason says so, and no plan asks for the flattened export.
#[tokio::test]
async fn i1226_a_repair_slice_whose_invoke_failed_is_no_attempt() {
    let a = sha('a');
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.seed_with_members(
        repo_target(),
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({}),
    );
    let op = |v: Value| -> Op { serde_json::from_value(v).unwrap() };
    handle(
        &mem.deps(),
        &op(json!({"op": "start-session", "runId": RUN, "taskToken": "t1", "staged": staged(), "slice": 1})),
    )
    .await
    .unwrap();
    mem.put_bundle_t(1);
    let mut s =
        serde_json::to_value(summary(DirectOutcome::ReportedDone, Some("Done."), true)).unwrap();
    s["turn"] = json!(1);
    s["git"]["headSha"] = json!(a);
    mem.put_summary_t(1, &serde_json::from_value(s).unwrap());
    let repair = handle(
        &mem.deps(),
        &op(json!({"op": "plan-repair", "runId": RUN, "staged": staged(), "validated": refused_for_secret(&a),
            "loop": {"slice": 1, "lost": 0, "empty": 0, "continue": false}})),
    )
    .await
    .unwrap();
    assert_eq!(repair["repair"], json!(true), "{repair}");
    mem.fail(
        "invoke",
        run_session::error::RunSessionError::Unavailable("AgentCore refused the session".into()),
    );
    let started = handle(
        &mem.deps(),
        &op(json!({"op": "start-session", "runId": RUN, "taskToken": "t2", "staged": staged(), "slice": 2})),
    )
    .await;
    assert!(started.is_err(), "{started:?}");
    let turn = mem
        .turn_n(2)
        .expect("TRIGGER PRESENT: the start wrote the Turn item of the repair slice");
    assert!(
        turn.invoked_at.is_none(),
        "the repair slice was never invoked"
    );
    let blocked = handle(
        &mem.deps(),
        &op(json!({"op": "mark-blocked", "runId": RUN, "state": {"validated": {"result": refused_for_secret(&a)}}})),
    )
    .await
    .unwrap();
    assert_eq!(blocked["status"], json!("blocked"), "{blocked}");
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
        !reason.contains("repair attempt ran and"),
        "the repair session never ran, so the reason does not say it did: {reason}"
    );
    assert!(reason.contains("No repair attempt ran."), "{reason}");
}

/// F4 on the real machine: push-pr's `StillFlagged` is tried once, never retried, opens no pull request, and the zip is still made.
struct StillFlaggedWorld {
    mem: Mem,
    pushes: u32,
    packaged: bool,
    builder: tokio::runtime::Handle,
}

impl Lambdas for StillFlaggedWorld {
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)> {
        match function {
            "run-session" => {
                let op: Op = serde_json::from_value(payload)
                    .map_err(|e| ("RunSessionInvalid".to_string(), e.to_string()))?;
                let deps = self.mem.deps();
                let h = self.builder.clone();
                tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)))
                    .map_err(|e| (e.error_type().to_string(), e.to_string()))
            }
            "repo-gateway" => match serde_json::from_value::<GatewayRequest>(payload).unwrap() {
                GatewayRequest::Stage(_) => Ok(staged()),
                GatewayRequest::PushPr(_) => {
                    self.pushes += 1;
                    let e = delivery::error::DeliveryError::StillFlagged(
                        "the secret scan still flags the pull request description".into(),
                    );
                    Err((e.error_type().to_string(), e.to_string()))
                }
                other => panic!("unexpected {other:?}"),
            },
            "bundle-validator" => Ok(json!({"pass": true, "violations": []})),
            "packager" => {
                self.packaged = true;
                Ok(
                    json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096}),
                )
            }
            other => panic!("unknown function {other}"),
        }
    }

    fn event(&mut self, f: &str, payload: Value) -> Result<(), (String, String)> {
        let mut w = LeftOutWorld {
            mem: self.mem.clone(),
            builder: self.builder.clone(),
        };
        w.event(f, payload)
    }

    fn wait(&mut self, f: &str, token: &str) -> Wait {
        let mut w = LeftOutWorld {
            mem: self.mem.clone(),
            builder: self.builder.clone(),
        };
        w.wait(f, token)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1226_still_flagged_on_the_machine_is_tried_once_and_the_zip_is_made() {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.seed_with_members(
        repo_target(),
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({}),
    );
    let mut w = StillFlaggedWorld {
        mem: mem.clone(),
        pushes: 0,
        packaged: false,
        builder: tokio::runtime::Handle::current(),
    };
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(w.pushes, 1, "never retried: {:?}", out.retries);
    assert!(
        out.trace.contains(&"PrFailed".to_string()),
        "{:?}",
        out.trace
    );
    assert!(w.packaged, "the zip is still made");
    assert_eq!(mem.run().status, GoalStatus::Complete);
}

/// F2: the sentence about what was left out leads the notice and is kept whole beside a long detail and the flattened notice, inside the
/// limit of a detail; its fields are cut to their limit, and it names no value.
#[test]
fn i1226_the_left_out_sentence_fits_beside_a_flattened_notice() {
    let long_field = "x".repeat(200);
    let packaged = json!({"leftOut": {"count": 3, "fields": ["evidence/direct.json", long_field, "EVIDENCE.md", "a", "b", "c"]}});
    let pr_out = json!({"pr": {"leftOut": {"count": 2, "fields": ["pull request description"]}}});
    let sentence =
        run_session::finalize::left_out_notice(&packaged, &pr_out).expect("something was left out");
    assert!(
        sentence.starts_with("The harness left out 5 places of text"),
        "{sentence}"
    );
    assert!(
        sentence.contains("and 3 more"),
        "at most four fields: {sentence}"
    );
    assert!(
        !sentence.contains(&"x".repeat(61)),
        "a field is cut: {sentence}"
    );
    assert!(
        sentence.chars().count() < 400,
        "room is left for the other notices: {} characters",
        sentence.chars().count()
    );
    assert!(run_session::finalize::left_out_notice(&json!({}), &json!({})).is_none());
    assert!(
        run_session::finalize::left_out_notice(
            &json!({"leftOut": {"count": 0, "fields": []}}),
            &json!({})
        )
        .is_none()
    );
}
