//! The panel of prompt help under the first-key rule: text that arrives as a paste starts no run from the panel and none while
//! the helper is asked. A terminal without bracketed paste delivers a pasted text as keys a millisecond apart, and the first of them
//! cannot be told from a typed key at the instant it is read. The keys that decide something there are Enter (the run starts with the
//! typed text) and `s` or `S` (it starts with the suggestion, once its last row was on a screen). While the form holds an ask of the
//! helper no letter is text, so every key but the keys that scroll is held for the burst window (`ham::tui::burst::KEY_GAP`): a key
//! or a paste event read inside the window makes it the first key of a burst, which starts nothing; typed alone it acts when the
//! window has passed. Esc and Ctrl-C go back to the form typed alone and do nothing inside a burst, so the keys behind them in a
//! pasted text never reach the form. The arrow keys and the page keys only scroll: they start nothing.
//!
//! The tests give the app the keys through the entry the event loop uses, with instants of their own: no test waits for a clock.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ham::tui::burst::KEY_GAP;
use ham::tui::{App, DirectSettings, Effect, HelpAnswer, Msg, Screen};
use ham_core::models::ModelPrefs;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::time::{Duration, Instant};

const PROMPT: &str = "fix the flaky login test";
const CLEARER: &str = "Find out why the login test fails some of the time and fix the cause. Keep what the test checks.";
const ASKING: &str = "Asking the helper for a clearer prompt";
const PANEL: &str = "Prompt help: nothing is sent yet";
/// The fields of the New run form in Tab order, the Prompt box first.
const FIELDS: [&str; 7] = [
    "Prompt", "Target", "Repo", "Base", "Options", "Model", "Submit",
];
const W: u16 = 100;
const H: u16 = 40;

// ---- the entry the event loop gives the terminal's keys to ---------------------------------------------------------------------

/// A key the terminal sent, read at `at`.
fn term_key(app: &mut App, key: KeyEvent, at: Instant) -> Vec<Effect> {
    app.terminal_key_at(key, at)
}

/// A paste event the terminal sent at `at`.
fn term_paste(app: &mut App, text: &str, at: Instant) -> Vec<Effect> {
    app.terminal_paste_at(text.to_string(), at)
}

/// The instant at which the loop wakes for the held key.
fn due(app: &App) -> Option<Instant> {
    app.held_key_due()
}

/// The loop's clock reached `now`.
fn time(app: &mut App, now: Instant) -> Vec<Effect> {
    app.held_key_time_at(now)
}

/// The key reader ended.
fn readers_end(app: &mut App) -> Vec<Effect> {
    app.held_key_last()
}

// ---- helpers ---------------------------------------------------------------------------------------------------------------------

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ch(c: char) -> KeyEvent {
    key(KeyCode::Char(c))
}

/// The capital letter as a terminal sends it: with Shift.
fn shift(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::SHIFT)
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// An instant for the first timed key of a test: far behind every untimed key, so no rule that counts from an earlier key stands in
/// the way.
fn later() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

fn screen_at(app: &App, w: u16, h: u16) -> String {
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

fn screen(app: &App) -> String {
    screen_at(app, W, H)
}

/// The New run form with `prompt` typed, the target that needs no repository and prompt help on. The keyboard is on the field that is
/// `tabs` presses of Tab behind the Prompt box (0: the Prompt box itself, where a person presses Ctrl-S after typing).
fn form_with(prompt: &str, tabs: usize) -> App {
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
    app.handle_key(ch('n'));
    assert_eq!(app.screen(), Screen::Composer);
    app.handle_paste(prompt.to_string());
    app.handle_key(key(KeyCode::Tab)); // Target
    app.handle_key(key(KeyCode::Right));
    app.handle_key(key(KeyCode::Right)); // no repository
    app.handle_key(key(KeyCode::BackTab)); // the Prompt box again
    for _ in 0..tabs {
        app.handle_key(key(KeyCode::Tab));
    }
    app
}

fn form(tabs: usize) -> App {
    form_with(PROMPT, tabs)
}

/// Ctrl-S on the form, typed alone: the id of the ask of the helper it made.
fn ask(app: &mut App) -> u64 {
    let fx = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    match fx.as_slice() {
        [Effect::PromptHelp { id, .. }] => *id,
        other => panic!("Ctrl-S did not ask the helper: {other:?}"),
    }
}

/// The form while the helper is asked.
fn asked(tabs: usize) -> (App, u64) {
    let mut app = form(tabs);
    let id = ask(&mut app);
    let text = screen(&app);
    assert!(text.contains(ASKING), "{text}");
    (app, id)
}

/// The helper's answer to the ask `id`: a suggestion. It starts nothing.
fn suggest(app: &mut App, id: u64, text: &str) {
    let fx = app.update(Msg::PromptHelp {
        id,
        answer: HelpAnswer::Suggestion(text.to_string()),
    });
    assert!(fx.is_empty(), "a suggestion starts nothing: {fx:?}");
}

/// The form with the helper's suggestion on the screen, whole.
fn suggested(tabs: usize) -> App {
    let (mut app, id) = asked(tabs);
    suggest(&mut app, id, CLEARER);
    let text = screen(&app);
    // The panel breaks the suggestion into rows: its first words stand on the first of them.
    assert!(
        text.contains(PANEL) && text.contains("Find out why the login test fails"),
        "{text}"
    );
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

/// The keys one millisecond apart from `at` on, as pasted text arrives on a terminal without bracketed paste, and the time after
/// them: every effect of all of it.
fn pasted(app: &mut App, at: Instant, keys: &[KeyEvent]) -> Vec<Effect> {
    let mut effects = Vec::new();
    for (i, k) in keys.iter().enumerate() {
        effects.extend(term_key(app, *k, at + ms(i as u64)));
    }
    effects.extend(time(app, at + Duration::from_secs(1)));
    effects
}

/// `first` typed alone at `at`: it does nothing when it is read, the loop is told to wake [`KEY_GAP`] later, nothing happens one
/// millisecond before that instant, and what the key does comes back at that instant. Returns what it did.
fn alone(app: &mut App, first: KeyEvent, at: Instant) -> Vec<Effect> {
    let read = term_key(app, first, at);
    assert!(
        read.is_empty(),
        "{first:?} acted when it was read: {read:?}"
    );
    assert_eq!(
        due(app),
        Some(at + KEY_GAP),
        "{first:?}: the loop wakes at the end of the window"
    );
    let early = time(app, at + KEY_GAP - ms(1));
    assert!(
        early.is_empty(),
        "{first:?} acted one millisecond early: {early:?}"
    );
    let effects = time(app, at + KEY_GAP);
    assert_eq!(due(app), None, "{first:?} was handled");
    effects
}

/// The longest text `tag1 tag2 ...` of at most `n` characters, and its last word.
fn words(tag: &str, n: usize) -> (String, String) {
    let mut text = String::new();
    let mut i = 0;
    loop {
        let next = format!("{tag}{}", i + 1);
        let more = next.len() + usize::from(!text.is_empty());
        if text.len() + more > n {
            break;
        }
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&next);
        i += 1;
    }
    (text, format!("{tag}{i}"))
}

/// A press and its release at a place of the last drawn screen.
fn click(app: &mut App, x: u16, y: u16, at: Instant) -> Vec<Effect> {
    let mut effects = Vec::new();
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        effects.extend(app.handle_mouse_at(
            MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            },
            at,
        ));
    }
    effects
}

