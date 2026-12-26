//! Review of issue 1339 (finding 2): the repair session after a secret-scan refusal is the run's last (`last: true`) and may still have run
//! time after it. run-session says so on every plan it writes (`SlicePlan.report_session_ok`, from `slices::report_session_fits`) and in the
//! invocation (`slice.reportSessionOk`, protocol 1.90.0) of an image whose row reads it. A repair session that ran short of its own time
//! and owes the report gets one report session; a repair session with no run time after it is told none, so agentd skips with today's
//! sentence and the delivery says it.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{
    DEFAULT_MAX_RUN_S, REPORT_SKIPPED_NO_TIME, SLICE_RESERVE_S, TestCommandSource, TestCounts,
    TestReport, TestReportStatus, TestStep, TestStepRole, s3,
};
use harness_protocol::store::TurnItem;
use run_session::ops::{Op, SessionState, handle};
use run_session::slices::{LoopState, plan_timing, read_plan, report_session_fits};
use serde_json::{Value, json};
use support::fakes::*;
use support::repair::{aged, plan_repair, sha};

/// The repair session of a run aged `age_s`: planned by `plan-repair` after session 1's head `a` was refused, then run for all its
/// planned seconds and its reserve (the fake clock moves on by them), with its Turn item and its bundle.
async fn repaired(a: &str, age_s: u64) -> Mem {
    let mem = aged(a, age_s);
    let out = handle(&mem.deps(), &plan_repair(a)).await.unwrap();
    assert_eq!(out["repair"], json!(true), "{out}");
    let plan = read_plan(&mem.deps().blobs, RUN, 2).await.unwrap().unwrap();
    let turn: TurnItem = serde_json::from_value(json!({"runId": RUN, "agentId": "direct", "n": 2,
        "taskTokenCiphertext": "Y3Q=", "startedAt": "2026-10-13T18:00:00Z", "rulesDigest": "", "version": 1,
        "invokedAt": "2026-10-13T18:00:01Z", "startedAtMs": T0}))
    .unwrap();
    mem.0
        .turns
        .lock()
        .unwrap()
        .insert(("direct".to_string(), 2), turn);
    mem.put_bundle_t(2);
    mem.set_now_ms(T0 + u64::from(plan.engine_s + SLICE_RESERVE_S) * 1000);
    mem
}

/// The turn-complete of the repair session on `head`, which owes the report.
fn owed(head: &str) -> SessionState {
    SessionState {
        turn: Some(json!({
            "summary": "Removed the flagged text.", "runId": RUN, "agentId": "direct", "turn": 2,
            "finishReason": "end_turn", "outcome": "completed",
            "bundleUri": format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, 2)), "lastCommitSha": head,
            "reportOwed": true,
        })),
        failure: None,
    }
}

async fn next_slice(mem: &Mem, session: SessionState, n: u32) -> Value {
    handle(
        &mem.deps(),
        &Op::NextSlice {
            run_id: RUN.to_string(),
            staged: staged(),
            session,
            loop_state: LoopState {
                slice: n,
                ..LoopState::default()
            },
        },
    )
    .await
    .unwrap()
}

