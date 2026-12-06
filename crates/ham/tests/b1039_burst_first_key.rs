//! The first key of a burst is not a calm key. A terminal without bracketed paste delivers a pasted text as keys, and the first
//! of them cannot be told from a typed key at the instant it is read. So a key the terminal sent that could agree, send or confirm is
//! held for the burst window (`ham::tui::burst::KEY_GAP`): a key or a paste event read inside the window makes it the first key of a
//! burst, which decides nothing; else it acts when the window has passed. Keys that only move or type are never held.
//!
//! The tests give the app the keys through the entry the event loop uses, with instants of their own (no test waits for a clock), and
//! drive the loop itself with stamped events. The question about provider data sharing against the account stand-in is in
//! `b814_sharing_switch.rs`.
#![allow(clippy::unwrap_used)]

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ham::api::{Api, Retry};
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::burst::{AFTER_BURST, Burst, KEY_GAP};
use ham::tui::ext::Job;
use ham::tui::keys::Mode;
use ham::tui::{App, DirectSettings, Effect, Msg, Screen, SharingAsk, Submit};
use ham_core::command::{Command, DirectArgs, parse};
use harness_protocol::api::v1::EventsPage;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use ratatui::Terminal;
use ratatui::backend::{Backend, ClearType, TestBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

const RUN: &str = "01K6A0000000000000000000R1";
const REQ: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
const OPENED: &str = "2026-10-15T13:41:07Z";
const EXPIRES: &str = "2026-10-15T14:11:07Z";
const FABLE: &str = "global.anthropic.claude-fable-5-2";
const QUESTION: &str = "Claude Fable 5.2 needs provider data sharing for this run. Agree?";
/// The words of the question that stand nowhere else on the form (a row of the model list also says that the model needs sharing).
const ASKS: &str = "for this run. Agree?";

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

// ---- helpers ---------------------------------------------------------------------------------------------------------------------

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn with(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, mods)
}

fn ch(c: char) -> KeyEvent {
    key(KeyCode::Char(c))
}

fn ctrl(c: char) -> KeyEvent {
    with(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// An instant for the first timed key of a test: far behind every untimed key, so no rule that counts from an earlier key stands in
/// the way.
fn later() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

fn press(app: &mut App, code: KeyCode) -> Vec<Effect> {
    app.handle_key(key(code))
}

fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        let effects = press(app, KeyCode::Char(c));
        assert!(effects.is_empty(), "typing {c:?} caused {effects:?}");
    }
}

