//! The review of the preview switch: the terminal app and the shell agree about an engine `engine.preview` turns on. A start line or a
//! `ham continue` typed in the message box is read with the preview list, as the shell reads it; a model that `default_model` or `HAMH_MODEL`
//! names and the preview engine does not list gives way to that engine's default row with one note; the `/engines` panel names the preview
//! engine as a preview; a write on the Settings screen reaches the Engine box, `/engine` and the composer without a restart, and the Settings
//! screen's model list is the built-in one; the preview line says what a preview is.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;
#[allow(unused_imports)]
use crate::chatfx;
#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::tui::settings::{self, Job, Op};
use ham::tui::{App, DirectSettings, Effect, Msg, Screen};
use ham_core::config::parse_config;
use ham_core::settings::{Key, ROWS};
use home::{ham, ham_env, text};
use serde_json::Value;
use support::Fake;

const SOL: &str = "aws-mantle/openai.gpt-6.2-sol";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const CLAUSE: &str = "to try it as a preview, run ham config set engine.preview codex";
const PREVIEW_TABLE: &str = "configVersion = 1\n\n[engine]\npreview = [\"codex\"]\n";
const PREVIEW_LINE: &str = "Codex is a preview engine in this release; engine.preview in config.toml turned it on. Codex has not passed this release's gate yet and its behaviour may change.";

/// The screen and the words compared without blanks and box borders: a panel wraps its text inside its borders.
fn flat(t: &str) -> String {
    t.chars()
        .filter(|c| !c.is_whitespace() && !('\u{2500}'..='\u{257f}').contains(c))
        .collect()
}

/// The settings of a file with or without `engine.preview = ["codex"]`, told to the app as `ham` tells it at start.
fn told(app: &mut App, preview: bool) {
    let text = if preview {
        PREVIEW_TABLE.to_string()
    } else {
        "configVersion = 1\n".to_string()
    };
    let cfg = parse_config(&text).unwrap();
    let no_env = |_: &str| None;
    ham::cli::apply_ui_settings(app, &no_env, &cfg);
}

// ---- finding 1: the message box reads a typed line with the preview list ----------------------------------------------------------

#[test]
fn d524pfix_a_typed_start_line_on_codex_opens_the_new_run_form_only_with_the_setting() {
    let line = "ham \"create hello.txt\" --s3-only --direct --engine codex";
    let mut app = chatfx::ready(chatfx::finished_events());
    told(&mut app, true);
    let mut clock = chatfx::Clock::new();
    chatfx::send(&mut app, &mut clock, line);
    let shown = chatfx::screen(&app, 160, 50);
    assert_eq!(app.screen(), Screen::Composer, "{shown}");
    assert_eq!(app.composer_engine(), "codex", "{shown}");
    assert!(shown.contains("Codex (preview)"), "{shown}");

    let mut app = chatfx::ready(chatfx::finished_events());
    told(&mut app, false);
    let mut clock = chatfx::Clock::new();
    chatfx::send(&mut app, &mut clock, line);
    let shown = flat(&chatfx::screen(&app, 160, 50));
    assert_ne!(app.screen(), Screen::Composer, "{shown}");
    assert!(shown.contains(&flat("Nothing was sent")), "{shown}");
    assert!(shown.contains(&flat(CLAUSE)), "{shown}");
}

#[test]
fn d524pfix_a_typed_continue_on_codex_is_accepted_only_with_the_setting() {
    let line = format!("ham continue {} 'add the docs' --engine codex", chatfx::RUN);
    let mut app = chatfx::ready(chatfx::finished_events());
    told(&mut app, true);
    let mut clock = chatfx::Clock::new();
    let effects = chatfx::send(&mut app, &mut clock, &line);
    let shown = flat(&chatfx::screen(&app, 160, 50));
    assert!(
        effects.is_empty(),
        "a follow-up ran without its second Enter: {effects:?}"
    );
    assert!(!shown.contains(&flat("Nothing was sent")), "{shown}");
    assert!(shown.contains(&flat("ham continue")), "{shown}");
    // The second Enter hands the terminal to a child `ham continue` with the engine as typed.
    let effects = chatfx::enter(&mut app, &mut clock, 400);
    match effects.as_slice() {
        [Effect::RunTerminal { argv }] => {
            assert!(
                argv.windows(2)
                    .any(|w| w[0] == "--engine" && w[1] == "codex"),
                "{argv:?}"
            );
        }
        other => panic!("{other:?}\n{shown}"),
    }

    let mut app = chatfx::ready(chatfx::finished_events());
    told(&mut app, false);
    let mut clock = chatfx::Clock::new();
    let effects = chatfx::send(&mut app, &mut clock, &line);
    let shown = flat(&chatfx::screen(&app, 160, 50));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(shown.contains(&flat("Nothing was sent")), "{shown}");
    assert!(shown.contains(&flat(CLAUSE)), "{shown}");
}