/// The column and the row of the first place on the screen that holds `words`, one column in.
fn place(text: &str, words: &str) -> (u16, u16) {
    let (y, line) = text
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(words))
        .unwrap_or_else(|| panic!("no {words:?} on the screen:\n{text}"));
    let x = line[..line.find(words).unwrap()].chars().count();
    (x as u16 + 1, y as u16)
}

// ---- the keys that decide, as the first key of pasted text -----------------------------------------------------------------------

#[test]
fn b1039_s_u_d_o_one_millisecond_apart_under_the_panel_sends_no_suggestion() {
    // The keyboard is on the Prompt box, where a person presses Ctrl-S after typing.
    let mut app = suggested(0);
    let before = screen(&app);
    let t = later();
    let fx = pasted(&mut app, t, &[ch('s'), ch('u'), ch('d'), ch('o')]);
    assert_eq!(
        sent(&fx),
        None,
        "a pasted word that begins with s sent the suggestion"
    );
    assert!(fx.is_empty(), "{fx:?}");
    assert_eq!(screen(&app), before, "the paste changed the screen");
    // The same key typed alone works as before: it sends the suggestion when its window has passed.
    let fx = alone(&mut app, ch('s'), t + Duration::from_secs(2));
    assert_eq!(sent(&fx).as_deref(), Some(CLEARER));
}

#[test]
fn b1039_a_capital_s_then_letters_one_millisecond_apart_under_the_panel_sends_no_suggestion() {
    let mut app = suggested(0);
    let before = screen(&app);
    let t = later();
    let fx = pasted(&mut app, t, &[shift('S'), ch('e'), ch('n'), ch('d')]);
    assert_eq!(
        sent(&fx),
        None,
        "a pasted word that begins with S sent the suggestion"
    );
    assert!(fx.is_empty(), "{fx:?}");
    assert_eq!(screen(&app), before, "the paste changed the screen");
    let fx = alone(&mut app, shift('S'), t + Duration::from_secs(2));
    assert_eq!(sent(&fx).as_deref(), Some(CLEARER));
}

#[test]
fn b1039_enter_a_b_one_millisecond_apart_under_the_panel_starts_no_run() {
    let mut app = suggested(0);
    let before = screen(&app);
    let t = later();
    let fx = pasted(&mut app, t, &[key(KeyCode::Enter), ch('a'), ch('b')]);
    assert_eq!(
        sent(&fx),
        None,
        "a pasted line break started the run with the typed text"
    );
    assert!(fx.is_empty(), "{fx:?}");
    assert_eq!(screen(&app), before, "the paste changed the screen");
    let fx = alone(&mut app, key(KeyCode::Enter), t + Duration::from_secs(2));
    assert_eq!(sent(&fx).as_deref(), Some(PROMPT));
}

