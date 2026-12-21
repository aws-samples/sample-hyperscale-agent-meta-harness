//! Issue 520: the New run screen opens on the prompt. The prompt view shows the title, the prompt box with every spare row (18 text lines at
//! 80x24), one line that names the engine, the model and the target, Submit and the keys line. Tab shows today's form (`ui.new_run_layout =
//! "form"` opens it at once), with focus on Target and every value kept. Ctrl-S sends the same start from either view. The form itself is
//! drawn as it always was: its snapshots here equal the `dm_composer_default` snapshots of `tui_model.rs`.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ham::api::{Api, Retry};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::tui::{
    App, ComposerView, DirectSettings, Effect, Field, HelpAnswer, Msg, OwnerLookup, Screen,
    SharingAsk, TargetKind, perform,
};
use ham_core::backends::{BackendInfo, BackendView, Health};
use ham_core::command::{Command, DirectArgs, parse};
use ham_core::config::{Config, NewRunLayout, read_config, set_key};
use ham_core::models::ModelPrefs;
use ham_core::settings::{Applies, DefaultValue, Group, Key, Order};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::support::{self, Fake, REGION, creds};

const SIZES: [(u16, u16); 3] = [(80, 24), (120, 40), (200, 60)];
const PROMPT: &str = "Add a percent_change(a, b) function with tests";
const REPO: &str = "cc:hamh-e2e-python-calc";
const KEYS_LINE: &str = "Tab change settings · Ctrl-S submit · Esc cancel";
const FABLE: &str = "global.anthropic.claude-fable-5-2";
const QUESTION: &str = "Claude Fable 5.2 needs provider data sharing for this run. Agree?";

// ---- helpers ---------------------------------------------------------------------------------------------------------------------

fn press(app: &mut App, c: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(c, KeyModifiers::NONE))
}

fn ctrl_s(app: &mut App) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
}

fn type_text(app: &mut App, s: &str) {
    for ch in s.chars() {
        let effects = press(app, KeyCode::Char(ch));
        assert!(effects.is_empty(), "typing {ch:?} caused {effects:?}");
    }
}

/// The screen as text, the version tag of row 0 left out, as `tui_model.rs` draws it.
fn screen_text(app: &App, w: u16, h: u16) -> String {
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
        out.push_str(if y == 0 {
            ham::tui::version_tag::split_tag(line.trim_end()).0
        } else {
            line.trim_end()
        });
        out.push('\n');
    }
    out
}

fn settings() -> DirectSettings {
    DirectSettings {
        prefs: ModelPrefs::default(),
        rules: None,
        no_rules: true,
    }
}

/// An app on the Runs screen with the repository prefilled, as `tui_model.rs` makes it.
fn fresh() -> App {
    App::new_direct("nonce-1".into(), Some(REPO.into()), settings())
}

/// `n` on the Runs screen of `app`.
fn open(mut app: App) -> App {
    let effects = press(&mut app, KeyCode::Char('n'));
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(app.screen(), Screen::Composer);
    app
}

fn view(app: &App) -> ComposerView {
    app.composer().view
}

fn focus(app: &App) -> Field {
    app.composer().focus
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn rows(text: &str) -> Vec<&str> {
    text.lines().collect()
}

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 3,
        base: Duration::from_millis(10),
    })
}

fn start_args(words: &[&str]) -> DirectArgs {
    let words: Vec<String> = words.iter().map(ToString::to_string).collect();
    match parse(&words).unwrap().command {
        Command::StartDirect(a) => a,
        other => panic!("not a start: {other:?}"),
    }
}

/// The New run screen filled from a start line typed in the chat box: `--new-repo cc:x --base dev`, an option word, a model and an engine.
fn prefilled() -> App {
    let mut app = fresh();
    let args = start_args(&[
        "--prompt",
        PROMPT,
        "--new-repo",
        "cc:x",
        "--base",
        "dev",
        "--input-wait",
        "5",
        "--direct",
        "--model",
        "opus",
        "--engine",
        "opencode",
    ]);
    app.open_start_form(&args);
    assert_eq!(app.screen(), Screen::Composer);
    app
}