async fn start(mem: &Mem, slice: u32) -> Value {
    let op: Op = serde_json::from_value(json!({"op": "start-session", "runId": RUN,
        "taskToken": format!("t{slice}"), "staged": staged(), "slice": slice}))
    .unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

#[test]
fn d1339rfix_a_report_session_fits_after_the_seconds_plan_timing_gives_exactly_when_the_slice_is_not_the_last()
 {
    for (total, elapsed) in [
        (86_400, 0),
        (86_400, 30_000),
        (86_400, 58_000),
        (60_000, 28_000),
        (3_600, 0),
        (2_700, 0),
    ] {
        let t = plan_timing(total, elapsed, 27_900).unwrap();
        assert_eq!(
            report_session_fits(total, elapsed, t.engine_s, 27_900),
            !t.last,
            "total {total}, elapsed {elapsed}: {t:?}"
        );
    }
}

#[tokio::test]
async fn d1339rfix_the_repair_plan_and_its_invocation_say_a_report_session_fits_when_the_run_has_time_after_it()
 {
    let a = sha('a');
    let mem = repaired(&a, 27_900).await;
    let plan = read_plan(&mem.deps().blobs, RUN, 2).await.unwrap().unwrap();
    assert!(
        plan.last,
        "the repair session stays the run's last: {plan:?}"
    );
    assert!(!plan.secret_findings.is_empty());
    assert!(
        plan.report_session_ok,
        "the default total leaves time for a report session after the repair session: {plan:?}"
    );
}

#[tokio::test]
async fn d1339rfix_start_session_sends_report_session_ok_to_an_image_that_reads_it_and_never_to_one_of_1_89_0()
 {
    // A run of the default total: its first session has a slice after it, so a report session fits after it.
    let mem = Mem::default();
    mem.seed(repo_target(), "p", MODEL);
    start(&mem, 1).await;
    let body = &mem.invocations()[0];
    assert_eq!(body["slice"]["last"], json!(false), "{body}");
    assert_eq!(body["slice"]["reportSessionOk"], json!(true), "{body}");
    // An image of 1.89.0 does not read the member: the same session goes out without it and is started.
    let old = Mem::default();
    old.seed(repo_target(), "p", MODEL);
    old.pin_run("v7", "7");
    old.image_protocol("7", "1.89.0");
    *old.0.run_image_protocol.lock().unwrap() = Some("1.89.0".to_string());
    start(&old, 1).await;
    let body = &old.invocations()[0];
    assert_eq!(body["slice"], json!({"last": false}), "{body}");
}

#[tokio::test]
async fn d1339rfix_a_repair_session_that_runs_short_of_time_owes_the_report_and_gets_one_report_session()
 {
    let (a, b) = (sha('a'), sha('b'));
    let mem = repaired(&a, 27_900).await;
    let out = next_slice(&mem, owed(&b), 2).await;
    assert_eq!(
        out["continue"],
        json!(true),
        "the report session starts: {out}"
    );
    assert_eq!(out["slice"], json!(3), "{out}");
    let plan = read_plan(&mem.deps().blobs, RUN, 3).await.unwrap().unwrap();
    assert!(plan.report_only, "{plan:?}");
    assert!(plan.last, "{plan:?}");
    assert!(
        !plan.report_session_ok,
        "no session follows the report session: {plan:?}"
    );
    assert!(
        plan.secret_findings.is_empty(),
        "the report session repairs nothing: {plan:?}"
    );
    assert_eq!(plan.restore.head.as_deref(), Some(b.as_str()), "{plan:?}");
    assert_eq!(plan.restore.key, s3::bundle_key_t(RUN, 2), "{plan:?}");
    // A repeated call plans the same session.
    let again = next_slice(&mem, owed(&b), 2).await;
    assert_eq!(again, out);
}

#[tokio::test]
async fn d1339rfix_a_repair_session_with_no_run_time_after_it_is_told_none_and_skips_with_todays_sentence()
 {
    let (a, b) = (sha('a'), sha('b'));
    // The run's total leaves the repair session and not one more session after it.
    let mem = repaired(&a, u64::from(DEFAULT_MAX_RUN_S) - 10_000).await;
    let plan = read_plan(&mem.deps().blobs, RUN, 2).await.unwrap().unwrap();
    assert_eq!(plan.engine_s, 10_000 - SLICE_RESERVE_S, "{plan:?}");
    assert!(!plan.report_session_ok, "{plan:?}");
    // agentd then stores today's skip. A session that said it owes the report anyway gets no report session, and today's sentence.
    let out = next_slice(&mem, owed(&b), 2).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    assert!(
        read_plan(&mem.deps().blobs, RUN, 3)
            .await
            .unwrap()
            .is_none()
    );
    let op: Op = serde_json::from_value(json!({
        "op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": serde_json::to_value(owed(&b)).unwrap(),
        "loop": {"slice": 2, "lost": 0, "empty": 0, "continue": false, "endReason": null}
    }))
    .unwrap();
    let p = handle(&mem.deps(), &op).await.unwrap();
    assert_eq!(p["reportNote"], json!(REPORT_SKIPPED_NO_TIME), "{p}");
}

/// After the repair session's report session the run delivers the repair session's head and label, with the sentence that says whose
/// outcome it is, and the report session's report of that head.
#[tokio::test]
async fn d1339rfix_after_the_repair_sessions_report_session_the_run_delivers_the_repair_head_with_the_report()
 {
    let (a, b) = (sha('a'), sha('b'));
    let mem = repaired(&a, 27_900).await;
    let mut s = serde_json::to_value(summary(
        harness_protocol::direct::DirectOutcome::ReportedDone,
        Some("Removed the flagged text."),
        true,
    ))
    .unwrap();
    s["turn"] = json!(2);
    s["git"]["headSha"] = json!(b);
    mem.put_summary_t(2, &serde_json::from_value(s).unwrap());
    let out = next_slice(&mem, owed(&b), 2).await;
    assert_eq!(out["slice"], json!(3), "{out}");
    // The report session ran on the repair session's head and stored its report.
    let turn: TurnItem = serde_json::from_value(json!({"runId": RUN, "agentId": "direct", "n": 3,
        "taskTokenCiphertext": "Y3Q=", "startedAt": "2026-10-13T18:00:00Z", "rulesDigest": "", "version": 1,
        "invokedAt": "2026-10-13T18:00:01Z", "startedAtMs": T0}))
    .unwrap();
    mem.0
        .turns
        .lock()
        .unwrap()
        .insert(("direct".to_string(), 3), turn);
    mem.put_bundle_t(3);
    let report = TestReport::without_steps(RUN, &b, TestReportStatus::NoCommand, None);
    let report = TestReport {
        status: TestReportStatus::Ran,
        steps: vec![TestStep {
            role: TestStepRole::Test,
            source: TestCommandSource::TestCommandFile,
            command: "python3 -m pytest -q".into(),
            exit_code: Some(0),
            timed_out: false,
            duration_ms: 900,
            limit_s: None,
            counts: Some(TestCounts {
                passed: 3,
                failed: 0,
                skipped: 0,
            }),
            counts_from: Some("pytest".into()),
            output_tail: "3 passed in 0.10s\n".into(),
            output_truncated: false,
            logged: None,
        }],
        ..report
    };
    mem.put_blob(
        &s3::test_report_key_t(RUN, 3),
        serde_json::to_vec(&report).unwrap(),
    );
    let end = SessionState {
        turn: Some(json!({
            "summary": "", "runId": RUN, "agentId": "direct", "turn": 3,
            "finishReason": "stopped_other", "outcome": "completed",
            "bundleUri": format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, 3)), "lastCommitSha": b,
        })),
        failure: None,
    };
    let op: Op = serde_json::from_value(json!({
        "op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": serde_json::to_value(&end).unwrap(),
        "loop": {"slice": 3, "lost": 0, "empty": 0, "continue": false, "endReason": null}
    }))
    .unwrap();
    let p = handle(&mem.deps(), &op).await.unwrap();
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(p["headSha"], json!(b), "{p}");
    assert_eq!(p["label"], json!("Cline reported done"), "{p}");
    let r = &p["package"]["direct"]["testReport"];
    assert_eq!(
        r["status"],
        json!("ran"),
        "the report session's report: {p}"
    );
    assert_eq!(r["stepsRun"], json!(1), "{p}");
    let evidence: Value =
        serde_json::from_slice(&mem.blob(&s3::evidence_key(RUN)).unwrap()).unwrap();
    assert!(
        evidence["detail"]
            .as_str()
            .unwrap_or_default()
            .contains(run_session::repair::REPAIR_OUTCOME_SENTENCE),
        "{evidence}"
    );
}

/// Issue 1339: a repair session at the run's last place is not told that a report session fits after it: none can follow.
#[tokio::test]
async fn i1339c_a_repair_session_at_the_last_place_is_not_told_that_a_report_session_fits() {
    let head = sha('a');
    let n = harness_protocol::direct::MAX_SLICES - 1;
    let mem = aged(&head, 27_900);
    mem.put_snapshot_t(n, &head);
    let Op::PlanRepair {
        run_id,
        staged,
        validated,
        loop_state,
    } = plan_repair(&head)
    else {
        panic!("the op of the support module");
    };
    let op = Op::PlanRepair {
        run_id,
        staged,
        validated,
        loop_state: LoopState {
            slice: n,
            ..loop_state
        },
    };
    let out = handle(&mem.deps(), &op).await.unwrap();
    assert_eq!(out["repair"], json!(true), "{out}");
    let plan = read_plan(&mem.deps().blobs, RUN, n + 1)
        .await
        .unwrap()
        .unwrap();
    assert!(!plan.report_session_ok, "{plan:?}");
}
