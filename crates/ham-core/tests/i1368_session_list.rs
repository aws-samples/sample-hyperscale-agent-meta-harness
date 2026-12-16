//! Issue 1368: the client lists each session of a run. Every session's worker writes `turn.started` with its number, and the service
//! writes one `run.waiting` event for each session end: kind `session-ended` for every end that is no loss (a hand-over at the session
//! time limit, the engine's own stop, the run's time, no progress, a cancel) and kind `session-lost` for a lost one. The view keeps one
//! list of the sessions (`RunView::session_list`), the card has one `Ended` row per handed-over session, and the conversation tells the
//! hand-over where it tells a lost session. No reader of an older kind reads anything from the new event.
#![allow(clippy::unwrap_used)]

use ham_core::chat::{BlockKind, ChatInputs, ChatModel};
use ham_core::render::{FinalCard, final_card};
use ham_core::session_end::{self, SessionEnded};
use ham_core::state::RunState;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01JABCDEFGHJKMNPQRSTVWXYZ0";
const HEAD: &str = "29a235e2ea242b5e494b8dca989a4ea841132055";

fn ulid(n: u64) -> String {
    format!("01J9ZZZZZZ{n:016}")
}

fn ev(n: u64, ts: &str, t: EventType, authority: Authority, payload: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: ulid(n),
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

/// The service's word that session 1 handed over at the session time limit of 27,900 s and session 2 starts from its final copy.
fn handed_over() -> Value {
    json!({"kind": "session-ended", "session": 1, "startedAt": "2026-11-14T12:00:01Z", "endedAt": "2026-11-14T19:45:02Z",
           "decidedAt": "2026-11-14T19:46:00Z", "reason": "time-limit", "limitS": 27_900, "then": "restart",
           "nextSession": 2, "from": "copy", "head": HEAD})
}

/// A run of two sessions: the first handed over at its time limit, the second works.
fn two_sessions() -> Vec<Envelope> {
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
        ev(
            4,
            "2026-11-14T19:46:00Z",
            EventType::RunWaiting,
            Authority::Harness,
            handed_over(),
        ),
        started(5, "2026-11-14T19:47:10Z", 2),
    ]
}

fn state_of(events: Vec<Envelope>) -> RunState {
    let mut s = RunState::new(RUN);
    for e in events {
        s.apply(e);
    }
    s
}

#[test]
fn i1368_the_view_of_a_two_session_run_lists_both_sessions_with_start_end_and_reason() {
    let v = state_of(two_sessions()).view();
    let list = &v.session_list;
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0].session, 1);
    assert_eq!(list[0].started_at.as_deref(), Some("2026-11-14T12:00:02Z"));
    assert_eq!(list[0].ended_at.as_deref(), Some("2026-11-14T19:45:02Z"));
    assert_eq!(
        list[0].reason.as_deref(),
        Some(session_end::REASON_TIME_LIMIT)
    );
    assert_eq!(list[0].limit_s, Some(27_900));
    assert_eq!(list[0].then.as_deref(), Some("restart"));
    assert_eq!(list[0].next_session, Some(2));
    assert_eq!(list[0].from.as_deref(), Some("copy"));
    assert_eq!(list[1].session, 2);
    assert_eq!(list[1].started_at.as_deref(), Some("2026-11-14T19:47:10Z"));
    assert_eq!(list[1].ended_at, None, "session 2 works");
    assert_eq!(list[1].reason, None);
    // The event changes no status and no outcome, and the list of lost sessions stays empty.
    assert!(v.lost.is_empty());
    assert!(v.result.is_none());
    assert_eq!(v.status, Some(harness_protocol::goal::GoalStatus::Active));
}

