//! Issue 524: Codex is a choice like the other engines, on the real `ham` binary and in the terminal app: `--engine codex`, `default_engine`,
//! `/engine codex`, a typed start line, `ham continue` and the Engine box take it with no setting, a start sends the engine and a model of Codex's
//! own rows, and nothing says preview. A file that still lists Codex in `engine.preview` works the same, with no warning.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;
#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::tui::{App, DirectSettings, Effect, Screen};
use home::{ham, ham_env, text};
use serde_json::Value;
use support::Fake;

const SOL: &str = "aws-mantle/openai.gpt-6.2-sol";
const ASTRA: &str = "aws-mantle/openai.gpt-6.2-astra";
const OLD_FILE: &str = "configVersion = 1\n\n[engine]\npreview = [\"codex\"]\n";
const START: [&str; 5] = [
    "create hello.txt",
    "--s3-only",
    "--direct",
    "--no-rules",
    "--json",
];

fn home_with(fake: &Fake, label: &str, extra: &str) -> home::Home {
    let h = home::home(fake, label);
    let file = h.config.join("ham/config.toml");
    let t = std::fs::read_to_string(&file).unwrap();
    std::fs::write(file, t + extra).unwrap();
    h
}

/// The engine and the model of the one request `route` took.
fn sent(fake: &Fake, route: &str) -> (String, String) {
    let posts = fake.mem.posts(route);
    assert_eq!(posts.len(), 1, "{} requests", posts.len());
    let body: Value = serde_json::from_slice(&posts[0].body).unwrap();
    let word = |k: &str| body[k].as_str().unwrap_or_default().to_string();
    (word("engine"), word("model"))
}