#[test]
fn b1039_enter_a_b_one_millisecond_apart_while_the_helper_is_asked_starts_no_run() {
    let (mut app, id) = asked(0);
    let before = screen(&app);
    let t = later();
    let fx = pasted(&mut app, t, &[key(KeyCode::Enter), ch('a'), ch('b')]);
    assert_eq!(
        sent(&fx),
        None,
        "a pasted line break started the run with the typed text"
    );
    assert!(fx.is_empty(), "{fx:?}");
    assert_eq!(screen(&app), before, "the paste changed the screen");
    // The ask is still the one that waits: the helper's answer opens the panel.
    suggest(&mut app, id, CLEARER);
    assert!(screen(&app).contains(PANEL));

    // Typed alone, Enter starts the run with the typed text while the helper is still asked.
    let (mut app, _) = asked(0);
    let fx = alone(&mut app, key(KeyCode::Enter), later());
    assert_eq!(sent(&fx).as_deref(), Some(PROMPT));
    // An `s` typed alone has no suggestion to send there.
    let (mut app, _) = asked(0);
    let fx = alone(&mut app, ch('s'), later());
    assert!(fx.is_empty(), "{fx:?}");
    assert!(screen(&app).contains(ASKING));
}

// ---- the same keys later in pasted text ------------------------------------------------------------------------------------------

#[test]
fn b1039_a_key_of_the_panel_that_comes_later_in_pasted_text_starts_no_run() {
    for (name, k) in [
        ("s", ch('s')),
        ("S", shift('S')),
        ("Enter", key(KeyCode::Enter)),
    ] {
        // As the second key and as the last of four.
        for lead in [1usize, 3] {
            let mut app = suggested(0);
            let before = screen(&app);
            let mut keys = vec![ch('x'); lead];
            keys.push(k);
            let fx = pasted(&mut app, later(), &keys);
            assert_eq!(
                sent(&fx),
                None,
                "{name} behind {lead} pasted letters under the panel"
            );
            assert!(fx.is_empty(), "{name}: {fx:?}");
            assert_eq!(screen(&app), before, "{name}: the paste changed the screen");
        }
    }
    for lead in [1usize, 3] {
        let (mut app, _) = asked(0);
        let before = screen(&app);
        let mut keys = vec![ch('x'); lead];
        keys.push(key(KeyCode::Enter));
        let fx = pasted(&mut app, later(), &keys);
        assert_eq!(
            sent(&fx),
            None,
            "Enter behind {lead} pasted letters while the helper is asked"
        );
        assert!(fx.is_empty(), "{fx:?}");
        assert_eq!(screen(&app), before, "the paste changed the screen");
    }
}

#[test]
fn b1039_keys_that_scroll_to_the_end_of_the_suggestion_with_an_s_right_behind_them_send_nothing() {
    // A suggestion with more rows than the panel at 80x24: `s` sends it only once its last row was on a screen.
    let (typed, _) = words("mine", 900);
    let (sug, last) = words("word", 1_500);
    let mut app = form_with(&typed, 0);
    let id = ask(&mut app);
    screen_at(&app, 80, 24);
    suggest(&mut app, id, &sug);
    let mut text = screen_at(&app, 80, 24);
    assert!(text.contains(PANEL) && !text.contains(&last), "{text}");
    // The page keys come a millisecond apart, each frame is drawn, and the `s` comes a millisecond behind the last of them.
    let t = later();
    let mut n = 0u64;
    while !text.contains(&last) {
        assert!(n < 80, "the end was not reached:\n{text}");
        let fx = term_key(&mut app, key(KeyCode::PageDown), t + ms(n));
        assert!(fx.is_empty(), "{fx:?}");
        assert_eq!(due(&app), None, "a key that scrolls is not held");
        n += 1;
        text = screen_at(&app, 80, 24);
    }
    let mut fx = term_key(&mut app, ch('s'), t + ms(n));
    fx.extend(time(&mut app, t + Duration::from_secs(1)));
    assert_eq!(
        sent(&fx).map(|p| p.len()),
        None,
        "an s right behind the keys that scrolled sent the suggestion"
    );
    assert_eq!(screen_at(&app, 80, 24), text, "the s changed the screen");
    // The last row was on a screen: an `s` typed alone now sends the whole suggestion.
    let fx = alone(&mut app, ch('s'), t + Duration::from_secs(2));
    assert_eq!(sent(&fx), Some(sug));
}

// ---- every field of the form ---------------------------------------------------------------------------------------------------

#[test]
fn b1039_pasted_text_starts_no_run_whichever_field_of_the_form_had_the_keyboard() {
    for (tabs, field) in FIELDS.iter().enumerate() {
        let t = later();
        // Under the panel: a word that begins with s, one that begins with S, and a line break first.
        for (name, keys) in [
            ("s u d o", vec![ch('s'), ch('u'), ch('d'), ch('o')]),
            ("S e n d", vec![shift('S'), ch('e'), ch('n'), ch('d')]),
            ("Enter a b", vec![key(KeyCode::Enter), ch('a'), ch('b')]),
        ] {
            let mut app = suggested(tabs);
            let before = screen(&app);
            let fx = pasted(&mut app, t, &keys);
            assert_eq!(
                sent(&fx),
                None,
                "{name} under the panel, the keyboard on {field}"
            );
            assert!(fx.is_empty(), "{field}, {name}: {fx:?}");
            assert_eq!(
                screen(&app),
                before,
                "{field}, {name}: the paste changed the screen"
            );
        }
        // While the helper is asked.
        let (mut app, _) = asked(tabs);
        let before = screen(&app);
        let fx = pasted(&mut app, t, &[key(KeyCode::Enter), ch('a'), ch('b')]);
        assert_eq!(
            sent(&fx),
            None,
            "Enter a b while the helper is asked, the keyboard on {field}"
        );
        assert!(fx.is_empty(), "{field}: {fx:?}");
        assert_eq!(
            screen(&app),
            before,
            "{field}: the paste changed the screen"
        );
        // Typed alone, each key acts at the end of its window on this field too.
        let mut app = suggested(tabs);
        assert_eq!(
            sent(&alone(&mut app, ch('s'), t)).as_deref(),
            Some(CLEARER),
            "{field}"
        );
        let mut app = suggested(tabs);
        assert_eq!(
            sent(&alone(&mut app, shift('S'), t)).as_deref(),
            Some(CLEARER),
            "{field}"
        );
        let mut app = suggested(tabs);
        assert_eq!(
            sent(&alone(&mut app, key(KeyCode::Enter), t)).as_deref(),
            Some(PROMPT),
            "{field}"
        );
        let (mut app, _) = asked(tabs);
        assert_eq!(
            sent(&alone(&mut app, key(KeyCode::Enter), t)).as_deref(),
            Some(PROMPT),
            "{field}"
        );
    }
}