fn text_of(t: &Terminal<TestBackend>) -> String {
    let buf = t.backend().buffer().clone();
    let area = buf.area;
    let mut out = String::new();
    for y in 0..area.height {
        let mut line = String::new();
        for x in 0..area.width {
            line.push_str(buf[(x, y)].symbol());
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn screen(app: &App) -> String {
    let mut t = Terminal::new(TestBackend::new(120, 40)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    text_of(&t)
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn submits(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|e| {
            matches!(
                e,
                Effect::SubmitDirect { .. }
                    | Effect::SubmitDirectOn { .. }
                    | Effect::SubmitAgreed { .. }
            )
        })
        .count()
}

fn resumes(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|e| matches!(e, Effect::Ext(Job::ResumeRuns { .. })))
        .count()
}

/// The New run form with the prompt `build x` and the target `--s3-only`; the keyboard is in the Prompt box.
fn form() -> App {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    type_text(&mut app, "build x");
    press(&mut app, KeyCode::Tab); // Target
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Right); // --s3-only
    press(&mut app, KeyCode::BackTab); // Prompt
    app
}

/// The form with the keyboard on its Submit field.
fn form_on_submit() -> App {
    let mut app = form();
    press(&mut app, KeyCode::BackTab); // Prompt -> Submit (the fields go round)
    assert!(screen(&app).contains("▶ [ Submit ]"), "{}", screen(&app));
    app
}

fn start_args() -> DirectArgs {
    let words: Vec<String> = [
        "--prompt",
        "build x",
        "--s3-only",
        "--no-rules",
        "--direct",
        "--model",
        FABLE,
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    match parse(&words).unwrap().command {
        Command::StartDirect(a) => a,
        other => panic!("not a start: {other:?}"),
    }
}

/// The form with the question about provider data sharing up, as the answer of a start puts it there.
fn form_asked() -> App {
    let mut app = form();
    app.update(Msg::SharingAsk(Box::new(SharingAsk {
        args: start_args(),
        nonce: "n-0".into(),
        backend: None,
        model: "Claude Fable 5.2".into(),
        id: FABLE.into(),
        question: QUESTION.into(),
        shown: ham_core::sharing::Shown {
            region: "us-east-1".into(),
            account: Some("111122223333".into()),
            plan: ham_core::sharing::Plan::Switch {
                account: "111122223333".into(),
                from: "default".into(),
            },
        },
    })));
    assert!(asks(&app), "{}", screen(&app));
    app
}

/// The question about provider data sharing is on the screen.
fn asks(app: &App) -> bool {
    flat(&screen(app)).contains(ASKS)
}

fn dashboard() -> App {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.open_run(RUN);
    assert_eq!(app.screen(), Screen::Dashboard);
    assert_eq!(app.mode(), Mode::Browse);
    app
}

thread_local! {
    static SEEN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn handled(_: &mut App, line: &str) -> Submit {
    SEEN.with(|s| s.borrow_mut().push(line.to_string()));
    Submit::Handled(vec![Effect::LoadRuns])
}

fn seen() -> Vec<String> {
    SEEN.with(|s| s.borrow().clone())
}

/// The message box of a run with `text` typed, and a sink that keeps every line the box sends.
fn message_box(text: &str) -> App {
    SEEN.with(|s| s.borrow_mut().clear());
    let mut app = dashboard();
    press(&mut app, KeyCode::Char('i'));
    assert_eq!(app.mode(), Mode::Typing);
    app.set_command_sink(handled);
    type_text(&mut app, text);
    app
}

fn run_row(id: &str, status: &str) -> Value {
    json!({
        "runId": id, "status": status, "phase": "delivering", "target": {"mode": "s3-only"},
        "createdAt": "2026-10-15T13:00:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test"
    })
}

fn paused_row(id: &str) -> Value {
    let mut v = run_row(id, "paused");
    v["statusReason"] = json!("total_time: the run used the total time it was given");
    v["resumeMode"] = json!("follow_up");
    v["session"] = json!(3);
    v
}

/// The Runs screen with one paused run.
fn runs_with_a_paused_run() -> App {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    let runs: Vec<harness_protocol::api::v1::RunSummary> =
        serde_json::from_value(json!([paused_row(RUN)])).unwrap();
    app.update(Msg::Runs(Ok(runs)));
    assert_eq!(app.screen(), Screen::Runs);
    app
}

fn harness(n: u32, t: EventType, v: Value) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: format!("01K6A00000000000000000{n:04}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: 0,
        ts: OPENED.into(),
        event_type: t,
        authority: Authority::Harness,
        payload: Payload::Inline { value: v },
    }
}

fn question() -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: REQ.into(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: Some("direct".into()),
        seq: 0,
        ts: OPENED.into(),
        event_type: EventType::TurnProgress,
        authority: Authority::Agent,
        payload: Payload::Inline {
            value: json!({
                "turn": 1, "kind": "needs-input",
                "text": "Needs your input: Cline stopped its own prompt (ham say, ham new-session or ham finish)",
                "requestId": REQ, "n": 1, "reason": "engine_stop", "title": "Cline stopped its own prompt",
                "stopOutcome": "stopped_engine_cancelled",
                "evidence": {"attempts": 2, "toolCalls": 41, "filesChanged": 3, "identicalCalls": 5, "failedTurns": null,
                             "lastError": "x", "runS": 412, "sessions": 1},
                "lastMessage": "I will keep polling.", "files": [], "filesTotal": 0, "blocking": true,
                "options": ["continue_with_prompt", "new_session_with_prompt", "try_model", "finish"],
                "models": [], "recommended": null, "canContinue": true, "waitS": 1800, "expiresAt": EXPIRES
            }),
        },
    }
}

/// A run screen in browse mode whose run waits for an answer.
fn waiting() -> App {
    let mut app = dashboard();
    let events = vec![
        harness(
            1,
            EventType::RunCreated,
            json!({"target": {"mode": "s3-only"}}),
        ),
        harness(
            2,
            EventType::SessionStarted,
            json!({"agentId": "direct", "engine": "cline", "modelId": ham_core::models::DEFAULT_MODEL_ID}),
        ),
        harness(
            3,
            EventType::GoalStatus,
            json!({"status": "active", "phase": "green"}),
        ),
        question(),
    ];
    let mut by_shard: BTreeMap<u8, Vec<Envelope>> = BTreeMap::new();
    for e in events {
        let s = harness_protocol::store::event_shard(e.authority, e.agent_id.as_deref());
        by_shard.entry(s).or_default().push(e);
    }
    app.update(Msg::Pages(Ok(by_shard
        .into_iter()
        .map(|(s, events)| {
            let next_after = events.last().map(|e| e.event_id.clone());
            (s, EventsPage { events, next_after })
        })
        .collect())));
    app
}

/// The answer screen (`p` on a run that waits) with `text` typed.
fn answer_screen(text: &str) -> App {
    let mut app = waiting();
    press(&mut app, KeyCode::Char('p'));
    assert_eq!(app.screen(), Screen::Reply, "{}", screen(&app));
    type_text(&mut app, text);
    app
}

/// `first` read at `at`, then the letters `a` and `b` one millisecond apart: every effect of the three keys and of the time after them.
fn burst_from(app: &mut App, first: KeyEvent, at: Instant) -> Vec<Effect> {
    let mut effects = term_key(app, first, at);
    effects.extend(term_key(app, ch('a'), at + ms(1)));
    effects.extend(term_key(app, ch('b'), at + ms(2)));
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
        "the loop wakes at the end of the window"
    );
    assert_eq!(
        KEY_GAP,
        ms(30),
        "the hold of a key typed alone is the gap of the burst rule"
    );
    let early = time(app, at + KEY_GAP - ms(1));
    assert!(
        early.is_empty(),
        "{first:?} acted one millisecond early: {early:?}"
    );
    assert_eq!(due(app), Some(at + KEY_GAP));
    let effects = time(app, at + KEY_GAP);
    assert_eq!(due(app), None, "the key was handled");
    effects
}

// ---- the rule ------------------------------------------------------------------------------------------------------------------

#[test]
fn b1039_the_hold_is_the_gap_that_makes_two_keys_a_burst() {
    use ham::tui::burst::{follows_inside, held_until};
    let t = later();
    assert_eq!(KEY_GAP, ms(30));
    assert_eq!(held_until(t), t + KEY_GAP);
    assert!(follows_inside(t, t));
    assert!(follows_inside(t, t + ms(1)));
    assert!(follows_inside(t, t + ms(29)));
    assert!(!follows_inside(t, t + ms(30)));
    assert!(!follows_inside(t, t + ms(31)));
    // An instant that is not later counts as inside: the clock of two readers is never trusted to refuse a burst.
    assert!(follows_inside(t + ms(5), t));
}

#[test]
fn b1039_the_look_at_a_key_answers_what_the_count_of_it_answers() {
    let t = later();
    // (the keys counted before, the key looked at)
    let cases: [(&[u64], u64); 7] = [
        (&[], 0),
        (&[0], 29),
        (&[0], 30),
        (&[0, 1], 150),
        (&[0, 1], 151),
        (&[0, 100], 129),
        (&[0, 100], 130),
    ];
    for (before, at) in cases {
        let mut b = Burst::new();
        for k in before {
            b.key(t + ms(*k));
        }
        let looked = b.would_be_calm(t + ms(at));
        let again = b.would_be_calm(t + ms(at));
        assert_eq!(looked, again, "a look counts nothing ({before:?}, {at})");
        assert_eq!(
            looked,
            b.key(t + ms(at)),
            "keys at {before:?}, then one at {at} ms"
        );
    }
    // The quiet time after a paste event.
    let mut b = Burst::new();
    b.paste(t);
    assert!(!b.would_be_calm(t + AFTER_BURST - ms(1)));
    assert!(b.would_be_calm(t + AFTER_BURST));
}

// ---- the check's orders: a burst that begins with a key that agrees or sends ---------------------------------------------------

#[test]
fn b1039_y_e_s_one_millisecond_apart_agrees_to_nothing() {
    let mut app = form_asked();
    let t = later();
    let mut per = Vec::new();
    for (i, c) in "yes".chars().enumerate() {
        per.push(term_key(&mut app, ch(c), t + ms(i as u64)).len());
    }
    per.push(time(&mut app, t + Duration::from_secs(1)).len());
    println!(
        "B1039 TRIGGER PRESENT: y e s one millisecond apart on the sharing question: effects per key and after {per:?}"
    );
    assert_eq!(per, [0, 0, 0, 0], "the first y of a burst agreed");
    assert!(asks(&app), "the question is still up:\n{}", screen(&app));
}

#[test]
fn b1039_enter_a_b_on_the_submit_field_starts_no_run() {
    let mut app = form_on_submit();
    let effects = burst_from(&mut app, key(KeyCode::Enter), later());
    println!(
        "B1039 TRIGGER PRESENT: Enter a b on the Submit field: {} start(s)",
        submits(&effects)
    );
    assert!(
        effects.is_empty(),
        "the Enter that began a burst started a run: {effects:?}"
    );
    assert!(!screen(&app).contains("submitting"), "{}", screen(&app));
}

#[test]
fn b1039_ctrl_s_a_b_on_the_form_starts_no_run() {
    for mut app in [form(), form_on_submit()] {
        let effects = burst_from(&mut app, ctrl('s'), later());
        println!(
            "B1039 TRIGGER PRESENT: Ctrl-S a b on the form: {} start(s)",
            submits(&effects)
        );
        assert!(
            effects.is_empty(),
            "the Ctrl-S that began a burst started a run: {effects:?}"
        );
    }
}

#[test]
fn b1039_enter_a_b_in_the_message_box_sends_nothing_and_keeps_the_text() {
    let mut app = message_box("hi");
    let effects = burst_from(&mut app, key(KeyCode::Enter), later());
    println!(
        "B1039 TRIGGER PRESENT: Enter a b in the message box: sent {:?}",
        seen()
    );
    assert!(effects.is_empty(), "{effects:?}");
    assert!(
        seen().is_empty(),
        "the Enter that began a burst sent {:?}",
        seen()
    );
    // The Enter is a line break, as every Enter inside a burst is.
    assert_eq!(app.chat_text().as_deref(), Some("hi\nab"));
}

#[test]
fn b1039_a_burst_that_begins_with_alt_enter_sends_nothing() {
    let mut app = message_box("hi");
    let effects = burst_from(&mut app, with(KeyCode::Enter, KeyModifiers::ALT), later());
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(app.chat_text().as_deref(), Some("hi\nab"));
    // Typed alone it sends the box as chat.
    let mut app = message_box("hi");
    let sent = alone(&mut app, with(KeyCode::Enter, KeyModifiers::ALT), later());
    assert!(!sent.is_empty(), "Alt-Enter typed alone sends the box");
}

#[test]
fn b1039_a_burst_that_begins_with_the_answer_to_the_resume_question_starts_nothing() {
    for answer in [key(KeyCode::Enter), ch('R')] {
        let mut app = runs_with_a_paused_run();
        press(&mut app, KeyCode::Char('R'));
        assert!(
            flat(&screen(&app)).contains("Resume 1 run"),
            "{}",
            screen(&app)
        );
        let t = later();
        let mut effects = term_key(&mut app, answer, t);
        effects.extend(term_key(&mut app, ch('j'), t + ms(1)));
        effects.extend(term_key(&mut app, ch('j'), t + ms(2)));
        effects.extend(time(&mut app, t + Duration::from_secs(1)));
        println!(
            "B1039 TRIGGER PRESENT: {answer:?} j j on the question of R: {} resume(s)",
            resumes(&effects)
        );
        assert_eq!(resumes(&effects), 0, "{effects:?}");
        // Typed alone it starts the follow-up run.
        let mut app = runs_with_a_paused_run();
        press(&mut app, KeyCode::Char('R'));
        let started = alone(&mut app, answer, later());
        assert_eq!(resumes(&started), 1, "{started:?}");
    }
}

#[test]
fn b1039_a_burst_that_begins_with_the_enter_of_a_preview_runs_nothing() {
    let preview = || {
        let mut app = dashboard();
        press(&mut app, KeyCode::Char('i'));
        type_text(&mut app, "/cancel");
        let first = press(&mut app, KeyCode::Enter);
        assert!(
            first.is_empty(),
            "the first Enter only shows the preview: {first:?}"
        );
        assert!(app.take_flush(), "a preview was armed");
        app
    };
    let mut app = preview();
    let effects = burst_from(&mut app, key(KeyCode::Enter), later());
    println!(
        "B1039 TRIGGER PRESENT: Enter a b on the preview of /cancel: {} effect(s)",
        effects.len()
    );
    assert!(
        effects.is_empty(),
        "the Enter that began a burst ran the command: {effects:?}"
    );
    let mut app = preview();
    let ran = alone(&mut app, key(KeyCode::Enter), later());
    assert!(
        !ran.is_empty(),
        "the second Enter typed alone runs the previewed command"
    );
}

#[test]
fn b1039_a_burst_that_begins_with_ctrl_s_on_the_answer_screen_sends_nothing() {
    let mut app = answer_screen("use the other API");
    let effects = burst_from(&mut app, ctrl('s'), later());
    println!(
        "B1039 TRIGGER PRESENT: Ctrl-S a b on the answer screen: {} effect(s)",
        effects.len()
    );
    assert!(
        effects.is_empty(),
        "the Ctrl-S that began a burst sent the answer: {effects:?}"
    );
    assert_eq!(app.screen(), Screen::Reply);
    let mut app = answer_screen("use the other API");
    let sent = alone(&mut app, ctrl('s'), later());
    assert!(!sent.is_empty(), "Ctrl-S typed alone sends the answer");
}

// ---- the honest keys: typed alone, a key acts, and no later than the window's end ----------------------------------------------

#[test]
fn b1039_a_single_y_agrees_when_the_window_has_passed_and_not_before() {
    let mut app = form_asked();
    let effects = alone(&mut app, ch('y'), later());
    assert!(
        matches!(effects.as_slice(), [Effect::SubmitAgreed { .. }]),
        "a y typed alone agrees: {effects:?}"
    );
    assert!(!asks(&app));
}

#[test]
fn b1039_a_single_enter_on_submit_and_a_single_ctrl_s_start_the_run_at_the_bound() {
    let mut app = form_on_submit();
    let effects = alone(&mut app, key(KeyCode::Enter), later());
    assert!(
        matches!(effects.as_slice(), [Effect::SubmitDirect { .. }]),
        "{effects:?}"
    );
    for mut app in [form(), form_on_submit()] {
        let effects = alone(&mut app, ctrl('s'), later());
        assert!(
            matches!(effects.as_slice(), [Effect::SubmitDirect { .. }]),
            "{effects:?}"
        );
    }
}

#[test]
fn b1039_a_single_enter_sends_the_message_box_at_the_bound() {
    let mut app = message_box("hi");
    let effects = alone(&mut app, key(KeyCode::Enter), later());
    assert_eq!(effects, vec![Effect::LoadRuns]);
    assert_eq!(seen(), ["hi"]);
    assert_eq!(app.chat_text().as_deref(), Some(""));
}

// ---- the edges -----------------------------------------------------------------------------------------------------------------

#[test]
fn b1039_a_second_key_at_29_ms_makes_a_burst_and_at_30_ms_it_does_not() {
    let t = later();
    let mut app = message_box("hi");
    assert!(term_key(&mut app, key(KeyCode::Enter), t).is_empty());
    let second = term_key(&mut app, ch('a'), t + ms(29));
    assert!(second.is_empty(), "{second:?}");
    assert!(
        seen().is_empty(),
        "a key 29 ms behind the Enter makes it the first key of a burst"
    );
    assert_eq!(app.chat_text().as_deref(), Some("hi\na"));
    assert_eq!(due(&app), None);

    let mut app = message_box("hi");
    assert!(term_key(&mut app, key(KeyCode::Enter), t).is_empty());
    // The loop did not get to the key before the next one came: the Enter still acts first, as a calm key.
    let second = term_key(&mut app, ch('a'), t + ms(30));
    assert_eq!(
        second,
        vec![Effect::LoadRuns],
        "a key 30 ms behind the Enter is a key of its own"
    );
    assert_eq!(seen(), ["hi"]);
    assert_eq!(app.chat_text().as_deref(), Some("a"));
}

#[test]
fn b1039_a_second_deciding_key_after_the_window_is_a_key_of_its_own() {
    let t = later();
    let mut app = message_box("hi");
    assert!(term_key(&mut app, key(KeyCode::Enter), t).is_empty());
    let second = term_key(&mut app, key(KeyCode::Enter), t + ms(200));
    assert_eq!(second, vec![Effect::LoadRuns], "the first Enter acts");
    assert_eq!(seen(), ["hi"]);
    assert_eq!(
        due(&app),
        Some(t + ms(200) + KEY_GAP),
        "the second Enter waits out its own window"
    );
    assert!(
        time(&mut app, t + ms(200) + KEY_GAP).is_empty(),
        "an empty box sends nothing"
    );
    assert_eq!(seen(), ["hi"]);
}

/// A held Enter repeats: the terminal sends the key again and again as key presses. The message is sent once, by the first press,
/// before and after the change. The repeats: with less than [`KEY_GAP`] between them they are one burst (line breaks in the emptied
/// box); with [`KEY_GAP`] or more each is a calm Enter on a box with no text, which sends nothing.
#[test]
fn b1039_key_repeat_of_a_held_enter_sends_the_message_once() {
    for every in [25u64, 30, 33] {
        let t = later();
        let presses: Vec<Instant> = std::iter::once(t)
            .chain((0..6).map(|i| t + ms(500 + i * every)))
            .collect();
        // As the app handled the keys before this change (the entry that acts in the call).
        let mut before = message_box("hi");
        for at in &presses {
            before.handle_key_at(key(KeyCode::Enter), *at);
        }
        assert_eq!(seen(), ["hi"], "before, a repeat every {every} ms");
        // As the terminal's keys are handled now, with the loop's wake-ups between them.
        let mut app = message_box("hi");
        for (i, at) in presses.iter().enumerate() {
            if let Some(d) = due(&app)
                && d <= *at
            {
                time(&mut app, d);
            }
            term_key(&mut app, key(KeyCode::Enter), *at);
            if i == 0 {
                assert!(seen().is_empty(), "the first press waits out the window");
            }
        }
        if let Some(d) = due(&app) {
            time(&mut app, d);
        }
        assert_eq!(seen(), ["hi"], "after, a repeat every {every} ms");
    }
}

#[test]
fn b1039_esc_inside_the_window_leaves_the_deciding_key_undone() {
    let t = later();
    let mut app = form_asked();
    let mut effects = term_key(&mut app, ch('y'), t);
    effects.extend(term_key(&mut app, key(KeyCode::Esc), t + ms(10)));
    effects.extend(time(&mut app, t + Duration::from_secs(1)));
    assert!(
        effects.is_empty(),
        "y, then Esc 10 ms later, agreed: {effects:?}"
    );
    // The Esc is a burst key: it is handled at once, and it says no to the question.
    assert!(!asks(&app), "{}", screen(&app));
    assert_eq!(app.screen(), Screen::Composer);

    let mut app = message_box("hi");
    let mut effects = term_key(&mut app, key(KeyCode::Enter), t);
    effects.extend(term_key(&mut app, key(KeyCode::Esc), t + ms(10)));
    effects.extend(time(&mut app, t + Duration::from_secs(1)));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(
        seen().is_empty(),
        "Enter, then Esc 10 ms later, sent {:?}",
        seen()
    );
}

#[test]
fn b1039_the_release_of_a_key_is_no_following_key() {
    let t = later();
    let mut app = form_asked();
    assert!(term_key(&mut app, ch('y'), t).is_empty());
    let mut up = ch('y');
    up.kind = KeyEventKind::Release;
    assert!(term_key(&mut app, up, t + ms(10)).is_empty());
    assert_eq!(due(&app), Some(t + KEY_GAP), "the release settles nothing");
    let effects = time(&mut app, t + KEY_GAP);
    assert!(
        matches!(effects.as_slice(), [Effect::SubmitAgreed { .. }]),
        "{effects:?}"
    );
}

#[test]
fn b1039_a_paste_event_inside_the_window_makes_the_held_key_a_burst_key_and_later_it_does_not() {
    let t = later();
    let mut app = message_box("hi");
    assert!(term_key(&mut app, key(KeyCode::Enter), t).is_empty());
    let effects = term_paste(&mut app, "x", t + ms(5));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(
        seen().is_empty(),
        "an Enter with a paste 5 ms behind it sent {:?}",
        seen()
    );
    assert_eq!(app.chat_text().as_deref(), Some("hi\nx"));
    assert_eq!(due(&app), None);

    let mut app = message_box("hi");
    assert!(term_key(&mut app, key(KeyCode::Enter), t).is_empty());
    let effects = term_paste(&mut app, "x", t + ms(40));
    assert_eq!(
        effects,
        vec![Effect::LoadRuns],
        "the Enter was typed alone: it acts before the paste"
    );
    assert_eq!(seen(), ["hi"]);
    assert_eq!(app.chat_text().as_deref(), Some("x"));
}

#[test]
fn b1039_a_key_that_is_not_calm_by_the_keys_before_it_is_handled_at_once() {
    let t = later();
    let mut app = message_box("");
    assert!(term_key(&mut app, ch('x'), t).is_empty());
    assert_eq!(due(&app), None, "a letter in the box is not held");
    assert!(term_key(&mut app, key(KeyCode::Enter), t + ms(1)).is_empty());
    assert_eq!(
        due(&app),
        None,
        "an Enter inside a burst is a burst key already"
    );
    assert_eq!(app.chat_text().as_deref(), Some("x\n"));
    // Inside the quiet time after the burst an Enter is handled at once too, as a line break.
    assert!(term_key(&mut app, key(KeyCode::Enter), t + ms(100)).is_empty());
    assert_eq!(due(&app), None);
    assert_eq!(app.chat_text().as_deref(), Some("x\n\n"));
    assert!(seen().is_empty());
}

#[test]
fn b1039_a_key_read_before_the_preview_of_the_held_key_was_drawn_is_dropped() {
    let mut app = dashboard();
    press(&mut app, KeyCode::Char('i'));
    type_text(&mut app, "/cancel");
    let t = later();
    assert!(term_key(&mut app, key(KeyCode::Enter), t).is_empty());
    // The loop did not wake before the next key came. The Enter shows the preview; the key behind it was read before the preview was drawn.
    let effects = term_key(&mut app, ch('x'), t + ms(50));
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(
        app.chat_text().as_deref(),
        Some("/cancel"),
        "the key behind the Enter is dropped"
    );
    assert!(
        app.take_flush(),
        "the loop is told to drop what it has queued"
    );
    assert_eq!(due(&app), None);
}

/// A paste event that was read before the held key's preview was drawn is dropped too, as the loop drops what it has queued then.
#[test]
fn b1039_a_paste_read_before_the_preview_of_the_held_key_was_drawn_is_dropped() {
    let mut app = dashboard();
    press(&mut app, KeyCode::Char('i'));
    type_text(&mut app, "/cancel");
    let t = later();
    assert!(term_key(&mut app, key(KeyCode::Enter), t).is_empty());
    let effects = term_paste(&mut app, "x", t + ms(50));
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(
        app.chat_text().as_deref(),
        Some("/cancel"),
        "the paste behind the Enter is dropped"
    );
    assert!(
        app.take_flush(),
        "the loop is told to drop what it has queued"
    );
}

/// The other text boxes: a letter is text in the find line of the Runs list, in the open-anything box and in the find line of the tag
/// explorer, and is handled when it is read. The tag explorer's own letters are commands and wait; so does Enter in each of them.
#[test]
fn b1039_a_letter_in_a_find_line_or_in_the_open_box_is_not_held() {
    let t = later();
    type Make = fn() -> App;
    let boxes: [(&str, Make); 3] = [
        ("the find line of the Runs list", || {
            let mut app = runs_with_a_paused_run();
            press(&mut app, KeyCode::Char('/'));
            app
        }),
        ("the open-anything box", || {
            let mut app = runs_with_a_paused_run();
            app.handle_key(ctrl('o'));
            assert!(screen(&app).contains("Open anything"), "{}", screen(&app));
            app
        }),
        ("the find line of the tag explorer", || {
            let mut app = runs_with_a_paused_run();
            press(&mut app, KeyCode::Char('t'));
            assert!(
                screen(&app).starts_with("ham \u{b7} Tags"),
                "{}",
                screen(&app)
            );
            press(&mut app, KeyCode::Char('/'));
            app
        }),
    ];
    for (name, make) in boxes {
        for k in [ch('q'), ch('d'), ch(' '), key(KeyCode::Backspace)] {
            let mut app = make();
            let read = term_key(&mut app, k, t);
            assert!(read.is_empty(), "{name}: {k:?} caused {read:?}");
            assert_eq!(
                due(&app),
                None,
                "{name}: {k:?} is text and is handled at once"
            );
        }
        let mut app = make();
        term_key(&mut app, key(KeyCode::Enter), t);
        assert_eq!(due(&app), Some(t + KEY_GAP), "{name}: Enter is held");
    }
    // The tag explorer without its find line: its letters are commands.
    for c in "dr tj".chars() {
        let mut app = runs_with_a_paused_run();
        press(&mut app, KeyCode::Char('t'));
        assert!(
            screen(&app).starts_with("ham \u{b7} Tags"),
            "{}",
            screen(&app)
        );
        let read = term_key(&mut app, ch(c), t);
        assert!(read.is_empty(), "{c:?} acted when it was read: {read:?}");
        assert_eq!(
            due(&app),
            Some(t + KEY_GAP),
            "the tag explorer: {c:?} is a command and is held"
        );
    }
}

/// A held key is handled with the instant it was read at: a rule that counts from a key's time (the 300 ms before an answer counts) reads that instant, not the later one of the wake-up.
#[test]
fn b1039_a_held_key_keeps_the_instant_it_was_read_at() {
    let t = later();
    let mut app = runs_with_a_paused_run();
    let asked = alone(&mut app, ch('R'), t);
    assert_eq!(resumes(&asked), 0);
    assert!(
        flat(&screen(&app)).contains("Resume 1 run"),
        "{}",
        screen(&app)
    );
    // Read 290 ms after the question: too soon, though it is handled 320 ms after it.
    let soon = alone(&mut app, key(KeyCode::Enter), t + ms(290));
    assert_eq!(
        resumes(&soon),
        0,
        "an Enter read 290 ms after the question started the run: {soon:?}"
    );
    let enough = alone(&mut app, key(KeyCode::Enter), t + ms(700));
    assert_eq!(resumes(&enough), 1, "{enough:?}");

    // The question is shown by a key that acted in the call (its instant is the question's), and the answer is a held key: read
    // 280 ms after the question it is too soon, though its wake-up comes 310 ms after it.
    let mut app = runs_with_a_paused_run();
    assert!(app.handle_key_at(ch('R'), t).is_empty());
    let soon = alone(&mut app, key(KeyCode::Enter), t + ms(280));
    assert_eq!(
        resumes(&soon),
        0,
        "an Enter read 280 ms after the question was judged by the instant of its wake-up: {soon:?}"
    );
    let enough = alone(&mut app, key(KeyCode::Enter), t + ms(700));
    assert_eq!(resumes(&enough), 1, "{enough:?}");
}

// ---- which keys are held -------------------------------------------------------------------------------------------------------

/// Every key that does not only move or type is held when it is calm by the keys before it: no place has to list a key that agrees
/// or sends.
#[test]
fn b1039_a_key_that_could_decide_is_held_on_every_screen() {
    let anywhere = [
        key(KeyCode::Enter),
        with(KeyCode::Enter, KeyModifiers::ALT),
        with(KeyCode::Enter, KeyModifiers::SHIFT),
        key(KeyCode::Esc),
        key(KeyCode::Tab),
        ctrl('s'),
        ctrl('c'),
        ctrl('j'),
        with(KeyCode::Char('a'), KeyModifiers::ALT),
        with(KeyCode::Up, KeyModifiers::SHIFT),
        key(KeyCode::F(5)),
    ];
    type Make = fn() -> App;
    let letters_are_commands: [(&str, Make, &str); 5] = [
        ("the Runs screen", runs_with_a_paused_run, "Rqnsj"),
        (
            "the question of R",
            || {
                let mut app = runs_with_a_paused_run();
                press(&mut app, KeyCode::Char('R'));
                app
            },
            "Rx",
        ),
        ("the sharing question", form_asked, "yYnx"),
        (
            "a field of the form that takes no text",
            form_on_submit,
            "yd ",
        ),
        ("browse mode of a run", waiting, "wxourfcqy"),
    ];
    let letters_are_text: [(&str, Make); 3] = [
        ("the message box", || message_box("hi")),
        ("the Prompt box of the form", form),
        ("the answer screen", || answer_screen("x")),
    ];
    let held = |name: &str, make: Make, k: KeyEvent| {
        let mut app = make();
        let t = later();
        let read = term_key(&mut app, k, t);
        assert!(
            read.is_empty(),
            "{name}: {k:?} acted when it was read: {read:?}"
        );
        assert_eq!(due(&app), Some(t + KEY_GAP), "{name}: {k:?} is held");
    };
    for (name, make, letters) in letters_are_commands {
        for k in anywhere {
            held(name, make, k);
        }
        for c in letters.chars() {
            held(name, make, ch(c));
        }
    }
    for (name, make) in letters_are_text {
        for k in anywhere {
            held(name, make, k);
        }
    }
}

#[test]
fn b1039_keys_that_only_type_or_move_are_not_held() {
    let t = later();
    // A letter, a capital, a blank, Backspace and Delete where a text box has the keyboard.
    type Make = fn() -> App;
    let boxes: [(&str, Make); 3] = [
        ("the message box", || message_box("hi")),
        ("the Prompt box of the form", form),
        ("the answer screen", || answer_screen("x")),
    ];
    let typing = [
        ch('y'),
        ch('s'),
        ch(' '),
        with(KeyCode::Char('Y'), KeyModifiers::SHIFT),
        key(KeyCode::Backspace),
        key(KeyCode::Delete),
    ];
    for (name, make) in boxes {
        for k in typing {
            let mut app = make();
            let read = term_key(&mut app, k, t);
            assert!(read.is_empty(), "{name}: {k:?} caused {read:?}");
            assert_eq!(
                due(&app),
                None,
                "{name}: {k:?} is text and is handled at once"
            );
        }
    }
    let mut app = message_box("hi");
    term_key(&mut app, ch('!'), t);
    assert_eq!(
        app.chat_text().as_deref(),
        Some("hi!"),
        "the letter is in the box in the same call"
    );
    // The plain keys that move, on every screen.
    let moving = [
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::Left,
        KeyCode::Right,
        KeyCode::Home,
        KeyCode::End,
        KeyCode::PageUp,
        KeyCode::PageDown,
    ];
    let screens: [(&str, Make); 6] = [
        ("the Runs screen", runs_with_a_paused_run),
        ("the sharing question", form_asked),
        ("the Submit field", form_on_submit),
        ("browse mode of a run", waiting),
        ("the message box", || message_box("hi")),
        ("the answer screen", || answer_screen("x")),
    ];
    for (name, make) in screens {
        for code in moving {
            let mut app = make();
            term_key(&mut app, key(code), t);
            assert_eq!(
                due(&app),
                None,
                "{name}: {code:?} only moves and is handled at once"
            );
        }
    }
    // A key that moves does not agree: the question is still up after each of them.
    for code in moving {
        let mut app = form_asked();
        let effects = term_key(&mut app, key(code), t);
        assert!(effects.is_empty(), "{code:?}: {effects:?}");
        assert!(asks(&app), "{code:?} took the question away");
    }
}

// ---- the event loop ------------------------------------------------------------------------------------------------------------

fn reply(status: u16, body: Value) -> Result<Response, TransportError> {
    Ok(Response {
        status,
        headers: BTreeMap::new(),
        body: serde_json::to_vec(&body).unwrap(),
    })
}

/// A stage that keeps the path of every call. The list of runs answers one run once the gate is open; the helper of prompt help
/// answers a suggestion once its own gate is open, and the instant of that answer is kept; every other call is refused.
struct Calls {
    calls: Mutex<Vec<String>>,
    open: tokio::sync::Notify,
    help: tokio::sync::Notify,
    helped: Mutex<Option<Instant>>,
}

impl Calls {
    fn new() -> Arc<Calls> {
        Arc::new(Calls {
            calls: Mutex::default(),
            open: tokio::sync::Notify::new(),
            help: tokio::sync::Notify::new(),
            helped: Mutex::default(),
        })
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl ControlPlane for Calls {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.calls.lock().unwrap().push(format!("{method} {path}"));
        if path == "/v1/runs" {
            self.open.notified().await;
            return reply(200, json!({"runs": [run_row(RUN, "complete")]}));
        }
        if path == "/v1/prompt-help" {
            self.help.notified().await;
            *self.helped.lock().unwrap() = Some(Instant::now());
            return reply(200, json!({"suggestion": SUGGESTED, "state": "ok"}));
        }
        reply(
            404,
            json!({"code": "not-found", "message": "not a route of this stand-in"}),
        )
    }
    async fn fetch(
        &self,
        url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        self.calls.lock().unwrap().push(format!("FETCH {url}"));
        reply(
            404,
            json!({"code": "not-found", "message": "not a route of this stand-in"}),
        )
    }
}

type Hook = Box<dyn FnMut(usize, &str)>;

/// A terminal that calls `hook` with the number and the text of every frame it is asked to show: a test sends its next event, or ends
/// the reader, from inside the loop's own draw, so the order of the loop's steps is the test's and no test waits for a clock.
struct Framed {
    inner: TestBackend,
    shown: usize,
    frames: Vec<String>,
    hook: Hook,
}

impl Backend for Framed {
    type Error = std::convert::Infallible;
    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        self.inner.draw(content)
    }
    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.hide_cursor()
    }
    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.show_cursor()
    }
    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        self.inner.get_cursor_position()
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        self.inner.set_cursor_position(position)
    }
    fn clear(&mut self) -> Result<(), Self::Error> {
        self.inner.clear()
    }
    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.inner.clear_region(clear_type)
    }
    fn size(&self) -> Result<Size, Self::Error> {
        self.inner.size()
    }
    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.inner.window_size()
    }
    fn flush(&mut self) -> Result<(), Self::Error> {
        let buf = self.inner.buffer();
        let area = buf.area;
        let mut text = String::new();
        for y in 0..area.height {
            for x in 0..area.width {
                text.push_str(buf[(x, y)].symbol());
            }
            text.push('\n');
        }
        self.shown += 1;
        (self.hook)(self.shown, &text);
        self.frames.push(text);
        self.inner.flush()
    }
}

