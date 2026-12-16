//! Issue 1368: `ham watch` lists each session of a run. `--json` carries the member `sessionList` once the view holds the end of a session
//! (each session's number, start and end, why it ended, and what followed); a run with no ended session carries none. Line mode prints one
//! line once per session that handed over at the session time limit. A lost session keeps its own sentence and gets no second line.
#![allow(clippy::unwrap_used)]

use ham::watch::{InputMemo, view_json};
use ham_core::state::RunState;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01JABCDEFGHJKMNPQRSTVWXYZ0";
const HAND_OVER: &str = "Session 1 reached the session time limit of 27,900 seconds (7 hours 45 minutes) at 19:45 UTC and handed over: \
                         session 2 starts from its final copy.";

fn ev(n: u64, ts: &str, t: EventType, authority: Authority, payload: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: format!("01J9ZZZZZZ{n:016}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: (authority == Authority::Agent).then(|| "direct".to_string()),
        seq: n,
        ts: ts.into(),
        event_type: t,
        authority,
        payload: Payload::Inline { value: payload },
    }
}

fn started(n: u64, ts: &str, session: u32) -> Envelope {
    ev(
        n,
        ts,
        EventType::TurnStarted,
        Authority::Agent,
        json!({"turn": 1, "engine": "cline", "model": "us.anthropic.claude-opus-5-5", "role": "direct", "session": session, "beatS": 60}),
    )
}

fn one_session() -> Vec<Envelope> {
    vec![
        ev(
            1,
            "2026-11-14T12:00:00Z",
            EventType::RunCreated,
            Authority::Harness,
            json!({"target": "s3-only"}),
        ),
        ev(
            2,
            "2026-11-14T12:00:00Z",
            EventType::GoalStatus,
            Authority::Harness,
            json!({"status": "active", "phase": "green"}),
        ),
        started(3, "2026-11-14T12:00:02Z", 1),
    ]
}

fn two_sessions() -> Vec<Envelope> {
    let mut events = one_session();
    events.push(ev(
        4,
        "2026-11-14T19:46:00Z",
        EventType::RunWaiting,
        Authority::Harness,
        json!({"kind": "session-ended", "session": 1, "startedAt": "2026-11-14T12:00:01Z", "endedAt": "2026-11-14T19:45:02Z",
               "decidedAt": "2026-11-14T19:46:00Z", "reason": "time-limit", "limitS": 27_900, "then": "restart",
               "nextSession": 2, "from": "copy"}),
    ));
    events.push(started(5, "2026-11-14T19:47:10Z", 2));
    events
}

fn view(events: Vec<Envelope>) -> ham_core::state::RunView {
    let mut s = RunState::new(RUN);
    for e in events {
        s.apply(e);
    }
    s.view()
}

#[test]
fn i1368_watch_json_of_a_two_session_run_lists_both_sessions() {
    let out = view_json(&view(two_sessions()));
    let list = out["sessionList"]
        .as_array()
        .unwrap_or_else(|| panic!("no sessionList: {out}"));
    assert_eq!(list.len(), 2, "{out}");
    assert_eq!(
        list[0],
        json!({"session": 1, "startedAt": "2026-11-14T12:00:02Z", "endedAt": "2026-11-14T19:45:02Z", "reason": "time-limit",
               "limitS": 27_900, "then": "restart", "nextSession": 2, "from": "copy"})
    );
    assert_eq!(
        list[1],
        json!({"session": 2, "startedAt": "2026-11-14T19:47:10Z"})
    );
    // sessionList does not take the name of the fresh-session count, which a run without a fresh session does not carry.
    assert!(out.get("sessions").is_none(), "{out}");
}

#[test]
fn i1368_watch_json_of_a_run_with_no_ended_session_is_unchanged() {
    let out = view_json(&view(one_session()));
    assert!(out.get("sessionList").is_none(), "{out}");
}

/// Issue 1368, the second finding of its review (kept as it is): a run of one session whose session has ended (here the engine's own stop)
/// carries `sessionList` with that one row, as part (d) of the brief says ("once the view holds the end of a session"). A view whose
/// session has not ended carries none (the test above).
#[test]
fn d1368fix_a_finished_one_session_run_carries_a_one_row_session_list() {
    let mut done = one_session();
    done.push(ev(
        4,
        "2026-11-14T13:00:00Z",
        EventType::RunWaiting,
        Authority::Harness,
        json!({"kind": "session-ended", "session": 1, "startedAt": "2026-11-14T12:00:01Z", "endedAt": "2026-11-14T13:00:00Z",
               "decidedAt": "2026-11-14T13:00:00Z", "reason": "engine-stop", "then": "end"}),
    ));
    let out = view_json(&view(done));
    assert_eq!(
        out["sessionList"],
        json!([{"session": 1, "startedAt": "2026-11-14T12:00:02Z", "endedAt": "2026-11-14T13:00:00Z", "reason": "engine-stop",
                "then": "end"}]),
        "{out}"
    );
    // sessionList does not take the name of the fresh-session count.
    assert!(out.get("sessions").is_none(), "{out}");
}

#[test]
fn i1368_line_mode_prints_the_hand_over_line_once_over_two_reads() {
    let mut memo = InputMemo::new();
    let first = memo.lines(&view(two_sessions()));
    assert_eq!(
        first.iter().filter(|l| *l == HAND_OVER).count(),
        1,
        "{first:?}"
    );
    let second = memo.lines(&view(two_sessions()));
    assert!(!second.iter().any(|l| l == HAND_OVER), "{second:?}");
    // A run whose session ended for another reason prints no hand-over line.
    let mut done = one_session();
    done.push(ev(
        4,
        "2026-11-14T13:00:00Z",
        EventType::RunWaiting,
        Authority::Harness,
        json!({"kind": "session-ended", "session": 1, "startedAt": "2026-11-14T12:00:01Z", "endedAt": "2026-11-14T13:00:00Z",
               "decidedAt": "2026-11-14T13:00:00Z", "reason": "engine-stop", "then": "end"}),
    ));
    let lines = InputMemo::new().lines(&view(done));
    assert!(
        !lines.iter().any(|l| l.contains("handed over")),
        "{lines:?}"
    );
}
