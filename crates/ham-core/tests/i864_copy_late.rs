//! Issue 864 point 1: the run view says, as a state, that a copy of the work is late or could not be saved.
//!
//! Root invariant 9 bounds what a session that dies can lose at about 15 seconds of file changes, "or more ... while the run says that
//! a copy is late or could not be saved". The run says that in the worker's sentences (`RunView::copy_notices`); the view now also
//! holds it as a state (`RunView::copy_late`), with the time of the newest such notice and of the newest stored copy, so the screens
//! can say it where a person looks:
//!
//! * a notice that a copy is late, and one that a copy could not be saved, set the state;
//! * the worker's word that its session was asked to end is no late copy: alone it sets nothing;
//! * a stored copy, a later session, the service's word that the session was lost and the end of the run clear it.
#![allow(clippy::unwrap_used)]

use ham_core::lost_session::{CAUSE_NO_HEARTBEAT, FROM_COPY, KIND, SessionLost, THEN_RESTART};
use ham_core::state::{CopyLate, RunState};
use harness_protocol::direct::{MAX_LOST_SLICES, SESSION_LOST_AFTER_S};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01JABCDEFGHJKMNPQRSTVWXYZ0";
/// 2026-11-14T07:00:00Z in Unix seconds.
const T0: i64 = 1_794_639_600;
/// The worker's sentences (`agentd::direct`: `COPY_LATE_STORE`, `COPY_NOT_SAVED`, `STOP_COPY_NOT_SAVED`), as the run's events carry them.
const LATE: &str = "A copy of the work is taking long: storing it has not ended. ham keeps trying.";
const NOT_SAVED: &str = "A copy of the work could not be saved; ham keeps trying.";
const STOP: &str = "The session was asked to end, and a copy of the work could not be saved.";
const HEAD: &str = "29a235e2ea242b5e494b8dca989a4ea841132055";

/// `07:MM:SS` on 2026-11-14 as an RFC 3339 UTC time, for a second count after 07:00:00.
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

fn h(n: u64, secs: i64, t: EventType, p: Value) -> Envelope {
    ev(n, secs, t, Authority::Harness, p)
}

fn a(n: u64, secs: i64, t: EventType, p: Value) -> Envelope {
    ev(n, secs, t, Authority::Agent, p)
}

fn started(n: u64, secs: i64, session: u32) -> Envelope {
    a(
        n,
        secs,
        EventType::TurnStarted,
        json!({"turn": 1, "engine": "cline", "model": "us.anthropic.claude-opus-5-5", "role": "direct", "session": session, "beatS": 60}),
    )
}

fn copy(n: u64, secs: i64, count: u32, session: u32) -> Envelope {
    a(
        n,
        secs,
        EventType::TurnProgress,
        json!({"turn": 1, "savedCopy": {"at": at(secs), "count": count, "headSha": HEAD, "session": session}}),
    )
}

fn copy_notice(n: u64, secs: i64, sentence: &str) -> Envelope {
    a(
        n,
        secs,
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "notify", "reason": "copy_not_saved", "outageMinutes": null, "detail": sentence}),
    )
}

/// A run whose first session started at 07:03:10.
fn begun() -> Vec<Envelope> {
    vec![
        h(1, 188, EventType::RunCreated, json!({"target": "s3-only"})),
        h(
            2,
            189,
            EventType::GoalStatus,
            json!({"status": "active", "phase": "green"}),
        ),
        h(
            3,
            189,
            EventType::SessionStarted,
            json!({"agentId": "direct", "engine": "cline", "modelId": "us.anthropic.claude-opus-5-5"}),
        ),
        started(4, 190, 1),
    ]
}

/// [`begun`] with copy 1 stored at 07:03:31.
fn saving() -> Vec<Envelope> {
    let mut events = begun();
    events.push(copy(5, 211, 1, 1));
    events
}

fn view_of(events: Vec<Envelope>) -> ham_core::state::RunView {
    let mut s = RunState::new(RUN);
    for e in events {
        s.apply(e);
    }
    s.view()
}

#[test]
fn i864_a_notice_that_a_copy_is_late_sets_the_state_with_the_last_saved_copy() {
    assert_eq!(
        view_of(saving()).copy_late(),
        None,
        "a run that stores its copies"
    );
    let mut events = saving();
    events.push(copy_notice(6, 400, LATE));
    assert_eq!(
        view_of(events).copy_late(),
        Some(CopyLate {
            since: at(400),
            last_saved: Some(at(211)),
            last_saved_unix: Some(T0 + 211),
        })
    );
}

#[test]
fn i864_a_notice_that_a_copy_could_not_be_saved_sets_the_state_also_without_a_saved_copy() {
    let mut events = begun();
    events.push(copy_notice(5, 300, NOT_SAVED));
    let late = view_of(events).copy_late().unwrap();
    assert_eq!(late.since, at(300));
    assert_eq!(late.last_saved, None, "the run saved no copy yet");
    // A later notice of the same streak moves the time of the state; the last saved copy stays the one before it.
    let mut events = saving();
    events.push(copy_notice(6, 400, LATE));
    events.push(copy_notice(7, 460, NOT_SAVED));
    let late = view_of(events).copy_late().unwrap();
    assert_eq!(late.since, at(460));
    assert_eq!(late.last_saved.as_deref(), Some(at(211).as_str()));
}