// ---- finding 2: a model of default_model or HAMH_MODEL the preview engine does not list --------------------------------------------

fn start(extra: &[&'static str]) -> Vec<&'static str> {
    let mut a = vec![
        "create hello.txt",
        "--s3-only",
        "--direct",
        "--no-rules",
        "--json",
    ];
    a.extend_from_slice(extra);
    a
}

fn add_to_config(h: &home::Home, extra: &str) {
    let file = h.config.join("ham/config.toml");
    let mut t = std::fs::read_to_string(&file).unwrap();
    t.push_str(extra);
    std::fs::write(file, t).unwrap();
}

/// The one start the stand-in server took: its engine and its model.
fn started(fake: &Fake) -> (String, String) {
    let posts = fake.mem.posts("/v1/direct/runs");
    assert_eq!(posts.len(), 1, "{} starts", posts.len());
    let body: Value = serde_json::from_slice(&posts[0].body).unwrap();
    (
        body["engine"].as_str().unwrap_or_default().to_string(),
        body["model"].as_str().unwrap_or_default().to_string(),
    )
}

/// The lines of `err` that name both models.
fn notes(err: &str) -> Vec<&str> {
    err.lines()
        .filter(|l| l.contains("Claude Opus 5.5") && l.contains("GPT-6.2 Sol"))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d524pfix_a_default_model_codex_does_not_list_gives_way_to_its_default_row_with_one_note() {
    // default_model in config.toml names a model of the built-in list.
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "d524pfix-file-model");
    add_to_config(&h, &format!("defaultModel = \"{OPUS}\"\n{PREVIEW_TABLE}"));
    let o = ham(&h, &start(&["--engine", "codex"])).await;
    let err = text(&o.stderr);
    assert_eq!(o.status.code(), Some(0), "{}{err}", text(&o.stdout));
    assert_eq!(
        started(&fake),
        ("codex".to_string(), SOL.to_string()),
        "{err}"
    );
    let n = notes(&err);
    assert_eq!(n.len(), 1, "one note names both models:\n{err}");
    assert!(n[0].contains("default_model"), "{err}");

    // HAMH_MODEL does the same.
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "d524pfix-env-model");
    add_to_config(&h, PREVIEW_TABLE);
    let o = ham_env(
        &h,
        &start(&["--engine", "codex"]),
        &[("HAMH_MODEL", "opus")],
    )
    .await;
    let err = text(&o.stderr);
    assert_eq!(o.status.code(), Some(0), "{}{err}", text(&o.stdout));
    assert_eq!(
        started(&fake),
        ("codex".to_string(), SOL.to_string()),
        "{err}"
    );
    let n = notes(&err);
    assert_eq!(n.len(), 1, "one note names both models:\n{err}");
    assert!(n[0].contains("HAMH_MODEL"), "{err}");

    // An explicit --model that Codex does not list is refused as before, and nothing is sent.
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "d524pfix-flag-model");
    add_to_config(&h, PREVIEW_TABLE);
    let o = ham(&h, &start(&["--engine", "codex", "--model", "opus"])).await;
    let err = text(&o.stderr);
    assert_ne!(o.status.code(), Some(0), "{}{err}", text(&o.stdout));
    assert!(err.contains("unknown model"), "{err}");
    assert!(err.contains("--model"), "{err}");
    assert!(
        fake.mem.posts("/v1/direct/runs").is_empty(),
        "a run was started"
    );
}

// ---- finding 3: the /engines panel ------------------------------------------------------------------------------------------------

fn engines_panel(preview: bool) -> String {
    let (mut app, mut clock) = chat_support::ready();
    told(&mut app, preview);
    chat_support::send(&mut app, &mut clock, "/engines");
    chat_support::screen(&app)
}

#[test]
fn d524pfix_the_engines_panel_names_codex_a_preview_only_with_the_setting() {
    let off = engines_panel(false);
    let on = engines_panel(true);
    let not_yet = format!("codex      {}", ham_core::engines::NOT_YET_SHORT);
    let preview = format!("codex      {}", ham_core::engines::PREVIEW_NOTE);
    assert!(off.contains(&not_yet), "{off}");
    assert!(on.contains(&preview), "{on}");
    assert!(!on.contains(&not_yet), "{on}");
    // Only the row of Codex differs: every other line of the screen is the same with and without the setting.
    let off_lines: Vec<&str> = off.lines().collect();
    let on_lines: Vec<&str> = on.lines().collect();
    assert_eq!(off_lines.len(), on_lines.len(), "{off}\n{on}");
    let differ: Vec<(&str, &str)> = off_lines
        .iter()
        .zip(&on_lines)
        .filter(|(a, b)| a != b)
        .map(|(a, b)| (*a, *b))
        .collect();
    assert_eq!(differ.len(), 1, "{differ:?}");
    // The panel pads its rows to its border, so the row is compared without blanks and borders.
    assert_eq!(
        flat(&differ[0].0.replace(&not_yet, &preview)),
        flat(differ[0].1),
        "{differ:?}"
    );
}

