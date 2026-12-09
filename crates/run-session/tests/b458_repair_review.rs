//! Issue 470 review: the repair path under a retried `plan-repair`, a long list of findings, a lost repair session, the label and the
//! test report after a repair, and the refusal text of a secret beside another violation.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{MAX_SECRET_FINDINGS, s3};
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use run_session::slices::{LoopState, read_plan};
use serde_json::{Value, json};
use support::fakes::*;

fn sha(c: char) -> String {
    c.to_string().repeat(40)
}

fn finding(n: u64, commit: &str) -> Value {
    json!({"ruleId": "generic-api-key", "path": format!("docs/f{n}.md"), "line": n, "commit": commit})
}

/// A validator's answer that refused `head` for `n` secret findings alone.
fn refused(head: &str, n: u64) -> Value {
    let findings: Vec<Value> = (1..=n).map(|i| finding(i, head)).collect();
    let violations: Vec<Value> = (1..=n)
        .map(|i| json!({"rule": "secret", "path": format!("docs/f{i}.md"), "detail": "x"}))
        .collect();
    json!({"pass": false, "runId": RUN, "baseSha": BASE, "headSha": head, "changedFiles": 1,
        "violations": violations, "secretFindings": findings})
}

/// A run whose first session ended on `head` with its final bundle.
fn seeded(head: &str) -> Mem {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.seed_with_members(
        repo_target(),
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({}),
    );
    mem.put_bundle_t(1);
    let mut s = serde_json::to_value(summary(
        harness_protocol::direct::DirectOutcome::ReportedDone,
        Some("Done."),
        true,
    ))
    .unwrap();
    s["turn"] = json!(1);
    s["git"]["headSha"] = json!(head);
    mem.put_summary_t(1, &serde_json::from_value(s).unwrap());
    mem
}

fn plan_repair(validated: Value) -> Op {
    Op::PlanRepair {
        run_id: RUN.to_string(),
        staged: staged(),
        validated,
        loop_state: LoopState {
            slice: 1,
            lost: 0,
            empty: 0,
            cont: false,
            end_reason: None,
        },
    }
}

fn repair_events(mem: &Mem) -> usize {
    mem.events()
        .into_iter()
        .filter(|(t, v)| t == "run.waiting" && v["kind"] == "secret-repair")
        .count()
}

/// Finding 4: a retry of `plan-repair` after the first call wrote `repair.json` and failed before the slice plan completes the steps
/// once: the plan of the repair slice, the decision set aside, one event.
#[tokio::test]
async fn b458_review_a_plan_repair_retried_after_a_failed_slice_plan_write_completes_once() {
    let a = sha('a');
    let mem = seeded(&a);
    mem.put_blob(&s3::evidence_key(RUN), b"{\"runId\":\"x\"}".to_vec());
    // The first write (repair.json) passes, the second (the slice plan) fails.
    mem.pass("put_if_absent");
    mem.fail(
        "put_if_absent",
        RunSessionError::Unavailable("S3 is slow".into()),
    );
    let op = plan_repair(refused(&a, 1));
    let first = handle(&mem.deps(), &op).await;
    assert!(first.is_err(), "{first:?}");
    let again = handle(&mem.deps(), &op).await.unwrap();
    assert_eq!(again["repair"], json!(true), "{again}");
    let plan = read_plan(&mem.deps().blobs, RUN, 2).await.unwrap();
    let plan = plan.expect("the retry writes the plan of the repair slice");
    assert_eq!(plan.secret_findings.len(), 1);
    assert!(plan.last);
    assert!(
        mem.blob(&s3::evidence_key(RUN)).is_none(),
        "the decision of the earlier plan is set aside"
    );
    assert_eq!(repair_events(&mem), 1, "{:?}", mem.event_types());
    // A third call adds nothing.
    handle(&mem.deps(), &op).await.unwrap();
    assert_eq!(repair_events(&mem), 1, "{:?}", mem.event_types());
}

/// Finding 5: the count of the findings past the 50 the slice lists travels in the slice plan and the invocation.
#[tokio::test]
async fn b458_review_the_count_left_out_past_fifty_is_carried_in_the_slice() {
    let a = sha('a');
    let mem = seeded(&a);
    let total = MAX_SECRET_FINDINGS as u64 + 7;
    let out = handle(&mem.deps(), &plan_repair(refused(&a, total)))
        .await
        .unwrap();
    assert_eq!(out["repair"], json!(true));
    let plan = read_plan(&mem.deps().blobs, RUN, 2).await.unwrap().unwrap();
    assert_eq!(plan.secret_findings.len(), MAX_SECRET_FINDINGS);
    assert_eq!(plan.secret_findings_left_out, 7);
    let waiting = mem
        .events()
        .into_iter()
        .find(|(t, v)| t == "run.waiting" && v["kind"] == "secret-repair")
        .unwrap()
        .1;
    assert_eq!(waiting["leftOut"], json!(7), "{waiting}");
}