/// The values of every field of the screen, to compare before and after a key.
fn values(app: &App) -> String {
    let c = app.composer();
    format!(
        "prompt={:?} caret={:?} kind={:?} repo={:?} base={:?} options={:?} engine={:?} model={:?} source={:?} fallback={} backend={:?}",
        c.prompt.text(),
        c.prompt.cursor(),
        c.kind,
        c.repo.text(),
        c.base.text(),
        c.options.text(),
        c.engine,
        app.chosen_model(),
        c.direct.source,
        c.direct.fallback,
        app.composer_backend(),
    )
}

fn info(alias: &str) -> BackendInfo {
    BackendInfo {
        alias: alias.into(),
        health: Health::Up,
        version: Some("5.05".into()),
        stale: false,
        customer_content: false,
        profile: Some(alias.into()),
    }
}

/// An app that holds two backends, `work` and `spare`, with `pick` picked.
fn two_backends(pick: Option<&str>) -> App {
    let mut app = fresh();
    app.set_backends(
        OwnerLookup(Arc::new(|_| Some("work".to_string()))),
        pick.map(str::to_string),
    );
    app.update(Msg::Backends(Some(BackendView {
        backends: vec![info("work"), info("spare")],
    })));
    app
}

fn sharing_ask() -> SharingAsk {
    SharingAsk {
        args: start_args(&[
            "--prompt",
            "build x",
            "--s3-only",
            "--no-rules",
            "--direct",
            "--model",
            FABLE,
        ]),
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
    }
}

fn click(app: &mut App, x: u16, y: u16) -> Vec<Effect> {
    let at = Instant::now();
    let mut fx = Vec::new();
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        fx.extend(app.handle_mouse_at(
            MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            },
            at,
        ));
    }
    fx
}

// ---- the snapshots ---------------------------------------------------------------------------------------------------------------

#[test]
fn i520_snapshots_of_the_prompt_view_at_three_sizes() {
    let mut app = open(fresh());
    type_text(&mut app, PROMPT);
    for (w, h) in SIZES {
        insta::assert_snapshot!(format!("i520_prompt_view_{w}x{h}"), screen_text(&app, w, h));
    }
}

#[test]
fn i520_snapshots_of_the_form_by_the_setting_equal_todays_form() {
    let mut app = fresh();
    app.set_new_run_layout(NewRunLayout::Form);
    let mut app = open(app);
    type_text(&mut app, PROMPT);
    for (w, h) in SIZES {
        let text = screen_text(&app, w, h);
        let path = format!(
            "{}/tests/snapshots/all__tui_model__dm_composer_default_{w}x{h}.snap",
            env!("CARGO_MANIFEST_DIR")
        );
        let pinned = std::fs::read_to_string(&path).unwrap();
        let body = pinned.splitn(3, "---\n").nth(2).unwrap();
        assert_eq!(text, body, "the form at {w}x{h} is today's form");
        insta::assert_snapshot!(format!("i520_form_by_setting_{w}x{h}"), text);
    }
}

#[test]
fn i520_at_80x24_the_prompt_box_has_18_text_rows_and_the_summary_is_row_22() {
    let mut app = open(fresh());
    type_text(&mut app, PROMPT);
    let text = screen_text(&app, 80, 24);
    let r = rows(&text);
    assert_eq!(r.len(), 24, "{text}");
    assert!(r[0].starts_with("ham · New run · model: "), "{text}");
    assert!(
        r[1].starts_with("┌ ▶ Prompt (Enter adds a line)"),
        "row 2 opens the prompt box\n{text}"
    );
    assert!(
        r[20].starts_with('└'),
        "row 21 closes the prompt box\n{text}"
    );
    let inner = &r[2..20];
    assert_eq!(inner.len(), 18, "18 text rows");
    assert!(inner.iter().all(|l| l.starts_with('│')), "{text}");
    assert!(r[2].contains(PROMPT), "{text}");
    assert!(
        r[21].starts_with(" Runs with: "),
        "row 22 is the summary\n{text}"
    );
    assert!(r[22].contains("[ Submit ]"), "row 23 is Submit\n{text}");
    assert_eq!(r[23], KEYS_LINE, "row 24 is the keys line\n{text}");
    // No box of the form is drawn.
    for hidden in [
        "Target (",
        "Engine (",
        "Repository (",
        "Base ref",
        "Options",
        "Model ",
    ] {
        assert!(
            !text.contains(hidden),
            "{hidden:?} is not on the prompt view\n{text}"
        );
    }
}

