//! Issue 1339: how the one report of several sessions reads when the run's own end left commands without a result, and when the run's image
//! refuses the start of a report session. A report that the run's deadline ended is never one whose commands all passed. The rig is that of
//! `i1339c_report_chain.rs`.
#![allow(clippy::unwrap_used)]

use crate::i1339c_report_chain::{
    OWED, delivered, done, ends, invoked, next_slice, open, plan_delivery, run_aged,
};
use crate::support::fakes::*;
use harness_protocol::direct::{TestReport, TestReportStatus, s3};
use run_session::ops::SessionState;
use serde_json::{Value, json};

const LONG: &str = "longer than a whole session can give: 27705 s given, its limit is 27900 s";
const BY_THE_IMAGE: &str =
    "test report not made: the worker image of the run cannot make a report session";

/// `session`'s stored report says that a time ended it between two commands, as agentd writes it at the run's own end.
fn ended_between(mem: &Mem, n: u32, session: &mut SessionState, reason: &str) {
    let key = s3::test_report_key_t(RUN, n);
    let mut r: TestReport = serde_json::from_slice(&mem.blob(&key).unwrap()).unwrap();
    r.status = TestReportStatus::TimedOut;
    r.reason = Some(reason.into());
    let pin = mem.agentd_writes(&key, serde_json::to_vec(&r).unwrap());
    session.turn.as_mut().unwrap()["outputPins"]["testReport"] = serde_json::to_value(pin).unwrap();
}

/// Session 2 made `a`; `b` had all of session 3, the last possible one, and did not end; `c` never started.
async fn delivered_after_the_last_session(reason: &str, kept_out: &str) -> (TestReport, Value) {
    let mem = run_aged(27_900);
    let first = vec![open("a", OWED), open("b", OWED), open("c", OWED)];
    let s1 = ends(&mem, 1, Some(first), true);
    next_slice(&mem, &s1, 1).await;
    invoked(&mem, 2, 0);
    let second = vec![done("a", 3), open("b", OWED), open("c", OWED)];
    let s2 = ends(&mem, 2, Some(second), true);
    next_slice(&mem, &s2, 2).await;
    invoked(&mem, 3, 0);
    let third = vec![
        open("a", "finished in session 2"),
        open("b", LONG),
        open("c", kept_out),
    ];
    let mut s3_ = ends(&mem, 3, Some(third), false);
    ended_between(&mem, 3, &mut s3_, reason);
    assert_eq!(next_slice(&mem, &s3_, 3).await["continue"], json!(false));
    let p = plan_delivery(&mem, &s3_, 3).await;
    (delivered(&mem), p)
}

/// The whole line: the command that never started, the setting that gives it time, the command that no session can hold, and what passed.
#[tokio::test]
async fn i1339e_a_report_the_runs_deadline_ended_never_reads_as_passed() {
    let (r, p) = delivered_after_the_last_session(
        "the run's deadline ended the report before every command ran",
        "the run's deadline came before it started",
    )
    .await;
    assert_eq!(
        r.summary().sentence(),
        format!(
            "The run's deadline came before every command ran: `c` did not run. A longer run with `ham config set run.max_run_hours <hours>` gives it time to start. `b` has no result: {LONG}. Commands that finished: `a` ended with exit 0 and 3 of 3 passed."
        ),
        "{r:?}"
    );
    assert_eq!(r.status, TestReportStatus::TimedOut);
    assert_eq!(
        p["package"]["direct"]["testReport"]["status"],
        json!("timed_out")
    );
    assert!(
        r.summary()
            .limit_note()
            .unwrap()
            .contains("run.max_run_hours")
    );
}

/// The same for the overall time a stage turned on, which names the stage's variable.
#[tokio::test]
async fn i1339e_a_report_a_stages_time_ended_never_reads_as_passed() {
    let (r, _) = delivered_after_the_last_session(
        "the report time limit ended before every command ran",
        "the report's overall time ran out before it started",
    )
    .await;
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    let line = r.summary().sentence();
    assert!(
        line.starts_with(
            "The report's overall time ran out before every command ran: `c` did not run. "
        ) && line.contains("AGENTD_REPORT_BUDGET_S")
            && line.contains("`b` has no result: longer than a whole session can give"),
        "{line}"
    );
}

/// The failure of a start that was refused with `words` before any session ran.
fn refused_with(words: &str) -> SessionState {
    SessionState {
        turn: None,
        failure: Some(run_session::ops::StatesFailure {
            error: Some("RunSessionInvalid".into()),
            cause: Some(json!({"errorMessage": words}).to_string()),
        }),
    }
}

/// The words of a run whose planned report session 2 was refused at its start with `words`; `began`: session 1 stored a report without a result.
async fn note_after_a_refused_start(words: &str, began: bool) -> Value {
    let mem = run_aged(27_900);
    let first = began.then(|| vec![open("a", OWED), open("b", OWED)]);
    let s1 = ends(&mem, 1, first, true);
    assert_eq!(next_slice(&mem, &s1, 1).await["continue"], json!(true));
    let refused = refused_with(words);
    let out = next_slice(&mem, &refused, 2).await;
    assert_eq!(out["continue"], json!(false));
    let p = plan_delivery(&mem, &refused, 2).await;
    assert_eq!(delivered(&mem).status, TestReportStatus::NotRun);
    p["reportNote"].clone()
}

/// A report session was planned and its start is refused for the run's image: the image is named, not a deadline, whether or not the report had
/// begun.
#[tokio::test]
async fn i1339e_a_start_refused_for_the_image_after_a_part_without_a_result_names_the_image() {
    let words = harness_protocol::image_rows::older_worker_sentence(
        &run_session::start_session::older_worker_what(&["slice.reportOnly".to_string()]),
    );
    for began in [true, false] {
        let note = note_after_a_refused_start(&words, began).await;
        assert_eq!(note, json!(BY_THE_IMAGE), "{began}");
    }
}

/// The same for a start that was refused for any other cause: the report was not skipped for want of time.
#[tokio::test]
async fn i1339e_a_start_refused_for_another_cause_is_not_told_as_a_skip_for_time() {
    for began in [true, false] {
        let note = note_after_a_refused_start("the runtime refused the request", began).await;
        assert_eq!(
            note,
            json!("test report not made: the report session could not be started"),
            "{began}"
        );
    }
}