// ---- what is held ------------------------------------------------------------------------------------------------------------------

#[test]
fn b1039_a_letter_is_held_while_the_form_holds_an_ask_and_the_keys_that_scroll_are_not() {
    let t = later();
    // On the form itself a letter in the Prompt box is text: it is typed when it is read.
    let mut app = form(0);
    let fx = term_key(&mut app, ch('s'), t);
    assert!(fx.is_empty(), "{fx:?}");
    assert_eq!(due(&app), None, "a letter in the Prompt box is not held");
    assert!(
        screen(&app).contains(&format!("{PROMPT}s")),
        "the letter was typed"
    );

    // While the helper is asked and under the panel no letter is text: it is held, whatever the letter.
    for c in ['s', 'x'] {
        let (mut app, _) = asked(0);
        let fx = term_key(&mut app, ch(c), t);
        assert!(fx.is_empty(), "{fx:?}");
        assert_eq!(
            due(&app),
            Some(t + KEY_GAP),
            "{c} while the helper is asked"
        );
        let mut app = suggested(0);
        let fx = term_key(&mut app, ch(c), t);
        assert!(fx.is_empty(), "{fx:?}");
        assert_eq!(due(&app), Some(t + KEY_GAP), "{c} under the panel");
    }
    // Backspace and Delete are no text there either.
    for code in [KeyCode::Backspace, KeyCode::Delete] {
        let mut app = suggested(0);
        term_key(&mut app, key(code), t);
        assert_eq!(due(&app), Some(t + KEY_GAP), "{code:?} under the panel");
        let fx = time(&mut app, t + KEY_GAP);
        assert!(fx.is_empty(), "{fx:?}");
        assert!(
            screen(&app).contains(PROMPT),
            "{code:?} took nothing from the typed text"
        );
    }

    // The arrow keys and the page keys scroll at once: they are never held, and they start nothing.
    let (typed, _) = words("mine", 900);
    let (sug, _) = words("word", 1_500);
    let mut app = form_with(&typed, 0);
    let id = ask(&mut app);
    screen_at(&app, 80, 24);
    suggest(&mut app, id, &sug);
    let top = screen_at(&app, 80, 24);
    let mut at = t;
    for (code, moves) in [
        (KeyCode::Down, true),
        (KeyCode::Up, true),
        (KeyCode::PageDown, true),
        (KeyCode::PageUp, true),
        (KeyCode::Left, false),
        (KeyCode::Right, false),
        (KeyCode::Home, false),
        (KeyCode::End, false),
    ] {
        let was = screen_at(&app, 80, 24);
        at += Duration::from_secs(1);
        let fx = term_key(&mut app, key(code), at);
        assert!(fx.is_empty(), "{code:?}: {fx:?}");
        assert_eq!(due(&app), None, "{code:?} is not held");
        let now = screen_at(&app, 80, 24);
        assert_eq!(now != was, moves, "{code:?} under the panel:\n{now}");
        assert!(now.contains(PANEL), "{code:?}: the panel stays");
    }
    assert_eq!(
        screen_at(&app, 80, 24),
        top,
        "down and up, a page down and up: the first rows again"
    );
}

#[test]
fn b1039_a_paste_event_inside_the_window_of_a_held_key_of_the_panel_starts_nothing() {
    for (name, k) in [
        ("s", ch('s')),
        ("S", shift('S')),
        ("Enter", key(KeyCode::Enter)),
    ] {
        let mut app = suggested(0);
        let before = screen(&app);
        let t = later();
        let mut fx = term_key(&mut app, k, t);
        fx.extend(term_paste(&mut app, "end it soon\n", t + ms(1)));
        fx.extend(time(&mut app, t + Duration::from_secs(1)));
        assert_eq!(sent(&fx), None, "{name} with a paste event right behind it");
        assert!(fx.is_empty(), "{name}: {fx:?}");
        // The start is held as it was typed: the pasted text is in no box.
        assert_eq!(screen(&app), before, "{name}: the paste changed the screen");
        let fx = alone(&mut app, key(KeyCode::Enter), t + Duration::from_secs(2));
        assert_eq!(
            sent(&fx).as_deref(),
            Some(PROMPT),
            "{name}: the typed text as it was"
        );
    }
    let (mut app, _) = asked(0);
    let before = screen(&app);
    let t = later();
    let mut fx = term_key(&mut app, key(KeyCode::Enter), t);
    fx.extend(term_paste(&mut app, "a b\n", t + ms(1)));
    fx.extend(time(&mut app, t + Duration::from_secs(1)));
    assert_eq!(
        sent(&fx),
        None,
        "Enter with a paste event right behind it while the helper is asked"
    );
    assert_eq!(screen(&app), before);
}