#[test]
fn i864_the_word_that_the_session_was_asked_to_end_alone_sets_no_copy_late_state() {
    let mut events = saving();
    events.push(copy_notice(6, 400, STOP));
    let v = view_of(events);
    assert!(
        v.end_asked.is_some(),
        "TRIGGER PRESENT: the view holds the request to end"
    );
    assert_eq!(v.copy_late(), None);
    // A late copy before the request still stands beside it, with its own time.
    let mut events = saving();
    events.push(copy_notice(6, 400, LATE));
    events.push(copy_notice(7, 430, STOP));
    assert_eq!(view_of(events).copy_late().map(|l| l.since), Some(at(400)));
}

#[test]
fn i864_a_stored_copy_clears_the_state() {
    let mut events = saving();
    events.push(copy_notice(6, 400, LATE));
    assert!(view_of(events.clone()).copy_late().is_some());
    events.push(copy(7, 420, 2, 1));
    assert_eq!(view_of(events).copy_late(), None);
}

#[test]
fn i864_a_new_session_clears_the_state() {
    let mut events = saving();
    events.push(copy_notice(6, 400, NOT_SAVED));
    assert!(view_of(events.clone()).copy_late().is_some());
    events.push(started(7, 700, 2));
    assert_eq!(view_of(events).copy_late(), None);
}

#[test]
fn i864_the_end_of_the_run_clears_the_state() {
    let mut events = saving();
    events.push(copy_notice(6, 400, NOT_SAVED));
    assert!(view_of(events.clone()).copy_late().is_some());
    events.push(h(
        7,
        500,
        EventType::GoalStatus,
        json!({"status": "blocked", "phase": "green"}),
    ));
    let v = view_of(events);
    assert!(
        !v.copy_notices.is_empty(),
        "TRIGGER PRESENT: the notice is still held"
    );
    assert_eq!(v.copy_late(), None);
}

#[test]
fn i864_the_words_of_the_state_name_the_last_saved_copy_or_that_there_is_none() {
    let clock = |t: i64| format!("clock {t}");
    let saved = CopyLate {
        since: at(400),
        last_saved: Some(at(211)),
        last_saved_unix: Some(T0 + 211),
    };
    assert_eq!(
        saved.words(&clock),
        "copy late, last saved clock 1794639811"
    );
    let none = CopyLate {
        since: at(400),
        last_saved: None,
        last_saved_unix: None,
    };
    assert_eq!(none.words(&clock), "copy late, no copy saved yet");
}

/// The service's word that session 1 was lost, decided at `decided`, with copy 1 as the copy session 2 starts from.
fn lost_event(n: u64, decided: i64) -> Envelope {
    let lost = SessionLost {
        cancelled_at: None,
        storage_full: None,
        end_reason: None,
        pause_s: None,
        start_failure: None,
        kind: KIND.to_string(),
        session: 1,
        decided_at: at(decided),
        last_heartbeat_at: Some(at(decided - 600)),
        cause: CAUSE_NO_HEARTBEAT.to_string(),
        silence_s: SESSION_LOST_AFTER_S,
        lost_in_a_row: 1,
        limit: Some(MAX_LOST_SLICES),
        then: THEN_RESTART.to_string(),
        next_session: Some(2),
        from: Some(FROM_COPY.to_string()),
        saved_at: Some(at(211)),
        delivers: None,
        ended_at: None,
        recovery: None,
        read_back_session: None,
        run_id: String::new(),
    };
    h(
        n,
        decided,
        EventType::RunWaiting,
        serde_json::to_value(lost).unwrap(),
    )
}

#[test]
fn i864_the_word_that_the_session_was_lost_clears_the_state() {
    let mut events = saving();
    events.push(copy_notice(6, 300, NOT_SAVED));
    assert!(view_of(events.clone()).copy_late().is_some());
    events.push(lost_event(7, 1_000));
    let v = view_of(events);
    assert_eq!(
        v.lost.len(),
        1,
        "TRIGGER PRESENT: the view holds the lost session"
    );
    assert_eq!(v.copy_late(), None);
}

/// A row of the run list of this run with the members of `extra`.
fn int_d_564fix_row(extra: Value) -> harness_protocol::api::v1::RunSummary {
    let mut v = json!({"runId": RUN, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-11-14T07:03:08Z", "ownerPrincipalArn": "arn:aws:sts::111122223333:assumed-role/Admin/tester"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

/// Issue 864: `CopyLate::listed` keeps the whole freshness rule of `SessionGap::listed`, its guard
/// included: a row that names a later session than the view watches says nothing of copies, because a new session clears the state
/// (`i864_a_new_session_clears_the_state`). The row of the view's own session, and a row that names none, read while the read is fresh,
/// still say it.
#[test]
fn int_d_564fix_a_row_that_names_a_later_session_than_the_view_says_no_copy_is_late() {
    let mut events = saving();
    events.push(copy_notice(6, 400, LATE));
    let v = view_of(events);
    assert_eq!(v.session_now, Some(1));
    assert!(
        v.copy_late().is_some(),
        "TRIGGER PRESENT: the view of session 1 holds the late copy"
    );
    let read = T0 + 405;
    let now = read + 1;
    let same = int_d_564fix_row(json!({"session": 1}));
    assert!(
        CopyLate::listed(&same, Some(&v), Some(read), Some(now)).is_some(),
        "the row of the view's own session says that a copy is late"
    );
    let unnamed = int_d_564fix_row(json!({}));
    assert!(
        CopyLate::listed(&unnamed, Some(&v), Some(read), Some(now)).is_some(),
        "a row that names no session keeps the view's state"
    );
    let later = int_d_564fix_row(json!({"session": 2}));
    assert_eq!(
        CopyLate::listed(&later, Some(&v), Some(read), Some(now)),
        None,
        "the row names session 2: the view of session 1 is behind the list"
    );
}
