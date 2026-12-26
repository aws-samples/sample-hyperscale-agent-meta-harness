//! Issue 1339 (done-when 2): run-session's half of the report session. A session that ended with the engine's own stop and owes the
//! clean-checkout test report (`reportOwed` in its turn-complete) gets one more session of the same run whose only work is that report
//! (`slice.reportOnly`): when the run is active, no cancel is recorded, the run's total time leaves a session, and the run's image reads the
//! member. The decision is written once (`runs/<run>/slices/report.json`), so a repeated `next-slice` plans the same session. Otherwise the run
//! delivers with today's sentence (`REPORT_SKIPPED_NO_TIME`). After the report session the run delivers the engine session's label, outcome and
//! head with the report session's report.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{
    DEFAULT_MAX_RUN_S, DirectOutcome, REPORT_SKIPPED_NO_TIME, TestCommandSource, TestCounts,
    TestReport, TestReportStatus, TestStep, TestStepRole, s3,
};
use harness_protocol::envelope::{EventType, Payload};
use harness_protocol::store::TurnItem;
use run_session::ops::{Op, SessionState, handle};
use run_session::slices::{LoopState, read_plan};
use serde_json::{Value, json};
use support::fakes::*;

/// The Turn item of session `n`, started `age_s` seconds before now and invoked.
fn turn_item(n: u32, age_s: u64) -> TurnItem {
    serde_json::from_value(json!({"runId": RUN, "agentId": "direct", "n": n,
        "taskTokenCiphertext": "Y3Q=", "startedAt": "2026-12-16T06:16:00Z", "rulesDigest": "", "version": 1,
        "invokedAt": "2026-12-16T06:16:01Z", "endedAt": "2026-12-16T13:59:14Z",
        "startedAtMs": T0 - age_s * 1000}))
    .unwrap()
}

/// A run whose first session started `age_s` seconds before now and ended with the engine's own stop on `HEAD`, its final bundle stored.
fn run_aged(age_s: u64) -> Mem {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    mem.0
        .turns
        .lock()
        .unwrap()
        .insert(("direct".to_string(), 1), turn_item(1, age_s));
    mem.put_bundle_t(1);
    let mut s =
        serde_json::to_value(summary(DirectOutcome::ReportedDone, Some("Done."), true)).unwrap();
    s["turn"] = json!(1);
    mem.put_summary_t(1, &serde_json::from_value(s).unwrap());
    mem
}

/// The turn-complete of session `n` on `HEAD`, which owes the report when `owed` is set.
fn turn_json(n: u32, owed: bool, finish: &str) -> Value {
    let mut v = json!({
        "summary": "Added pct(a, b).", "runId": RUN, "agentId": "direct", "turn": n,
        "finishReason": finish, "outcome": "completed",
        "bundleUri": format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, n)), "lastCommitSha": HEAD,
    });
    if owed {
        v["reportOwed"] = json!(true);
    }
    v
}

