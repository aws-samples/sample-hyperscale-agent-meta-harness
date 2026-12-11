//! Issue 864 point 1 on the run screen and in `ham watch --json`: a run whose copy is late or could not be saved says so as a state.
//!
//! Before, the run said it only in sentences: in the conversation of the run screen, in the lines of `ham watch` and in `copyNotices`
//! of its JSON view. The title and the first line of the status block read `active (green)` while the newest copy grew old. Now, while
//! such a notice stands and no stored copy, new session or end of the run has cleared it, both say ` · copy late, last saved <time>`
//! (`no copy saved yet` for a run without one), after the session gap when both hold, and the JSON view carries `copyLate` with
//! `since` (the newest such notice) and `lastSaved` (the newest stored copy, or null); `copyLate` is null in every other view, so the
//! members of the view stay the same (`b842_tui.rs` and `b846_notices.rs` hold that a copy notice adds no member but `copyNotices`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;

use chatfx::*;
use crossterm::event::KeyCode;
use ham::tui::{App, DirectSettings, Msg};
use ham::watch::view_json;
use ham_core::state::RunState;
use harness_protocol::common::parse_utc_unix;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use serde_json::{Value, json};

const HEAD: &str = "29a235e2ea242b5e494b8dca989a4ea841132055";
/// The worker's sentences about a copy (`agentd::direct`: `COPY_LATE_STORE`, `COPY_NOT_SAVED`, `STOP_COPY_NOT_SAVED`).
const LATE: &str = "A copy of the work is taking long: storing it has not ended. ham keeps trying.";
const NOT_SAVED: &str = "A copy of the work could not be saved; ham keeps trying.";
const STOP: &str = "The session was asked to end, and a copy of the work could not be saved.";

fn event(
    seq: u64,
    ts: &str,
    event_type: EventType,
    authority: Authority,
    value: Value,
) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: format!("01K6A00000000000000000{seq:04}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: (authority == Authority::Agent).then(|| "direct".to_string()),
        seq,
        ts: ts.into(),
        event_type,
        authority,
        payload: Payload::Inline { value },
    }
}

fn started(seq: u64, ts: &str, session: u32) -> Envelope {
    event(
        seq,
        ts,
        EventType::TurnStarted,
        Authority::Agent,
        json!({"turn": 1, "engine": "cline", "model": "m", "role": "direct", "session": session, "beatS": 60}),
    )
}

fn copy(seq: u64, ts: &str, count: u32, session: u32) -> Envelope {
    event(
        seq,
        ts,
        EventType::TurnProgress,
        Authority::Agent,
        json!({"turn": 1, "savedCopy": {"at": ts, "count": count, "headSha": HEAD, "session": session}}),
    )
}

fn copy_notice(seq: u64, ts: &str, sentence: &str) -> Envelope {
    event(
        seq,
        ts,
        EventType::TurnProgress,
        Authority::Agent,
        json!({"turn": 1, "kind": "notify", "reason": "copy_not_saved", "outageMinutes": null, "detail": sentence}),
    )
}

/// A run whose session started at 08:15:10 and saved copy 1 at 08:15:31.
fn working() -> Vec<Envelope> {
    let mut events = base_events();
    events.push(started(10, "2026-10-16T08:15:10Z", 1));
    events.push(copy(11, "2026-10-16T08:15:31Z", 1, 1));
    events
}

fn unix(at: &str) -> i64 {
    parse_utc_unix(at).unwrap()
}