#[test]
fn i520_snapshots_of_the_prompt_view_with_an_error_the_sharing_question_and_the_help_panel() {
    // An error: a start with no prompt.
    let mut app = open(fresh());
    assert!(ctrl_s(&mut app).is_empty());
    let text = screen_text(&app, 80, 24);
    assert!(text.contains("error: a prompt is required"), "{text}");
    assert_eq!(
        view(&app),
        ComposerView::Prompt,
        "the refusal stays in the prompt view"
    );
    insta::assert_snapshot!("i520_prompt_view_error_80x24", text);

    // The question about provider data sharing.
    let mut app = open(fresh());
    type_text(&mut app, PROMPT);
    app.update(Msg::SharingAsk(Box::new(sharing_ask())));
    let text = screen_text(&app, 80, 24);
    assert!(flat(&text).contains("for this run. Agree?"), "{text}");
    assert_eq!(view(&app), ComposerView::Prompt);
    insta::assert_snapshot!("i520_prompt_view_sharing_80x24", text);

    // The panel of prompt help.
    let mut app = fresh();
    app.set_prompt_help(true);
    let mut app = open(app);
    type_text(&mut app, "make it faster");
    let id = match ctrl_s(&mut app).as_slice() {
        [Effect::PromptHelp { id, .. }] => *id,
        other => panic!("Ctrl-S did not ask the helper: {other:?}"),
    };
    let asking = screen_text(&app, 80, 24);
    assert!(
        asking.contains("Asking the helper for a clearer prompt"),
        "{asking}"
    );
    assert!(
        asking.contains("Enter send yours now · Esc back"),
        "{asking}"
    );
    assert_eq!(view(&app), ComposerView::Prompt);
    app.update(Msg::PromptHelp {
        id,
        answer: HelpAnswer::Suggestion("Make the parser faster and add a benchmark.".into()),
    });
    let text = screen_text(&app, 80, 24);
    assert!(text.contains(ham::tui::help_panel::TITLE), "{text}");
    assert!(
        text.contains(ham::tui::help_panel::KEYS_WHOLE_PROMPT),
        "{text}"
    );
    assert_eq!(view(&app), ComposerView::Prompt);
    insta::assert_snapshot!("i520_prompt_view_help_panel_80x24", text);
}

// ---- Tab and the values ----------------------------------------------------------------------------------------------------------

#[test]
fn i520_tab_shows_the_form_at_target_and_keeps_every_value() {
    let mut app = prefilled();
    assert_eq!(view(&app), ComposerView::Prompt);
    assert_eq!(focus(&app), Field::Prompt);
    assert_eq!(app.composer().kind, TargetKind::NewRepo);
    let before = values(&app);
    let effects = press(&mut app, KeyCode::Tab);
    assert!(effects.is_empty(), "Tab returns no effect: {effects:?}");
    assert_eq!(view(&app), ComposerView::Form);
    assert_eq!(focus(&app), Field::Target, "one move from Prompt");
    assert_eq!(values(&app), before);
    let text = screen_text(&app, 120, 40);
    assert!(text.contains("▶ Target (←→ changes)"), "{text}");
    assert!(text.contains("Engine (↑↓ changes)"), "{text}");
    // There is no key back from the form: Shift-Tab moves inside the form.
    press(&mut app, KeyCode::BackTab);
    assert_eq!(view(&app), ComposerView::Form);
    assert_eq!(focus(&app), Field::Prompt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i520_ctrl_s_sends_the_same_start_from_the_prompt_view_and_from_the_form() {
    let fake = Fake::start_with(true).await;
    fake.mem.allow_repo(REPO);
    let a = api(&fake);
    let dir = support::scratch("i520-same-start");
    let mut bodies = Vec::new();
    for to_form in [false, true] {
        let mut app = open(fresh());
        type_text(&mut app, PROMPT);
        if to_form {
            press(&mut app, KeyCode::Tab);
            assert_eq!(view(&app), ComposerView::Form);
        } else {
            assert_eq!(view(&app), ComposerView::Prompt);
        }
        let effects = ctrl_s(&mut app);
        assert_eq!(effects.len(), 1, "{effects:?}");
        let msg = perform(&a, Path::new(&*dir), effects.into_iter().next().unwrap())
            .await
            .unwrap();
        assert!(matches!(msg, Msg::Started(Ok(_))), "{msg:?}");
        let posts = fake.mem.posts("/v1/direct/runs");
        let body: Value = serde_json::from_slice(&posts.last().unwrap().body).unwrap();
        bodies.push(body);
    }
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0], bodies[1], "one start, whichever view sent it");
    // Enter on Submit in the prompt view is the same submit.
    let mut app = open(fresh());
    type_text(&mut app, PROMPT);
    press(&mut app, KeyCode::BackTab);
    assert_eq!(focus(&app), Field::Submit);
    assert_eq!(view(&app), ComposerView::Prompt);
    let effects = press(&mut app, KeyCode::Enter);
    assert!(
        matches!(effects.as_slice(), [Effect::SubmitDirect { .. }]),
        "{effects:?}"
    );
}

