//! Prompt help: Enter and `s` of the ask hold the app's own rule of a calm key (`burst.rs`), as the `y` of the question about
//! provider data sharing does. A terminal without bracketed paste delivers a paste as keys a millisecond apart, and a pasted text that
//! holds an `s` or a line break must not start a run: a key in a burst, in the quiet time after a burst or right after a paste event
//! starts nothing and leaves the ask up. A calm Enter sends the typed text, also while the helper is still asked, and a calm `s` sends
//! the suggestion.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::tui::{App, DirectSettings, Effect, HelpAnswer, Msg, Screen};
use ham_core::models::ModelPrefs;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::time::{Duration, Instant};

const PROMPT: &str = "fix the flaky login test";
const CLEARER: &str = "Find out why the login test fails some of the time and fix the cause. Keep what the test checks.";
const ASKING: &str = "Asking the helper for a clearer prompt";
const PANEL: &str = "Prompt help: nothing is sent yet";

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn screen_text(app: &App) -> String {
    let (w, h) = (140u16, 50u16);
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..h {
        let mut line = String::new();
        let mut x = 0;
        while x < w {
            let sym = buf[(x, y)].symbol();
            line.push_str(sym);
            x += (ratatui::text::Span::raw(sym).width() as u16).max(1);
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// The New run form with the prompt typed, the target that needs no repository and prompt help on, and the helper asked (Ctrl-S).
fn asked() -> (App, u64) {
    let mut app = App::new_direct(
        "nonce-1".into(),
        None,
        DirectSettings {
            prefs: ModelPrefs::default(),
            rules: None,
            no_rules: true,
        },
    );
    app.set_prompt_help(true);
    app.handle_key(key(KeyCode::Char('n')));
    assert_eq!(app.screen(), Screen::Composer);
    app.handle_paste(PROMPT.to_string());
    app.handle_key(key(KeyCode::Tab)); // Target
    app.handle_key(key(KeyCode::Right));
    app.handle_key(key(KeyCode::Right)); // no repository
    let fx = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    let id = match fx.as_slice() {
        [Effect::PromptHelp { id, .. }] => *id,
        other => panic!("Ctrl-S did not ask the helper: {other:?}"),
    };
    assert!(screen_text(&app).contains(ASKING));
    (app, id)
}

/// The same form with the helper's suggestion on the screen.
fn suggested() -> App {
    let (mut app, id) = asked();
    let fx = app.update(Msg::PromptHelp {
        id,
        answer: HelpAnswer::Suggestion(CLEARER.to_string()),
    });
    assert!(fx.is_empty(), "{fx:?}");
    let text = screen_text(&app);
    assert!(text.contains(PANEL) && text.contains(CLEARER), "{text}");
    app
}

/// The prompt of the start among `effects`, when one went out.
fn sent(effects: &[Effect]) -> Option<String> {
    effects.iter().find_map(|e| match e {
        Effect::SubmitDirect { args, .. } | Effect::SubmitDirectOn { args, .. } => {
            Some(args.prompt.clone())
        }
        _ => None,
    })
}

/// The keys one millisecond apart from `t` on, as a paste arrives on a terminal without bracketed paste: no key of them may start a run.
fn burst(app: &mut App, t: Instant, keys: &[KeyCode]) {
    for (i, code) in keys.iter().enumerate() {
        let fx = app.handle_key_at(key(*code), t + Duration::from_millis(i as u64));
        assert!(
            fx.is_empty(),
            "key {i} ({code:?}) of a burst started a run with {:?}",
            sent(&fx)
        );
    }
}

const X: KeyCode = KeyCode::Char('x');
const S: KeyCode = KeyCode::Char('s');

#[test]
fn b668_s_in_a_burst_starts_nothing_and_a_calm_s_sends_the_suggestion() {
    let mut app = suggested();
    let t = Instant::now() + Duration::from_secs(5);
    burst(&mut app, t, &[X, X, X, S]);
    assert!(screen_text(&app).contains(PANEL), "the panel stays");
    // In the quiet time after the burst an `s` at a person's pace starts nothing either.
    let fx = app.handle_key_at(key(S), t + Duration::from_millis(100));
    assert!(fx.is_empty(), "{:?}", sent(&fx));
    assert!(screen_text(&app).contains(PANEL), "the panel stays");
    // A calm `s` sends the suggestion.
    let fx = app.handle_key_at(key(S), t + Duration::from_secs(2));
    assert_eq!(sent(&fx).as_deref(), Some(CLEARER));
}

#[test]
fn b668_enter_in_a_burst_starts_nothing_and_a_calm_enter_sends_the_typed_text() {
    // While the helper is asked.
    let (mut app, _) = asked();
    let t = Instant::now() + Duration::from_secs(5);
    burst(&mut app, t, &[X, X, X, KeyCode::Enter]);
    assert!(
        screen_text(&app).contains(ASKING),
        "the ask is still up after the burst"
    );
    // No start waits for the helper: a calm Enter sends the typed text at once.
    let fx = app.handle_key_at(key(KeyCode::Enter), t + Duration::from_secs(2));
    assert_eq!(sent(&fx).as_deref(), Some(PROMPT));

    // Under the panel.
    let mut app = suggested();
    let t = Instant::now() + Duration::from_secs(5);
    burst(&mut app, t, &[X, KeyCode::Enter, X, KeyCode::Enter]);
    assert!(screen_text(&app).contains(PANEL), "the panel stays");
    let fx = app.handle_key_at(key(KeyCode::Enter), t + Duration::from_secs(2));
    assert_eq!(sent(&fx).as_deref(), Some(PROMPT));
}

#[test]
fn b668_enter_and_s_right_after_a_paste_start_nothing() {
    // A paste event while the panel is up changes nothing, and the keys right after it start nothing.
    let mut app = suggested();
    let before = screen_text(&app);
    let t = Instant::now() + Duration::from_secs(5);
    assert!(app.handle_paste_at("s\n".to_string(), t).is_empty());
    for (ms, code) in [(40u64, KeyCode::Enter), (80, S)] {
        let fx = app.handle_key_at(key(code), t + Duration::from_millis(ms));
        assert!(
            fx.is_empty(),
            "{code:?} {ms} ms after a paste started a run with {:?}",
            sent(&fx)
        );
    }
    assert_eq!(screen_text(&app), before, "the panel is as it was");
    let fx = app.handle_key_at(key(S), t + Duration::from_secs(2));
    assert_eq!(sent(&fx).as_deref(), Some(CLEARER));

    // The same while the helper is asked.
    let (mut app, _) = asked();
    let t = Instant::now() + Duration::from_secs(5);
    assert!(app.handle_paste_at("s\n".to_string(), t).is_empty());
    let fx = app.handle_key_at(key(KeyCode::Enter), t + Duration::from_millis(40));
    assert!(fx.is_empty(), "{:?}", sent(&fx));
    assert!(screen_text(&app).contains(ASKING));
    let fx = app.handle_key_at(key(KeyCode::Enter), t + Duration::from_secs(2));
    assert_eq!(sent(&fx).as_deref(), Some(PROMPT));
}
