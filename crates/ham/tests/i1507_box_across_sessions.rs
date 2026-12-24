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