#[test]
fn i520_shift_tab_moves_between_prompt_and_submit_in_the_prompt_view() {
    let mut app = open(fresh());
    type_text(&mut app, PROMPT);
    press(&mut app, KeyCode::BackTab);
    assert_eq!(focus(&app), Field::Submit);
    assert_eq!(view(&app), ComposerView::Prompt);
    assert!(screen_text(&app, 80, 24).contains("▶ [ Submit ]  (Enter)"));
    press(&mut app, KeyCode::BackTab);
    assert_eq!(focus(&app), Field::Prompt);
    assert_eq!(view(&app), ComposerView::Prompt);
    // Enter in the prompt adds a line, as today.
    assert!(press(&mut app, KeyCode::Enter).is_empty());
    assert_eq!(app.composer().prompt.text(), format!("{PROMPT}\n"));
    assert_eq!(view(&app), ComposerView::Prompt);
}

#[test]
fn i520_esc_then_n_opens_the_prompt_view_again_with_the_draft_kept() {
    let mut app = open(fresh());
    type_text(&mut app, PROMPT);
    press(&mut app, KeyCode::Tab);
    assert_eq!(view(&app), ComposerView::Form);
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.screen(), Screen::Runs);
    let app = open(app);
    assert_eq!(view(&app), ComposerView::Prompt);
    assert_eq!(focus(&app), Field::Prompt);
    assert_eq!(app.composer().prompt.text(), PROMPT);
}

#[test]
fn i520_a_tab_inside_a_burst_switches_nothing() {
    let mut app = open(fresh());
    let t0 = Instant::now() + Duration::from_secs(5);
    app.handle_key_at(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE), t0);
    let fx = app.handle_key_at(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        t0 + Duration::from_millis(2),
    );
    assert!(fx.is_empty(), "{fx:?}");
    assert_eq!(
        view(&app),
        ComposerView::Prompt,
        "a pasted Tab shows no form"
    );
    assert_eq!(focus(&app), Field::Prompt, "and moves no focus");
    app.handle_key_at(
        KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE),
        t0 + Duration::from_millis(4),
    );
    assert!(app.composer().prompt.text().starts_with('a'));
    assert!(app.composer().prompt.text().ends_with('b'));
    // A calm Tab does show the form.
    app.handle_key_at(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        t0 + Duration::from_secs(2),
    );
    assert_eq!(view(&app), ComposerView::Form);
    assert_eq!(focus(&app), Field::Target);
}

#[test]
fn i520_tab_shift_tab_and_ctrl_s_while_an_ask_is_up_do_what_they_do_today() {
    // The question about provider data sharing takes every key: the view and the question stay.
    let mut app = open(fresh());
    type_text(&mut app, PROMPT);
    app.update(Msg::SharingAsk(Box::new(sharing_ask())));
    for code in [KeyCode::Tab, KeyCode::BackTab] {
        assert!(press(&mut app, code).is_empty());
        assert_eq!(view(&app), ComposerView::Prompt, "{code:?}");
        assert!(
            app.composer().sharing.is_some(),
            "{code:?} leaves the question up"
        );
    }
    assert!(ctrl_s(&mut app).is_empty());
    assert!(app.composer().sharing.is_some());
    assert_eq!(view(&app), ComposerView::Prompt);
    // The ask of the helper takes every key too.
    let mut app = fresh();
    app.set_prompt_help(true);
    let mut app = open(app);
    type_text(&mut app, "make it faster");
    assert!(matches!(
        ctrl_s(&mut app).as_slice(),
        [Effect::PromptHelp { .. }]
    ));
    for code in [KeyCode::Tab, KeyCode::BackTab] {
        assert!(press(&mut app, code).is_empty());
        assert_eq!(view(&app), ComposerView::Prompt, "{code:?}");
        assert!(app.composer().help.is_some(), "{code:?} leaves the ask up");
    }
    assert!(ctrl_s(&mut app).is_empty());
    assert!(app.composer().help.is_some());
    assert_eq!(view(&app), ComposerView::Prompt);
}

