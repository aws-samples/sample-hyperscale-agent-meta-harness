//! Issue 864, point N3: `ham watch` and the worker's word that its session was asked to end and that the work as it was then is kept
//! (reason `stop_work_saved`).
//!
//! Before, a request to end whose copy was stored, or whose work had not changed since the last copy, left line mode and the JSON view
//! with nothing about the request. Line mode now prints the worker's sentence once and then the client's line about the copy that holds
//! the work at the request, never "from before that request"; the JSON view carries `endRequestedAt` for it, `copyLate` stays null,
//! and the notice is no member of `copyNotices`.
#![allow(clippy::unwrap_used)]

use ham::watch::{LineMemo, view_json};
use ham_core::state::{RunState, RunView};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01JABCDEFGHJKMNPQRSTVWXYZ0";
const HEAD: &str = "29a235e2ea242b5e494b8dca989a4ea841132055";
/// The worker's sentence (`agentd::direct::STOP_WORK_SAVED`).
const KEPT: &str = "The session was asked to end, and the work as it was then is kept in the newest saved copy or the files it started from.";
const STOP: &str = "The session was asked to end, and a copy of the work could not be saved.";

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

fn copy(n: u64, secs: i64, count: u32) -> Envelope {
    a(
        n,
        secs,
        EventType::TurnProgress,
        json!({"turn": 1, "savedCopy": {"at": at(secs), "count": count, "headSha": HEAD, "session": 1}}),
    )
}

fn kept(n: u64, secs: i64, asked: i64) -> Envelope {
    a(
        n,
        secs,
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "notify", "reason": "stop_work_saved", "outageMinutes": null, "detail": KEPT,
               "askedAt": at(asked)}),
    )
}

fn begun() -> Vec<Envelope> {
    vec![
        h(1, 188, EventType::RunCreated, json!({"target": "s3-only"})),
        h(
            2,
            189,
            EventType::GoalStatus,
            json!({"status": "active", "phase": "green"}),
        ),
        a(
            3,
            190,
            EventType::TurnStarted,
            json!({"turn": 1, "engine": "cline", "model": "us.anthropic.claude-opus-5-5", "role": "direct", "session": 1, "beatS": 60}),
        ),
    ]
}

fn view_of(events: Vec<Envelope>) -> RunView {
    let mut s = RunState::new(RUN);
    for e in events {
        s.apply(e);
    }
    s.view()
}

/// A stop whose copy was stored: line mode prints the worker's sentence once and the copy that holds the work, and no `saved:` line
/// names that copy afterwards as if it were news.
#[test]
fn i864n3_line_mode_says_the_request_and_the_copy_that_holds_the_work() {
    let mut memo = LineMemo::new();
    let mut events = begun();
    events.push(copy(4, 211, 1));
    let first = memo.lines(&view_of(events.clone()), 0);
    assert_eq!(
        first,
        vec![format!(
            "saved: a copy of the work at 2026-11-14 07:03 UTC; ham pull {RUN} --snapshot downloads it"
        )]
    );
    events.push(copy(5, 599, 2));
    events.push(kept(6, 601, 598));
    let lines = memo.lines(&view_of(events.clone()), 10);
    assert_eq!(
        lines,
        vec![
            KEPT.to_string(),
            format!(
                "The work at that request is in the saved copy of 2026-11-14 07:09 UTC; ham pull {RUN} --snapshot downloads it."
            ),
        ],
        "TRIGGER PRESENT: the worker said that its session was asked to end and that its work is kept"
    );
    assert!(
        lines
            .iter()
            .all(|l| !l.contains("from before that request")),
        "{lines:?}"
    );
    // Said once, and the copy the line named gets no `saved:` line when the minute is over.
    let later = memo.lines(&view_of(events.clone()), 100);
    assert!(later.is_empty(), "{later:?}");
    // A copy stored after the request is news.
    events.push(copy(7, 700, 3));
    assert_eq!(
        memo.lines(&view_of(events), 200),
        vec![format!(
            "saved: a copy of the work at 2026-11-14 07:11 UTC; ham pull {RUN} --snapshot downloads it"
        )]
    );
}

