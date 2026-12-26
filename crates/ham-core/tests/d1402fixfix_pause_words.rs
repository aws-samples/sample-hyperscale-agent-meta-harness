//! Issue 1420 (the review of run D1402fix, finding 1): a start that never ran reads as a pause with its cause and the time to the next
//! start, never as a lost session that "ended without a result". When the service plans a pause after a start that never ran, its
//! `session-lost` event carries `pauseS` (the seconds before the next start) and `startFailure` (one short cause taken from the start's
//! error class). The notice of the run screen and of `ham watch` then says, in one line: "The start of session <n> did not run (<cause>);
//! session <n+1> starts in <s> s." Both members are absent for every other loss, so such a payload reads and writes as before.
//!
//! The payloads are JSON as the service writes them, so these tests read the events as a client reads them.
#![allow(clippy::unwrap_used)]

use ham_core::lost_session::SessionLost;
use ham_core::state::RunState;
use harness_protocol::common::parse_utc_unix;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01JQ420ABCDEFGHJKMNPQRSTVW";
const VCPU: &str = "no EC2 capacity or vCPU limit";

fn waiting(seq: u64, ts: &str, payload: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: format!("01JQ420ZZZ00000000000000{seq:02}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq,
        ts: ts.into(),
        event_type: EventType::RunWaiting,
        authority: Authority::Harness,
        payload: Payload::Inline { value: payload },
    }
}

/// The word of the service about session `n`, whose start never ran: session n+1 starts after `pause_s` seconds.
fn paused(n: u32, decided: &str, pause_s: u32, cause: &str) -> Value {
    json!({
        "kind": "session-lost", "session": n, "decidedAt": decided, "cause": "no-result", "silenceS": 600,
        "lostInARow": n, "then": "restart", "nextSession": n + 1, "from": "start",
        "pauseS": pause_s, "startFailure": cause
    })
}

fn parse(payload: Value) -> SessionLost {
    SessionLost::parse(&waiting(9, "2026-12-16T14:20:00Z", payload))
        .expect("the client reads the payload")
}

#[test]
fn d1402fixfix_a_start_that_never_ran_reads_as_a_pause_with_its_cause_and_the_next_start() {
    let lost = parse(paused(1, "2026-12-16T14:20:00Z", 30, VCPU));
    let said = lost.sentence();
    assert_eq!(
        said,
        "The start of session 1 did not run (no EC2 capacity or vCPU limit); session 2 starts in 30 s."
    );
    assert!(!said.contains("ended without a result"), "{said}");
    assert!(!said.contains("was lost"), "{said}");
}

#[test]
fn d1402fixfix_the_pause_members_are_written_back_as_they_were_read() {
    let lost = parse(paused(3, "2026-12-16T14:20:00Z", 120, "throttled"));
    let back = serde_json::to_value(&lost).unwrap();
    assert_eq!(back["pauseS"], json!(120), "{back}");
    assert_eq!(back["startFailure"], json!("throttled"), "{back}");
    assert_eq!(
        lost.sentence(),
        "The start of session 3 did not run (throttled); session 4 starts in 120 s."
    );
}

#[test]
fn d1402fixfix_the_pause_reads_in_the_past_tense_and_on_the_card_once_the_next_session_started() {
    let lost = parse(paused(2, "2026-12-16T14:20:00Z", 900, VCPU));
    assert_eq!(
        lost.sentence_started(),
        "The start of session 2 did not run (no EC2 capacity or vCPU limit); session 3 started after a pause of 900 s."
    );
    let row = lost.card_row();
    assert!(
        row.ends_with(
            "session 2: its start did not run (no EC2 capacity or vCPU limit); session 3 started after a pause of 900 s"
        ),
        "{row}"
    );
}

#[test]
fn d1402fixfix_a_cause_is_made_safe_for_a_terminal() {
    let lost = parse(paused(
        1,
        "2026-12-16T14:20:00Z",
        30,
        "throttled\u{1b}[2J\nnow",
    ));
    let said = lost.sentence();
    assert!(!said.contains('\u{1b}') && !said.contains('\n'), "{said:?}");
    assert!(
        said.starts_with("The start of session 1 did not run (throttled"),
        "{said}"
    );
}

#[test]
fn d1402fixfix_a_payload_without_the_pause_members_is_unchanged_byte_for_byte() {
    // A lost session that was invoked (and every payload of an earlier service) carries neither member and keeps its sentence.
    let text = r#"{"kind":"session-lost","session":2,"decidedAt":"2026-12-16T14:20:00Z","lastHeartbeatAt":"2026-12-16T14:10:00Z","cause":"no-heartbeat","silenceS":600,"lostInARow":1,"then":"restart","nextSession":3,"from":"start"}"#;
    let lost = parse(serde_json::from_str(text).unwrap());
    assert_eq!(serde_json::to_string(&lost).unwrap(), text);
    assert!(
        lost.sentence().starts_with("Session 2 was lost"),
        "{}",
        lost.sentence()
    );
}

#[test]
fn d1402fixfix_the_run_screen_tells_one_pause_line_per_pause() {
    // Three starts in a row never ran: each word reads as its pause, and the newest is the note of the run screen.
    let mut s = RunState::new(RUN);
    let starts = [
        ("2026-12-16T14:00:30Z", 30),
        ("2026-12-16T14:01:30Z", 60),
        ("2026-12-16T14:03:30Z", 120),
    ];
    for (k, (at, pause)) in starts.into_iter().enumerate() {
        let n = u32::try_from(k).unwrap() + 1;
        s.apply(waiting(u64::from(n), at, paused(n, at, pause, VCPU)));
    }
    let now = parse_utc_unix("2026-12-16T14:03:40Z");
    let v = s.view_at(now);
    let lines: Vec<String> = v.lost.iter().map(SessionLost::sentence).collect();
    assert_eq!(
        lines,
        [
            "The start of session 1 did not run (no EC2 capacity or vCPU limit); session 2 starts in 30 s.",
            "The start of session 2 did not run (no EC2 capacity or vCPU limit); session 3 starts in 60 s.",
            "The start of session 3 did not run (no EC2 capacity or vCPU limit); session 4 starts in 120 s.",
        ]
    );
    assert_eq!(
        v.lost_note(now).as_deref(),
        Some(
            "The start of session 3 did not run (no EC2 capacity or vCPU limit); session 4 starts in 120 s."
        )
    );
}

/// Issue 1375: the start that was to follow the pause never came, because the run ends: neither the note nor the card names it, and the
/// start that did not run is not told as a lost session.
#[test]
fn i1375_a_pause_that_no_start_followed_is_told_as_the_end() {
    let mut s = RunState::new(RUN);
    let at = "2026-12-16T14:00:30Z";
    s.apply(waiting(1, at, paused(1, at, 30, VCPU)));
    let mut delivers = waiting(2, at, json!({"status": "active", "phase": "delivering"}));
    delivers.event_type = EventType::GoalStatus;
    s.apply(delivers);
    let v = s.view_at(parse_utc_unix(at));
    let head = "The start of session 1 did not run (no EC2 capacity or vCPU limit).";
    let note = v.lost_note(parse_utc_unix(at)).unwrap();
    let card = v.lost_as_it_went(&v.lost[0]).card_row();
    assert!(note.starts_with(head), "{note}");
    assert!(
        card.contains("its start did not run (no EC2 capacity or vCPU limit)"),
        "{card}"
    );
    for said in [note, card] {
        assert!(
            !said.contains("session 2") && !said.contains("was lost"),
            "{said}"
        );
    }
}