#[test]
fn i520_a_start_refused_for_the_backend_or_the_model_fallback_shows_that_field() {
    // Two backends, none picked.
    let mut app = open(two_backends(None));
    type_text(&mut app, PROMPT);
    assert_eq!(view(&app), ComposerView::Prompt);
    assert!(ctrl_s(&mut app).is_empty());
    assert_eq!(view(&app), ComposerView::Form);
    assert_eq!(focus(&app), Field::Backend);
    assert!(
        app.composer()
            .error
            .as_deref()
            .is_some_and(|e| e.starts_with("choose the backend for this run")),
        "{:?}",
        app.composer().error
    );
    // A model setting that names no model: the screen is on the fallback until Enter on the Model field.
    let mut app = App::new_direct(
        "nonce-1".into(),
        Some(REPO.into()),
        DirectSettings {
            prefs: ModelPrefs {
                env: None,
                config: Some("zai.glm-5".into()),
            },
            rules: None,
            no_rules: true,
        },
    );
    press(&mut app, KeyCode::Char('n'));
    type_text(&mut app, PROMPT);
    assert!(app.composer().direct.fallback);
    assert_eq!(view(&app), ComposerView::Prompt);
    assert!(ctrl_s(&mut app).is_empty());
    assert_eq!(view(&app), ComposerView::Form);
    assert_eq!(focus(&app), Field::Model);
    assert!(
        app.composer()
            .error
            .as_deref()
            .is_some_and(|e| e.contains("press Enter on the Model field")),
        "{:?}",
        app.composer().error
    );
}

// ---- the setting -----------------------------------------------------------------------------------------------------------------

#[test]
fn i520_the_row_of_ui_new_run_layout() {
    let key = Key::lookup("ui.new_run_layout").expect("the key exists");
    let row = key.row();
    assert_eq!(row.name, "ui.new_run_layout");
    assert_eq!(row.file, ("ui", "new_run_layout"));
    assert_eq!(row.kind.word(), "new-run-layout");
    assert_eq!(row.kind.type_text(), "prompt or form");
    assert_eq!(row.default_text, "prompt");
    assert_eq!(
        row.default,
        DefaultValue::Absent,
        "the client holds the default"
    );
    assert_eq!(row.applies, Applies::NextComposer);
    assert_eq!(row.group, Group::Interface);
    assert_eq!(row.order, Order::FileOnly);
    assert_eq!(row.flag, "");
    assert_eq!(row.env, "");
    assert_eq!(row.wire, None, "no request member");
    assert!(!row.security);
    assert_eq!(row.since, 1);
    assert_eq!(NewRunLayout::default(), NewRunLayout::Prompt);
    assert_eq!(NewRunLayout::parse(" Form "), Some(NewRunLayout::Form));
    assert_eq!(NewRunLayout::parse("wide"), None);
}