type Reader = Arc<Mutex<Option<UnboundedSender<(Event, Instant)>>>>;

fn send(reader: &Reader, k: KeyEvent, at: Instant) {
    if let Some(tx) = reader.lock().unwrap().as_ref() {
        let _ = tx.send((Event::Key(k), at));
    }
}

fn end(reader: &Reader) {
    reader.lock().unwrap().take();
}

struct Looped {
    /// The last frame.
    screen: String,
    /// Every frame the loop drew.
    frames: Vec<String>,
    calls: Vec<String>,
    opened: bool,
}

impl Looped {
    /// A frame showed the form while it starts a run.
    fn submitted(&self) -> bool {
        self.frames.iter().any(|f| f.contains("submitting"))
    }

    /// The calls that start a run.
    fn starts(&self) -> Vec<&String> {
        self.calls
            .iter()
            .filter(|c| c.contains("/v1/direct"))
            .collect()
    }
}

/// Runs the loop on `app` with a timer that never comes again, until the hook has ended the reader. The guard of 20 s ends a loop that
/// stands still; no time is asserted.
async fn looped(
    app: App,
    first: Vec<Effect>,
    plane: Arc<Calls>,
    reader: Reader,
    rx: tokio::sync::mpsc::UnboundedReceiver<(Event, Instant)>,
    hook: Hook,
) -> Looped {
    looped_every(
        Duration::from_secs(3600),
        app,
        first,
        plane,
        reader,
        rx,
        hook,
    )
    .await
}