fn turn(n: u32, owed: bool) -> SessionState {
    SessionState {
        turn: Some(turn_json(n, owed, "end_turn")),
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

async fn plan_delivery(mem: &Mem, session: SessionState, n: u32) -> Value {
    let op: Op = serde_json::from_value(json!({
        "op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": serde_json::to_value(&session).unwrap(),
        "loop": {"slice": n, "lost": 0, "empty": 0, "continue": false, "endReason": null}
    }))
    .unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

/// The service's `run.waiting` events of kind `session-ended`.
fn ended(mem: &Mem) -> Vec<Value> {
    mem.envelopes()
        .into_iter()
        .filter(|e| e.event_type == EventType::RunWaiting)
        .filter_map(|e| match e.payload {
            Payload::Inline { value } if value["kind"] == json!("session-ended") => Some(value),
            _ => None,
        })
        .collect()
}

/// The report the report session stored: one passing test step of `HEAD`.
fn ran() -> TestReport {
    TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: Some("2026-12-16T14:05:00Z".into()),
        duration_ms: 1_200,
        steps: vec![TestStep {
            role: TestStepRole::Test,
            source: TestCommandSource::TestCommandFile,
            command: "python3 -m pytest -q".into(),
            exit_code: Some(0),
            timed_out: false,
            duration_ms: 900,
            limit_s: None,
            counts: Some(TestCounts {
                passed: 12,
                failed: 0,
                skipped: 0,
            }),
            counts_from: Some("pytest".into()),
            output_tail: "12 passed in 0.31s\n".into(),
            output_truncated: false,
            logged: None,
        }],
        summary: None,
    }
}

/// What the run says when its image cannot make a report session.
const BY_THE_IMAGE: &str =
    "test report not made: the worker image of the run cannot make a report session";

#[tokio::test]
async fn i1339b_a_session_that_owes_the_report_with_run_time_left_plans_one_report_session_and_a_repeat_the_same()
 {
    let mem = run_aged(27_900);
    let out = next_slice(&mem, turn(1, true), 1).await;
    assert_eq!(
        out["continue"],
        json!(true),
        "the report session starts: {out}"
    );
    assert_eq!(out["slice"], json!(2), "{out}");
    let plan = read_plan(&mem.deps().blobs, RUN, 2).await.unwrap().unwrap();
    assert!(plan.report_only, "{plan:?}");
    assert!(plan.last, "the report session is the run's last: {plan:?}");
    assert_eq!(plan.restore.head.as_deref(), Some(HEAD), "{plan:?}");
    assert_eq!(plan.restore.key, s3::bundle_key_t(RUN, 1), "{plan:?}");
    assert_eq!(plan.base_sha.as_deref(), Some(BASE), "{plan:?}");
    assert!(plan.secret_findings.is_empty());
    let key = run_session::report_session::report_key(RUN);
    let record = mem.blob(&key);
    assert!(record.is_some(), "the decision is written once");
    // A repeated call returns what the first decided and plans no other session.
    mem.set_now_ms(T0 + 60_000);
    let again = next_slice(&mem, turn(1, true), 1).await;
    assert_eq!(again, out);
    assert_eq!(
        read_plan(&mem.deps().blobs, RUN, 2).await.unwrap().unwrap(),
        plan
    );
    assert_eq!(mem.blob(&key), record);
    // The end of session 1 is told: the engine ended it, and session 2 follows.
    let events = ended(&mem);
    assert!(!events.is_empty(), "{events:?}");
    assert!(
        events
            .iter()
            .all(|e| e["reason"] == json!("engine-stop") && e["nextSession"] == json!(2)),
        "{events:?}"
    );
}

#[tokio::test]
async fn i1339b_a_session_that_owes_nothing_delivers_as_before() {
    let mem = run_aged(27_900);
    let out = next_slice(&mem, turn(1, false), 1).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    assert!(
        read_plan(&mem.deps().blobs, RUN, 2)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        mem.blob(&run_session::report_session::report_key(RUN))
            .is_none()
    );
}

#[tokio::test]
async fn i1339b_a_cancelled_run_or_one_past_its_own_deadline_plans_no_report_session_and_delivers_todays_sentence()
 {
    // The user's cancel is recorded, or the run's own total leaves no session: no further session, and the delivery says why the
    // report is missing in today's words.
    let cancelled = run_aged(27_900);
    cancelled.set_cancel("2026-12-16T13:59:30Z");
    let late = run_aged(u64::from(DEFAULT_MAX_RUN_S) - 600);
    for (case, mem) in [("cancel", &cancelled), ("deadline", &late)] {
        let out = next_slice(mem, turn(1, true), 1).await;
        assert_eq!(out["continue"], json!(false), "{case}: {out}");
        assert!(
            read_plan(&mem.deps().blobs, RUN, 2)
                .await
                .unwrap()
                .is_none(),
            "{case}"
        );
        let p = plan_delivery(mem, turn(1, true), 1).await;
        assert_eq!(p["deliver"], json!(true), "{case}: {p}");
        assert_eq!(
            p["reportNote"],
            json!(REPORT_SKIPPED_NO_TIME),
            "{case}: {p}"
        );
        assert_eq!(
            p["package"]["direct"]["testReport"]["status"],
            json!("not_run"),
            "{case}: {p}"
        );
    }
}

#[tokio::test]
async fn i1339b_a_run_whose_image_does_not_read_the_member_names_the_image() {
    let mem = run_aged(27_900);
    mem.pin_run("v7", "7");
    mem.image_protocol("7", "1.89.0");
    *mem.0.run_image_protocol.lock().unwrap() = Some("1.89.0".to_string());
    let out = next_slice(&mem, turn(1, true), 1).await;
    assert_eq!(
        out["continue"],
        json!(false),
        "an image of 1.89.0 is never sent reportOnly: {out}"
    );
    assert!(
        read_plan(&mem.deps().blobs, RUN, 2)
            .await
            .unwrap()
            .is_none()
    );
    let p = plan_delivery(&mem, turn(1, true), 1).await;
    assert_eq!(p["reportNote"], json!(BY_THE_IMAGE), "{p}");
}

#[tokio::test]
async fn i1339b_after_the_report_session_the_run_delivers_the_engine_sessions_label_and_the_report_sessions_report()
 {
    let mem = run_aged(27_900);
    next_slice(&mem, turn(1, true), 1).await;
    // The report session ran: its Turn item, its bundle of the same head, its own summary (the harness's stop) and its report.
    mem.0
        .turns
        .lock()
        .unwrap()
        .insert(("direct".to_string(), 2), turn_item(2, 0));
    mem.put_bundle_t(2);
    let mut s = serde_json::to_value(summary(DirectOutcome::StoppedOther, Some(""), true)).unwrap();
    s["turn"] = json!(2);
    s["detail"] =
        json!("The harness ended the run: this session made only the clean-checkout test report.");
    mem.put_summary_t(2, &serde_json::from_value(s).unwrap());
    mem.put_blob(
        &s3::test_report_key_t(RUN, 2),
        serde_json::to_vec(&ran()).unwrap(),
    );
    let report_end = SessionState {
        turn: Some(turn_json(2, false, "stopped_other")),
        failure: None,
    };
    let out = next_slice(&mem, report_end.clone(), 2).await;
    assert_eq!(
        out["continue"],
        json!(false),
        "the report session is the last: {out}"
    );
    let p = plan_delivery(&mem, report_end, 2).await;
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(
        p["outcome"],
        json!("reported_done"),
        "the engine session's outcome: {p}"
    );
    assert_eq!(p["label"], json!("Cline reported done"), "{p}");
    assert_eq!(p["headSha"], json!(HEAD), "{p}");
    assert_eq!(
        p["package"]["direct"]["label"],
        json!("Cline reported done"),
        "{p}"
    );
    let r = &p["package"]["direct"]["testReport"];
    assert_eq!(
        r["status"],
        json!("ran"),
        "the report session's report: {p}"
    );
    assert_eq!(r["stepsRun"], json!(1), "{p}");
    assert!(p.get("reportNote").is_none_or(Value::is_null), "{p}");
    // The checked copy in the evidence is the report session's, of the delivered head.
    let copy: TestReport =
        serde_json::from_slice(&mem.blob(&s3::evidence_test_report_key(RUN)).unwrap()).unwrap();
    assert_eq!(copy.head_sha, HEAD);
    assert_eq!(copy.status, TestReportStatus::Ran);
    // The end of the report session is told with its own reason word.
    assert!(
        ended(&mem)
            .iter()
            .any(|e| e["session"] == json!(2) && e["reason"] == json!("test-report")),
        "{:?}",
        ended(&mem)
    );
}

#[tokio::test]
async fn i1339b_a_report_session_that_stored_no_report_delivers_todays_sentence_with_the_engine_sessions_label()
 {
    let mem = run_aged(27_900);
    next_slice(&mem, turn(1, true), 1).await;
    // The report session was invoked and left no report (it was lost with no time for another): the delivery says why. Review of issue
    // 1339 (finding 5): it says that the report session ended before the report, not that the report was skipped for time.
    mem.0
        .turns
        .lock()
        .unwrap()
        .insert(("direct".to_string(), 2), turn_item(2, 0));
    let lost = SessionState {
        turn: None,
        failure: None,
    };
    let p = plan_delivery(&mem, lost, 2).await;
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(p["label"], json!("Cline reported done"), "{p}");
    assert_eq!(
        p["reportNote"],
        json!(format!(
            "{}: the session left no result",
            run_session::report_session::REPORT_SESSION_ENDED
        )),
        "{p}"
    );
}

/// Review of issue 1339: a report session whose start the run's image refuses (the stage's `live` moved to an image that predates
/// `reportOnly` between the plan and the start) is no lost session. Another report session would be refused the same way, so the loop starts
/// none, and the run is delivered with the engine session's label and names the image.
#[tokio::test]
async fn i1339b_a_report_session_an_older_image_refuses_is_no_lost_session_and_names_the_image() {
    let mem = run_aged(27_900);
    next_slice(&mem, turn(1, true), 1).await;
    assert!(
        read_plan(&mem.deps().blobs, RUN, 2)
            .await
            .unwrap()
            .unwrap()
            .report_only
    );
    let words = harness_protocol::image_rows::older_worker_sentence(
        &run_session::start_session::older_worker_what(&["slice.reportOnly".to_string()]),
    );
    let refused = SessionState {
        turn: None,
        failure: Some(run_session::ops::StatesFailure {
            error: Some("RunSessionInvalid".into()),
            cause: Some(
                json!({"errorMessage": format!("{words} (session 2 was not started: the worker of protocol 1.89.0 does not read slice.reportOnly)")})
                    .to_string(),
            ),
        }),
    };
    let out = next_slice(&mem, refused.clone(), 2).await;
    assert_eq!(
        out["continue"],
        json!(false),
        "no replacement report session: {out}"
    );
    assert!(
        read_plan(&mem.deps().blobs, RUN, 3)
            .await
            .unwrap()
            .is_none()
    );
    let p = plan_delivery(&mem, refused, 2).await;
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(p["label"], json!("Cline reported done"), "{p}");
    assert_eq!(p["reportNote"], json!(BY_THE_IMAGE), "{p}");
    assert_eq!(
        p["sessions"],
        json!(1),
        "the refused session ran nothing: {p}"
    );
}

/// Review of issue 1339: a refused report session is delivered by the path of the report session, never by the path that brings back the
/// decision a repair attempt set aside (`repair::before_repair_key`): an object there (a repair of an earlier refusal) is not written back
/// into the run's evidence, and the delivery is decided from the engine session that owed the report.
#[tokio::test]
async fn i1339b_a_refused_report_session_never_brings_back_a_decision_a_repair_set_aside() {
    let mem = run_aged(27_900);
    next_slice(&mem, turn(1, true), 1).await;
    let set_aside = b"{\"runId\":\"other\"}".to_vec();
    mem.put_blob(
        &run_session::repair::before_repair_key(RUN),
        set_aside.clone(),
    );
    let words = harness_protocol::image_rows::older_worker_sentence(
        &run_session::start_session::older_worker_what(&["slice.reportOnly".to_string()]),
    );
    let refused = SessionState {
        turn: None,
        failure: Some(run_session::ops::StatesFailure {
            error: Some("RunSessionInvalid".into()),
            cause: Some(json!({"errorMessage": words}).to_string()),
        }),
    };
    next_slice(&mem, refused.clone(), 2).await;
    let p = plan_delivery(&mem, refused, 2).await;
    assert_eq!(p["label"], json!("Cline reported done"), "{p}");
    assert_ne!(
        mem.blob(&s3::evidence_key(RUN)),
        Some(set_aside),
        "the set-aside decision was not written back"
    );
}
