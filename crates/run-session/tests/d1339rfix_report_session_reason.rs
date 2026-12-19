//! Review of issue 1339 (finding 5): a report session that ran and left no report is told as what happened, not as a skip for time. The
//! delivery's report is `not_run` with the reason "test report not made: the report session ended before the report: <its end reason>"
//! (its turn-complete's error, else its finish reason; a session that left no turn-complete ended without a result). Today's sentence
//! (`REPORT_SKIPPED_NO_TIME`) stays for the cancel and the run's own time, when no report session ran.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectOutcome, REPORT_SKIPPED_NO_TIME, s3};
use harness_protocol::store::TurnItem;
use run_session::ops::{Op, SessionState, handle};
use run_session::report_session::REPORT_SESSION_ENDED;
use run_session::slices::LoopState;
use serde_json::{Value, json};
use support::fakes::*;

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

/// The turn-complete of session `n` on `HEAD` with `finish` as its finish reason; it owes the report when `owed` is set.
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

fn ended(turn: Option<Value>) -> SessionState {
    SessionState {
        turn,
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

/// A run whose engine session owed the report and whose report session was planned and invoked.
async fn report_session_ran() -> Mem {
    let mem = run_aged(27_900);
    let out = next_slice(&mem, ended(Some(turn_json(1, true, "end_turn"))), 1).await;
    assert_eq!(out["continue"], json!(true), "{out}");
    mem.0
        .turns
        .lock()
        .unwrap()
        .insert(("direct".to_string(), 2), turn_item(2, 0));
    mem
}

/// The report session refused another head than the one it was told (agentd's restore check): its end reason is the delivery's.
#[tokio::test]
async fn d1339rfix_a_report_session_that_refused_its_head_is_told_as_that_end_not_as_a_skip_for_time()
 {
    let mem = report_session_ran().await;
    let why = "slice 2: the restored repository is at ffffffffffff, not at 111111111111";
    let mut t = turn_json(2, false, "stopped_setup_failed");
    t["outcome"] = json!("failed");
    t["error"] = json!(why);
    let p = plan_delivery(&mem, ended(Some(t)), 2).await;
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(
        p["label"],
        json!("Cline reported done"),
        "the engine session's label: {p}"
    );
    let reason = format!("{REPORT_SESSION_ENDED}: {why}");
    assert_eq!(p["reportNote"], json!(reason), "{p}");
    assert_ne!(p["reportNote"], json!(REPORT_SKIPPED_NO_TIME));
    let r = &p["package"]["direct"]["testReport"];
    assert_eq!(r["status"], json!("not_run"), "{p}");
    assert_eq!(r["reason"], json!(reason), "{p}");
}

/// The report session was invoked and left no result (it was lost): the delivery says so.
#[tokio::test]
async fn d1339rfix_a_lost_report_session_is_told_as_a_session_that_left_no_result() {
    let mem = report_session_ran().await;
    let p = plan_delivery(&mem, ended(None), 2).await;
    assert_eq!(p["label"], json!("Cline reported done"), "{p}");
    assert_eq!(
        p["reportNote"],
        json!(format!(
            "{REPORT_SESSION_ENDED}: the session left no result"
        )),
        "{p}"
    );
}

/// The report session ended with a turn-complete and no error and stored no report: its finish reason is named.
#[tokio::test]
async fn d1339rfix_a_report_session_that_ended_without_an_error_and_no_report_names_its_finish_reason()
 {
    let mem = report_session_ran().await;
    let p = plan_delivery(&mem, ended(Some(turn_json(2, false, "stopped_other"))), 2).await;
    assert_eq!(
        p["reportNote"],
        json!(format!("{REPORT_SESSION_ENDED}: stopped_other")),
        "{p}"
    );
}

/// A pin of the time and cancel cases: no report session ran, and today's sentence stays.
#[tokio::test]
async fn d1339rfix_the_cancel_and_the_runs_own_time_keep_todays_sentence() {
    let cancelled = run_aged(27_900);
    cancelled.set_cancel("2026-12-16T13:59:30Z");
    let late = run_aged(u64::from(harness_protocol::direct::DEFAULT_MAX_RUN_S) - 600);
    for (case, mem) in [("cancel", &cancelled), ("time", &late)] {
        let out = next_slice(mem, ended(Some(turn_json(1, true, "end_turn"))), 1).await;
        assert_eq!(out["continue"], json!(false), "{case}: {out}");
        let p = plan_delivery(mem, ended(Some(turn_json(1, true, "end_turn"))), 1).await;
        assert_eq!(
            p["reportNote"],
            json!(REPORT_SKIPPED_NO_TIME),
            "{case}: {p}"
        );
        assert_eq!(
            p["package"]["direct"]["testReport"]["reason"],
            json!(REPORT_SKIPPED_NO_TIME),
            "{case}: {p}"
        );
    }
}

/// Lead ruling 5 keeps today's sentence for the cancel: a report session that ran and that the user's recorded cancel ended before its
/// report is delivered with `REPORT_SKIPPED_NO_TIME`, not with the end of a failed report session.
#[tokio::test]
async fn d1339rfix_a_report_session_the_user_cancelled_keeps_todays_sentence() {
    let mem = report_session_ran().await;
    mem.set_cancel("2026-12-16T14:01:00Z");
    let mut t = turn_json(2, false, "stopped_by_user");
    t["outcome"] = json!("cancelled");
    let p = plan_delivery(&mem, ended(Some(t)), 2).await;
    assert_eq!(p["label"], json!("Cline reported done"), "{p}");
    assert_eq!(p["reportNote"], json!(REPORT_SKIPPED_NO_TIME), "{p}");
}
