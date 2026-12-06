//! Prompt help, the small points of the form while the ask is up and of the client's own reading of the answer.
//!
//! While the helper is asked or its suggestion shows, Ctrl-C does what Esc does (the form with the typed text), and a press of the
//! mouse moves no focus and changes no pick. The client reads a text as a suggestion only beside the word `ok`, and never a text that
//! holds the tags of the helper's request. The line that names `ham update` is said once, however many backends are older.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ham::tui::{App, DirectSettings, Effect, HelpAnswer, Msg, OwnerLookup, Screen, help_answer};
use ham_core::backends::{BackendInfo, BackendView, Health};
use ham_core::models::ModelPrefs;
use ham_core::runfilter::{IndexedRead, RunsRead};
use harness_protocol::api::v1::{PromptHelpResponse, StartRunResponse};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

const PROMPT: &str = "fix the flaky login test";
const CLEARER: &str = "Find out why the login test fails some of the time and fix the cause. Keep what the test checks.";
const ASKING: &str = "Asking the helper for a clearer prompt";
const PANEL: &str = "Prompt help: nothing is sent yet";
const UPDATE_LINE: &str = "Prompt help needs a newer backend: run `ham update`.";

fn press(app: &mut App, c: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(c, KeyModifiers::NONE))
}

fn ctrl(app: &mut App, c: char) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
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

fn screen_text(app: &App) -> String {
    screen_at(app, 140, 50)
}

fn new_app() -> App {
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
    app
}