#[test]
fn b1039_a_held_key_of_the_panel_starts_nothing_when_the_key_reader_ends() {
    for (name, k) in [
        ("s", ch('s')),
        ("S", shift('S')),
        ("Enter", key(KeyCode::Enter)),
    ] {
        let mut app = suggested(0);
        let t = later();
        let mut fx = term_key(&mut app, k, t);
        assert_eq!(due(&app), Some(t + KEY_GAP), "{name} is held");
        fx.extend(readers_end(&mut app));
        assert_eq!(
            sent(&fx),
            None,
            "{name} was the last key before the terminal went away"
        );
        assert!(fx.is_empty(), "{name}: {fx:?}");
    }
    let (mut app, _) = asked(0);
    let mut fx = term_key(&mut app, key(KeyCode::Enter), later());
    fx.extend(readers_end(&mut app));
    assert_eq!(
        sent(&fx),
        None,
        "Enter while the helper is asked, the last key before the terminal went away"
    );
}

// ---- the keys that decide nothing --------------------------------------------------------------------------------------------------

/// Ctrl and a letter.
fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

/// The form with the keyboard on the Prompt box and how it looks, and then an ask on it: the panel with the suggestion (`panel`
/// true), or the state in which the helper is asked.
fn form_then_ask(panel: bool) -> (App, String) {
    let mut app = form(0);
    let the_form = screen(&app);
    let id = ask(&mut app);
    assert!(screen(&app).contains(ASKING));
    if panel {
        suggest(&mut app, id, CLEARER);
        assert!(screen(&app).contains(PANEL));
    }
    (app, the_form)
}

/// The words for the two states of an ask.
fn state_of(panel: bool) -> &'static str {
    if panel {
        "under the panel"
    } else {
        "while the helper is asked"
    }
}

/// Esc or Ctrl-C (`back`) while the form holds an ask. Typed alone it goes back to the form with the typed text when its window has
/// passed. Inside a burst it does nothing: there it reads the calm flag as Enter and `s` do, the ask stays up, and so the keys
/// behind it in a pasted text never reach the form. Either way it starts nothing.
fn back_key_under_an_ask(name: &str, back: KeyEvent) {
    for panel in [true, false] {
        let state = state_of(panel);
        // Typed alone: the form is back as it was when the window has passed.
        let (mut app, the_form) = form_then_ask(panel);
        let fx = alone(&mut app, back, later());
        assert!(fx.is_empty(), "{name} typed alone {state}: {fx:?}");
        assert_eq!(
            screen(&app),
            the_form,
            "{name} typed alone {state} goes back to the form with the typed text"
        );

        // In pasted text, wherever it stands: nothing starts and the ask stays up as it was.
        let texts: [(&str, Vec<KeyEvent>); 5] = [
            ("behind an s", vec![ch('s'), back]),
            ("behind a line break", vec![key(KeyCode::Enter), back]),
            ("in front of a letter", vec![back, ch('a')]),
            ("in front of a line break", vec![back, key(KeyCode::Enter)]),
            ("between two letters", vec![ch('a'), back, ch('b')]),
        ];
        for (place, keys) in texts {
            let (mut app, the_form) = form_then_ask(panel);
            let before = screen(&app);
            let t = later();
            let fx = pasted(&mut app, t, &keys);
            assert_eq!(
                sent(&fx),
                None,
                "{name} {place}, one millisecond apart, {state}"
            );
            assert!(fx.is_empty(), "{name} {place} {state}: {fx:?}");
            assert_eq!(
                screen(&app),
                before,
                "{name} {place} {state}: the ask stays up as it was"
            );
            // Typed alone afterwards it still goes back, and the form holds the typed text alone.
            let fx = alone(&mut app, back, t + Duration::from_secs(2));
            assert!(
                fx.is_empty(),
                "{name} typed alone behind the pasted text {state}: {fx:?}"
            );
            assert_eq!(
                screen(&app),
                the_form,
                "{name} typed alone behind the pasted text {state}"
            );
        }

        // A paste event inside the window of the held key, and the key again inside the quiet time behind that paste event.
        let (mut app, _) = form_then_ask(panel);
        let before = screen(&app);
        let t = later();
        let mut fx = term_key(&mut app, back, t);
        fx.extend(term_paste(&mut app, "some words\n", t + ms(1)));
        fx.extend(term_key(&mut app, back, t + ms(100)));
        fx.extend(time(&mut app, t + Duration::from_secs(1)));
        assert!(fx.is_empty(), "{name} around a paste event {state}: {fx:?}");
        assert_eq!(
            screen(&app),
            before,
            "{name} around a paste event {state}: the ask stays up as it was"
        );
        // The key reader ends while the key is held: the terminal is gone, and the key does nothing.
        let t = t + Duration::from_secs(2);
        let mut fx = term_key(&mut app, back, t);
        assert_eq!(due(&app), Some(t + KEY_GAP), "{name} is held {state}");
        fx.extend(readers_end(&mut app));
        assert!(
            fx.is_empty(),
            "{name} when the key reader ends {state}: {fx:?}"
        );
        assert_eq!(
            screen(&app),
            before,
            "{name} when the key reader ends {state}: the ask stays up as it was"
        );
    }
}