#[test]
fn i520_the_reader_returns_form_for_form_and_refuses_another_word() {
    let layout = ham_core::config::new_run_layout;
    assert_eq!(layout(&Config::default()), NewRunLayout::Prompt);
    let read = read_config("configVersion = 1\n\n[ui]\nnew_run_layout = \"form\"\n");
    assert!(!read.findings.has_errors(), "{:?}", read.findings);
    assert_eq!(layout(&read.config), NewRunLayout::Form);
    let read = read_config("configVersion = 1\n\n[ui]\nnew_run_layout = \"prompt\"\n");
    assert!(!read.findings.has_errors(), "{:?}", read.findings);
    assert_eq!(layout(&read.config), NewRunLayout::Prompt);
    let bad = read_config("configVersion = 1\n\n[ui]\nnew_run_layout = \"wide\"\n");
    assert!(bad.findings.has_errors());
    assert!(
        bad.render_errors()
            .contains("`ui.new_run_layout` takes \"prompt\" or \"form\"; the file has"),
        "{}",
        bad.render_errors()
    );
    assert_eq!(layout(&bad.config), NewRunLayout::Prompt);
    // `ham config set` takes the two words and refuses another.
    let cfg = set_key(&Config::default(), "ui.new_run_layout", "form").unwrap();
    assert_eq!(
        ham_core::config::get_key(&cfg, "ui.new_run_layout")
            .unwrap()
            .as_deref(),
        Some("form")
    );
    let written = ham_core::config::render_config(&cfg);
    assert!(written.contains("new_run_layout = \"form\""), "{written}");
    let err = set_key(&Config::default(), "ui.new_run_layout", "wide").unwrap_err();
    assert!(err.to_string().contains("takes prompt or form"), "{err}");
}

fn app_with_file(word: &str) -> App {
    let mut app = fresh();
    let cfg = set_key(&Config::default(), "ui.new_run_layout", word).unwrap();
    ham::cli::apply_ui_settings(&mut app, &|_: &str| None, &cfg);
    app
}

#[test]
fn i520_set_new_run_layout_form_makes_the_next_n_open_the_form_at_prompt() {
    let mut app = fresh();
    assert_eq!(
        app.new_run_layout(),
        NewRunLayout::Prompt,
        "the app starts on the default"
    );
    app.set_new_run_layout(NewRunLayout::Form);
    let app = open(app);
    assert_eq!(view(&app), ComposerView::Form);
    assert_eq!(focus(&app), Field::Prompt);
    // `cli::apply_ui_settings` reads the file.
    let user = open(app_with_file("form"));
    assert_eq!(user.new_run_layout(), NewRunLayout::Form);
    assert_eq!(view(&user), ComposerView::Form);
    let user = open(app_with_file("prompt"));
    assert_eq!(user.new_run_layout(), NewRunLayout::Prompt);
    assert_eq!(view(&user), ComposerView::Prompt);
}

#[test]
fn i520_a_settings_screen_write_reaches_the_next_composer() {
    let root = support::scratch("i520-settings");
    std::fs::create_dir_all(root.join("cfg/ham")).unwrap();
    std::fs::write(root.join("cfg/ham/config.toml"), "region = \"us-east-1\"\n").unwrap();
    let env = |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(root.join("cfg").display().to_string()),
        _ => None,
    };
    let mut app = fresh();
    let effects = press(&mut app, KeyCode::Char('s'));
    for e in effects {
        if let Effect::Settings(job) = e {
            app.update(Msg::Settings(ham::tui::settings::perform(&env, job)));
        }
    }
    assert_eq!(app.screen(), Screen::Settings);
    let done = ham::tui::settings::perform(
        &env,
        ham::tui::settings::Job::Apply {
            key: Key::lookup("ui.new_run_layout").unwrap(),
            op: ham::tui::settings::Op::Set("form".into()),
        },
    );
    app.update(Msg::Settings(done));
    let file = std::fs::read_to_string(root.join("cfg/ham/config.toml")).unwrap();
    assert!(file.contains("new_run_layout = \"form\""), "{file}");
    assert_eq!(app.new_run_layout(), NewRunLayout::Form);
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.screen(), Screen::Runs);
    let app = open(app);
    assert_eq!(
        view(&app),
        ComposerView::Form,
        "the next composer is the form"
    );
}

// ---- the summary line ------------------------------------------------------------------------------------------------------------

/// The summary row of the prompt view (the row that starts with ` Runs with: `).
fn summary(app: &App, w: u16, h: u16) -> String {
    let text = screen_text(app, w, h);
    text.lines()
        .find(|l| l.starts_with(" Runs with: "))
        .unwrap_or_else(|| panic!("no summary line\n{text}"))
        .to_string()
}

