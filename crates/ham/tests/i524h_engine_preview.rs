//! Issue 524 (Codex as an engine), the preview switch on the real `ham` binary and the terminal app: with no `engine.preview`, a start on Codex
//! is refused with exit 2 before anything is sent and the refusal names the setting; with `engine.preview = ["codex"]` the start sends one
//! request on Codex and says on standard error that the engine is a preview; `ham config set` keeps the file as it was for every refusal;
//! `ham models` and the New run screen show Codex as a preview only with the setting.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;
#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::tui::{App, DirectSettings, Effect, Screen};
use ham_core::config::parse_config;
use home::{ham, text};
use serde_json::Value;
use support::Fake;

const SOL: &str = "aws-mantle/openai.gpt-6.2-sol";
const CLAUSE: &str = "to try it as a preview, run ham config set engine.preview codex";
const PREVIEW_LINE: &str = "Codex is a preview engine in this release; engine.preview in config.toml turned it on. Codex has not passed this release's gate yet and its behaviour may change.";

fn config_file(h: &home::Home) -> std::path::PathBuf {
    h.config.join("ham/config.toml")
}

/// The home's file with `extra` added at its end.
fn add_to_config(h: &home::Home, extra: &str) {
    let mut t = std::fs::read_to_string(config_file(h)).unwrap();
    t.push_str(extra);
    std::fs::write(config_file(h), t).unwrap();
}