/// The JSON view carries the time of the request, `copyLate` null, and no `copyNotices` for the notice.
#[test]
fn i864n3_the_json_view_carries_the_request_and_no_late_copy() {
    let mut events = begun();
    events.push(copy(4, 211, 1));
    events.push(kept(5, 601, 598));
    let v = view_json(&view_of(events));
    assert_eq!(
        v["endRequestedAt"],
        json!(at(598)),
        "TRIGGER PRESENT: the time of the request to end: {v}"
    );
    assert_eq!(v["copyLate"], Value::Null, "{v}");
    assert!(v.get("copyNotices").is_none(), "{v}");
    assert_eq!(v["savedCopy"]["at"], json!(at(211)), "{v}");
}

/// Line mode and the JSON view agree for a stop with no change: the request is the same in both, and the copy named in line mode is
/// the `savedCopy` of the JSON view.
#[test]
fn i864n3_line_mode_and_the_json_view_agree() {
    let mut events = begun();
    events.push(copy(4, 211, 1));
    events.push(kept(5, 599, 598));
    let v = view_of(events);
    let json = view_json(&v);
    let lines = LineMemo::new().lines(&v, 0);
    assert_eq!(json["endRequestedAt"], json!(at(598)), "{json}");
    assert_eq!(json["copyLate"], Value::Null, "{json}");
    assert_eq!(
        lines,
        vec![
            KEPT.to_string(),
            format!(
                "The work at that request is in the saved copy of 2026-11-14 07:03 UTC; ham pull {RUN} --snapshot downloads it."
            ),
        ]
    );
    assert_eq!(json["savedCopy"]["at"], json!(at(211)), "{json}");
}

/// The failed stop prints as before: the worker's sentence and the copy from before the request.
#[test]
fn i864n3_the_failed_stop_prints_as_before() {
    let mut events = begun();
    events.push(copy(4, 211, 1));
    events.push(a(
        5,
        598,
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "notify", "reason": "copy_not_saved", "outageMinutes": null, "detail": STOP}),
    ));
    let lines = LineMemo::new().lines(&view_of(events), 0);
    assert_eq!(
        lines,
        vec![
            STOP.to_string(),
            format!(
                "The last saved copy is from before that request: 2026-11-14 07:03 UTC; ham pull {RUN} --snapshot downloads it."
            ),
        ]
    );
}

/// The run screen follows from the view: after the worker's word that the work at a request to end is kept, the status block says when
/// the session was asked to end and which saved copy holds the work, the state reads `session asked to end`, and no sentence says that
/// a copy could not be saved or that the copy is from before the request.
#[test]
fn i864n3_the_run_screen_names_the_copy_that_holds_the_work() {
    use crate::chatfx;
    let at = |s: &str| format!("2026-10-16T08:{s}Z");
    let agent = |seq: u64, ts: String, t: EventType, value: Value| Envelope {
        schema_version: 1,
        event_id: format!("01K6A00000000000000000{seq:04}"),
        run_id: chatfx::RUN.into(),
        task_id: None,
        agent_id: Some("direct".to_string()),
        seq,
        ts,
        event_type: t,
        authority: Authority::Agent,
        payload: Payload::Inline { value },
    };
    let mut events = chatfx::base_events();
    events.push(agent(
        10,
        at("15:10"),
        EventType::TurnStarted,
        json!({"turn": 1, "engine": "cline", "model": "m", "role": "direct", "session": 1, "beatS": 60}),
    ));
    events.push(agent(
        11,
        at("15:31"),
        EventType::TurnProgress,
        json!({"turn": 1, "savedCopy": {"at": at("15:31"), "count": 1, "headSha": HEAD, "session": 1}}),
    ));
    events.push(agent(
        12,
        at("16:31"),
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "notify", "reason": "stop_work_saved", "outageMinutes": null, "detail": KEPT,
               "askedAt": at("16:30")}),
    ));
    let app = chatfx::ready(events);
    let text = chatfx::screen(&app, 160, 50)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        text.contains(&format!(
            "The session was asked to end at 2026-10-16 08:16 UTC. The work at that request is in the saved copy of 2026-10-16 08:15 \
             UTC; ham pull {} --snapshot downloads it.",
            chatfx::RUN
        )),
        "{text}"
    );
    assert!(text.contains("session asked to end"), "{text}");
    assert!(!text.contains("could not be saved"), "{text}");
    assert!(!text.contains("from before that request"), "{text}");
}

