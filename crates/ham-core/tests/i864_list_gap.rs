//! Issue 864, point 2: a run that goes on without a session that answers says so wherever its status shows, not only on the run screen.
//!
//! * A row of the run list says the gap from its own facts: the service's record of a cancel (`cancelRequestedAt`) and its word that
//!   the session is silent (`sessionSilentSince`). A row of a run with a session that answers, and every row of a run that has ended,
//!   has none.
//! * The row of the run the terminal app watched last takes what the row lacks from that run's view (the session the service starts
//!   after a lost one, the session that was asked to end), while the view's last read is no older than a silence.
//! * The words of the STATUS cell fit its 14 columns.
//! * The first notice of a session that stops answering, the worker's word that its session was asked to end, says what the service
//!   does next, by the rule of the notice of a silent session.
#![allow(clippy::unwrap_used)]

use ham_core::lost_session::{
    CAUSE_NO_HEARTBEAT, FROM_COPY, KIND, SessionLost, THEN_RESTART, notice_after_s,
};
use ham_core::state::{RunState, RunView, SessionGap};
use harness_protocol::api::v1::RunSummary;
use harness_protocol::direct::{MAX_LOST_SLICES, SESSION_LOST_AFTER_S};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01JABCDEFGHJKMNPQRSTVWXYZ0";
/// 2026-11-14T07:00:00Z in Unix seconds.
const T0: i64 = 1_794_639_600;
const STOP: &str = "The session was asked to end, and a copy of the work could not be saved.";
const HEAD: &str = "29a235e2ea242b5e494b8dca989a4ea841132055";

fn at(secs: i64) -> String {
    format!("2026-11-14T07:{:02}:{:02}Z", secs / 60, secs % 60)
}

fn ev(n: u64, secs: i64, t: EventType, authority: Authority, payload: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: format!("01J9ZZZZZZ00000000000000{n:02}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: (authority == Authority::Agent).then(|| "direct".to_string()),
        seq: n,
        ts: at(secs),
        event_type: t,
        authority,
        payload: Payload::Inline { value: payload },
    }
}

fn started(n: u64, secs: i64, session: u32) -> Envelope {
    ev(
        n,
        secs,
        EventType::TurnStarted,
        Authority::Agent,
        json!({"turn": 1, "engine": "cline", "model": "us.anthropic.claude-opus-5-5", "role": "direct", "session": session, "beatS": 60}),
    )
}

/// A run whose first session started at 07:03:10 and saved a copy at 07:03:31.
fn begun() -> Vec<Envelope> {
    vec![
        ev(
            1,
            188,
            EventType::RunCreated,
            Authority::Harness,
            json!({"target": "s3-only"}),
        ),
        ev(
            2,
            189,
            EventType::GoalStatus,
            Authority::Harness,
            json!({"status": "active", "phase": "green"}),
        ),
        ev(
            3,
            189,
            EventType::SessionStarted,
            Authority::Harness,
            json!({"agentId": "direct", "engine": "cline", "modelId": "us.anthropic.claude-opus-5-5"}),
        ),
        started(4, 190, 1),
        ev(
            5,
            211,
            EventType::TurnProgress,
            Authority::Agent,
            json!({"turn": 1, "savedCopy": {"at": at(211), "count": 1, "headSha": HEAD, "session": 1}}),
        ),
    ]
}

fn asked_to_end(n: u64, secs: i64) -> Envelope {
    ev(
        n,
        secs,
        EventType::TurnProgress,
        Authority::Agent,
        json!({"turn": 1, "kind": "notify", "reason": "copy_not_saved", "outageMinutes": null, "detail": STOP}),
    )
}

/// The service's word that `session` was lost at `decided`, `in_a_row` sessions in a row, and that the next one starts.
fn lost_event(n: u64, session: u32, decided: i64, in_a_row: u32) -> Envelope {
    let l = SessionLost {
        cancelled_at: None,
        storage_full: None,
        end_reason: None,
        pause_s: None,
        start_failure: None,
        kind: KIND.to_string(),
        session,
        decided_at: at(decided),
        last_heartbeat_at: Some(at(decided - 600)),
        cause: CAUSE_NO_HEARTBEAT.to_string(),
        silence_s: SESSION_LOST_AFTER_S,
        lost_in_a_row: in_a_row,
        limit: Some(MAX_LOST_SLICES),
        then: THEN_RESTART.to_string(),
        next_session: Some(session + 1),
        from: Some(FROM_COPY.to_string()),
        saved_at: Some(at(211)),
        delivers: None,
        ended_at: None,
        recovery: None,
        read_back_session: None,
        run_id: String::new(),
    };
    ev(
        n,
        decided,
        EventType::RunWaiting,
        Authority::Harness,
        serde_json::to_value(l).unwrap(),
    )
}