#[test]
fn i1368_a_lost_session_reads_reason_lost_in_the_list_and_keeps_its_own_record() {
    let lost = json!({"kind": "session-lost", "session": 1, "decidedAt": "2026-11-14T13:10:00Z", "cause": "no-heartbeat",
                      "silenceS": 600, "lostInARow": 1, "limit": 3, "then": "restart", "nextSession": 2, "from": "copy"});
    let events = vec![
        ev(
            1,
            "2026-11-14T12:00:00Z",
            EventType::RunCreated,
            Authority::Harness,
            json!({"target": "s3-only"}),
        ),
        started(3, "2026-11-14T12:00:02Z", 1),
        ev(
            4,
            "2026-11-14T13:10:00Z",
            EventType::RunWaiting,
            Authority::Harness,
            lost,
        ),
        started(5, "2026-11-14T13:11:00Z", 2),
    ];
    let v = state_of(events).view();
    assert_eq!(v.lost.len(), 1);
    let list = &v.session_list;
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0].reason.as_deref(), Some(session_end::REASON_LOST));
    assert_eq!(list[0].ended_at.as_deref(), Some("2026-11-14T13:10:00Z"));
    assert_eq!(list[0].cause.as_deref(), Some("no-heartbeat"));
    assert_eq!(list[0].next_session, Some(2));
}

#[test]
fn i1368_a_run_of_one_session_that_has_not_ended_lists_it_without_an_end() {
    let mut events = two_sessions();
    events.truncate(3);
    let v = state_of(events).view();
    assert_eq!(v.session_list.len(), 1);
    assert_eq!(v.session_list[0].reason, None);
}

#[test]
fn i1368_the_hand_over_sentence_names_the_limit_in_seconds_and_hours_the_time_and_the_copy() {
    let e = SessionEnded::parse(&two_sessions()[3]).expect("the client reads the payload");
    assert_eq!(
        e.sentence(),
        "Session 1 reached the session time limit of 27,900 seconds (7 hours 45 minutes) at 19:45 UTC and handed over: \
         session 2 starts from its final copy."
    );
    assert!(e.is_hand_over());
    // The words take the hours and minutes from the number.
    let mut short = e.clone();
    short.limit_s = Some(600);
    assert!(
        short.sentence().contains("of 600 seconds (10 minutes) at"),
        "{}",
        short.sentence()
    );
    short.limit_s = Some(3_660);
    assert!(
        short
            .sentence()
            .contains("of 3,660 seconds (1 hour 1 minute) at"),
        "{}",
        short.sentence()
    );
    short.limit_s = Some(7_200);
    assert!(
        short.sentence().contains("of 7,200 seconds (2 hours) at"),
        "{}",
        short.sentence()
    );
}

#[test]
fn i1368_the_card_has_one_ended_row_per_handed_over_session_after_the_session_row() {
    let v = state_of(two_sessions()).view();
    let card = final_card(
        &v,
        &FinalCard {
            session: Some(2),
            ..FinalCard::default()
        },
    );
    let rows: Vec<&str> = card
        .lines()
        .filter(|l| l.starts_with("Ended     "))
        .collect();
    assert_eq!(
        rows,
        vec![
            "Ended     session 1: 12:00 to 19:45 UTC, the session time limit (27,900 s); session 2 started from its final copy"
        ],
        "{card}"
    );
    let (session, ended, pr) = (
        card.find("\nSession   ").unwrap(),
        card.find("\nEnded     ").unwrap(),
        card.find("\nPR ").unwrap(),
    );
    assert!(session < ended && ended < pr, "{card}");
    // The Session row stays as it is.
    assert!(
        card.contains("\nSession   2 (the run continued in a new session 1 time)\n"),
        "{card}"
    );
    // A run of one session has no Ended row.
    let mut one = two_sessions();
    one.truncate(3);
    let card = final_card(&state_of(one).view(), &FinalCard::default());
    assert!(!card.contains("Ended "), "{card}");
}

#[test]
fn i1368_the_card_keeps_the_newest_three_ended_rows() {
    let mut events = vec![ev(
        1,
        "2026-11-14T00:00:00Z",
        EventType::RunCreated,
        Authority::Harness,
        json!({"target": "s3-only"}),
    )];
    for s in 1..=4u32 {
        let mut p = handed_over();
        p["session"] = json!(s);
        p["nextSession"] = json!(s + 1);
        events.push(ev(
            u64::from(10 + s),
            "2026-11-14T19:46:00Z",
            EventType::RunWaiting,
            Authority::Harness,
            p,
        ));
    }
    let card = final_card(&state_of(events).view(), &FinalCard::default());
    let rows: Vec<&str> = card
        .lines()
        .filter(|l| l.starts_with("Ended     "))
        .collect();
    assert_eq!(rows.len(), 3, "{card}");
    assert!(rows[0].starts_with("Ended     session 2:"), "{card}");
    assert!(rows[2].starts_with("Ended     session 4:"), "{card}");
}