// The two tests below keep the names they had before the fix round of this item, when an Esc or a Ctrl-C of pasted text still went
// back to the form. They hold what the keys do now: back to the form typed alone, nothing inside a burst.

#[test]
fn b1039_esc_goes_back_to_the_form_typed_alone_or_in_pasted_text_and_starts_nothing() {
    back_key_under_an_ask("Esc", key(KeyCode::Esc));
}

#[test]
fn b1039_ctrl_c_goes_back_to_the_form_typed_alone_or_in_pasted_text_and_starts_nothing() {
    back_key_under_an_ask("Ctrl-C", ctrl('c'));
}

/// The window of Esc and of Ctrl-C under an ask is the gap of the burst rule, with no number of its own. A key read one millisecond
/// before the gap has passed makes it a key of a burst, which does nothing. A key read when the gap has passed finds it typed alone:
/// it goes back first, and the letter behind it is typed into the form.
#[test]
fn b1039_a_key_behind_an_esc_or_a_ctrl_c_holds_it_only_inside_the_gap_of_a_burst() {
    for (name, back) in [("Esc", key(KeyCode::Esc)), ("Ctrl-C", ctrl('c'))] {
        for panel in [true, false] {
            let state = state_of(panel);
            let (mut app, _) = form_then_ask(panel);
            let before = screen(&app);
            let t = later();
            let mut fx = term_key(&mut app, back, t);
            fx.extend(term_key(&mut app, ch('a'), t + KEY_GAP - ms(1)));
            fx.extend(time(&mut app, t + Duration::from_secs(1)));
            assert!(fx.is_empty(), "{name} {state}: {fx:?}");
            assert_eq!(
                screen(&app),
                before,
                "{name} with a letter one millisecond inside the gap {state}: the ask stays up as it was"
            );

            let (mut app, the_form) = form_then_ask(panel);
            let t = later();
            let mut fx = term_key(&mut app, back, t);
            fx.extend(term_key(&mut app, ch('a'), t + KEY_GAP));
            fx.extend(time(&mut app, t + Duration::from_secs(1)));
            assert!(fx.is_empty(), "{name} {state}: {fx:?}");
            let text = screen(&app);
            assert!(
                !text.contains(PANEL) && !text.contains(ASKING),
                "{name} with a letter at the end of the gap {state} did not go back:\n{text}"
            );
            assert!(
                text.contains(&format!("{PROMPT}a")),
                "the letter behind {name} is typed into the form {state}:\n{text}"
            );
            assert_ne!(text, the_form, "the letter is in the Prompt box");
        }
    }
}

// ---- a press of the pointer is no key of a burst -----------------------------------------------------------------------------------

#[test]
fn b1039_a_press_on_the_words_of_the_keys_line_right_behind_pasted_text_is_that_key() {
    let t = later();
    let pasted_text = [ch('s'), ch('u'), ch('d'), ch('o'), key(KeyCode::Enter)];
    // The press comes with no pasted text before it, one millisecond behind the last pasted key, and three seconds behind it.
    let presses = [
        ("no pasted text before it", None),
        (
            "one millisecond behind pasted text",
            Some(ms(pasted_text.len() as u64)),
        ),
        (
            "three seconds behind pasted text",
            Some(Duration::from_secs(3)),
        ),
    ];
    // Under the panel: the words of `s` send the suggestion, the words of Enter the typed text.
    for (words, wanted) in [
        ("s send the suggestion", CLEARER),
        ("Enter send yours", PROMPT),
    ] {
        for (when, behind) in presses {
            let mut app = suggested(0);
            let mut at = t;
            if let Some(gap) = behind {
                let fx = pasted(&mut app, t, &pasted_text);
                assert!(fx.is_empty(), "{fx:?}");
                at = t + gap;
            }
            let panel = screen(&app);
            let (x, y) = place(&panel, words);
            let fx = click(&mut app, x, y, at);
            assert_eq!(
                sent(&fx).as_deref(),
                Some(wanted),
                "a press on {words:?}, {when}"
            );
        }
    }
    // While the helper is asked.
    for (when, behind) in presses {
        let (mut app, _) = asked(0);
        let mut at = t;
        if let Some(gap) = behind {
            let fx = pasted(&mut app, t, &pasted_text);
            assert!(fx.is_empty(), "{fx:?}");
            at = t + gap;
        }
        let asking = screen(&app);
        let (x, y) = place(&asking, "Enter send yours now");
        let fx = click(&mut app, x, y, at);
        assert_eq!(
            sent(&fx).as_deref(),
            Some(PROMPT),
            "a press on the words of Enter, {when}"
        );
    }
}

// ---- a whole pasted paragraph ------------------------------------------------------------------------------------------------------

