//! Issue 1339 (done-when 2): the end of the report session is told to the run's events with its own reason word (`test-report`), and the
//! client says it in plain words: the session made the clean-checkout test report. The end of the engine session before it keeps the
//! engine's word and names the report session as the session that starts.
#![allow(clippy::unwrap_used)]

use ham_core::session_end::{REASON_ENGINE_STOP, REASON_TEST_REPORT, SessionEnded};

fn ended(session: u32, reason: &str, next: Option<u32>) -> SessionEnded {
    SessionEnded {
        kind: ham_core::session_end::KIND.to_string(),
        session,
        started_at: Some("2026-12-16T06:16:01Z".into()),
        ended_at: Some("2026-12-16T13:59:14Z".into()),
        decided_at: "2026-12-16T13:59:20Z".into(),
        reason: reason.to_string(),
        limit_s: None,
        then: if next.is_some() { "restart" } else { "end" }.to_string(),
        next_session: next,
        from: next.map(|_| "copy".to_string()),
        head: None,
    }
}

#[test]
fn i1339b_the_report_sessions_end_reads_as_the_report_and_the_engine_sessions_end_names_it() {
    assert_eq!(REASON_TEST_REPORT, "test-report");
    let report = ended(2, REASON_TEST_REPORT, None);
    assert_eq!(
        report.sentence(),
        "Session 2 ended at 13:59 UTC: it made the clean-checkout test report."
    );
    assert!(
        report
            .card_row()
            .contains("it made the clean-checkout test report; the run ended"),
        "{}",
        report.card_row()
    );
    let engine = ended(1, REASON_ENGINE_STOP, Some(2));
    assert!(
        engine
            .card_row()
            .contains("the engine ended the run; session 2 started from its final copy"),
        "{}",
        engine.card_row()
    );
}

/// Issue 1339: a report session that another one follows made a part of the report, and the row says so.
#[test]
fn i1339c_a_report_session_that_another_follows_made_a_part_of_the_report() {
    let e = ended(2, REASON_TEST_REPORT, Some(3));
    assert!(
        e.card_row().contains(
            "it made a part of the clean-checkout test report; session 3 started from its final copy"
        ),
        "{}",
        e.card_row()
    );
}