#[test]
fn i1368_the_conversation_tells_the_hand_over_as_a_notice_of_the_harness() {
    let state = state_of(two_sessions());
    let chat = ChatModel::from_progress_feed(&state, &ChatInputs::default());
    let e = SessionEnded::parse(&two_sessions()[3]).unwrap();
    let notice = chat
        .blocks
        .iter()
        .find(|b| b.body == e.sentence())
        .expect("a notice for the hand-over");
    assert!(matches!(notice.kind, BlockKind::Notice(_)));
    assert_eq!(notice.origin, ham_core::chat::Origin::Harness);
    assert!(notice.id.starts_with("n:"), "{}", notice.id);
}

#[test]
fn i1368_the_readers_of_the_older_kinds_read_nothing_from_the_session_ended_event() {
    let e = &two_sessions()[3];
    assert_eq!(ham_core::lost_session::SessionLost::parse(e), None);
    assert_eq!(ham_core::cancel_note::CancelNote::parse(e), None);
    assert_eq!(ham_core::secret_repair::SecretRepair::parse(e), None);
    assert_eq!(ham_core::older_worker::OlderWorker::session_of(e), None);
    // The correction path's fold counts no lost session for it: a question asked before it stays open.
    let question = ev(
        2,
        "2026-11-14T19:40:00Z",
        EventType::TurnProgress,
        Authority::Agent,
        json!({"turn": 1, "kind": "needs-input", "requestId": ulid(2), "reason": "engine_stop", "title": "t",
               "blocking": true, "options": ["finish"], "canContinue": true, "waitS": 1800,
               "expiresAt": "2026-11-14T20:10:00Z"}),
    );
    let fold = harness_protocol::direct_input::fold_input([&question, e]);
    assert!(fold.open.is_some(), "{fold:?}");
    assert!(fold.closed.is_empty(), "{fold:?}");
    assert_eq!(fold.sessions, 1);
    // The new reader reads only the service's word of its own kind.
    let mut forged = e.clone();
    forged.authority = Authority::Agent;
    assert_eq!(SessionEnded::parse(&forged), None);
    let lost = ev(
        9,
        "2026-11-14T13:10:00Z",
        EventType::RunWaiting,
        Authority::Harness,
        json!({"kind": "session-lost", "session": 1, "decidedAt": "2026-11-14T13:10:00Z"}),
    );
    assert_eq!(SessionEnded::parse(&lost), None);
}

/// Issue 1368, the first finding of its review: a hand-over that could not go on (no next session could start) reads `session-lost`. The view lists
/// it with that reason, it is no hand-over (no line, no `Ended` row), and its sentence says why the run ended in words.
#[test]
fn d1368fix_a_hand_over_that_could_not_go_on_reads_in_words_and_is_no_hand_over() {
    let mut events = two_sessions();
    events.truncate(3);
    events.push(ev(
        4,
        "2026-11-14T19:46:00Z",
        EventType::RunWaiting,
        Authority::Harness,
        json!({"kind": "session-ended", "session": 1, "startedAt": "2026-11-14T12:00:01Z", "endedAt": "2026-11-14T19:45:02Z",
               "decidedAt": "2026-11-14T19:46:00Z", "reason": "session-lost", "then": "end"}),
    ));
    let e = SessionEnded::parse(&events[3]).expect("the client reads the payload");
    assert!(!e.is_hand_over());
    assert_eq!(
        e.sentence(),
        "Session 1 ended at 19:45 UTC: no next session could start."
    );
    let v = state_of(events).view();
    assert_eq!(v.session_list.len(), 1);
    assert_eq!(
        v.session_list[0].reason.as_deref(),
        Some("session-lost"),
        "the word the service writes"
    );
    assert!(v.session_list[0].handed_over().is_none());
}