/// [`looped`] with a timer that turns every `tick`.
async fn looped_every(
    tick: Duration,
    app: App,
    first: Vec<Effect>,
    plane: Arc<Calls>,
    reader: Reader,
    rx: tokio::sync::mpsc::UnboundedReceiver<(Event, Instant)>,
    hook: Hook,
) -> Looped {
    let api = Api::new(Arc::clone(&plane)).with_retry(Retry {
        attempts: 1,
        base: ms(1),
    });
    let mut term = Terminal::new(Framed {
        inner: TestBackend::new(120, 40),
        shown: 0,
        frames: Vec::new(),
        hook,
    })
    .unwrap();
    // Nothing is downloaded: the folder is never written.
    let dir = std::env::temp_dir().join(format!(
        "ham-test-b1039-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let ended = tokio::time::timeout(
        Duration::from_secs(20),
        ham::tui::event_loop_timed(&mut term, api, dir, app, first, rx, tick),
    )
    .await;
    end(&reader);
    let view = ended
        .expect("the loop did not end within the guard of 20 s")
        .unwrap();
    let frames = term.backend().frames.clone();
    Looped {
        screen: frames.last().cloned().unwrap_or_default(),
        frames,
        calls: plane.calls(),
        opened: view.is_some(),
    }
}

fn channel() -> (
    Reader,
    tokio::sync::mpsc::UnboundedReceiver<(Event, Instant)>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<(Event, Instant)>();
    (Arc::new(Mutex::new(Some(tx))), rx)
}

/// The loop's first frame is drawn before it reads anything, and its timer's first turn comes at once: the second frame is the one
/// after which the loop waits for the terminal alone. A hook sends its keys from that frame on.
const QUIET: usize = 2;

#[tokio::test]
async fn b1039_the_loop_agrees_to_nothing_on_y_e_s_one_millisecond_apart() {
    let (reader, rx) = channel();
    let r = Arc::clone(&reader);
    let t = Instant::now();
    let hook: Hook = Box::new(move |n, _| {
        if n == QUIET {
            for (i, c) in "yes".chars().enumerate() {
                send(&r, ch(c), t + ms(i as u64));
            }
        }
        if n == QUIET + 1 {
            end(&r);
        }
    });
    let out = looped(form_asked(), vec![], Calls::new(), reader, rx, hook).await;
    println!(
        "B1039 TRIGGER PRESENT: the loop, y e s one millisecond apart: calls {:?}",
        out.calls
    );
    assert!(
        flat(&out.screen).contains(ASKS),
        "the first y of a burst answered the question:\n{}",
        out.screen
    );
    assert!(!out.submitted(), "a frame showed the form starting the run");
    assert!(out.starts().is_empty(), "{:?}", out.calls);
}

#[tokio::test]
async fn b1039_the_loop_starts_no_run_on_enter_a_b_on_the_submit_field() {
    let (reader, rx) = channel();
    let r = Arc::clone(&reader);
    let t = Instant::now();
    let hook: Hook = Box::new(move |n, _| {
        if n == QUIET {
            send(&r, key(KeyCode::Enter), t);
            send(&r, ch('a'), t + ms(1));
            send(&r, ch('b'), t + ms(2));
        }
        if n == QUIET + 1 {
            end(&r);
        }
    });
    let out = looped(form_on_submit(), vec![], Calls::new(), reader, rx, hook).await;
    println!(
        "B1039 TRIGGER PRESENT: the loop, Enter a b on the Submit field: calls {:?}",
        out.calls
    );
    assert!(
        !out.submitted(),
        "the Enter that began a burst started the run:\n{}",
        out.screen
    );
    assert!(out.screen.contains("▶ [ Submit ]"), "{}", out.screen);
    assert!(out.starts().is_empty(), "{:?}", out.calls);
}

#[tokio::test]
async fn b1039_the_loop_lets_a_key_typed_alone_act_when_its_window_has_passed() {
    let (reader, rx) = channel();
    let r = Arc::clone(&reader);
    let hook: Hook = Box::new(move |n, text| {
        if n == QUIET {
            send(&r, ch('y'), Instant::now());
        }
        // The reader ends when a frame shows that the question was answered: the loop's own wake-up let the key act.
        if n > QUIET && !flat(text).contains(ASKS) {
            end(&r);
        }
    });
    let out = looped(form_asked(), vec![], Calls::new(), reader, rx, hook).await;
    assert!(!flat(&out.screen).contains(ASKS), "{}", out.screen);
    assert!(
        flat(&out.frames[QUIET]).contains(ASKS),
        "the frame after the y was read still asks: the key waits out its window\n{}",
        out.frames[QUIET]
    );
}

/// The reader ends right behind a key that neither agrees nor sends (`n` declines the question): the key acts, as it does inside a
/// burst. A key that agrees or sends does nothing then: `b1039_the_loop_lets_no_held_y_agree_when_the_reader_ends`.
#[tokio::test]
async fn b1039_the_loop_lets_the_last_key_act_when_the_reader_ends() {
    let (reader, rx) = channel();
    let r = Arc::clone(&reader);
    let hook: Hook = Box::new(move |n, _| {
        if n == QUIET {
            send(&r, ch('n'), Instant::now());
            end(&r);
        }
    });
    let out = looped(form_asked(), vec![], Calls::new(), reader, rx, hook).await;
    assert!(
        !flat(&out.screen).contains(ASKS),
        "the n declines the question: it neither agrees nor sends\n{}",
        out.screen
    );
    assert!(
        !out.submitted() && out.starts().is_empty(),
        "{:?}",
        out.calls
    );
}

/// The wake-up for a held key and a key that was read inside its window can both be ready when the loop looks: a draw that takes
/// longer than the window is enough. The queued key decides, whichever of the two the loop takes first. The test stands in the draw
/// that follows the y until the y's window has passed and sends the key behind it from there, read one millisecond after the y;
/// a second task keeps the runtime's clock turning meanwhile, so the wake-up is ready when the loop looks. Twenty rounds, because the
/// loop takes one of two ready things by chance. No time is asserted: if the wake-up is not ready the queued key decides as well.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1039_a_key_queued_inside_the_window_decides_when_the_wake_up_is_ready_too() {
    let turning = tokio::spawn(async {
        loop {
            tokio::time::sleep(ms(1)).await;
        }
    });
    for round in 0..20 {
        let (reader, rx) = channel();
        let r = Arc::clone(&reader);
        let mut sent: Option<(usize, Instant)> = None;
        let hook: Hook = Box::new(move |n, _| match sent {
            None if n >= QUIET => {
                let t = Instant::now();
                send(&r, ch('y'), t);
                sent = Some((n, t));
            }
            // The frame after the y was sent: the y is held. The draw stands until its window has passed.
            Some((at, t)) if n == at + 1 => {
                std::thread::sleep(KEY_GAP + ms(15));
                send(&r, ch('e'), t + ms(1));
            }
            Some((at, _)) if n == at + 2 => end(&r),
            _ => {}
        });
        let out = looped(form_asked(), vec![], Calls::new(), reader, rx, hook).await;
        assert!(
            flat(&out.screen).contains(ASKS),
            "round {round}: the wake-up let the y act though the key behind it was queued:\n{}",
            out.screen
        );
        assert!(
            !out.submitted(),
            "round {round}: a frame showed the form starting the run"
        );
    }
    turning.abort();
}