const PREVIEW_TABLE: &str = "configVersion = 1\n\n[engine]\npreview = [\"codex\"]\n";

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524h_without_the_setting_a_start_on_codex_exits_2_sends_nothing_and_names_engine_preview()
{
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i524h-off");
    let o = ham(&h, &start(&["--engine", "codex", "--model", "sol"])).await;
    let err = text(&o.stderr);
    assert_eq!(o.status.code(), Some(2), "{}{err}", text(&o.stdout));
    assert!(err.contains("engine.preview"), "{err}");
    assert!(err.contains(CLAUSE), "{err}");
    assert!(
        fake.mem.posts("/v1/direct/runs").is_empty(),
        "a run was started"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524h_with_the_setting_a_start_on_codex_sends_the_engine_and_its_model_and_prints_one_preview_line()
 {
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i524h-on");
    add_to_config(&h, PREVIEW_TABLE);
    let o = ham(&h, &start(&["--engine", "codex", "--model", "sol"])).await;
    let err = text(&o.stderr);
    assert_eq!(o.status.code(), Some(0), "{}{err}", text(&o.stdout));
    let posts = fake.mem.posts("/v1/direct/runs");
    assert_eq!(posts.len(), 1, "{err}");
    let body: Value = serde_json::from_slice(&posts[0].body).unwrap();
    assert_eq!(body["engine"], "codex", "{body}");
    assert_eq!(body["model"], SOL, "{body}");
    assert_eq!(err.matches(PREVIEW_LINE).count(), 1, "{err}");
    // A start on another engine says nothing of a preview.
    let o = ham(&h, &start(&["--engine", "opencode"])).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert!(!text(&o.stderr).contains("preview"), "{}", text(&o.stderr));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524h_default_engine_codex_is_refused_and_leaves_the_file_without_the_setting_and_is_written_with_it()
 {
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i524h-config");
    let before = std::fs::read_to_string(config_file(&h)).unwrap();
    let o = ham(&h, &["config", "set", "default_engine", "codex"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    assert!(text(&o.stderr).contains(CLAUSE), "{}", text(&o.stderr));
    assert_eq!(std::fs::read_to_string(config_file(&h)).unwrap(), before);
    // `ham engine codex` and the refusal of the file both name the setting.
    let o = ham(&h, &["engine", "codex"]).await;
    assert_eq!(o.status.code(), Some(2));
    assert!(text(&o.stdout).contains(CLAUSE), "{}", text(&o.stdout));
    let o = ham(&h, &["config", "set", "engine.preview", "codex"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let o = ham(&h, &["config", "set", "default_engine", "codex"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let cfg = parse_config(&std::fs::read_to_string(config_file(&h)).unwrap()).unwrap();
    assert_eq!(cfg.default_engine.as_deref(), Some("codex"));
    let o = ham(&h, &["config", "get", "engine.preview"]).await;
    assert!(text(&o.stdout).contains("codex"), "{}", text(&o.stdout));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524h_engine_preview_refuses_pi_kiro_cline_and_an_unknown_word_and_leaves_the_file() {
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i524h-words");
    let before = std::fs::read_to_string(config_file(&h)).unwrap();
    for word in ["pi", "kiro", "cline", "opencode", "nope"] {
        let o = ham(&h, &["config", "set", "engine.preview", word]).await;
        assert_eq!(o.status.code(), Some(1), "{word}: {}", text(&o.stderr));
        let err = text(&o.stderr);
        assert!(err.contains("engine.preview"), "{word}: {err}");
        assert_eq!(err.trim().lines().count(), 1, "{word}: one sentence: {err}");
        assert_eq!(
            std::fs::read_to_string(config_file(&h)).unwrap(),
            before,
            "{word}"
        );
    }
    // A set followed by an unset gives the earlier bytes back.
    let o = ham(&h, &["config", "set", "engine.preview", "codex"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let o = ham(&h, &["config", "unset", "engine.preview"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(std::fs::read_to_string(config_file(&h)).unwrap(), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524h_ham_models_lists_the_codex_rows_as_a_preview_only_with_the_setting() {
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i524h-models");
    let row = |out: &str| {
        out.lines()
            .find(|l| l.contains(SOL))
            .unwrap_or_default()
            .to_string()
    };
    for args in [&["models"][..], &["models", "--server"][..]] {
        let o = ham(&h, args).await;
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", text(&o.stderr));
        let line = row(&text(&o.stdout));
        if !line.is_empty() {
            assert!(line.contains("not available yet"), "{args:?}: {line}");
            assert!(!line.contains("preview"), "{args:?}: {line}");
        }
    }
    add_to_config(&h, PREVIEW_TABLE);
    for args in [&["models"][..], &["models", "--server"][..]] {
        let o = ham(&h, args).await;
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", text(&o.stderr));
        let line = row(&text(&o.stdout));
        assert!(line.contains("preview"), "{args:?}: {}", text(&o.stdout));
        assert!(!line.contains("not available yet"), "{args:?}: {line}");
    }
}

mod screen {
    use ham::tui::App;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    pub fn of(app: &App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let buf = t.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..h {
            for x in 0..w {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }
}

fn press(app: &mut App, c: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(c, KeyModifiers::NONE))
}

/// The settings of the file the app starts with: none, or `engine.preview = ["codex"]` (`cli::apply_ui_settings` tells the app, as `ham` does).
fn file(preview: bool) -> ham_core::config::Config {
    // Prompt help off: Ctrl-S then starts at once, with no question to the helper first.
    let text = if preview {
        format!("{PREVIEW_TABLE}\n[run]\nprompt_help = false\n")
    } else {
        "configVersion = 1\n\n[run]\nprompt_help = false\n".to_string()
    };
    parse_config(&text).expect("the file of the test is read")
}

fn told(app: &mut App, preview: bool) {
    let no_env = |_: &str| None;
    ham::cli::apply_ui_settings(app, &no_env, &file(preview));
}

fn composer(preview: bool) -> App {
    let mut app = App::new_direct(
        "nonce-1".into(),
        None,
        DirectSettings {
            no_rules: true,
            ..DirectSettings::default()
        },
    );
    told(&mut app, preview);
    crate::formfx::form_layout(&mut app);
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    app
}

#[test]
fn i524h_the_new_run_screen_lists_codex_with_the_word_preview_only_with_the_setting() {
    let text = screen::of(&composer(false), 160, 40);
    assert!(!text.contains("Codex"), "{text}");
    let mut app = composer(true);
    let text = screen::of(&app, 160, 40);
    assert!(text.contains("Codex (preview)"), "{text}");
    // Down on the Target field moves to OpenCode, then to Codex; the start carries the engine and a Codex row's model.
    for ch in "create hello.txt".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    let text = screen::of(&app, 160, 40);
    assert!(text.contains("(•) Codex (preview)"), "{text}");
    let effects = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    match effects.as_slice() {
        [Effect::SubmitDirect { args, .. }] => {
            assert_eq!(args.engine.as_deref(), Some("codex"));
            assert_eq!(args.model.as_deref(), Some(SOL));
        }
        other => panic!("{other:?}\n{}", screen::of(&app, 160, 40)),
    }
}

#[test]
fn i524h_slash_engine_codex_takes_the_preview_engine_only_with_the_setting() {
    // The panel wraps its text inside its borders, so the screen and the words are compared without blanks and borders.
    let flat = |t: &str| -> String {
        t.chars()
            .filter(|c| !c.is_whitespace() && *c != '│')
            .collect()
    };
    let (mut app, mut clock) = chat_support::ready();
    told(&mut app, false);
    chat_support::send(&mut app, &mut clock, "/engine codex");
    let shown = flat(&chat_support::screen(&app));
    assert!(shown.contains(&flat(CLAUSE)), "{shown}");
    let (mut app, mut clock) = chat_support::ready();
    told(&mut app, true);
    chat_support::send(&mut app, &mut clock, "/engine codex");
    let shown = flat(&chat_support::screen(&app));
    assert!(shown.contains(&flat("New runs start on Codex")), "{shown}");
    assert!(shown.contains(&flat(PREVIEW_LINE)), "{shown}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524h_unset_of_engine_preview_keeps_a_readable_file_while_default_engine_is_the_preview_engine()
 {
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i524h-unset");
    add_to_config(&h, PREVIEW_TABLE);
    let o = ham(&h, &["config", "set", "default_engine", "codex"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let before = std::fs::read_to_string(config_file(&h)).unwrap();
    let o = ham(&h, &["config", "unset", "engine.preview"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    assert!(
        text(&o.stderr).contains("default_engine"),
        "{}",
        text(&o.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(config_file(&h)).unwrap(),
        before,
        "the file was written"
    );
    let o = ham(&h, &["config", "get", "default_engine"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
}