/// A request to end whose work is kept while a question is open: line mode adds whose question it is, as after a failed stop, and the
/// view's note ends with the same sentence.
#[test]
fn i864n3_line_mode_says_whose_question_an_open_question_is() {
    let mut events = begun();
    events.push(a(
        4,
        220,
        EventType::TurnProgress,
        json!({
            "turn": 1, "kind": "needs-input", "text": "Needs your input: Cline ended without changing files",
            "requestId": "01J9ZZZZZZ0000000000000004", "n": 1, "reason": "no_changes",
            "title": "Cline ended without changing files", "stopOutcome": "stopped_no_changes",
            "evidence": {"attempts": 1, "toolCalls": 0, "filesChanged": 0, "identicalCalls": null, "failedTurns": null,
                         "lastError": null, "runS": 30, "sessions": 1},
            "lastMessage": "Which design do you want?", "files": [], "filesTotal": 0, "blocking": true,
            "options": ["continue_with_prompt", "finish"], "models": [], "recommended": null, "canContinue": true,
            "waitS": 1800, "expiresAt": at(2_020)
        }),
    ));
    events.push(kept(5, 300, 299));
    let v = view_of(events);
    assert!(
        v.input.waiting().is_some(),
        "TRIGGER PRESENT: the question is open"
    );
    let whose = ham_core::input::asked_by_ending_session(0, false);
    let lines = LineMemo::new().lines(&v, 0);
    // The question's card comes first; the request, what holds the work and whose question it is follow, each once.
    assert!(lines.len() >= 3, "{lines:?}");
    assert_eq!(
        &lines[lines.len() - 3..],
        &[
            KEPT.to_string(),
            "No copy of the work was needed: the files are the ones the session started from."
                .to_string(),
            whose.clone(),
        ],
        "{lines:?}"
    );
    assert_eq!(lines.iter().filter(|l| **l == KEPT).count(), 1, "{lines:?}");
    assert!(
        v.end_request_note().unwrap().ends_with(&whose),
        "{:?}",
        v.end_request_note()
    );
}

/// A session that started from the files the service read back from a lost session and saved no copy of its own: line mode names those
/// files, as the view's note does, and not the older saved copy.
#[test]
fn i864n3_line_mode_names_the_files_read_back() {
    let mut events = begun();
    events.push(copy(4, 211, 1));
    events.push(h(
        5,
        1_253,
        EventType::RunWaiting,
        json!({
            "kind": "session-lost", "session": 1, "decidedAt": at(1_253), "cause": "no-heartbeat", "silenceS": 600,
            "lostInARow": 1, "limit": 3, "then": "restart", "nextSession": 2, "from": "recovered", "savedAt": at(211),
            "readBackSession": 1
        }),
    ));
    events.push(a(
        6,
        1_260,
        EventType::TurnStarted,
        json!({"turn": 1, "engine": "cline", "model": "us.anthropic.claude-opus-5-5", "role": "direct", "session": 2, "beatS": 60}),
    ));
    events.push(kept(7, 1_400, 1_399));
    let v = view_of(events);
    let said = format!(
        "The work at that request is in the files the service read back from session 1's storage; ham pull {RUN} --snapshot downloads \
         them."
    );
    assert!(
        v.end_request_note().is_some_and(|n| n.ends_with(&said)),
        "TRIGGER PRESENT: the view names the files read back: {:?}",
        v.end_request_note()
    );
    let lines = LineMemo::new().lines(&v, 0);
    assert_eq!(
        &lines[lines.len() - 2..],
        &[KEPT.to_string(), said],
        "{lines:?}"
    );
}

/// The service's word that session 1 was lost, written at `secs`.
fn lost_event(n: u64, secs: i64) -> Envelope {
    h(
        n,
        secs,
        EventType::RunWaiting,
        json!({
            "kind": "session-lost", "session": 1, "decidedAt": at(secs), "cause": "no-heartbeat", "silenceS": 600,
            "lostInARow": 1, "limit": 3, "then": "restart", "nextSession": 2, "from": "copy", "savedAt": at(211)
        }),
    )
}

/// A copy of session `session`, numbered `count` within the run.
fn copy_of(n: u64, secs: i64, count: u32, session: u32) -> Envelope {
    a(
        n,
        secs,
        EventType::TurnProgress,
        json!({"turn": 1, "savedCopy": {"at": at(secs), "count": count, "headSha": HEAD, "session": session}}),
    )
}

/// The `saved:` line of a copy at `secs`.
fn saved_line(secs: i64) -> String {
    format!(
        "saved: a copy of the work at 2026-11-14 07:{:02} UTC; ham pull {RUN} --snapshot downloads it",
        secs / 60
    )
}

