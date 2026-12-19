//! Issue 1402: no count of lost sessions ends a run, and the client predicts no end from a count. A lost session is always followed by a
//! new session while the run has time left. The event of a new service leaves out `limit`: the client reads it and says which session
//! starts. An event of an earlier service carries `limit` (3) and keeps its words: "It was lost session 3 in a row, so the run ends". The
//! notice of a silent session, the sentence after a request to end and the sentence about an open question of an ending session promise a
//! new session "when the run has time left", whatever the count of lost sessions in a row; a recorded cancel still starts no new session.
//!
//! The payloads are JSON as the service writes them, so these tests read the events as a client reads them.
#![allow(clippy::unwrap_used)]

use ham_core::lost_session::SessionLost;
use ham_core::state::{RunState, RunView};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01JQ402ABCDEFGHJKMNPQRSTVW";
/// 2026-12-16T09:00:00Z in Unix seconds.
const T0: i64 = 1_797_411_600;
const HEAD: &str = "7c1e0a5b3d9f2468ace13579bdf02468ace13579";
/// The worker's sentence for a request to end whose copy could not be saved.
const STOP: &str = "The session was asked to end, and a copy of the work could not be saved.";

fn ulid(n: u64) -> String {
    format!("01JQ402ZZZ00000000000000{n:02}")
}

/// `09:MM:SS` on 2026-12-16 for a second count after 09:00:00 (below one hour).
fn at(secs: i64) -> String {
    format!("2026-12-16T09:{:02}:{:02}Z", secs / 60, secs % 60)
}

fn ev(n: u64, secs: i64, t: EventType, authority: Authority, payload: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: ulid(n),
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

/// A run whose first session started at 09:03:10 and saved a copy at 09:03:31.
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
        a(
            5,
            211,
            EventType::TurnProgress,
            json!({"turn": 1, "savedCopy": {"at": at(211), "count": 1, "headSha": HEAD, "session": 1}}),
        ),
    ]
}

/// The payload a service of this release writes for lost `session`, the `in_a_row`-th lost in a row, after which session + 1 starts
/// from the copy saved at 09:03:31. It has no `limit`.
fn new_restart(session: u32, in_a_row: u32, decided: i64) -> Value {
    json!({
        "kind": "session-lost", "session": session, "decidedAt": at(decided), "lastHeartbeatAt": at(decided - 100),
        "cause": "no-heartbeat", "silenceS": 600, "lostInARow": in_a_row, "then": "restart",
        "nextSession": session + 1, "from": "copy", "savedAt": at(211)
    })
}

/// The run of `begun` with `lost` sessions lost in a row, each followed by the next session, and the second at which the newest session
/// started. `limit` writes the member an earlier service wrote into every event (`Some(3)`), or leaves it out as this release does.
fn after_lost(lost: u32, limit: Option<u32>) -> (Vec<Envelope>, i64) {
    let mut events = begun();
    let mut n = 10;
    let mut secs = 300;
    for k in 1..=lost {
        let mut payload = new_restart(k, k, secs);
        if let Some(l) = limit {
            payload["limit"] = json!(l);
        }
        events.push(h(n, secs, EventType::RunWaiting, payload));
        events.push(started(n + 1, secs + 5, k + 1));
        n += 2;
        secs += 200;
    }
    (events, secs - 195)
}

fn view(events: Vec<Envelope>, now: i64) -> RunView {
    let mut s = RunState::new(RUN);
    for e in events {
        s.apply(e);
    }
    s.view_at(Some(now))
}

fn parse(payload: Value) -> SessionLost {
    SessionLost::parse(&h(9, 850, EventType::RunWaiting, payload))
        .expect("the client reads the payload")
}

/// `payload` turned into the end of the run: no session follows, and the service delivers the last saved copy.
fn ending(mut payload: Value) -> Value {
    payload["then"] = json!("end");
    payload["delivers"] = json!("copy");
    for key in ["nextSession", "from", "savedAt"] {
        payload.as_object_mut().unwrap().remove(key);
    }
    payload
}

// ---- the event of a lost session -----------------------------------------------------------------------------------------------

#[test]
fn i1402_a_new_event_without_a_limit_parses_and_names_the_next_session_and_no_end() {
    // The third lost session in a row, with time left: the service starts session 4.
    let lost = parse(new_restart(3, 3, 850));
    assert_eq!(lost.lost_in_a_row, 3);
    assert_eq!(lost.restart(), Some(4));
    let said = lost.sentence();
    assert!(
        said.contains("Session 4 starts from the copy saved at 2026-12-16 09:03 UTC"),
        "{said}"
    );
    assert!(!said.contains("the run ends"), "{said}");
    assert!(!said.contains("would end"), "{said}");
    let row = lost.card_row();
    assert!(
        row.contains("session 4 started from the copy saved"),
        "{row}"
    );
    // Written back, the payload still has no limit.
    let back = serde_json::to_value(&lost).unwrap();
    assert!(back.get("limit").is_none(), "{back}");
}