/// The keys a terminal without bracketed paste sends for `text`: a capital letter comes with Shift, a line feed is Enter.
fn keys_of(text: &str) -> Vec<KeyEvent> {
    text.chars()
        .map(|c| match c {
            '\n' => key(KeyCode::Enter),
            c if c.is_ascii_uppercase() => shift(c),
            c => ch(c),
        })
        .collect()
}

#[test]
fn b1039_a_pasted_paragraph_changes_nothing_under_the_panel_or_while_the_helper_is_asked() {
    let paragraph = keys_of("ship it soon\nSee the notes of the last run\nsend the rest later\n");
    // Under the panel.
    let mut app = form(0);
    let the_form = screen(&app);
    let id = ask(&mut app);
    screen(&app);
    suggest(&mut app, id, CLEARER);
    let before = screen(&app);
    let t = later();
    let fx = pasted(&mut app, t, &paragraph);
    assert_eq!(
        sent(&fx),
        None,
        "a pasted paragraph started a run from the panel"
    );
    assert!(fx.is_empty(), "{fx:?}");
    assert_eq!(
        screen(&app),
        before,
        "the paragraph changed the screen under the panel"
    );
    // Back on the form nothing of the paragraph is in a box.
    let fx = alone(&mut app, key(KeyCode::Esc), t + Duration::from_secs(2));
    assert!(fx.is_empty(), "{fx:?}");
    assert_eq!(
        screen(&app),
        the_form,
        "the form is as it was before the ask"
    );

    // While the helper is asked.
    let (mut app, _) = asked(0);
    let before = screen(&app);
    let fx = pasted(&mut app, later(), &paragraph);
    assert_eq!(
        sent(&fx),
        None,
        "a pasted paragraph started a run while the helper was asked"
    );
    assert!(fx.is_empty(), "{fx:?}");
    assert_eq!(
        screen(&app),
        before,
        "the paragraph changed the screen while the helper was asked"
    );
}

// ---- an Esc or a Ctrl-C in pasted text, with keys behind it ------------------------------------------------------------------------

/// The asks of the helper among `effects`: the id and the prompt of each.
fn asks_of(effects: &[Effect]) -> Vec<(u64, String)> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::PromptHelp { id, prompt, .. } => Some((*id, prompt.clone())),
            _ => None,
        })
        .collect()
}

/// One pasted text on `app`: `keys` one millisecond apart and the time behind them, and then, for every ask of the helper the text
/// made, the helper's `answer`. `None` when the text asked nothing and started nothing; else what it did, in words.
fn chain(name: &str, app: &mut App, keys: &[KeyEvent], answer: &HelpAnswer) -> Option<String> {
    let fx = pasted(app, later(), keys);
    let asks = asks_of(&fx);
    let mut started = sent(&fx);
    for (id, _) in &asks {
        let more = app.update(Msg::PromptHelp {
            id: *id,
            answer: answer.clone(),
        });
        if started.is_none() {
            started = sent(&more);
        }
    }
    if asks.is_empty() && started.is_none() {
        println!("B1039 CHAIN {name}: nothing asked, nothing started");
        return None;
    }
    let line = format!(
        "{name}: the pasted text asked the helper {} time(s); the run started with the prompt {started:?}",
        asks.len()
    );
    println!("B1039 CHAIN {line}");
    Some(line)
}

/// The four pasted texts of a case: under the panel and while the helper is asked, with the keyboard on the Prompt box (where a
/// Ctrl-S comes behind) and on Submit (where a line break comes behind). `front` stands in front of each.
fn texts_behind(front_name: &str, front: KeyEvent) -> [(String, App, Vec<KeyEvent>); 4] {
    [
        (
            format!("under the panel, {front_name} a b Ctrl-S"),
            suggested(0),
            vec![front, ch('a'), ch('b'), ctrl('s')],
        ),
        (
            format!("under the panel with the keyboard on Submit, {front_name} then a line break"),
            suggested(6),
            vec![front, key(KeyCode::Enter)],
        ),
        (
            format!("while the helper is asked, {front_name} Ctrl-S"),
            asked(0).0,
            vec![front, ctrl('s')],
        ),
        (
            format!(
                "while the helper is asked with the keyboard on Submit, {front_name} then a line break"
            ),
            asked(6).0,
            vec![front, key(KeyCode::Enter)],
        ),
    ]
}

/// Pasted text that holds an Esc key or a Ctrl-C byte with keys behind it. While the form holds an ask, Esc and Ctrl-C read the calm
/// flag as Enter and `s` do: inside a burst they do nothing, so the ask stays up, the keys behind them never reach the form, the
/// helper is not asked again and no run starts. Before, each of these sixteen texts dropped the ask; its Ctrl-S, or its line break
/// on Submit, then asked the helper again from the form, and the run started when the helper had nothing to add or its call
/// failed, with no key typed by a person.
#[test]
fn b1039_pasted_text_that_holds_an_esc_or_a_ctrl_c_asks_nothing_and_starts_no_run() {
    let mut found = Vec::new();
    let mut cases = 0;
    for (back_name, back) in [("Esc", key(KeyCode::Esc)), ("Ctrl-C", ctrl('c'))] {
        for (answer_name, answer) in [
            ("the helper has nothing to add", HelpAnswer::Nothing),
            ("the helper's call fails", HelpAnswer::Failed),
        ] {
            for (name, mut app, keys) in texts_behind(back_name, back) {
                cases += 1;
                let name = format!("{name}, then {answer_name}");
                let before = screen(&app);
                let did = chain(&name, &mut app, &keys, &answer);
                if did.is_none() {
                    // The ask is up as it was, and the form behind it holds the typed text alone: Enter typed alone starts the run
                    // with it.
                    if screen(&app) != before {
                        found.push(format!("{name}: the pasted text changed the screen"));
                    }
                    let fx = alone(
                        &mut app,
                        key(KeyCode::Enter),
                        later() + Duration::from_secs(5),
                    );
                    if sent(&fx).as_deref() != Some(PROMPT) {
                        found.push(format!(
                            "{name}: Enter typed alone behind the pasted text did {fx:?}"
                        ));
                    }
                }
                found.extend(did);
            }
        }
    }
    assert_eq!(cases, 16);
    assert!(
        found.is_empty(),
        "pasted text asked the helper, started a run or changed the form in {} of 16 cases:\n{}",
        found.len(),
        found.join("\n")
    );
}