/// While a key is held, an answer of the stage waits: the key is handled on the screen it was typed on. The Enter is read while the
/// list of runs is empty; the list's answer comes while the Enter is held. The Enter opens nothing.
#[tokio::test]
async fn b1039_an_answer_waits_while_a_key_is_held() {
    let (reader, rx) = channel();
    let r = Arc::clone(&reader);
    let plane = Calls::new();
    let p = Arc::clone(&plane);
    let hook: Hook = Box::new(move |n, text| {
        if n == QUIET {
            send(&r, key(KeyCode::Enter), Instant::now());
        }
        // The frame after the Enter was read and held: the stage answers now.
        if n == QUIET + 1 {
            p.open.notify_one();
        }
        // The list shows its run: the answer was taken in.
        if n > QUIET + 1 && text.contains(RUN) {
            end(&r);
        }
    });
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    let first = app.start();
    let out = looped(app, first, plane, reader, rx, hook).await;
    println!(
        "B1039 TRIGGER PRESENT: an answer under a held key: calls {:?}, a run opened: {}",
        out.calls, out.opened
    );
    assert!(
        out.calls.iter().any(|c| c.ends_with(" /v1/runs")),
        "{:?}",
        out.calls
    );
    assert!(
        !out.opened,
        "the Enter was typed on an empty list, and opened the run of an answer that came later"
    );
    assert!(out.screen.contains(RUN), "{}", out.screen);
}

const HELPER_ASKED: &str = "Asking the helper for a clearer prompt";
const HELP_PANEL: &str = "Prompt help: nothing is sent yet";
const SUGGESTED: &str = "Build x and keep a test of what it does.";

/// What one try of the test below saw.
struct HeldS {
    out: Looped,
    /// The helper's stand-in answered inside the window of the held `s`.
    inside: bool,
}

/// The loop with the New run form and prompt help on. A Ctrl-S typed alone asks the helper. An `s` is read while the helper is
/// asked. The helper's stand-in answers from the frame that follows the read of the `s`, which is held then. When the panel shows,
/// a key that only moves is sent with an instant behind the window of the `s`: the `s` has then been handled, by the clock or by
/// that key, before the reader ends.
async fn suggestion_under_a_held_s() -> HeldS {
    let (reader, rx) = channel();
    let r = Arc::clone(&reader);
    let plane = Calls::new();
    let p = Arc::clone(&plane);
    let read_at: Arc<Mutex<Option<Instant>>> = Arc::default();
    let s_read = Arc::clone(&read_at);
    let mut step = 0;
    let hook: Hook = Box::new(move |n, text| match step {
        0 if n >= QUIET => {
            send(&r, ctrl('s'), Instant::now());
            step = 1;
        }
        1 if text.contains(HELPER_ASKED) => {
            let at = Instant::now();
            *s_read.lock().unwrap() = Some(at);
            send(&r, ch('s'), at);
            step = 2;
        }
        // The frame after the `s` was read and held: the helper answers now.
        2 => {
            p.help.notify_one();
            step = 3;
        }
        3 if text.contains(HELP_PANEL) => {
            let s_at = s_read.lock().unwrap().unwrap_or_else(Instant::now);
            send(&r, key(KeyCode::Down), Instant::now().max(s_at + KEY_GAP));
            step = 4;
        }
        4 => {
            end(&r);
            step = 5;
        }
        _ => {}
    });
    let mut app = form();
    app.set_prompt_help(true);
    let out = looped(app, vec![], Arc::clone(&plane), reader, rx, hook).await;
    let s_at = read_at.lock().unwrap().expect("the s was sent");
    let inside = plane
        .helped
        .lock()
        .unwrap()
        .is_some_and(|at| at < s_at + KEY_GAP);
    HeldS { out, inside }
}