#[test]
fn i1402_a_new_event_that_ends_the_run_for_no_time_left_names_no_count() {
    // The fourth lost session in a row, and no time is left: the service ends the run and delivers the last saved copy.
    let lost = parse(ending(new_restart(4, 4, 850)));
    let said = lost.sentence();
    assert!(
        said.ends_with(
            "No new session starts, so the run ends and the service delivers the last saved copy."
        ),
        "{said}"
    );
    assert!(!said.contains("in a row"), "{said}");
    let row = lost.card_row();
    assert!(
        row.ends_with("no new session started, so the run ended"),
        "{row}"
    );
}

#[test]
fn i1402_an_event_of_an_earlier_service_with_limit_3_keeps_its_end_sentence() {
    let mut payload = ending(new_restart(3, 3, 850));
    payload["limit"] = json!(3);
    let lost = parse(payload);
    let said = lost.sentence();
    assert!(
        said.ends_with(
            "It was lost session 3 in a row, so the run ends and the service delivers the last saved copy."
        ),
        "{said}"
    );
    assert!(
        lost.card_row()
            .ends_with("it was lost session 3 in a row, so the run ended"),
        "{}",
        lost.card_row()
    );
    // Written back, the payload keeps its limit.
    assert_eq!(serde_json::to_value(&lost).unwrap()["limit"], json!(3));
}

// ---- the client's predictions ---------------------------------------------------------------------------------------------------

#[test]
fn i1402_the_notice_of_a_third_and_a_fourth_silent_session_in_a_row_promises_a_new_session() {
    // The events of a service of this release, and of an earlier one that wrote the limit: neither predicts an end from the count.
    for limit in [Some(3), None] {
        for before in [2, 3] {
            let (events, newest) = after_lost(before, limit);
            let v = view(events, T0 + newest + 200);
            assert_eq!(
                v.lost_in_a_row, before,
                "TRIGGER PRESENT: {before} lost sessions in a row (limit {limit:?})"
            );
            let s = v.silence().expect("silent");
            // Issue 1402: the notice holds no number of a lost session that would end the run (the member `would_end` is gone).
            assert!(
                !format!("{s:?}").contains("would_end"),
                "the silent session {} in a row (limit {limit:?}): {s:?}",
                before + 1
            );
            assert_eq!(
                (
                    s.saved_at.as_deref(),
                    s.reads_back,
                    s.cancelled_at.as_deref()
                ),
                (Some("2026-12-16T09:03:31Z"), false, None),
                "the silent session {} in a row (limit {limit:?})",
                before + 1
            );
            let said = s.sentence();
            assert!(
                said.contains(
                    "it starts a new session from the last saved copy (saved 2026-12-16 09:03 UTC) when the run has time left"
                ),
                "{said}"
            );
            assert!(!said.contains("would end"), "{said}");
            assert!(!said.contains("in a row"), "{said}");
        }
    }
}

#[test]
fn i1402_the_request_to_end_after_lost_sessions_promises_a_new_session() {
    for limit in [Some(3), None] {
        for before in [2, 3] {
            let (mut events, newest) = after_lost(before, limit);
            events.push(a(
                40,
                newest + 60,
                EventType::TurnProgress,
                json!({"turn": 1, "kind": "notify", "reason": "copy_not_saved", "outageMinutes": null, "detail": STOP}),
            ));
            let v = view(events, T0 + newest + 61);
            assert_eq!(
                v.lost_in_a_row, before,
                "TRIGGER PRESENT: {before} lost sessions in a row (limit {limit:?})"
            );
            assert_eq!(
                v.end_request_next().as_deref(),
                Some(
                    "The service calls the session lost at the latest when it has received no heartbeat from it for 600 seconds, and \
                     then starts a new session when the run has time left."
                ),
                "after {before} lost sessions in a row (limit {limit:?})"
            );
        }
    }
}

#[test]
fn i1402_the_open_question_of_an_ending_session_promises_a_new_session_whatever_the_count() {
    let again = "The open question was asked by that session: once it has ended, no answer reaches it. When the run has time left, a new \
                 session starts and asks again when it needs your answer.";
    for lost_in_a_row in [0, 2, 3, 9] {
        assert_eq!(
            ham_core::input::asked_by_ending_session(lost_in_a_row, false),
            again,
            "after {lost_in_a_row} lost sessions in a row"
        );
    }
    // A recorded cancel still starts no new session.
    assert_eq!(
        ham_core::input::asked_by_ending_session(2, true),
        "The open question was asked by that session: once it has ended, no answer reaches it. You stopped the run, so no new session \
         starts and nobody asks again."
    );
}