/// Opens the New run form, types the prompt and picks the target that needs no repository. The Target has the keyboard afterwards.
fn fill(app: &mut App) {
    press(app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    app.handle_paste(PROMPT.to_string());
    press(app, KeyCode::Tab); // Target
    press(app, KeyCode::Right);
    press(app, KeyCode::Right); // no repository
}

fn form() -> App {
    let mut app = new_app();
    fill(&mut app);
    app
}

/// Ctrl-S on the form: the id of the ask it made and the backend the ask is aimed at.
fn ask(app: &mut App) -> (u64, Option<String>) {
    let fx = ctrl(app, 's');
    match fx.as_slice() {
        [
            Effect::PromptHelp {
                id,
                prompt,
                backend,
            },
        ] => {
            assert_eq!(prompt, PROMPT, "the ask carries the typed text");
            (*id, backend.clone())
        }
        other => panic!("Ctrl-S did not ask the helper: {other:?}"),
    }
}

fn suggest(app: &mut App, id: u64) {
    let fx = app.update(Msg::PromptHelp {
        id,
        answer: HelpAnswer::Suggestion(CLEARER.to_string()),
    });
    assert!(fx.is_empty(), "{fx:?}");
}

#[test]
fn b668_ctrl_c_while_the_ask_is_up_does_what_esc_does() {
    // With the keyboard in the Prompt box and on the Target: Ctrl-C would empty the box in the first case and warn of a quit in the second.
    for in_the_prompt_box in [true, false] {
        let mut app = form();
        if in_the_prompt_box {
            press(&mut app, KeyCode::BackTab);
        }
        let before = screen_text(&app);
        assert!(before.contains(PROMPT), "{before}");

        // While the helper is asked.
        let (id, _) = ask(&mut app);
        assert!(screen_text(&app).contains(ASKING));
        assert!(ctrl(&mut app, 'c').is_empty());
        assert_eq!(app.screen(), Screen::Composer);
        assert_eq!(
            screen_text(&app),
            before,
            "the form with the typed text, as before Ctrl-S"
        );
        // The ask is gone: its answer opens nothing.
        suggest(&mut app, id);
        assert_eq!(screen_text(&app), before);

        // Under the panel.
        let (id, _) = ask(&mut app);
        suggest(&mut app, id);
        assert!(screen_text(&app).contains(PANEL));
        assert!(ctrl(&mut app, 'c').is_empty());
        assert_eq!(screen_text(&app), before);
        // The form works as before: the next Ctrl-S asks with the typed text (`ask` holds that).
        ask(&mut app);
    }

    // Without an ask Ctrl-C keeps its meaning on the form: it empties the box that has the keyboard.
    let mut app = form();
    press(&mut app, KeyCode::BackTab);
    assert!(ctrl(&mut app, 'c').is_empty());
    assert!(!screen_text(&app).contains(PROMPT));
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

/// The column and the row of the first place on the screen that holds `words`, moved by `(dx, dy)`.
fn place(text: &str, words: &str, dx: u16, dy: u16) -> (u16, u16) {
    let (y, line) = text
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(words))
        .unwrap_or_else(|| panic!("no {words:?} on the screen:\n{text}"));
    let x = line[..line.find(words).unwrap()].chars().count();
    (x as u16 + dx, y as u16 + dy)
}

#[test]
fn b668_a_press_while_the_ask_is_up_moves_no_focus_and_changes_no_pick() {
    let (w, h) = (100u16, 40u16);
    let mut app = form();
    let before = screen_at(&app, w, h);
    let t = Instant::now() + Duration::from_secs(5);
    // What a press does to the form when no ask is up.
    let changes = |x: u16, y: u16| {
        let mut probe = form();
        screen_at(&probe, w, h);
        click(&mut probe, x, y, t);
        screen_at(&probe, w, h) != before
    };
    // A row of the model list that a press picks (a model that is not the picked one), the inside of the Options box and the inside
    // of the Prompt box.
    let model = before
        .lines()
        .enumerate()
        .filter(|(_, l)| l.contains("( ) ") && l.contains(" ctx "))
        .map(|(y, l)| {
            let x = l[..l.find("( ) ").unwrap()].chars().count();
            (x as u16 + 6, y as u16)
        })
        .find(|(x, y)| changes(*x, *y))
        .unwrap_or_else(|| panic!("no model row that a press picks:\n{before}"));
    let places = [
        model,
        place(&before, "Options", 2, 1),
        place(&before, "Prompt (", 2, 1),
    ];
    // TRIGGER PRESENT: without an ask a press at each of these places changes the form (the pick, or the box that has the keyboard).
    for (x, y) in places {
        assert!(
            changes(x, y),
            "a press at {x},{y} changes the form when no ask is up"
        );
    }

    // While the helper is asked.
    let (id, _) = ask(&mut app);
    let asking = screen_at(&app, w, h);
    assert!(asking.contains(ASKING), "{asking}");
    for (i, (x, y)) in places.iter().enumerate() {
        let fx = click(&mut app, *x, *y, t + Duration::from_secs(10 + i as u64));
        assert!(fx.is_empty(), "{fx:?}");
        assert_eq!(
            screen_at(&app, w, h),
            asking,
            "a press at {x},{y} changed the form while the helper is asked"
        );
    }

    // Under the panel.
    suggest(&mut app, id);
    let panel = screen_at(&app, w, h);
    assert!(panel.contains(PANEL), "{panel}");
    for (i, (x, y)) in places.iter().enumerate() {
        let fx = click(&mut app, *x, *y, t + Duration::from_secs(20 + i as u64));
        assert!(fx.is_empty(), "{fx:?}");
        assert_eq!(
            screen_at(&app, w, h),
            panel,
            "a press at {x},{y} changed the panel"
        );
    }

    // Esc: the form is the one that was checked, with the same pick and the keyboard where it was.
    press(&mut app, KeyCode::Esc);
    assert_eq!(screen_at(&app, w, h), before);
}

#[test]
fn b668_other_keys_of_the_app_do_nothing_while_the_ask_is_up() {
    // Ctrl-O (the open-anything box of other screens), Ctrl-L (repaint), Tab and a letter: the ask stays as it is and nothing starts.
    let mut app = form();
    let (id, _) = ask(&mut app);
    suggest(&mut app, id);
    let panel = screen_text(&app);
    for c in ['o', 'l', 's', 'x'] {
        assert!(ctrl(&mut app, c).is_empty(), "Ctrl-{c}");
    }
    for code in [
        KeyCode::Tab,
        KeyCode::BackTab,
        KeyCode::Char('x'),
        KeyCode::Home,
    ] {
        assert!(press(&mut app, code).is_empty(), "{code:?}");
    }
    assert_eq!(screen_text(&app), panel);
}

fn answer(state: &str, suggestion: Option<&str>) -> PromptHelpResponse {
    serde_json::from_value(json!({"suggestion": suggestion, "state": state})).unwrap()
}

#[test]
fn b668_the_client_reads_a_suggestion_only_beside_the_word_ok() {
    assert_eq!(
        help_answer(Ok(answer("ok", Some(CLEARER)))),
        HelpAnswer::Suggestion(CLEARER.to_string())
    );
    assert_eq!(help_answer(Ok(answer("ok", None))), HelpAnswer::Nothing);
    assert_eq!(
        help_answer(Ok(answer("ok", Some("  \n")))),
        HelpAnswer::Nothing
    );
    // A text beside any other word is not read: the stage's word decides.
    assert_eq!(
        help_answer(Ok(answer("off", Some(CLEARER)))),
        HelpAnswer::Off
    );
    assert_eq!(
        help_answer(Ok(answer("failed", Some(CLEARER)))),
        HelpAnswer::Failed
    );
    assert_eq!(
        help_answer(Ok(answer("later", Some(CLEARER)))),
        HelpAnswer::Failed
    );
}

#[test]
fn b668_a_text_that_holds_the_tags_of_the_helpers_request_is_no_suggestion() {
    // The tags are those the helper's request is wrapped in.
    let turn = ham_core::prompthelp::user_turn(PROMPT);
    assert!(
        turn.starts_with("<request>") && turn.ends_with("</request>"),
        "{turn}"
    );
    // A reply that gives the request back in its tags, whole or in part, is a reply the form cannot use: the run starts with the typed
    // text and the line says that prompt help was not available.
    for text in [
        "<request>Fix it well.</request>",
        "<request>\nFix it well.\n</request>",
        "Fix it well.</request>",
        "<request> Fix it well.",
    ] {
        assert_eq!(
            help_answer(Ok(answer("ok", Some(text)))),
            HelpAnswer::Failed,
            "{text:?}"
        );
    }
    // A text that names other markup is a suggestion like any other.
    let markup = "Rename the <div> of the header to <header>.";
    assert_eq!(
        help_answer(Ok(answer("ok", Some(markup)))),
        HelpAnswer::Suggestion(markup.to_string())
    );
}

fn backend(alias: &str) -> BackendInfo {
    BackendInfo {
        alias: alias.into(),
        health: Health::Up,
        version: Some("5.05".into()),
        stale: false,
        customer_content: true,
        profile: Some(alias.into()),
    }
}

fn started(app: &mut App, run_id: &str) {
    app.update(Msg::Started(Ok(StartRunResponse {
        run_id: run_id.into(),
        status: harness_protocol::goal::GoalStatus::Active,
        upload: None,
        waits_for_update: false,
    })));
    assert_eq!(app.screen(), Screen::Dashboard);
}

/// Opens a new form on the client with two backends, moves the pick of the backend one step and asks. The ask's backend comes back.
fn ask_on_the_next_backend(app: &mut App) -> (u64, String) {
    for _ in 0..3 {
        if app.screen() == Screen::Runs {
            break;
        }
        press(app, KeyCode::Esc);
    }
    assert_eq!(app.screen(), Screen::Runs);
    fill(app);
    // The Backend box: Repository, Base ref, Options, Backend.
    for _ in 0..4 {
        press(app, KeyCode::Tab);
    }
    press(app, KeyCode::Right);
    let (id, backend) = ask(app);
    (id, backend.expect("the ask names its backend"))
}

#[test]
fn b668_the_line_that_names_ham_update_is_said_once_for_two_older_backends() {
    let mut app = new_app();
    app.set_backends(OwnerLookup(Arc::new(|_| Some("work".to_string()))), None);
    app.update(Msg::RunsIndexed(Ok(IndexedRead {
        read: RunsRead::All(Vec::new()),
        index: Vec::new(),
    })));
    app.update(Msg::Backends(Some(BackendView {
        backends: vec![backend("work"), backend("lab")],
    })));

    // The first older backend: the run starts with the typed text and the line names `ham update`.
    let (id, first) = ask_on_the_next_backend(&mut app);
    let fx = app.update(Msg::PromptHelp {
        id,
        answer: HelpAnswer::OldStage,
    });
    assert!(
        matches!(fx.as_slice(), [Effect::SubmitDirectOn { backend, args, .. }] if *backend == first && args.prompt == PROMPT),
        "{fx:?}"
    );
    started(&mut app, "01M4ZHFBV5SDX7J92E6YRH4QTW");
    assert!(screen_text(&app).contains(UPDATE_LINE), "the line, once");

    // The second older backend is asked (it has not answered yet), its run starts too, and the line is not said again.
    let (id, second) = ask_on_the_next_backend(&mut app);
    assert_ne!(second, first, "the other backend");
    let fx = app.update(Msg::PromptHelp {
        id,
        answer: HelpAnswer::OldStage,
    });
    assert!(
        matches!(fx.as_slice(), [Effect::SubmitDirectOn { backend, .. }] if *backend == second),
        "{fx:?}"
    );
    started(&mut app, "01M4ZHFBV5SDX7J92E6YRH4QTX");
    let text = screen_text(&app);
    assert!(
        !text.contains("Prompt help needs a newer backend"),
        "the line was said a second time:\n{text}"
    );
}

/// The prompt of the start among `effects`, when one went out.
fn start_prompt(effects: &[Effect]) -> Option<String> {
    effects.iter().find_map(|e| match e {
        Effect::SubmitDirect { args, .. } | Effect::SubmitDirectOn { args, .. } => {
            Some(args.prompt.clone())
        }
        _ => None,
    })
}

#[test]
fn b668_the_words_of_the_keys_line_can_be_pressed_while_the_ask_is_up() {
    // A press on a box or a row changes nothing while the ask is up (the test above). The words of the keys line name keys, and a
    // press on them is that key: `Esc ...` goes back to the form, `Enter send yours` starts the run with the typed text, and
    // `s send the suggestion` starts it with the suggestion.
    let (w, h) = (100u16, 40u16);
    let t = Instant::now() + Duration::from_secs(5);

    // Under the panel: Esc.
    let mut app = form();
    let before = screen_at(&app, w, h);
    let (id, _) = ask(&mut app);
    screen_at(&app, w, h);
    suggest(&mut app, id);
    let panel = screen_at(&app, w, h);
    assert!(panel.contains(PANEL), "{panel}");
    let (x, y) = place(&panel, "Esc back to the form", 1, 0);
    let fx = click(&mut app, x, y, t);
    assert!(fx.is_empty(), "{fx:?}");
    assert_eq!(
        screen_at(&app, w, h),
        before,
        "a press on the words of Esc goes back to the form"
    );

    // Under the panel: Enter.
    let (id, _) = ask(&mut app);
    screen_at(&app, w, h);
    suggest(&mut app, id);
    let panel = screen_at(&app, w, h);
    let (x, y) = place(&panel, "Enter send yours", 1, 0);
    let fx = click(&mut app, x, y, t + Duration::from_secs(10));
    assert_eq!(start_prompt(&fx).as_deref(), Some(PROMPT), "{fx:?}");

    // Under the panel: s.
    let mut app = form();
    let (id, _) = ask(&mut app);
    screen_at(&app, w, h);
    suggest(&mut app, id);
    let panel = screen_at(&app, w, h);
    let (x, y) = place(&panel, "s send the suggestion", 1, 0);
    let fx = click(&mut app, x, y, t + Duration::from_secs(20));
    assert_eq!(start_prompt(&fx).as_deref(), Some(CLEARER), "{fx:?}");

    // While the helper is asked: Esc, then Enter.
    let mut app = form();
    let before = screen_at(&app, w, h);
    ask(&mut app);
    let asking = screen_at(&app, w, h);
    assert!(asking.contains(ASKING), "{asking}");
    let (x, y) = place(&asking, "Esc back", 1, 0);
    let fx = click(&mut app, x, y, t + Duration::from_secs(30));
    assert!(fx.is_empty(), "{fx:?}");
    assert_eq!(screen_at(&app, w, h), before);
    ask(&mut app);
    let asking = screen_at(&app, w, h);
    let (x, y) = place(&asking, "Enter send yours now", 1, 0);
    let fx = click(&mut app, x, y, t + Duration::from_secs(40));
    assert_eq!(start_prompt(&fx).as_deref(), Some(PROMPT), "{fx:?}");
}