/// A view that kept the notice would hold back that line and every later one (`kept` in `LineMemo::lines`), and a watch started after the
/// loss would print the kept sentence of a session that is over.
#[test]
fn d864n3fix_a_saved_line_follows_a_kept_notice_after_a_lost_session() {
    let mut memo = LineMemo::new();
    let mut events = begun();
    events.push(copy(4, 211, 1));
    assert_eq!(
        memo.lines(&view_of(events.clone()), 0),
        vec![saved_line(211)]
    );
    events.push(kept(5, 601, 598));
    let lines = memo.lines(&view_of(events.clone()), 100);
    assert!(
        lines.contains(&KEPT.to_string()),
        "TRIGGER PRESENT: the kept notice is printed: {lines:?}"
    );
    events.push(lost_event(6, 1_253));
    let _ = memo.lines(&view_of(events.clone()), 200);
    let started_later = LineMemo::new().lines(&view_of(events.clone()), 200);
    events.push(copy_of(7, 1_300, 2, 1));
    let lines = memo.lines(&view_of(events), 300);
    assert!(
        lines.contains(&saved_line(1_300)),
        "a copy stored after the lost session gets its `saved:` line: {lines:?}"
    );
    assert!(
        !started_later.contains(&KEPT.to_string()),
        "a watch started after the loss prints no kept sentence: {started_later:?}"
    );
}

#[test]
fn d864n3fix_a_saved_line_follows_a_kept_notice_after_a_later_session() {
    let mut memo = LineMemo::new();
    let mut events = begun();
    events.push(copy(4, 211, 1));
    assert_eq!(
        memo.lines(&view_of(events.clone()), 0),
        vec![saved_line(211)]
    );
    events.push(kept(5, 601, 598));
    let lines = memo.lines(&view_of(events.clone()), 100);
    assert!(
        lines.contains(&KEPT.to_string()),
        "TRIGGER PRESENT: the kept notice is printed: {lines:?}"
    );
    events.push(a(
        6,
        700,
        EventType::TurnStarted,
        json!({"turn": 1, "engine": "cline", "model": "us.anthropic.claude-opus-5-5", "role": "direct", "session": 2, "beatS": 60}),
    ));
    let _ = memo.lines(&view_of(events.clone()), 200);
    let started_later = LineMemo::new().lines(&view_of(events.clone()), 200);
    events.push(copy_of(7, 1_300, 2, 2));
    let lines = memo.lines(&view_of(events), 300);
    assert!(
        lines.contains(&saved_line(1_300)),
        "a copy of the later session gets its `saved:` line: {lines:?}"
    );
    assert!(
        !started_later.contains(&KEPT.to_string()),
        "a watch started in the later session prints no kept sentence: {started_later:?}"
    );
}

/// Issue 1375: the session is asked to end while an accepted answer waits for it. The note and line mode go on saying that no answer reaches
/// a session that has ended, whether the work was kept or a copy could not be saved, and what the run does then.
#[test]
fn i1375_the_note_of_an_ending_session_stays_while_an_answer_waits() {
    const Q: &str = "01J9ZZZZZZ0000000000000004";
    let failed = a(
        6,
        300,
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "notify", "reason": "copy_not_saved", "outageMinutes": null,
               "detail": "The session was asked to end, and a copy of the work could not be saved."}),
    );
    for request in [kept(6, 300, 299), failed] {
        let mut events = begun();
        events.push(a(
            4,
            220,
            EventType::TurnProgress,
            json!({"turn": 1, "kind": "needs-input", "requestId": Q, "n": 1, "reason": "engine_stop", "title": "t", "blocking": true,
                   "options": ["continue_with_prompt", "finish"], "canContinue": true, "waitS": 1800, "expiresAt": at(2_020),
                   "reportsTaken": true}),
        ));
        events.push(h(
            5,
            240,
            EventType::RunWaiting,
            json!({"kind": "answer-accepted", "requestId": Q, "action": "continue_with_prompt", "acceptedAt": at(240)}),
        ));
        events.push(request);
        let v = view_of(events);
        assert!(
            v.input.answered().is_some(),
            "TRIGGER PRESENT: the answer waits"
        );
        let note = v.end_request_note().unwrap();
        let lines = LineMemo::new().lines(&v, 0).join("\n");
        for said in [note, lines] {
            assert!(
                said.contains("once it has ended, no answer reaches it"),
                "{said}"
            );
            assert!(
                said.contains("a new session starts and asks again"),
                "{said}"
            );
            assert!(!said.contains("The open question"), "{said}");
        }
    }
}