/// Finding 6: the session that replaces a lost repair session is told the same findings and is the last.
#[tokio::test]
async fn b458_review_a_lost_repair_sessions_replacement_keeps_the_findings() {
    let a = sha('a');
    let mem = seeded(&a);
    let out = handle(&mem.deps(), &plan_repair(refused(&a, 3)))
        .await
        .unwrap();
    assert_eq!(out["repair"], json!(true));
    // Session 2, the repair, is lost before it left anything: next-slice plans session 3 in its place.
    let op = Op::NextSlice {
        run_id: RUN.to_string(),
        staged: staged(),
        session: run_session::ops::SessionState::default(),
        loop_state: LoopState {
            slice: 2,
            lost: 0,
            empty: 0,
            cont: true,
            end_reason: None,
        },
    };
    let next = handle(&mem.deps(), &op).await.unwrap();
    assert_eq!(next["continue"], json!(true), "{next}");
    let plan = read_plan(&mem.deps().blobs, RUN, 3)
        .await
        .unwrap()
        .expect("a replacement is planned");
    assert_eq!(plan.secret_findings.len(), 3, "{plan:?}");
    // Nor does it get more engine time than the attempt was planned with.
    let attempt = read_plan(&mem.deps().blobs, RUN, 2).await.unwrap().unwrap();
    assert!(
        plan.engine_s <= attempt.engine_s,
        "replacement {} s, attempt {} s",
        plan.engine_s,
        attempt.engine_s
    );
    assert!(
        plan.last,
        "the replacement of the one attempt is the last session"
    );
}

/// Issue 470, second review, N5: the session that replaces a lost repair session is the same attempt, so the detail of its delivery
/// says whose outcome the label is, as the attempt's own would.
#[tokio::test]
async fn b458_review_a_lost_repair_sessions_replacement_delivers_with_the_outcome_sentence() {
    let a = sha('a');
    let mem = seeded(&a);
    let out = handle(&mem.deps(), &plan_repair(refused(&a, 1)))
        .await
        .unwrap();
    assert_eq!(out["repair"], json!(true));
    // Session 2, the repair, starts (issue 1226, F1: an attempt counts once its session was invoked) and is then lost. Session 1 is
    // started first, as on the machine.
    for n in [1, 2] {
        let start: Op = serde_json::from_value(json!({
            "op": "start-session", "runId": RUN, "taskToken": format!("t{n}"), "staged": staged(), "slice": n,
        }))
        .unwrap();
        handle(&mem.deps(), &start).await.unwrap();
    }
    let lost = Op::NextSlice {
        run_id: RUN.to_string(),
        staged: staged(),
        session: run_session::ops::SessionState::default(),
        loop_state: LoopState {
            slice: 2,
            lost: 0,
            empty: 0,
            cont: true,
            end_reason: None,
        },
    };
    let next = handle(&mem.deps(), &lost).await.unwrap();
    assert_eq!(next["continue"], json!(true), "{next}");
    // Session 3, the replacement, ends with its summary and final bundle.
    mem.put_bundle_t(3);
    let mut s = serde_json::to_value(summary(
        harness_protocol::direct::DirectOutcome::ReportedDone,
        Some("Removed the flagged line."),
        true,
    ))
    .unwrap();
    s["turn"] = json!(3);
    s["git"]["headSha"] = json!(sha('c'));
    mem.put_summary_t(3, &serde_json::from_value(s).unwrap());
    let op: Op = serde_json::from_value(json!({
        "op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}},
        "loop": {"slice": 3, "lost": 1, "empty": 0, "cont": false},
    }))
    .unwrap();
    handle(&mem.deps(), &op).await.unwrap();
    let evidence: Value =
        serde_json::from_slice(&mem.blob(&s3::evidence_key(RUN)).unwrap()).unwrap();
    let detail = evidence["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains(run_session::repair::REPAIR_OUTCOME_SENTENCE),
        "the replacement's detail says whose outcome it is: {evidence}"
    );
}

/// Issue 470, second review, N7: a retry of `plan-repair` after `repair.json` was written, when the staged base can no longer be read,
/// plans no session and answers no repair. The run then ends blocked, and its reason must not say that a repair attempt ran: none did.
#[tokio::test]
async fn b458_review_a_retry_that_cannot_read_the_staged_base_does_not_claim_a_repair_ran() {
    let a = sha('a');
    let mem = seeded(&a);
    mem.pass("put_if_absent");
    mem.fail(
        "put_if_absent",
        RunSessionError::Unavailable("S3 is slow".into()),
    );
    let first = handle(&mem.deps(), &plan_repair(refused(&a, 1))).await;
    assert!(first.is_err(), "{first:?}");
    assert!(
        mem.blob(&run_session::repair::repair_key(RUN)).is_some(),
        "the decision was written"
    );
    // The retry's staged output has lost its base: no session can be planned.
    let mut no_base = staged();
    no_base["baseSha"] = Value::Null;
    let retry = Op::PlanRepair {
        run_id: RUN.to_string(),
        staged: no_base,
        validated: refused(&a, 1),
        loop_state: LoopState {
            slice: 1,
            lost: 0,
            empty: 0,
            cont: false,
            end_reason: None,
        },
    };
    let again = handle(&mem.deps(), &retry).await.unwrap();
    assert_eq!(again["repair"], json!(false), "{again}");
    assert!(
        read_plan(&mem.deps().blobs, RUN, 2)
            .await
            .unwrap()
            .is_none()
    );
    let blocked: Op = serde_json::from_value(json!({
        "op": "mark-blocked", "runId": RUN,
        "state": {"validated": {"result": refused(&a, 1)}},
    }))
    .unwrap();
    handle(&mem.deps(), &blocked).await.unwrap();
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