// ---- finding 4: a write on the Settings screen -------------------------------------------------------------------------------------

/// A scratch config folder for the Settings screen.
struct World {
    root: std::path::PathBuf,
}

impl World {
    fn new(label: &str) -> World {
        let root = support::scratch(label);
        std::fs::create_dir_all(root.join("cfg/ham")).unwrap();
        std::fs::write(root.join("cfg/ham/config.toml"), "configVersion = 1\n").unwrap();
        World { root }
    }

    fn env(&self) -> impl Fn(&str) -> Option<String> + '_ {
        move |k: &str| (k == "XDG_CONFIG_HOME").then(|| self.root.join("cfg").display().to_string())
    }

    fn read(&self) -> String {
        std::fs::read_to_string(self.root.join("cfg/ham/config.toml")).unwrap()
    }
}

fn key(app: &mut App, code: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}

/// What the event loop does with the Settings effects: `perform` runs them against the world and the answer goes back to the app.
fn feed(app: &mut App, w: &World, effects: Vec<Effect>) {
    let env = w.env();
    for e in effects {
        if let Effect::Settings(job) = e {
            let done = settings::perform(&env, job);
            app.update(Msg::Settings(done));
        }
    }
}

/// One write of the Settings screen, as its Enter hands it to the event loop.
fn write(app: &mut App, w: &World, key: Key, value: &str) {
    feed(
        app,
        w,
        vec![Effect::Settings(Job::Apply {
            key,
            op: Op::Set(value.to_string()),
        })],
    );
}

/// The label of a row of the Settings screen (`   Model   ...` or ` ▶ Model   ...`).
fn row_label(line: &str) -> Option<String> {
    let rest = line
        .strip_prefix(" ▶ ")
        .or_else(|| line.strip_prefix("   "))?;
    let label = rest.split("  ").next()?.trim_end();
    (!label.is_empty() && !label.starts_with(' ')).then(|| label.to_string())
}

fn settings_screen(app: &App) -> String {
    chatfx::screen(app, 120, 90)
}

#[test]
fn d524pfix_a_settings_write_reaches_the_engine_box_and_the_settings_models_stay_built_in() {
    let w = World::new("d524pfix-settings");
    let mut app = App::new_direct(
        "n".into(),
        None,
        DirectSettings {
            no_rules: true,
            ..DirectSettings::default()
        },
    );
    app.set_now(1_792_000_000);
    // The app started with a file that turns no preview on.
    told(&mut app, false);
    let effects = key(&mut app, KeyCode::Char('s'));
    assert_eq!(app.screen(), Screen::Settings);
    feed(&mut app, &w, effects);
    write(&mut app, &w, Key::EnginePreview, "codex");
    assert!(w.read().contains("preview = [\"codex\"]"), "{}", w.read());
    write(&mut app, &w, Key::DefaultEngine, "codex");
    assert!(
        w.read().contains("defaultEngine = \"codex\""),
        "{}",
        w.read()
    );
    // Back on the Runs list, the New run screen opens on Codex, which its Engine box lists as a preview.
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    let shown = chatfx::screen(&app, 160, 40);
    assert!(shown.contains("Codex (preview)"), "{shown}");
    assert_eq!(app.composer_engine(), "codex", "{shown}");

    // The composer was left on Codex; the Settings screen's model list is still the built-in one.
    key(&mut app, KeyCode::Esc);
    assert_ne!(app.screen(), Screen::Composer);
    let effects = key(&mut app, KeyCode::Char('s'));
    assert_eq!(app.screen(), Screen::Settings);
    feed(&mut app, &w, effects);
    key(&mut app, KeyCode::Home);
    let mut found = false;
    for _ in 0..(ROWS.len() + 8) {
        let marked = settings_screen(&app)
            .lines()
            .find(|l| l.contains('▶'))
            .unwrap_or_default()
            .to_string();
        if row_label(&marked).as_deref() == Some("Model") {
            found = true;
            break;
        }
        key(&mut app, KeyCode::Down);
    }
    assert!(found, "{}", settings_screen(&app));
    assert!(key(&mut app, KeyCode::Enter).is_empty());
    let shown = settings_screen(&app);
    for m in ham_core::models::builtin()
        .models()
        .iter()
        .filter(|m| m.selectable())
    {
        assert!(
            shown.contains(&m.name),
            "{} is not listed:\n{shown}",
            m.name
        );
    }
}

// ---- finding 5: what the preview line says ----------------------------------------------------------------------------------------

#[test]
fn d524pfix_the_preview_line_says_what_a_preview_is_on_one_line() {
    let codex = ham_core::engines::find("codex").unwrap();
    let line = codex.say(ham_core::engines::PREVIEW_LINE);
    assert_eq!(line, PREVIEW_LINE);
    assert_eq!(line.lines().count(), 1);
}