/// The helper's suggestion comes while an `s` is held (prompt help under the first-key rule). The answers rest while a key is held,
/// so the `s` is handled on the screen it was typed on, the one that says the helper is asked, where it does nothing. The
/// suggestion shows afterwards and nothing is sent. An answer that landed under the held `s` would let it send a suggestion that
/// was on the screen for less than the window. The helper's stand-in notes the instant of its answer: the test wants it inside the
/// window of the `s` (TRIGGER PRESENT) and tries again, five times at the most, when a slow host let the window pass first. No
/// time of the product is asserted.
#[tokio::test]
async fn b1039_a_suggestion_that_comes_while_an_s_is_held_is_not_sent() {
    for attempt in 1..=5 {
        let HeldS { out, inside } = suggestion_under_a_held_s().await;
        let asks = out
            .calls
            .iter()
            .filter(|c| c.ends_with(" /v1/prompt-help"))
            .count();
        assert_eq!(asks, 1, "the helper is asked once: {:?}", out.calls);
        assert!(
            !out.submitted(),
            "the held s sent the suggestion that came under it:\n{}",
            out.screen
        );
        assert!(out.starts().is_empty(), "{:?}", out.calls);
        assert!(
            out.screen.contains(HELP_PANEL) && out.screen.contains("Build x and keep"),
            "the suggestion shows, unsent:\n{}",
            out.screen
        );
        if inside {
            println!(
                "B1039 TRIGGER PRESENT: the helper answered inside the window of the held s (try {attempt}): calls {:?}",
                out.calls
            );
            return;
        }
        println!(
            "B1039 TRIGGER ABSENT on try {attempt}: the helper's answer came behind the window of the s"
        );
    }
    panic!("the helper's answer never came inside the window of the held s in five tries");
}

/// While a key is held the loop's timer rests too: no turn of the timer changes the screen under the key. The timer turns every 2 ms
/// here, and every turn draws a frame. A y is typed alone on the question, right after a turn of the timer. From the frame that sent
/// the y to the first frame without the question the loop draws the frame after it took the y and the frame of the wake-up; a timer
/// that did not rest would draw a frame for each of its turns in the window between them. The bound of eight leaves room for turns
/// that come due before the loop takes the y. No time is asserted.
#[tokio::test]
async fn b1039_the_timer_rests_while_a_key_is_held() {
    let (reader, rx) = channel();
    let r = Arc::clone(&reader);
    // The frame that sent the y, and the first frame after it that no longer asks.
    let span: Arc<Mutex<(usize, usize)>> = Arc::default();
    let s = Arc::clone(&span);
    let hook: Hook = Box::new(move |n, text| {
        let mut span = s.lock().unwrap();
        if span.0 == 0 {
            if n >= QUIET {
                send(&r, ch('y'), Instant::now());
                span.0 = n;
            }
        } else if span.1 == 0 && !flat(text).contains(ASKS) {
            span.1 = n;
            end(&r);
        }
    });
    let out = looped_every(ms(2), form_asked(), vec![], Calls::new(), reader, rx, hook).await;
    let (sent, answered) = *span.lock().unwrap();
    println!(
        "B1039 TRIGGER PRESENT: a timer of 2 ms and a held y: sent in frame {sent}, answered in frame {answered}, {} frames in all",
        out.frames.len()
    );
    assert!(answered > sent, "the y typed alone was never answered");
    assert!(
        answered - sent <= 8,
        "the timer drew {} frames between the y and its wake-up",
        answered - sent
    );
}

/// The reader ends while the loop waits for the held key (the frame after the loop took the n): the n, which neither agrees nor
/// sends, acts.
#[tokio::test]
async fn b1039_the_loop_lets_the_last_key_act_when_the_reader_ends_while_it_waits() {
    let (reader, rx) = channel();
    let r = Arc::clone(&reader);
    let hook: Hook = Box::new(move |n, _| {
        if n == QUIET {
            send(&r, ch('n'), Instant::now());
        }
        if n == QUIET + 1 {
            end(&r);
        }
    });
    let out = looped(form_asked(), vec![], Calls::new(), reader, rx, hook).await;
    assert!(
        flat(&out.frames[QUIET]).contains(ASKS),
        "the frame after the n was read still asks\n{}",
        out.frames[QUIET]
    );
    assert!(
        !flat(&out.screen).contains(ASKS),
        "the n declines the question: it neither agrees nor sends\n{}",
        out.screen
    );
    assert!(
        !out.submitted() && out.starts().is_empty(),
        "{:?}",
        out.calls
    );
}

/// An Enter typed alone shows the preview of `/cancel` when its window has passed. Nothing is queued then, so the preview drops
/// nothing, and its mark for the loop is taken: the two letters typed after the preview was drawn both reach the box, though they are
/// queued together.
#[tokio::test]
async fn b1039_a_preview_shown_by_a_key_that_waited_drops_no_later_key() {
    let (reader, rx) = channel();
    let r = Arc::clone(&reader);
    let mut typed = false;
    let hook: Hook = Box::new(move |n, text| {
        if n == QUIET {
            send(&r, key(KeyCode::Enter), Instant::now());
        }
        // The frame after the Enter's wake-up: the preview is drawn.
        if n == QUIET + 2 {
            let t = Instant::now();
            send(&r, ch('x'), t);
            send(&r, ch('y'), t + ms(50));
            typed = true;
        }
        if typed && text.contains("/cancelx") {
            end(&r);
        }
    });
    let mut app = dashboard();
    press(&mut app, KeyCode::Char('i'));
    type_text(&mut app, "/cancel");
    let out = looped(app, vec![], Calls::new(), reader, rx, hook).await;
    assert!(
        out.screen.contains("/cancelxy"),
        "a letter typed after the preview was drawn was dropped:\n{}",
        out.screen
    );
}

// ---- a key that writes the person's own file reads the calm flag like a key that agrees or sends ------------------------------------
// (`y` on the removal question of the tag explorer: `tui_tags.rs`; `u` on a row of Settings: `tui_settings.rs`.)

/// The form with the keyboard on its Model field.
fn form_on_model() -> App {
    let mut app = form();
    for _ in 0..5 {
        press(&mut app, KeyCode::Tab); // Target, Repo, Base, Options, Model
    }
    app
}

fn saves(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|e| matches!(e, Effect::SaveDefaultModel { .. }))
        .count()
}

#[test]
fn b1039_d_e_f_one_millisecond_apart_on_the_model_field_writes_no_default_model() {
    let t = later();
    let mut app = form_on_model();
    let mut per = Vec::new();
    for (i, c) in "def".chars().enumerate() {
        per.push(saves(&term_key(&mut app, ch(c), t + ms(i as u64))));
    }
    per.push(saves(&time(&mut app, t + Duration::from_secs(2))));
    println!(
        "B1039 TRIGGER PRESENT: d e f one millisecond apart on the Model field: saves per key and at the end of the window {per:?}"
    );
    assert_eq!(
        per,
        [0, 0, 0, 0],
        "d e f one millisecond apart on the Model field wrote the default model"
    );
    // The keyboard is still on the Model field: a d typed alone, long after the burst, writes the default model.
    let effects = alone(&mut app, ch('d'), t + Duration::from_secs(3));
    assert_eq!(saves(&effects), 1, "{effects:?}");
}

#[test]
fn b1039_a_d_typed_alone_on_the_model_field_writes_the_default_model_at_the_bound() {
    let mut app = form_on_model();
    let effects = alone(&mut app, ch('d'), later());
    assert_eq!(saves(&effects), 1, "{effects:?}");
}

// ---- whether a key began a burst is a fact of that key alone ---------------------------------------------------------------------

/// The column and the row of `needle` on the screen.
fn pos(text: &str, needle: &str) -> (u16, u16) {
    for (y, line) in text.lines().enumerate() {
        if let Some(i) = line.find(needle) {
            let x = line[..i].chars().count();
            return (x as u16, y as u16);
        }
    }
    panic!("{needle:?} is not on the screen:\n{text}");
}