fn cancel_recorded(n: u64, secs: i64) -> Envelope {
    ev(
        n,
        secs,
        EventType::RunWaiting,
        Authority::Harness,
        json!({"kind": "cancel-recorded", "requestedAt": at(secs), "session": 1, "sessionLive": true,
               "lastHeartbeatAt": at(secs - 50), "lostAfter": at(secs + 550)}),
    )
}

fn view_of(events: Vec<Envelope>) -> RunView {
    let mut s = RunState::new(RUN);
    for e in events {
        s.apply(e);
    }
    s.view()
}

/// A row of the run list for `RUN`, with the service's members in `extra`.
fn row(extra: Value) -> RunSummary {
    let mut v = json!({"runId": RUN, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-11-14T07:03:08Z", "ownerPrincipalArn": "arn:aws:sts::111122223333:assumed-role/Admin/tester"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

const SILENT: &str = "2026-11-14T07:05:22Z";
const CANCEL: &str = "2026-11-14T07:06:40Z";

#[test]
fn i864_a_row_says_the_gap_from_its_own_facts() {
    assert_eq!(
        SessionGap::of_summary(&row(json!({"sessionSilentSince": SILENT, "session": 1}))),
        Some(SessionGap::Silent)
    );
    assert_eq!(
        SessionGap::of_summary(&row(json!({"cancelRequestedAt": CANCEL}))),
        Some(SessionGap::Cancelling)
    );
    // A recorded cancel wins over the silent word, as on the run screen.
    assert_eq!(
        SessionGap::of_summary(&row(
            json!({"cancelRequestedAt": CANCEL, "sessionSilentSince": SILENT})
        )),
        Some(SessionGap::Cancelling)
    );
    // A run whose session answers, a run that has ended and a time that is no UTC time say nothing.
    assert_eq!(SessionGap::of_summary(&row(json!({"session": 2}))), None);
    for status in ["complete", "blocked", "paused", "stalled", "cleared"] {
        let ended = row(
            json!({"status": status, "sessionSilentSince": SILENT, "cancelRequestedAt": CANCEL}),
        );
        assert_eq!(SessionGap::of_summary(&ended), None, "{status}");
    }
    assert_eq!(
        SessionGap::of_summary(&row(json!({"sessionSilentSince": "\u{1b}[31msoon"}))),
        None
    );
}

#[test]
fn i864_each_gap_has_a_code_and_words_that_fit_the_status_cell() {
    let all = [
        SessionGap::Cancelling,
        SessionGap::Ending,
        SessionGap::Silent,
        SessionGap::Awaiting(2),
        SessionGap::Awaiting(12),
    ];
    let codes: Vec<&str> = all.iter().map(SessionGap::code).collect();
    assert_eq!(
        codes,
        ["cancelling", "ending", "silent", "awaiting", "awaiting"]
    );
    let cells: Vec<&str> = all.iter().map(SessionGap::cell).collect();
    assert_eq!(
        cells,
        [
            "cancelling",
            "session ending",
            "session silent",
            "session lost",
            "session lost"
        ]
    );
    for c in cells {
        assert!(c.chars().count() <= 14, "{c} is wider than the STATUS cell");
        assert_ne!(c, "active", "the cell no longer reads as a healthy run");
    }
}

#[test]
fn i864_the_watched_view_fills_what_the_row_lacks_while_its_read_is_fresh() {
    let mut events = begun();
    events.push(lost_event(6, 1, 1_000, 1));
    let v = view_of(events);
    let read = T0 + 1_005;
    assert_eq!(
        v.session_gap_at(Some(read)),
        Some(SessionGap::Awaiting(2)),
        "TRIGGER PRESENT: the run screen waits for session 2"
    );
    let fresh = read + i64::try_from(notice_after_s(60)).unwrap() - 1;
    // The row of the list says nothing of it: the service started session 2 and calls nothing silent before its first heartbeat.
    let listed = row(json!({"session": 2}));
    assert_eq!(SessionGap::of_summary(&listed), None);
    assert_eq!(
        SessionGap::listed(&listed, Some(&v), Some(read), Some(fresh)),
        Some(SessionGap::Awaiting(2))
    );
    // A read as old as a silence says nothing about now.
    assert_eq!(
        SessionGap::listed(&listed, Some(&v), Some(read), Some(fresh + 1)),
        None
    );
    // Without a read, without a clock, for another run's row, for a row that names a later session and for a run that has ended:
    // nothing.
    assert_eq!(
        SessionGap::listed(&listed, Some(&v), None, Some(fresh)),
        None
    );
    assert_eq!(
        SessionGap::listed(&listed, Some(&v), Some(read), None),
        None
    );
    let mut other = serde_json::to_value(&listed).unwrap();
    other["runId"] = json!("01JABCDEFGHJKMNPQRSTVWXYZ9");
    let other: RunSummary = serde_json::from_value(other).unwrap();
    assert_eq!(
        SessionGap::listed(&other, Some(&v), Some(read), Some(fresh)),
        None
    );
    let later = row(json!({"session": 3}));
    assert_eq!(
        SessionGap::listed(&later, Some(&v), Some(read), Some(fresh)),
        None
    );
    let ended = row(json!({"status": "stalled", "session": 2}));
    assert_eq!(
        SessionGap::listed(&ended, Some(&v), Some(read), Some(fresh)),
        None
    );
    // The row's own facts win, and need no view.
    let cancelled = row(json!({"session": 2, "cancelRequestedAt": "2026-11-14T07:17:00Z"}));
    assert_eq!(
        SessionGap::listed(&cancelled, Some(&v), Some(read), Some(fresh)),
        Some(SessionGap::Cancelling)
    );
    let silent = row(json!({"sessionSilentSince": SILENT}));
    assert_eq!(
        SessionGap::listed(&silent, None, None, None),
        Some(SessionGap::Silent)
    );
    // A view whose session answers adds nothing.
    let healthy = view_of(begun());
    let one = row(json!({"session": 1}));
    assert_eq!(
        SessionGap::listed(&one, Some(&healthy), Some(T0 + 220), Some(T0 + 221)),
        None
    );
}

#[test]
fn i864_the_request_to_end_says_what_the_service_does_next() {
    let next = |events: Vec<Envelope>| view_of(events).end_request_next();
    // No request to end: nothing to say.
    assert_eq!(next(begun()), None);
    let mut events = begun();
    events.push(asked_to_end(6, 598));
    assert_eq!(
        next(events.clone()).as_deref(),
        Some(
            "The service calls the session lost at the latest when it has received no heartbeat from it for 600 seconds, and then \
             starts a new session when the run has time left."
        )
    );
    // The run's cancel is recorded: no new session starts.
    let mut cancelled = events.clone();
    cancelled.push(cancel_recorded(7, 610));
    assert_eq!(
        next(cancelled).as_deref(),
        Some(
            "The service calls the session lost at the latest when it has received no heartbeat from it for 600 seconds; you \
             stopped the run, so no new session starts and the run ends."
        )
    );
    // Two sessions were lost in a row. Issue 1402: no count ends a run, so a new session follows this one too while the run has time.
    let mut third = begun();
    third.push(lost_event(6, 1, 900, 1));
    third.push(started(7, 905, 2));
    third.push(lost_event(8, 2, 1_600, 2));
    third.push(started(9, 1_605, 3));
    third.push(asked_to_end(10, 1_700));
    assert_eq!(
        next(third).as_deref(),
        Some(
            "The service calls the session lost at the latest when it has received no heartbeat from it for 600 seconds, and then \
             starts a new session when the run has time left."
        )
    );
    // A run that has ended waits for nothing.
    events.push(ev(
        11,
        2_000,
        EventType::GoalStatus,
        Authority::Harness,
        json!({"status": "blocked", "phase": "green"}),
    ));
    assert_eq!(next(events), None);
}

/// Review: the Runs screen's filter finds a row by the words its STATUS cell shows. A row whose cell says `session silent` or
/// `cancelling` is found by those words, and a row whose session answers is not.
#[test]
fn i864_the_runs_filter_finds_a_row_by_the_words_of_its_status_cell() {
    use ham_core::runfilter::{RunRow, RunsFilter};
    let silent = RunRow::from_summary(&row(json!({"sessionSilentSince": SILENT})));
    let cancelled = RunRow::from_summary(&row(json!({"cancelRequestedAt": CANCEL})));
    let healthy = RunRow::from_summary(&row(json!({"session": 1})));
    let mut f = RunsFilter::new();
    f.set_text("silent");
    assert!(f.matches(&silent), "the cell says session silent");
    assert!(!f.matches(&healthy) && !f.matches(&cancelled));
    f.set_text("cancelling");
    assert!(f.matches(&cancelled), "the cell says cancelling");
    assert!(!f.matches(&silent));
    // The status word still finds them all.
    f.set_text("active");
    assert!(f.matches(&silent) && f.matches(&cancelled) && f.matches(&healthy));
}