fn pair(engine: &str, model: &str) -> (String, String) {
    (engine.to_string(), model.to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524g_a_start_with_engine_codex_needs_no_setting_and_an_old_preview_file_changes_nothing()
{
    for (label, extra) in [("i524g-none", ""), ("i524g-old", OLD_FILE)] {
        let fake = Fake::start_with(true).await;
        let h = home_with(&fake, label, extra);
        let o = ham(&h, &[&START[..], &["--engine", "codex"]].concat()).await;
        let err = text(&o.stderr);
        assert_eq!(o.status.code(), Some(0), "{label}: {err}");
        assert_eq!(sent(&fake, "/v1/direct/runs"), pair("codex", SOL));
        assert!(!err.contains("preview"), "{label}: {err}");
        let o = ham(&h, &["config", "check"]).await;
        let said = text(&o.stdout) + &text(&o.stderr);
        assert_eq!(o.status.code(), Some(0), "{label}: {said}");
        assert!(!said.contains("preview"), "{label}: {said}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524g_default_engine_takes_codex_and_ham_engine_codex_says_how_to_choose_it() {
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i524g-default");
    let o = ham(&h, &["config", "set", "default_engine", "codex"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let o = ham(&h, &START).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(sent(&fake, "/v1/direct/runs"), pair("codex", SOL));
    let o = ham(&h, &["engine", "codex"]).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}{}", text(&o.stderr));
    assert!(out.contains("Codex (codex) is available"), "{out}");
    assert!(out.contains("Codex has no settings of its own"), "{out}");
}

/// `ham config set default_model astra` stores the id of Cline's row; on Codex the same model is the row of its Mantle route.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524g_a_saved_default_model_that_codex_lists_is_the_model_of_a_codex_run() {
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i524g-astra");
    let o = ham(&h, &["config", "set", "default_model", "astra"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let o = ham(&h, &[&START[..], &["--engine", "codex"]].concat()).await;
    let err = text(&o.stderr);
    assert_eq!(o.status.code(), Some(0), "{err}");
    assert_eq!(sent(&fake, "/v1/direct/runs"), pair("codex", ASTRA));
    assert!(!err.contains("does not list"), "{err}");
    // The `d` key of the New run form saves the Codex row's own id: the file gets the id every engine's list knows.
    let env = |k: &str| (k == "XDG_CONFIG_HOME").then(|| h.config.display().to_string());
    let saved = ham::tui::save_default_model_with_env(&env, SOL).unwrap();
    assert_eq!(saved, "us.openai.gpt-6.2-sol");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524g_a_default_model_codex_does_not_list_gives_way_with_one_note_and_a_named_one_is_refused()
 {
    let notes = |err: &str, layer: &str| {
        err.lines()
            .filter(|l| {
                l.contains("Claude Opus 5.5") && l.contains("GPT-6.2 Sol") && l.contains(layer)
            })
            .count()
    };
    let codex = [&START[..], &["--engine", "codex"]].concat();
    let file = "defaultModel = \"us.anthropic.claude-opus-5-5\"\n";
    let fake = Fake::start_with(true).await;
    let h = home_with(&fake, "i524g-file-model", file);
    for (route, extra) in [
        ("/v1/direct/runs/check", &["--check"][..]),
        ("/v1/direct/runs", &[]),
    ] {
        let o = ham(&h, &[&codex[..], extra].concat()).await;
        let err = text(&o.stderr);
        assert_eq!(sent(&fake, route), pair("codex", SOL), "{err}");
        assert_eq!(notes(&err, "default_model"), 1, "{err}");
    }
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i524g-env-model");
    let o = ham_env(&h, &codex, &[("HAMH_MODEL", "opus")]).await;
    let err = text(&o.stderr);
    assert_eq!(sent(&fake, "/v1/direct/runs"), pair("codex", SOL), "{err}");
    assert_eq!(notes(&err, "HAMH_MODEL"), 1, "{err}");
    // A model named for the run is never exchanged for another one.
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i524g-flag-model");
    let o = ham(&h, &[&codex[..], &["--model", "opus"]].concat()).await;
    let err = text(&o.stderr);
    assert_ne!(o.status.code(), Some(0), "{err}");
    assert!(err.contains("unknown model"), "{err}");
    assert!(fake.mem.posts("/v1/direct/runs").is_empty(), "a run began");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524g_ham_models_server_lists_the_codex_rows_as_rows_to_pick() {
    let fake = Fake::start_with(true).await;
    let h = home_with(&fake, "i524g-models", "defaultEngine = \"codex\"\n");
    let o = ham(&h, &["models", "--server"]).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}{}", text(&o.stderr));
    let row = |id: &str| out.lines().find(|l| l.contains(id)).unwrap_or_default();
    assert!(row(SOL).starts_with("* Codex"), "{out}");
    assert!(row(SOL).contains("default; next run"), "{out}");
    assert!(row(ASTRA).starts_with("  Codex"), "{out}");
    assert!(!out.contains("not available"), "{out}");
}

/// What `ham models`, `ham models --server` and `ham doctor` say of the next run is what a start does: Codex's own default row, also when the saved
/// model is one that Codex does not list.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524g_ham_models_and_the_doctor_name_the_model_a_codex_start_uses() {
    let fake = Fake::start_with(true).await;
    let file = "defaultEngine = \"codex\"\ndefaultModel = \"us.anthropic.claude-opus-5-5\"\n";
    let h = home_with(&fake, "i524g-next", file);
    for args in [&["models"][..], &["models", "--server"][..]] {
        let o = ham(&h, args).await;
        let out = text(&o.stdout);
        assert_eq!(o.status.code(), Some(0), "{out}{}", text(&o.stderr));
        let next: Vec<&str> = out.lines().filter(|l| l.starts_with('*')).collect();
        assert_eq!(next.len(), 1, "{out}");
        assert!(
            next[0].contains(SOL) && next[0].contains("next run"),
            "{out}"
        );
    }
    let out = text(&ham(&h, &["doctor"]).await.stdout);
    let line = out.lines().find(|l| l.contains("default-model"));
    let line = line.unwrap_or_default();
    assert!(
        line.starts_with("PASS") && line.contains("GPT-6.2 Sol"),
        "{out}"
    );
}

// ---- the terminal app -------------------------------------------------------------------------------------------------------------

/// The screen and the words compared without blanks and box borders: a panel wraps its text inside its borders.
fn flat(t: &str) -> String {
    t.chars()
        .filter(|c| !c.is_whitespace() && !('\u{2500}'..='\u{257f}').contains(c))
        .collect()
}

fn press(app: &mut App, c: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(c, KeyModifiers::NONE))
}

#[test]
fn i524g_the_engine_box_offers_codex_at_every_width_and_the_start_carries_it() {
    let mut app = App::new_direct(
        "nonce-1".into(),
        None,
        DirectSettings {
            no_rules: true,
            ..DirectSettings::default()
        },
    );
    crate::formfx::form_layout(&mut app);
    press(&mut app, KeyCode::Char('n'));
    for (w, h) in [(80, 24), (120, 40), (200, 60)] {
        let shown = chatfx::screen(&app, w, h);
        for part in ["(•) Cline", "( ) OpenCode", "( ) Codex", "--s3-only"] {
            assert!(shown.contains(part), "{w}x{h}: {part}\n{shown}");
        }
        assert!(!shown.contains("preview"), "{shown}");
    }
    for ch in "create hello.txt".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    for c in [
        KeyCode::Tab,
        KeyCode::Right,
        KeyCode::Right,
        KeyCode::Down,
        KeyCode::Down,
    ] {
        press(&mut app, c);
    }
    let shown = chatfx::screen(&app, 80, 24);
    assert!(shown.contains("(•) Codex"), "{shown}");
    let effects = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    match effects.as_slice() {
        [Effect::SubmitDirect { args, .. }] => {
            assert_eq!(args.engine.as_deref(), Some("codex"));
            assert_eq!(args.model.as_deref(), Some(SOL));
        }
        other => panic!("{other:?}\n{}", chatfx::screen(&app, 160, 40)),
    }
}

#[test]
fn i524g_the_message_box_takes_codex_in_slash_engine_a_start_line_and_ham_continue() {
    let sent = |line: &str| {
        let mut app = chatfx::ready(chatfx::finished_events());
        let mut clock = chatfx::Clock::new();
        chatfx::send(&mut app, &mut clock, line);
        (app, clock)
    };
    let (app, _) = sent("/engine codex");
    let shown = flat(&chatfx::screen(&app, 160, 50));
    assert!(shown.contains(&flat("New runs start on Codex")), "{shown}");
    let (app, _) = sent("/engines");
    let shown = flat(&chatfx::screen(&app, 160, 50));
    let row = "codex available \u{b7} choose it with --engine codex";
    assert!(shown.contains(&flat(row)), "{shown}");
    let (app, _) = sent("ham \"create hello.txt\" --s3-only --direct --engine codex");
    assert_eq!(app.screen(), Screen::Composer);
    assert_eq!(app.composer_engine(), "codex");
    let (mut app, mut clock) = sent(&format!(
        "ham continue {} 'add the docs' --engine codex",
        chatfx::RUN
    ));
    match chatfx::enter(&mut app, &mut clock, 400).as_slice() {
        [Effect::RunTerminal { argv }] => {
            assert!(argv.windows(2).any(|w| w == ["--engine", "codex"]));
        }
        other => panic!("{other:?}\n{}", chatfx::screen(&app, 160, 50)),
    }
}

/// A saved model that Codex does not list gives way on the New run form as it does at a start in the shell: the form names both models, never calls
/// the saved one unsupported, and the start goes out at the first Enter on the model the form shows.
#[test]
fn i524_the_form_on_codex_gives_a_model_codex_does_not_list_way_as_the_shell_does() {
    let prefs = ham_core::models::ModelPrefs {
        config: Some("us.anthropic.claude-opus-5-5".into()),
        ..Default::default()
    };
    let mut app = App::new_direct(
        "nonce-1".into(),
        None,
        DirectSettings {
            no_rules: true,
            prefs,
            ..DirectSettings::default()
        },
    );
    crate::formfx::form_layout(&mut app);
    app.set_default_engine(Some("codex"));
    press(&mut app, KeyCode::Char('n'));
    let shown = flat(&chatfx::screen(&app, 200, 60));
    assert!(!shown.contains("notasupportedmodel"), "{shown}");
    assert!(
        shown.contains("namesClaudeOpus5.5,whichCodexdoesnotlist"),
        "{shown}"
    );
    assert_eq!(app.chosen_model(), Some(SOL));
    for ch in "create hello.txt".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    for c in [KeyCode::Tab, KeyCode::Right, KeyCode::Right] {
        press(&mut app, c);
    }
    let effects = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    assert!(
        effects.iter().any(
            |e| matches!(e, Effect::SubmitDirect { args, .. } if args.model.as_deref() == Some(SOL))
        ),
        "{effects:?}\n{}",
        chatfx::screen(&app, 200, 60)
    );
}

/// With `default_engine = "codex"` and no saved model, each place that names the default model names the one a start uses.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524_config_and_models_name_the_default_model_of_codex() {
    let fake = Fake::start_with(true).await;
    let h = home_with(&fake, "i524-names", "defaultEngine = \"codex\"\n");
    let get = ham(&h, &["config", "get", "default_model"]).await;
    let show = text(&ham(&h, &["config", "show"]).await.stdout);
    let row = show.lines().find(|l| l.starts_with("default_model"));
    let models = text(&ham(&h, &["models"]).await.stdout);
    let server = text(&ham(&h, &["models", "--server"]).await.stdout);
    let order = |t: &str| t.lines().find(|l| l.contains("Order:")).map(str::to_string);
    for said in [
        text(&get.stderr),
        row.unwrap_or_default().to_string(),
        order(&models).unwrap_or_default(),
        order(&server).unwrap_or_default(),
    ] {
        assert!(said.contains("GPT-6.2 Sol"), "{said}");
        assert!(!said.contains("Claude Opus 5.5"), "{said}");
    }
    assert!(!models.contains("agrees to AWS data review"), "{models}");
}
