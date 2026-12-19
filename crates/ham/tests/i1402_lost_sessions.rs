//! Issue 1402 in the client: line mode (`ham watch`) predicts no end of a run from a count of lost sessions. A session that asks a
//! question and is asked to end after two lost sessions in a row would be the third lost in a row; the run goes on with a new session
//! while it has time left, so line mode says that a new session starts and asks again. The events are those of a service of this release
//! (no `limit`) and of an earlier one (`limit` 3).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;

use chatfx::*;
use ham::watch::LineMemo;
use ham_core::state::RunState;
use harness_protocol::common::parse_utc_unix;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use serde_json::{Value, json};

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

/// The service's word that `session` was lost, the `session`-th in a row, and that the next one starts.
fn lost(seq: u64, ts: &str, beat: &str, session: u32, limit: Option<u32>) -> Envelope {
    let mut p = json!({
        "kind": "session-lost", "session": session, "decidedAt": ts, "lastHeartbeatAt": beat, "cause": "no-heartbeat",
        "silenceS": 600, "lostInARow": session, "then": "restart", "nextSession": session + 1, "from": "start"
    });
    if let Some(l) = limit {
        p["limit"] = json!(l);
    }
    event(seq, ts, EventType::RunWaiting, Authority::Harness, p)
}

fn question(seq: u64, ts: &str, expires: &str) -> Envelope {
    event(
        seq,
        ts,
        EventType::TurnProgress,
        Authority::Agent,
        json!({
            "turn": 1, "kind": "needs-input", "text": "Needs your input: Cline ended without changing files",
            "requestId": format!("01K6A00000000000000000{seq:04}"), "n": 1, "reason": "no_changes",
            "title": "Cline ended without changing files", "stopOutcome": "stopped_no_changes",
            "evidence": {"attempts": 1, "toolCalls": 0, "filesChanged": 0, "identicalCalls": null, "failedTurns": null,
                         "lastError": null, "runS": 30, "sessions": 1},
            "lastMessage": "Which design do you want?", "files": [], "filesTotal": 0, "blocking": true,
            "options": ["continue_with_prompt", "finish"], "models": [], "recommended": null, "canContinue": true,
            "waitS": 1800, "expiresAt": expires
        }),
    )
}

fn view_at(events: Vec<Envelope>, now: &str) -> ham_core::state::RunView {
    let mut state = RunState::new(RUN);
    for e in events {
        state.apply(e);
    }
    state.view_at(parse_utc_unix(now))
}

#[test]
fn i1402_line_mode_promises_a_new_session_when_the_ending_session_would_be_the_third_lost_in_a_row()
{
    for limit in [Some(3), None] {
        let mut events = base_events();
        events.push(started(10, "2026-10-16T08:15:10Z", 1));
        events.push(lost(
            20,
            "2026-10-16T08:26:10Z",
            "2026-10-16T08:16:10Z",
            1,
            limit,
        ));
        events.push(started(30, "2026-10-16T08:26:40Z", 2));
        events.push(lost(
            40,
            "2026-10-16T08:40:00Z",
            "2026-10-16T08:30:00Z",
            2,
            limit,
        ));
        events.push(started(50, "2026-10-16T08:40:30Z", 3));
        events.push(question(51, "2026-10-16T08:41:00Z", "2026-10-16T09:11:00Z"));
        let mut memo = LineMemo::new();
        let _ = memo.lines(&view_at(events.clone(), "2026-10-16T08:41:05Z"), 0);
        events.push(event(
            52,
            "2026-10-16T08:42:00Z",
            EventType::TurnProgress,
            Authority::Agent,
            json!({"turn": 1, "kind": "notify", "reason": "copy_not_saved", "outageMinutes": null, "detail": STOP}),
        ));
        let v = view_at(events, "2026-10-16T08:42:05Z");
        assert_eq!(
            v.lost_in_a_row, 2,
            "TRIGGER PRESENT: two lost sessions in a row (limit {limit:?})"
        );
        let told = memo.lines(&v, 60);
        assert_eq!(
            told.last().map(String::as_str),
            Some(
                "The open question was asked by that session: once it has ended, no answer reaches it. When the run has time left, a \
                 new session starts and asks again when it needs your answer."
            ),
            "limit {limit:?}: {told:?}"
        );
        assert!(!told.iter().any(|l| l.contains("would end")), "{told:?}");
    }
}