/// The control of the sixteen: the same texts with a letter in the place of the Esc or the Ctrl-C ask nothing and start nothing, as
/// they did before Esc and Ctrl-C read the calm flag.
#[test]
fn b1039_the_same_pasted_texts_without_the_esc_or_the_ctrl_c_ask_nothing_and_start_nothing() {
    let mut found = Vec::new();
    for (name, mut app, keys) in texts_behind("x", ch('x')) {
        let before = screen(&app);
        found.extend(chain(&name, &mut app, &keys, &HelpAnswer::Nothing));
        if screen(&app) != before {
            found.push(format!("{name}: the pasted text changed the screen"));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

// ---- the plain form, without an ask: read, not changed ------------------------------------------------------------------------------

/// The New run form WITHOUT an ask of the helper, as it is. A Ctrl-S, or a line break on Submit, that comes LATER in pasted text
/// still acts there: the form's start refuses only a key that began a burst (the stated limit of the first-key rule). With prompt
/// help on it asks the helper, and the run starts when the helper has nothing to add. A Ctrl-C in front of the text changes that
/// little: it empties the box that has the keyboard, so the helper is asked about the letters behind it alone; on Submit it only
/// warns that text is unsent. An Esc in front leaves the form for the Runs screen, so the keys behind it never reach the form's
/// start. Nothing of this is changed here: the test shows the path as it is, and fails when the path is closed or moves.
#[test]
fn b1039_on_the_plain_form_a_later_ctrl_s_of_pasted_text_still_asks_the_helper_with_or_without_a_ctrl_c_before_it()
 {
    let prompts =
        |fx: &[Effect]| -> Vec<String> { asks_of(fx).into_iter().map(|(_, p)| p).collect() };

    // No Ctrl-C: the letters are typed into the Prompt box, and the Ctrl-S behind them asks the helper about all of it.
    let mut app = form(0);
    let fx = pasted(&mut app, later(), &[ch('a'), ch('b'), ctrl('s')]);
    assert_eq!(prompts(&fx), [format!("{PROMPT}ab")], "{fx:?}");
    assert_eq!(
        sent(&fx),
        None,
        "nothing starts before the helper has answered"
    );

    // A Ctrl-C in front: the box is emptied first, and the Ctrl-S asks the helper about the letters behind it. The helper has
    // nothing to add: the run starts with them and no further key.
    let mut app = form(0);
    let fx = pasted(&mut app, later(), &[ctrl('c'), ch('a'), ch('b'), ctrl('s')]);
    assert_eq!(prompts(&fx), ["ab".to_string()], "{fx:?}");
    let (id, _) = asks_of(&fx)[0].clone();
    let more = app.update(Msg::PromptHelp {
        id,
        answer: HelpAnswer::Nothing,
    });
    assert_eq!(sent(&more).as_deref(), Some("ab"), "{more:?}");

    // The keyboard on Submit: a letter, or a Ctrl-C, and then a line break. The line break asks the helper about the typed text.
    for (name, front) in [("x", ch('x')), ("Ctrl-C", ctrl('c'))] {
        let mut app = form(6);
        let fx = pasted(&mut app, later(), &[front, key(KeyCode::Enter)]);
        assert_eq!(
            prompts(&fx),
            [PROMPT.to_string()],
            "{name} then a line break on Submit: {fx:?}"
        );
    }

    // An Esc in front: the form is left for the Runs screen inside a burst too, and the keys behind it are keys of that screen
    // (the `s` of the Ctrl-S opens Settings there). They ask nothing and start nothing.
    let mut app = form(0);
    let fx = pasted(
        &mut app,
        later(),
        &[key(KeyCode::Esc), ch('a'), ch('b'), ctrl('s')],
    );
    assert_eq!(
        app.screen(),
        Screen::Settings,
        "Esc left the form, and the keys behind it went to the Runs screen"
    );
    assert!(prompts(&fx).is_empty(), "{fx:?}");
    assert_eq!(sent(&fx), None, "{fx:?}");
    // The Esc alone, with one letter behind it that is no key of the Runs screen: the Runs screen.
    let mut app = form(0);
    let fx = pasted(&mut app, later(), &[key(KeyCode::Esc), ch('x')]);
    assert_eq!(
        app.screen(),
        Screen::Runs,
        "Esc leaves the form inside a burst too"
    );
    assert!(fx.is_empty(), "{fx:?}");
}