/// A press of the left button at `x`, `y` and its release, both at `at`.
fn click(app: &mut App, x: u16, y: u16, at: Instant) -> Vec<Effect> {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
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

/// A press on the Submit line of the form as it is drawn now.
fn click_submit(app: &mut App, at: Instant) -> Vec<Effect> {
    let text = screen(app);
    let (x, y) = pos(&text, "[ Submit ]");
    click(app, x + 2, y, at)
}

/// A held key that a paste event followed inside its window began a burst. The paste event goes to the paste's own path, never
/// through the keys': what the key was must not stay behind for a press on [ Submit ] seconds later.
#[test]
fn b1039_a_press_on_submit_after_a_burst_that_ended_in_a_paste_event_starts_the_run() {
    let t = later();
    // Control: a press on [ Submit ] starts the run.
    let mut app = form();
    let effects = click_submit(&mut app, t);
    assert_eq!(submits(&effects), 1, "control: {effects:?}");
    // Control: Tab, a paste event after its window (the Tab began no burst), then the press: the run starts.
    let mut app = form();
    assert!(term_key(&mut app, key(KeyCode::Tab), t).is_empty());
    let _ = term_paste(&mut app, "abc", t + ms(31));
    let effects = click_submit(&mut app, t + Duration::from_secs(3));
    assert_eq!(
        submits(&effects),
        1,
        "control (a paste after the window): {effects:?}"
    );
    // Tab is held, a paste event comes one millisecond later, and the person presses [ Submit ] three seconds later.
    let mut app = form();
    assert!(term_key(&mut app, key(KeyCode::Tab), t).is_empty());
    let _ = term_paste(&mut app, "abc", t + ms(1));
    let effects = click_submit(&mut app, t + Duration::from_secs(3));
    assert_eq!(
        submits(&effects),
        1,
        "the press on [ Submit ] did nothing after a burst that ended in a paste event: {effects:?}\n{}",
        screen(&app)
    );
}

/// The same for a key that began a burst of keys and for the keys of the burst: a press on [ Submit ] after the burst starts the run.
#[test]
fn b1039_a_press_on_submit_after_a_burst_of_keys_starts_the_run() {
    let t = later();
    let mut app = form_on_submit();
    let effects = burst_from(&mut app, key(KeyCode::Enter), t);
    assert_eq!(submits(&effects), 0, "{effects:?}");
    let effects = click_submit(&mut app, t + Duration::from_secs(3));
    assert_eq!(submits(&effects), 1, "{effects:?}\n{}", screen(&app));
}

// ---- the loop's own wait, its paste entry, and the events that are no keys ----------------------------------------------------------

/// The loop waits out the window by its own clock. y is sent from the quiet frame; a thread sends e three milliseconds later, stamped
/// one millisecond behind the y, so the e is NOT in the queue when the loop takes the y. A round counts only when the e stood in the
/// queue within half the window after the y was sent, by the clock: the loop wakes a whole window after it took the y, so it finds
/// the e, and the y began a burst. A loop that does not wait lets the y agree before the e comes. A slow host makes a round not
/// count, never red; the rounds go on until ten have counted.
#[tokio::test]
async fn b1039_the_loop_waits_out_the_window_for_a_follower_that_is_not_queued_yet() {
    let mut counted = 0;
    let mut rounds = 0;
    while counted < 10 && rounds < 60 {
        let round = rounds;
        rounds += 1;
        let (reader, rx) = channel();
        let r = Arc::clone(&reader);
        let timely = Arc::new(Mutex::new(None::<bool>));
        let tm = Arc::clone(&timely);
        let hook: Hook = Box::new(move |n, _| {
            if n == QUIET {
                let t = Instant::now();
                send(&r, ch('y'), t);
                let r2 = Arc::clone(&r);
                let tm2 = Arc::clone(&tm);
                std::thread::spawn(move || {
                    std::thread::sleep(ms(3));
                    send(&r2, ch('e'), t + ms(1));
                    *tm2.lock().unwrap() = Some(t.elapsed() < KEY_GAP / 2);
                    // Long after the window the reader ends, and the loop with it.
                    std::thread::sleep(KEY_GAP * 4);
                    end(&r2);
                });
            }
        });
        let out = looped(form_asked(), vec![], Calls::new(), reader, rx, hook).await;
        if *timely.lock().unwrap() != Some(true) {
            continue;
        }
        counted += 1;
        assert!(
            flat(&out.screen).contains(ASKS),
            "round {round}: the y agreed before its window had passed\n{}",
            out.screen
        );
        assert!(
            !out.submitted() && out.starts().is_empty(),
            "round {round}: {:?}",
            out.calls
        );
    }
    assert!(
        counted >= 10,
        "only {counted} of {rounds} rounds had the follower in the queue within half the window"
    );
}

/// Enter on the Submit field and, one millisecond behind it, a paste event are sent from the quiet frame. The paste event makes the
/// Enter the first key of a burst: no run starts. The reader ends four windows later: a loop that gave the paste event to an entry
/// that leaves the Enter held would let it start the run at its wake-up, or at the reader's end.
#[tokio::test]
async fn b1039_the_loop_settles_a_held_enter_on_submit_when_a_paste_event_follows() {
    let (reader, rx) = channel();
    let r = Arc::clone(&reader);
    let hook: Hook = Box::new(move |n, _| {
        if n == QUIET {
            let t = Instant::now();
            send(&r, key(KeyCode::Enter), t);
            if let Some(tx) = r.lock().unwrap().as_ref() {
                let _ = tx.send((Event::Paste("es".to_string()), t + ms(1)));
            }
            let r2 = Arc::clone(&r);
            std::thread::spawn(move || {
                std::thread::sleep(KEY_GAP * 4);
                end(&r2);
            });
        }
    });
    let out = looped(form_on_submit(), vec![], Calls::new(), reader, rx, hook).await;
    println!(
        "B1039 TRIGGER PRESENT: the loop, Enter on Submit and a paste event one millisecond behind it: calls {:?}",
        out.calls
    );
    assert!(
        flat(&out.screen).contains("paste ignored"),
        "the paste event reached the form:\n{}",
        out.screen
    );
    assert!(
        !out.submitted(),
        "the Enter started the run although a paste event followed it inside the window:\n{}",
        out.screen
    );
    assert!(out.starts().is_empty(), "{:?}", out.calls);
}

/// A wheel that keeps turning and a resize are no keys: they leave a held key alone, and it acts when its window has passed.
#[test]
fn b1039_mouse_events_and_a_resize_inside_the_window_leave_a_held_key_alone() {
    use crossterm::event::{MouseEvent, MouseEventKind};
    let t = later();
    let mut app = form_on_submit();
    assert!(term_key(&mut app, key(KeyCode::Enter), t).is_empty());
    for n in [5, 10, 15, 20, 25] {
        let effects = app.handle_mouse_at(
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: 10,
                row: 10,
                modifiers: KeyModifiers::NONE,
            },
            t + ms(n),
        );
        assert!(effects.is_empty(), "{effects:?}");
        assert_eq!(
            due(&app),
            Some(t + KEY_GAP),
            "a wheel notch {n} ms behind the key settled it"
        );
    }
    app.resized();
    assert_eq!(due(&app), Some(t + KEY_GAP), "a resize settled the key");
    let effects = time(&mut app, t + KEY_GAP);
    assert_eq!(submits(&effects), 1, "{effects:?}");
}

// ---- the reader's end: a held key that agrees or sends does nothing ----------------------------------------------------------------

/// The terminal goes away right behind a y on the question about provider data sharing: what was read may be a paste cut short, and
/// nobody sees what an agreement would do. The y agrees to nothing and nothing starts.
#[tokio::test]
async fn b1039_the_loop_lets_no_held_y_agree_when_the_reader_ends() {
    let (reader, rx) = channel();
    let r = Arc::clone(&reader);
    let hook: Hook = Box::new(move |n, _| {
        if n == QUIET {
            send(&r, ch('y'), Instant::now());
            end(&r);
        }
    });
    let out = looped(form_asked(), vec![], Calls::new(), reader, rx, hook).await;
    println!(
        "B1039 TRIGGER PRESENT: the loop, a y and the reader's end right behind it: calls {:?}",
        out.calls
    );
    assert!(
        flat(&out.screen).contains(ASKS),
        "the y agreed at the reader's end\n{}",
        out.screen
    );
    assert!(
        !out.submitted() && out.starts().is_empty(),
        "{:?}",
        out.calls
    );
}

/// The same when the reader ends while the loop waits for the held y (the frame after the loop took it).
#[tokio::test]
async fn b1039_the_loop_lets_no_held_y_agree_when_the_reader_ends_while_it_waits() {
    let (reader, rx) = channel();
    let r = Arc::clone(&reader);
    let hook: Hook = Box::new(move |n, _| {
        if n == QUIET {
            send(&r, ch('y'), Instant::now());
        }
        if n == QUIET + 1 {
            end(&r);
        }
    });
    let out = looped(form_asked(), vec![], Calls::new(), reader, rx, hook).await;
    assert!(
        flat(&out.frames[QUIET]).contains(ASKS),
        "the frame after the y was read still asks\n{}",
        out.frames[QUIET]
    );
    assert!(
        flat(&out.screen).contains(ASKS),
        "the y agreed at the reader's end\n{}",
        out.screen
    );
    assert!(
        !out.submitted() && out.starts().is_empty(),
        "{:?}",
        out.calls
    );
}

/// At the app: each held key that agrees or sends does nothing when the reader ends; a key that neither agrees nor sends acts.
#[test]
fn b1039_a_held_key_that_agrees_or_sends_does_nothing_at_the_readers_end() {
    let t = later();
    // y on the question about provider data sharing.
    let mut app = form_asked();
    assert!(term_key(&mut app, ch('y'), t).is_empty());
    let effects = app.held_key_last();
    assert!(effects.is_empty(), "y on the question: {effects:?}");
    assert!(asks(&app), "{}", screen(&app));
    assert_eq!(due(&app), None, "the key is no longer held");
    // Enter on the Submit field.
    let mut app = form_on_submit();
    assert!(term_key(&mut app, key(KeyCode::Enter), t).is_empty());
    let effects = app.held_key_last();
    assert_eq!(submits(&effects), 0, "Enter on Submit: {effects:?}");
    // Ctrl-S on the form.
    let mut app = form();
    assert!(term_key(&mut app, ctrl('s'), t).is_empty());
    let effects = app.held_key_last();
    assert_eq!(submits(&effects), 0, "Ctrl-S on the form: {effects:?}");
    // Enter in the message box.
    let mut app = message_box("hello");
    assert!(term_key(&mut app, key(KeyCode::Enter), t).is_empty());
    let effects = app.held_key_last();
    assert!(
        effects.is_empty() && seen().is_empty(),
        "Enter in the message box: {effects:?} {:?}",
        seen()
    );
    // Ctrl-S on the answer screen.
    let mut app = answer_screen("go on");
    assert!(term_key(&mut app, ctrl('s'), t).is_empty());
    let effects = app.held_key_last();
    assert!(
        effects.is_empty(),
        "Ctrl-S on the answer screen: {effects:?}"
    );
    // A key that neither agrees nor sends acts: n declines the question.
    let mut app = form_asked();
    assert!(term_key(&mut app, ch('n'), t).is_empty());
    let effects = app.held_key_last();
    assert!(effects.is_empty(), "{effects:?}");
    assert!(!asks(&app), "the n declined: {}", screen(&app));
    // With no key held the reader's end does nothing.
    assert!(app.held_key_last().is_empty());
}

// ---- what the guide and the notes say of the keys that still act inside a burst ----------------------------------------------------

/// The New run form on a fallback model: the model setting names no supported model, so the form refuses to start until the model on
/// the screen is confirmed. The keyboard is on the Model field.
fn form_on_a_fallback_model() -> App {
    let settings = DirectSettings {
        prefs: ham_core::models::ModelPrefs {
            env: Some("opsu".to_string()),
            config: None,
        },
        ..DirectSettings::default()
    };
    let mut app = App::new_direct("n".into(), None, settings);
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    type_text(&mut app, "build x");
    press(&mut app, KeyCode::Tab); // Target
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Right); // --s3-only
    press(&mut app, KeyCode::BackTab); // Prompt
    for _ in 0..5 {
        press(&mut app, KeyCode::Tab); // Target, Repo, Base, Options, Model
    }
    app
}

