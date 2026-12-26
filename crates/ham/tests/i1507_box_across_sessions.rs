//! Issue 1507: the message box of a run of several sessions. A list that said "closed" (a worker of an earlier release sealed the run at its
//! hand-over) is read again while the run goes on, so the box opens with the next session; while the run makes only its test report the box
//! says so; and a message that waits between two sessions says what it waits for.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;

use chatfx::*;
use crossterm::event::KeyCode;
use ham::tui::ext::{Done, Job};
use ham::tui::{App, Effect, Msg};
use ham_core::messages::MessagesPage;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

fn record() -> Value {
    let path = format!(
        "{}/../ham-core/tests/fixtures/capability/first-engine.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn page(admission: &str, messages: Value) -> Msg {
    let page: MessagesPage = serde_json::from_value(
        json!({"runId": RUN, "messages": messages, "admission": admission,
        "epochNo": 1, "watermark": 9}),
    )
    .unwrap();
    Msg::Ext(Done::Messages {
        run_id: RUN.into(),
        result: Ok(page),
    })
}

fn app(extra: Vec<Envelope>) -> App {
    let mut events = base_events();
    events.push(capability_event(4, record()));
    events.extend(extra);
    ready(events)
}

fn words(app: &App) -> String {
    let text = screen(app, 220, 40);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn asks_for_the_list(effects: &[Effect]) -> bool {
    let list = |e: &Effect| matches!(e, Effect::Ext(Job::Messages { .. }));
    effects.iter().any(list)
}

#[test]
fn i1507_a_list_that_said_closed_is_read_again_while_the_run_goes_on() {
    let mut app = app(vec![]);
    app.update(page("closed", json!([])));
    let asked = (0..90).any(|_| asks_for_the_list(&app.tick()));
    assert!(asked, "the list is read again within a minute and a half");
    // The next session opened the run: the box sends.
    app.update(page("open", json!([])));
    let mut clock = Clock::new();
    let sent = send(&mut app, &mut clock, "also handle b = 0");
    assert!(!sent.is_empty(), "{}", words(&app));
}

#[test]
fn i1507_the_box_says_that_the_run_makes_its_test_report() {
    let ended = json!({"kind": "session-ended", "session": 1, "decidedAt": "2026-12-23T10:00:00Z",
        "reason": "engine-stop", "then": "restart", "nextSession": 2});
    let e = Envelope {
        event_id: "01K6A000000000000000000005".into(),
        seq: 5,
        event_type: EventType::RunWaiting,
        authority: Authority::Harness,
        payload: Payload::Inline { value: ended },
        ..base_events().remove(0)
    };
    let mut app = app(vec![e]);
    app.update(page("closed", json!([])));
    let mut clock = Clock::new();
    let sent = send(&mut app, &mut clock, "one more thing");
    assert!(sent.is_empty(), "{sent:?}");
    assert!(
        words(&app).contains("making its test report"),
        "{}",
        words(&app)
    );
    // Issue 1375: the run ends by itself, so the title advises no cancel.
    assert!(!words(&app).contains("/cancel"), "{}", words(&app));
}

#[test]
fn i1507_a_message_between_two_sessions_says_that_it_waits_for_the_next_one() {
    let mut app = app(vec![]);
    let waits = json!([{"messageId": "01M5A2R7K3C9XJ4D8E6F000001", "seq": 1, "text": "also handle b = 0", "mode": "next",
        "state": "pending", "epochNo": 1, "acceptedAt": "2026-12-23T10:00:00Z", "updatedAt": "2026-12-23T10:00:00Z", "history": []}]);
    app.update(page("open", waits));
    let shown = words(&app);
    assert!(
        shown.contains("waits for the run's next session"),
        "{shown}"
    );
}

/// Between two sessions there is no session to confirm a held message for: `x` says so and opens no preview, which the service would refuse.
#[test]
fn i1507_a_held_message_is_confirmed_once_the_next_session_has_started() {
    let mut app = app(vec![]);
    let held = json!([{"messageId": "01M5A2R7K3C9XJ4D8E6F000001", "seq": 1, "text": "also handle b = 0", "mode": "next",
        "state": "held", "epoch": "s-1", "epochNo": 1, "acceptedAt": "2026-12-23T10:00:00Z", "updatedAt": "2026-12-23T10:00:00Z", "history": []}]);
    app.update(page("open", held));
    let mut clock = Clock::new();
    press(&mut app, &mut clock, KeyCode::Esc, 500);
    press(&mut app, &mut clock, KeyCode::Char('x'), 500);
    let shown = words(&app);
    assert!(!shown.contains("Send this message again?"), "{shown}");
    assert!(
        shown.contains("once the run's next session has started"),
        "{shown}"
    );
}

fn service_word(v: Value) -> Envelope {
    Envelope {
        event_id: "01K6A000000000000000000005".into(),
        seq: 5,
        event_type: EventType::RunWaiting,
        authority: Authority::Harness,
        payload: Payload::Inline { value: v },
        ..base_events().remove(0)
    }
}

/// The box of a run whose session started without reaching the ledger does not say that the run is ending.
#[test]
fn i1507_the_box_says_that_messages_are_taken_again_when_the_next_session_starts() {
    let shut =
        json!({"kind": "messages-closed", "session": 2, "decidedAt": "2026-12-23T10:00:00Z"});
    let mut app = app(vec![service_word(shut)]);
    app.update(page("closed", json!([])));
    let mut clock = Clock::new();
    let sent = send(&mut app, &mut clock, "one more thing");
    assert!(sent.is_empty(), "{sent:?}");
    let shown = words(&app);
    assert!(shown.contains("next session starts"), "{shown}");
    assert!(!shown.contains("the run is ending"), "{shown}");
}

/// A message sent as `now` that waits between two sessions says that it keeps its wish.
#[test]
fn i1507_a_now_message_between_two_sessions_shows_that_it_was_sent_to_interrupt() {
    let mut app = app(vec![]);
    let waits = json!([{"messageId": "01M5A2R7K3C9XJ4D8E6F000001", "seq": 1, "text": "stop", "mode": "next",
        "state": "pending", "detail": "sent to interrupt: it goes out first", "epochNo": 1,
        "acceptedAt": "2026-12-23T10:00:00Z", "updatedAt": "2026-12-23T10:00:00Z", "history": []}]);
    app.update(page("open", waits));
    let shown = words(&app);
    assert!(
        shown.contains("next session (sent to interrupt)"),
        "{shown}"
    );
}

/// Issue 1375: an accepted `finish` that no session has taken ends the run. The box offers no message, refuses one in the words of
/// `ham say --next`, and `/now` says the same; once its session was lost the box sends to the session that follows, when one does.
#[test]
fn i1375_the_box_sends_nothing_after_an_untaken_finish() {
    const Q: &str = "01K6A000000000000000000005";
    let event = |n: u64, direct: bool, t: EventType, value: Value| Envelope {
        event_id: format!("01K6A00000000000000000{n:04}"),
        seq: n,
        event_type: t,
        authority: if direct {
            Authority::Agent
        } else {
            Authority::Harness
        },
        agent_id: direct.then(|| "direct".to_string()),
        payload: Payload::Inline { value },
        ..base_events().remove(0)
    };
    let asked = json!({"turn": 1, "kind": "needs-input", "requestId": Q, "n": 1, "reason": "engine_stop",
        "title": "Cline stopped its own prompt", "blocking": true, "options": ["continue_with_prompt", "finish"],
        "canContinue": true, "waitS": 1800, "expiresAt": "2026-10-16T09:15:00Z", "reportsTaken": true});
    let accepted = json!({"kind": "answer-accepted", "requestId": Q, "action": "finish", "acceptedAt": "2026-10-16T08:16:00Z"});
    let lost = |then: &str| {
        json!({"kind": "session-lost", "session": 1, "decidedAt": "2026-10-16T08:26:00Z", "cause": "no-heartbeat", "silenceS": 600,
            "lostInARow": 1, "then": then, "nextSession": (then == "restart").then_some(2)})
    };
    for (then, sends) in [(None, false), (Some("restart"), true), (Some("end"), false)] {
        let mut events = vec![
            event(5, true, EventType::TurnProgress, asked.clone()),
            event(6, false, EventType::RunWaiting, accepted.clone()),
        ];
        events.extend(then.map(|t| event(7, false, EventType::RunWaiting, lost(t))));
        let mut app = app(events);
        app.update(page("open", json!([])));
        assert_eq!(
            words(&app).contains("Send next"),
            sends,
            "{then:?}: {}",
            words(&app)
        );
        let mut clock = Clock::new();
        let sent = send(&mut app, &mut clock, "also handle b = 0");
        assert_eq!(!sent.is_empty(), sends, "{then:?}: {sent:?}");
        if !sends {
            let shown = words(&app);
            assert!(
                shown.contains("takes no further turn: its last question was answered with finish"),
                "{then:?}: {shown}"
            );
        }
    }
}

/// Issue 1375: `/now` after an accepted `finish` hears the same, and neither it nor the title of the box advises a cancel: the run ends by
/// itself, and a cancel would label it as stopped by its user.
#[test]
fn i1375_an_interrupt_after_an_untaken_finish_is_refused_without_a_cancel() {
    const Q: &str = "01K6A000000000000000000005";
    let event = |n: u64, direct: bool, t: EventType, value: Value| Envelope {
        event_id: format!("01K6A00000000000000000{n:04}"),
        seq: n,
        event_type: t,
        authority: if direct {
            Authority::Agent
        } else {
            Authority::Harness
        },
        agent_id: direct.then(|| "direct".to_string()),
        payload: Payload::Inline { value },
        ..base_events().remove(0)
    };
    let asked = json!({"turn": 1, "kind": "needs-input", "requestId": Q, "n": 1, "reason": "engine_stop",
        "title": "Cline stopped its own prompt", "blocking": true, "options": ["finish"], "canContinue": true, "waitS": 1800,
        "expiresAt": "2026-10-16T09:15:00Z", "reportsTaken": true});
    let accepted = json!({"kind": "answer-accepted", "requestId": Q, "action": "finish", "acceptedAt": "2026-10-16T08:16:00Z"});
    let mut app = app(vec![
        event(5, true, EventType::TurnProgress, asked),
        event(6, false, EventType::RunWaiting, accepted),
    ]);
    app.update(page("open", json!([])));
    let mut clock = Clock::new();
    let sent = send(&mut app, &mut clock, "/now also handle b = 0");
    assert!(sent.is_empty(), "{sent:?}");
    let shown = words(&app);
    assert!(shown.contains("takes no further turn"), "{shown}");
    assert!(!shown.contains("/cancel stops the run"), "{shown}");
}

/// Issue 1375: a run that ended with `finish` and whose delivery was refused for a found secret goes on with its one repair session. That
/// session takes messages, so the box sends to it.
#[test]
fn i1375_the_box_sends_to_the_repair_session_after_a_finish() {
    const Q: &str = "01K6A000000000000000000005";
    let event = |n: u64, direct: bool, t: EventType, ts: &str, value: Value| Envelope {
        event_id: format!("01K6A00000000000000000{n:04}"),
        seq: n,
        ts: ts.into(),
        event_type: t,
        authority: if direct {
            Authority::Agent
        } else {
            Authority::Harness
        },
        agent_id: direct.then(|| "direct".to_string()),
        payload: Payload::Inline { value },
        ..base_events().remove(0)
    };
    let asked = json!({"turn": 1, "kind": "needs-input", "requestId": Q, "n": 1, "reason": "engine_stop",
        "title": "Cline stopped its own prompt", "blocking": true, "options": ["finish"], "canContinue": true, "waitS": 1800,
        "expiresAt": "2026-10-16T09:15:00Z", "reportsTaken": true});
    let ended = json!({"kind": "session-ended", "session": 1, "decidedAt": "2026-10-16T08:20:00Z", "reason": "engine-stop", "then": "end"});
    let mut app = app(vec![
        event(
            5,
            true,
            EventType::TurnProgress,
            "2026-10-16T08:15:00Z",
            asked,
        ),
        event(
            6,
            true,
            EventType::TurnProgress,
            "2026-10-16T08:16:00Z",
            json!({"turn": 1, "kind": "input-closed", "requestId": Q, "how": "finish", "waitedS": 60}),
        ),
        event(
            7,
            false,
            EventType::RunWaiting,
            "2026-10-16T08:20:00Z",
            ended,
        ),
        event(
            8,
            false,
            EventType::RunWaiting,
            "2026-10-16T08:21:00Z",
            json!({"kind": "secret-repair", "session": 2, "findings": [], "leftOut": 1}),
        ),
        event(
            9,
            true,
            EventType::TurnStarted,
            "2026-10-16T08:22:00Z",
            json!({"turn": 1, "engine": "cline", "session": 2}),
        ),
    ]);
    app.update(page("open", json!([])));
    let mut clock = Clock::new();
    let sent = send(&mut app, &mut clock, "also handle b = 0");
    assert!(!sent.is_empty(), "{}", words(&app));
}

/// Issue 1375: the engine ended the run and the run takes no more messages: it ends by itself, so neither the title of the box nor `/now`
/// advises a cancel.
#[test]
fn i1375_the_box_of_a_run_that_is_ending_advises_no_cancel() {
    let mut app = app(vec![]);
    app.update(page("closed", json!([])));
    assert!(!words(&app).contains("/cancel"), "{}", words(&app));
    let mut clock = Clock::new();
    let sent = send(&mut app, &mut clock, "/now one more thing");
    assert!(sent.is_empty(), "{sent:?}");
    let shown = words(&app);
    assert!(!shown.contains("/cancel stops the run"), "{shown}");
    assert!(shown.contains("the run is ending"), "{shown}");
}

/// Issues 1375 and 1507: `/now` in a session whose start could not open the run to messages hears what Enter hears, and not that the run is
/// ending. Once the user's cancel is recorded no next session starts, so the box says that the run is ending.
#[test]
fn i1375_an_interrupt_and_a_cancel_in_a_run_closed_to_messages() {
    let shut =
        json!({"kind": "messages-closed", "session": 2, "decidedAt": "2026-12-23T10:00:00Z"});
    let mut closed = app(vec![service_word(shut.clone())]);
    closed.update(page("closed", json!([])));
    let sent = send(&mut closed, &mut Clock::new(), "/now one more thing");
    assert!(sent.is_empty(), "{sent:?}");
    let shown = words(&closed);
    assert!(shown.contains("next session starts"), "{shown}");
    assert!(!shown.contains("the run is ending"), "{shown}");

    let mut cancel = service_word(
        json!({"kind": "cancel-recorded", "requestedAt": "2026-12-23T10:01:00Z", "session": 2, "sessionLive": true}),
    );
    cancel.event_id = "01K6A000000000000000000006".into();
    let mut stopped = app(vec![service_word(shut), cancel]);
    stopped.update(page("closed", json!([])));
    let sent = send(&mut stopped, &mut Clock::new(), "one more thing");
    assert!(sent.is_empty(), "{sent:?}");
    let shown = words(&stopped);
    assert!(shown.contains("the run is ending"), "{shown}");
    assert!(!shown.contains("next session starts"), "{shown}");
}

/// The session is over and the next one has not started: the row of a waiting message says what the title of the run says.
#[test]
fn i1375_a_message_after_the_end_of_its_session_waits_for_the_next_one() {
    let waits = json!([{"messageId": "01M5A2R7K3C9XJ4D8E6F000001", "seq": 1, "text": "also handle b = 0", "mode": "next",
        "state": "pending", "epoch": "s-1", "epochNo": 1, "acceptedAt": "2026-12-23T10:00:00Z", "updatedAt": "2026-12-23T10:00:00Z", "history": []}]);
    let lost = json!({"kind": "session-lost", "session": 1, "decidedAt": "2026-12-23T10:10:00Z", "cause": "no-heartbeat",
        "silenceS": 600, "lostInARow": 1, "then": "restart", "nextSession": 2});
    let over = json!({"kind": "session-ended", "session": 1, "decidedAt": "2026-12-23T10:10:00Z", "reason": "time-limit",
        "then": "restart", "nextSession": 2});
    for word in [lost, over] {
        let mut app = app(vec![service_word(word.clone())]);
        app.update(page("open", waits.clone()));
        let shown = words(&app);
        assert!(
            shown.contains("waits for the run's next session"),
            "{word}: {shown}"
        );
    }
}

/// The run delivers, and the list that was read last still says that it takes messages: the box offers none.
#[test]
fn i1375_the_box_offers_no_message_once_the_service_says_that_the_run_ends() {
    let over = json!({"kind": "session-ended", "session": 1, "decidedAt": "2026-12-23T10:10:00Z", "reason": "engine-stop", "then": "end"});
    let mut app = app(vec![service_word(over)]);
    app.update(page("open", json!([])));
    let sent = send(&mut app, &mut Clock::new(), "one more thing");
    assert!(sent.is_empty(), "{sent:?}");
    let shown = words(&app);
    assert!(shown.contains("the run is ending"), "{shown}");
    assert!(!shown.contains("/cancel"), "{shown}");
}

/// Issue 1339: the report goes on in a second report session: the box says that the run makes its test report, as in the first one.
#[test]
fn i1375_the_box_says_it_in_every_report_session() {
    let over = |n: u32, reason: &str| {
        let v = json!({"kind": "session-ended", "session": n, "decidedAt": "2026-12-23T10:10:00Z", "reason": reason,
            "then": "restart", "nextSession": n + 1});
        let mut e = service_word(v);
        e.event_id = format!("01K6A00000000000000000{:04}", 4 + n);
        e
    };
    let mut app = app(vec![over(1, "engine-stop"), over(2, "test-report")]);
    app.update(page("closed", json!([])));
    let sent = send(&mut app, &mut Clock::new(), "one more thing");
    assert!(sent.is_empty(), "{sent:?}");
    let shown = words(&app);
    assert!(shown.contains("making its test report"), "{shown}");
    assert!(!shown.contains("the run is ending"), "{shown}");
}

/// The list says that the run is closed, not since when: the box claims neither that the service failed to open it nor that a session closed
/// it, and still says when messages are taken again.
#[test]
fn i1510_the_box_does_not_say_why_a_run_is_closed_that_it_cannot_know() {
    let shut =
        json!({"kind": "messages-closed", "session": 2, "decidedAt": "2026-12-23T10:00:00Z"});
    let mut app = app(vec![service_word(shut)]);
    app.update(page("closed", json!([])));
    let mut clock = Clock::new();
    assert!(send(&mut app, &mut clock, "one more thing").is_empty());
    let shown = words(&app);
    assert!(shown.contains("next session starts"), "{shown}");
    assert!(!shown.contains("could not open the run"), "{shown}");
}
