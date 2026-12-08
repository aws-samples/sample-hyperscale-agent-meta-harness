//! Issue 883: the first screen of a session with the mouse on holds the one-line hint on selecting text in the Runs note until the first
//! key. The words the service says about the selected run's session (`cancel recorded`, `session silent since ...`) show on that first
//! screen too, before any key is pressed; a run whose session answers keeps the hint alone, as before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::tagsfx;

use crossterm::event::KeyCode;
use ham::tui::{App, MouseState};
use harness_protocol::api::v1::RunSummary;
use serde_json::{Value, json};
use tagsfx::*;

const HINT: &str = "mouse is on: hold Shift to select text with the terminal \u{b7} /mouse off";

fn active(n: usize, extra: Value) -> RunSummary {
    let mut v = serde_json::to_value(s3_only(&id(n), &format!("2026-10-21T07:0{n}:00Z"))).unwrap();
    v["status"] = json!("active");
    v["phase"] = json!("green");
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

/// A first screen with the mouse hint over `first` (selected) and one run whose session answers.
fn first_screen(first: Value) -> App {
    let mut app = app_with(
        vec![active(2, first), active(1, json!({}))],
        vec![entry(&id(2), Some(&[])), entry(&id(1), Some(&[]))],
    );
    app.set_mouse(
        MouseState {
            on: true,
            forced_off: false,
        },
        Some(HINT.into()),
    );
    app
}

fn note(app: &App) -> String {
    bottom_two(&screen_text(app, 200, 24)).0
}

#[test]
fn i883_the_first_screen_says_the_cancel_is_recorded_before_any_key() {
    let app = first_screen(json!({"cancelRequestedAt": "2026-10-21T07:06:40Z"}));
    let text = note(&app);
    assert!(
        text.starts_with("2 runs \u{b7} cancel recorded"),
        "the note of the selected run shows before any key: {text}"
    );
    assert!(text.contains(HINT), "the hint stays on the row: {text}");
}

#[test]
fn i883_the_first_screen_says_the_session_is_silent_before_any_key() {
    let app = first_screen(json!({"sessionSilentSince": "2026-10-21T07:05:22Z"}));
    let text = note(&app);
    assert!(
        text.starts_with("2 runs \u{b7} session silent since 07:05 UTC"),
        "{text}"
    );
}

#[test]
fn i883_a_run_whose_session_answers_keeps_the_hint_alone_and_a_key_takes_it_away() {
    let mut app = first_screen(json!({}));
    assert_eq!(note(&app), HINT);
    key(&mut app, KeyCode::Down);
    assert_eq!(note(&app), "2 runs");
}