/// The guide: inside a burst Enter sends no message and answers no question; on the Model field of the New run form it still confirms
/// the model on screen, which writes nothing. The arm reads no calm flag: an Enter of a burst, as its first key and as a later key,
/// confirms the fallback model, causes no effect, and a Ctrl-S typed alone afterwards starts the run.
#[test]
fn b1039_an_enter_of_a_burst_on_the_model_field_confirms_the_model_on_screen_and_writes_nothing() {
    let t = later();
    // The trigger: without a confirmation a Ctrl-S typed alone starts nothing, and the screen names the confirmation.
    let mut app = form_on_a_fallback_model();
    let refused = alone(&mut app, ctrl('s'), t);
    assert_eq!(submits(&refused), 0, "{refused:?}");
    assert!(
        flat(&screen(&app)).contains("to confirm"),
        "the form does not ask for the confirmation:\n{}",
        screen(&app)
    );
    for (order, keys) in [
        ("Enter as the first key", [key(KeyCode::Enter), ch('x')]),
        ("Enter as a later key", [ch('x'), key(KeyCode::Enter)]),
    ] {
        let mut app = form_on_a_fallback_model();
        let mut effects = term_key(&mut app, keys[0], t);
        effects.extend(term_key(&mut app, keys[1], t + ms(1)));
        effects.extend(time(&mut app, t + Duration::from_secs(1)));
        assert!(
            effects.is_empty(),
            "{order}: the burst wrote or sent something: {effects:?}"
        );
        let started = alone(&mut app, ctrl('s'), t + Duration::from_secs(5));
        assert_eq!(
            submits(&started),
            1,
            "{order}: the Enter of the burst did not confirm the model on screen: {started:?}\n{}",
            screen(&app)
        );
    }
}

/// The guide: a pasted `n` or Esc declines the question about provider data sharing. Neither key reads the calm flag: as the first
/// key of a burst and behind a `y`, each takes the question away, and nothing is agreed and nothing starts. Without one of them the
/// question stays.
#[test]
fn b1039_an_n_or_an_esc_of_pasted_text_declines_the_sharing_question() {
    let t = later();
    for (name, k) in [
        ("n", ch('n')),
        ("N", with(KeyCode::Char('N'), KeyModifiers::SHIFT)),
        ("Esc", key(KeyCode::Esc)),
    ] {
        // Behind a y, one millisecond apart.
        let mut app = form_asked();
        let mut effects = term_key(&mut app, ch('y'), t);
        effects.extend(term_key(&mut app, k, t + ms(1)));
        effects.extend(time(&mut app, t + Duration::from_secs(1)));
        assert!(effects.is_empty(), "y then {name}: {effects:?}");
        assert!(
            !asks(&app),
            "y then {name}: the question is still up:\n{}",
            screen(&app)
        );
        // As the first key of the burst.
        let mut app = form_asked();
        let mut effects = term_key(&mut app, k, t);
        effects.extend(term_key(&mut app, key(KeyCode::Right), t + ms(1)));
        effects.extend(time(&mut app, t + Duration::from_secs(1)));
        assert!(effects.is_empty(), "{name} first: {effects:?}");
        assert!(
            !asks(&app),
            "{name} first: the question is still up:\n{}",
            screen(&app)
        );
    }
    // A burst with neither: nothing is agreed and the question stays.
    let mut app = form_asked();
    let effects = burst_from(&mut app, ch('y'), t);
    assert_eq!(submits(&effects), 0, "{effects:?}");
    assert!(asks(&app), "{}", screen(&app));
}

/// A run screen in browse mode whose run delivered its zip.
fn delivered() -> App {
    let mut app = dashboard();
    let events = vec![
        harness(
            1,
            EventType::RunCreated,
            json!({"target": {"mode": "s3-only"}}),
        ),
        harness(
            2,
            EventType::SessionStarted,
            json!({"agentId": "direct", "engine": "cline", "modelId": ham_core::models::DEFAULT_MODEL_ID}),
        ),
        harness(
            3,
            EventType::GoalStatus,
            json!({"status": "complete", "phase": "delivering"}),
        ),
        harness(
            4,
            EventType::DeliveryReady,
            json!({"artifactId": ZIP, "sha256": "ab".repeat(32), "sizeBytes": 2048}),
        ),
        harness(
            5,
            EventType::RunCompleted,
            json!({"status": "complete", "outcome": "reported_done", "label": "Cline reported done"}),
        ),
    ];
    let mut by_shard: BTreeMap<u8, Vec<Envelope>> = BTreeMap::new();
    for e in events {
        let s = harness_protocol::store::event_shard(e.authority, e.agent_id.as_deref());
        by_shard.entry(s).or_default().push(e);
    }
    app.update(Msg::Pages(Ok(by_shard
        .into_iter()
        .map(|(s, events)| {
            let next_after = events.last().map(|e| e.event_id.clone());
            (s, EventsPage { events, next_after })
        })
        .collect())));
    // The app fetches a delivered zip by itself: the download has ended, so `d` fetches it again.
    app.update(Msg::Downloaded {
        run_id: RUN.into(),
        result: Ok(ham::pull::Pulled {
            path: std::path::PathBuf::from("/downloads/x.zip"),
            artifact: zip_view(),
            url: harness_protocol::api::v1::DownloadUrlResponse {
                url: "https://example.test/x.zip".into(),
                expires_at: EXPIRES.into(),
            },
            ranges: vec![(0, 2047)],
            resumed_from: 0,
        }),
    });
    app
}

/// The id of the delivered zip in [`delivered`].
const ZIP: &str = "01K6A00000000000000000ZP01";

/// The delivered zip as the list of artifacts names it.
fn zip_view() -> harness_protocol::api::v1::ArtifactView {
    harness_protocol::api::v1::ArtifactView {
        artifact_id: ZIP.into(),
        kind: harness_protocol::store::ArtifactKind::Zip,
        s3_uri: "s3://b/runs/R1/deliverable/x.zip".into(),
        sha256: "ab".repeat(32),
        size_bytes: 2048,
    }
}

/// A kept arm of browse mode: its name, its key and the effect it makes.
type Arm = (&'static str, KeyEvent, fn(&Effect) -> bool);

/// How many of `effects` the test `is` picks.
fn count(effects: &[Effect], is: fn(&Effect) -> bool) -> usize {
    effects.iter().filter(|e| is(e)).count()
}

/// The notes of the terminal app name the arms that are kept without a read of the calm flag: the editor on the draft in the message
/// box (Ctrl-G) and the keys of browse mode (the second `c`, the second `R`, `f` twice, `C`, `o`, `d` and Enter on an artifact),
/// with `q` and Ctrl-C. This test holds each of them: inside a burst Ctrl-G still hands the draft to the editor, which sends
/// nothing; `q` and Ctrl-C still quit; the second `c` still cancels the run and the second `R` still starts the resume, each a
/// second behind the first key that showed its preview; `f` twice still finishes a run that waits; `C`, `o` and `d` still clone,
/// open and download a delivered zip; and Enter still downloads the artifact under the cursor.
#[test]
fn b1039_the_arms_the_notes_name_as_kept_still_act_inside_a_burst() {
    let t = later();
    let mut app = message_box("hello");
    let mut effects = term_key(&mut app, ch('a'), t);
    effects.extend(term_key(&mut app, ctrl('g'), t + ms(1)));
    effects.extend(time(&mut app, t + Duration::from_secs(1)));
    let edits = effects
        .iter()
        .filter(|e| matches!(e, Effect::EditDraft { .. }))
        .count();
    assert_eq!(edits, 1, "a then Ctrl-G: {effects:?}");
    assert_eq!(
        effects.len(),
        1,
        "the editor on the draft and nothing else: {effects:?}"
    );
    assert!(seen().is_empty(), "the box sent {:?}", seen());

    let mut app = dashboard();
    let effects = burst_from(&mut app, ch('q'), t);
    let quits = effects.iter().filter(|e| matches!(e, Effect::Quit)).count();
    assert_eq!(quits, 1, "q a b in browse mode: {effects:?}");

    // Ctrl-C in browse mode with nothing unsent quits, inside a burst too.
    let mut app = dashboard();
    let effects = burst_from(&mut app, ctrl('c'), t);
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::Quit)),
        1,
        "Ctrl-C a b in browse mode: {effects:?}"
    );

    // The second `c` and the second `R`: the first one, typed alone, shows the preview; the second one, a second later and as the
    // first key of pasted text, runs what the preview named.
    let previews: [Arm; 2] = [
        ("c", ch('c'), |e| matches!(e, Effect::Cancel { .. })),
        ("R", with(KeyCode::Char('R'), KeyModifiers::SHIFT), |e| {
            matches!(e, Effect::RunCommand { .. })
        }),
    ];
    for (name, k, runs) in previews {
        let mut app = dashboard();
        let mut effects = term_key(&mut app, k, t);
        effects.extend(time(&mut app, t + Duration::from_secs(1)));
        assert!(
            effects.is_empty(),
            "the first {name} only shows its preview: {effects:?}"
        );
        // The loop draws the preview and takes its mark.
        let _ = app.take_flush();
        let effects = burst_from(&mut app, k, t + Duration::from_secs(2));
        assert_eq!(
            count(&effects, runs),
            1,
            "the second {name}, then a b: {effects:?}"
        );
    }

    // `f` twice, one millisecond apart, on a run that waits for an answer: the run is finished with what exists.
    let mut app = waiting();
    let mut effects = term_key(&mut app, ch('f'), t);
    effects.extend(term_key(&mut app, ch('f'), t + ms(1)));
    effects.extend(time(&mut app, t + Duration::from_secs(1)));
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::Answer { .. })),
        1,
        "f f one millisecond apart: {effects:?}"
    );

    // `C`, `o` and `d` on a run that delivered its zip.
    let links: [Arm; 3] = [
        ("C", with(KeyCode::Char('C'), KeyModifiers::SHIFT), |e| {
            matches!(e, Effect::Clone { .. })
        }),
        ("o", ch('o'), |e| matches!(e, Effect::OpenDownload { .. })),
        ("d", ch('d'), |e| matches!(e, Effect::Download { .. })),
    ];
    for (name, k, acts) in links {
        let mut app = delivered();
        let effects = burst_from(&mut app, k, t);
        assert_eq!(
            count(&effects, acts),
            1,
            "{name} a b on a delivered run: {effects:?}"
        );
    }

    // Enter on an artifact of the Artifacts screen.
    let mut app = delivered();
    press(&mut app, KeyCode::Char('a'));
    assert_eq!(app.screen(), Screen::Artifacts);
    app.update(Msg::Artifacts(Ok(vec![zip_view()])));
    let effects = burst_from(&mut app, key(KeyCode::Enter), t);
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::DownloadArtifact { .. })),
        1,
        "Enter a b on an artifact: {effects:?}"
    );
}