fn flat(screen: &str) -> String {
    screen.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The run on screen with `events` read at the clock `now` (the read sets the clock the silence is measured to).
fn ready_at(events: Vec<Envelope>, now: &str) -> App {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.set_now(unix(now));
    let _ = app.open_run(RUN);
    feed(&mut app, events);
    let mut clock = Clock::early();
    press(&mut app, &mut clock, KeyCode::Char('i'), 50);
    let _ = app.update(Msg::Pages(Ok(vec![])));
    app
}

fn view_at(events: Vec<Envelope>, now: &str) -> ham_core::state::RunView {
    let mut state = RunState::new(RUN);
    for e in events {
        state.apply(e);
    }
    state.view_at(Some(unix(now)))
}

// ---- the run screen ---------------------------------------------------------------------------------------------------------------------

#[test]
fn i864_the_title_and_the_status_block_say_that_a_copy_is_late_with_the_last_saved_time() {
    let plain = flat(&screen(
        &ready_at(working(), "2026-10-16T08:16:00Z"),
        160,
        50,
    ));
    assert!(plain.contains("active (green)"), "{plain}");
    assert!(
        !plain.contains("copy late"),
        "a run that stores its copies: {plain}"
    );
    let mut events = working();
    events.push(copy_notice(12, "2026-10-16T08:16:10Z", LATE));
    let text = flat(&screen(&ready_at(events, "2026-10-16T08:16:20Z"), 160, 50));
    assert!(
        text.contains("active (green) · copy late, last saved 08:15 UTC"),
        "the first line of the status block: {text}"
    );
    assert!(
        text.contains("· active · copy late, last saved 08:15 UTC ·"),
        "the title: {text}"
    );
}

#[test]
fn i864_a_run_without_a_saved_copy_says_that_none_is_saved_yet() {
    let mut events = base_events();
    events.push(started(10, "2026-10-16T08:15:10Z", 1));
    events.push(copy_notice(11, "2026-10-16T08:15:40Z", NOT_SAVED));
    let text = flat(&screen(&ready_at(events, "2026-10-16T08:15:50Z"), 160, 50));
    assert!(
        text.contains("active (green) · copy late, no copy saved yet"),
        "{text}"
    );
    assert!(
        text.contains("· active · copy late, no copy saved yet ·"),
        "{text}"
    );
}

#[test]
fn i864_the_copy_state_follows_the_session_gap_when_both_hold() {
    let mut events = working();
    events.push(copy_notice(12, "2026-10-16T08:17:02Z", NOT_SAVED));
    // Five minutes later the session is silent too.
    let text = flat(&screen(&ready_at(events, "2026-10-16T08:22:02Z"), 160, 50));
    assert!(
        text.contains("active (green) · session silent · copy late, last saved 08:15 UTC"),
        "{text}"
    );
    assert!(
        text.contains("· active · session silent · copy late, last saved 08:15 UTC ·"),
        "{text}"
    );
}

#[test]
fn i864_the_word_that_the_session_was_asked_to_end_alone_shows_no_copy_state() {
    let mut events = working();
    events.push(copy_notice(12, "2026-10-16T08:16:10Z", STOP));
    let text = flat(&screen(&ready_at(events, "2026-10-16T08:16:20Z"), 160, 50));
    assert!(
        text.contains("active (green) · session asked to end"),
        "TRIGGER PRESENT: the gap of the request to end: {text}"
    );
    assert!(!text.contains("copy late"), "{text}");
    // A late copy before the request stands beside it: the gap first, then the copy state.
    let mut events = working();
    events.push(copy_notice(12, "2026-10-16T08:16:05Z", LATE));
    events.push(copy_notice(13, "2026-10-16T08:16:10Z", STOP));
    let text = flat(&screen(&ready_at(events, "2026-10-16T08:16:20Z"), 160, 50));
    assert!(
        text.contains("active (green) · session asked to end · copy late, last saved 08:15 UTC"),
        "{text}"
    );
}

#[test]
fn i864_a_stored_copy_a_new_session_and_the_end_of_the_run_take_the_state_away() {
    let mut events = working();
    events.push(copy_notice(12, "2026-10-16T08:16:10Z", LATE));
    let mut app = ready_at(events, "2026-10-16T08:16:20Z");
    assert!(flat(&screen(&app, 160, 50)).contains("copy late"));
    feed(&mut app, vec![copy(13, "2026-10-16T08:16:30Z", 2, 1)]);
    let text = flat(&screen(&app, 160, 50));
    assert!(!text.contains("copy late"), "a stored copy: {text}");
    // A new session.
    let mut events = working();
    events.push(copy_notice(12, "2026-10-16T08:16:10Z", NOT_SAVED));
    let mut app = ready_at(events, "2026-10-16T08:16:20Z");
    assert!(flat(&screen(&app, 160, 50)).contains("copy late"));
    feed(&mut app, vec![started(13, "2026-10-16T08:17:00Z", 2)]);
    let text = flat(&screen(&app, 160, 50));
    assert!(!text.contains("copy late"), "a new session: {text}");
    // The end of the run.
    let mut events = working();
    events.push(copy_notice(12, "2026-10-16T08:16:10Z", NOT_SAVED));
    let mut app = ready_at(events, "2026-10-16T08:16:20Z");
    assert!(flat(&screen(&app, 160, 50)).contains("copy late"));
    feed(
        &mut app,
        vec![event(
            13,
            "2026-10-16T08:17:00Z",
            EventType::GoalStatus,
            Authority::Harness,
            json!({"status": "blocked", "phase": "green"}),
        )],
    );
    let text = flat(&screen(&app, 160, 50));
    assert!(!text.contains("copy late"), "the end of the run: {text}");
}

// ---- `ham watch --json` ---------------------------------------------------------------------------------------------------------------

fn keys_but(v: &Value, but: &str) -> Vec<String> {
    let mut k: Vec<String> = v
        .as_object()
        .unwrap()
        .keys()
        .filter(|k| *k != but)
        .cloned()
        .collect();
    k.sort();
    k
}

#[test]
fn i864_the_json_view_carries_copy_late_while_the_state_holds() {
    let plain = view_json(&view_at(working(), "2026-10-16T08:16:00Z"));
    assert_eq!(plain.get("copyLate"), Some(&Value::Null), "{plain}");
    let mut events = working();
    events.push(copy_notice(12, "2026-10-16T08:16:10Z", LATE));
    events.push(copy_notice(13, "2026-10-16T08:16:40Z", NOT_SAVED));
    let v = view_json(&view_at(events.clone(), "2026-10-16T08:16:50Z"));
    assert_eq!(
        v["copyLate"],
        json!({"since": "2026-10-16T08:16:40Z", "lastSaved": "2026-10-16T08:15:31Z"}),
        "{v}"
    );
    // The member is in every view (null without the state), so the key set is the plain view's beside `copyNotices`.
    let mut with = keys_but(&v, "copyNotices");
    with.retain(|k| k != "copyNotices");
    assert_eq!(with, keys_but(&plain, "copyNotices"));
    // A stored copy takes it away.
    events.push(copy(14, "2026-10-16T08:17:00Z", 2, 1));
    let after = view_json(&view_at(events, "2026-10-16T08:17:05Z"));
    assert_eq!(after.get("copyLate"), Some(&Value::Null), "{after}");
}

#[test]
fn i864_the_json_member_names_no_saved_copy_and_is_absent_for_a_request_to_end_alone() {
    let mut events = base_events();
    events.push(started(10, "2026-10-16T08:15:10Z", 1));
    events.push(copy_notice(11, "2026-10-16T08:15:40Z", NOT_SAVED));
    let v = view_json(&view_at(events, "2026-10-16T08:15:50Z"));
    assert_eq!(
        v["copyLate"],
        json!({"since": "2026-10-16T08:15:40Z", "lastSaved": null}),
        "{v}"
    );
    let mut events = working();
    events.push(copy_notice(12, "2026-10-16T08:16:10Z", STOP));
    let v = view_json(&view_at(events.clone(), "2026-10-16T08:16:20Z"));
    assert!(v.get("endRequestedAt").is_some(), "TRIGGER PRESENT: {v}");
    assert_eq!(v.get("copyLate"), Some(&Value::Null), "{v}");
    // A new session and the end of the run take it away.
    let mut events = working();
    events.push(copy_notice(12, "2026-10-16T08:16:10Z", NOT_SAVED));
    let mut later = events.clone();
    later.push(started(13, "2026-10-16T08:17:00Z", 2));
    assert_eq!(
        view_json(&view_at(later, "2026-10-16T08:17:05Z"))["copyLate"],
        Value::Null
    );
    events.push(event(
        13,
        "2026-10-16T08:17:00Z",
        EventType::GoalStatus,
        Authority::Harness,
        json!({"status": "blocked", "phase": "green"}),
    ));
    assert_eq!(
        view_json(&view_at(events, "2026-10-16T08:17:05Z"))["copyLate"],
        Value::Null
    );
}