#[test]
fn i520_the_summary_names_the_engine_the_model_and_the_target_in_run_words() {
    let app = open(fresh());
    let engine = ham_core::engines::default_engine().name;
    assert_eq!(
        summary(&app, 120, 40),
        format!(" Runs with: {engine} · Claude Sonnet 5.5 · --repo {REPO}")
    );
    let app = prefilled();
    let line = summary(&app, 200, 60);
    let other = ham_core::engines::find(app.composer_engine()).unwrap().name;
    assert_ne!(other, engine, "the start line picked the other engine");
    assert_eq!(
        line,
        format!(" Runs with: {other} · Claude Opus 5.5 · --new-repo cc:x · base dev · options set")
    );
    assert!(!line.contains("input-wait"), "the options are not echoed");
    // --s3-only names no repository.
    let mut app = open(fresh());
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Left); // --s3-only
    assert_eq!(app.composer().kind, TargetKind::S3Only);
    press(&mut app, KeyCode::Esc);
    let app = open(app);
    let line = summary(&app, 120, 40);
    assert!(line.ends_with(" · --s3-only"), "{line}");
    assert!(!line.contains("hamh-e2e"), "{line}");
}

#[test]
fn i520_the_summary_is_one_row_of_at_most_80_columns_cut_with_an_ellipsis() {
    let mut app = fresh();
    let args = start_args(&[
        "--prompt",
        PROMPT,
        "--repo",
        "cc:a-very-long-repository-name-that-goes-on-and-on-for-ever-and-ever",
        "--base",
        "feature/long-branch",
        "--input-wait",
        "5",
        "--direct",
    ]);
    app.open_start_form(&args);
    let text = screen_text(&app, 80, 24);
    let r = rows(&text);
    let line = r[21];
    let engine = ham_core::engines::default_engine().name;
    assert!(
        line.starts_with(&format!(" Runs with: {engine} · ")),
        "{text}"
    );
    assert!(line.chars().count() <= 80, "{line}");
    assert!(line.ends_with('…'), "{line}");
    assert!(
        !line.contains("base "),
        "the optional parts go first: {line}"
    );
    assert!(!line.contains("options set"), "{line}");
    assert!(r[22].contains("[ Submit ]"), "it never wraps\n{text}");
}

#[test]
fn i520_with_two_backends_and_none_picked_the_summary_says_backend_choose() {
    let app = open(two_backends(None));
    let line = summary(&app, 200, 60);
    assert!(line.ends_with(" · backend: choose"), "{line}");
    // With a backend picked, `n` reads that backend's models as it always did (issue 1271), so the screen opens with one effect.
    let mut app = two_backends(Some("spare"));
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    let line = summary(&app, 200, 60);
    assert!(line.ends_with(" · backend spare"), "{line}");
}

// ---- the mouse -------------------------------------------------------------------------------------------------------------------

#[test]
fn i520_a_press_on_the_summary_shows_the_form_at_target() {
    let mut app = open(fresh());
    type_text(&mut app, PROMPT);
    let text = screen_text(&app, 80, 24);
    assert!(rows(&text)[21].starts_with(" Runs with: "), "{text}");
    click(&mut app, 10, 21);
    assert_eq!(view(&app), ComposerView::Form);
    assert_eq!(focus(&app), Field::Target);
}

#[test]
fn i520_a_press_where_the_forms_model_box_would_be_does_nothing_in_the_prompt_view() {
    let mut form = fresh();
    form.set_new_run_layout(NewRunLayout::Form);
    let form = open(form);
    let text = screen_text(&form, 80, 24);
    let y = rows(&text)
        .iter()
        .position(|l| l.contains("Claude Opus 5.5"))
        .unwrap() as u16;
    let mut app = open(fresh());
    type_text(&mut app, PROMPT);
    // Submit: at 80x24 the form's Model row falls inside the prompt box, so the press moves the focus back to Prompt and nothing else.
    press(&mut app, KeyCode::BackTab);
    let before = values(&app);
    screen_text(&app, 80, 24);
    let fx = click(&mut app, 10, y);
    assert!(fx.is_empty(), "{fx:?}");
    assert_eq!(view(&app), ComposerView::Prompt);
    assert_eq!(values(&app), before, "no model was picked");
    assert_ne!(focus(&app), Field::Model);
    assert_eq!(focus(&app), Field::Prompt, "the press is on the prompt box");
}
