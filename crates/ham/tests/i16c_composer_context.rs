//! Issue 16: the composer's Options box takes `--context <n|max>` (and `--context <model>=<n|max>`) as the command line does. The box's words go
//! through the command parser (`option_words`), the composer's submit reaches the real start through `tui::perform_with_env`, and the start
//! request carries `engineConfig.settings.context.window_tokens`, the same body and the same `Idempotency-Key` as `ham "<prompt>" --direct
//! --context <n>` and as the key of `engines/cline.toml`. A value the start refuses (above the model's window, another model, an engine with no
//! context window setting, a word) shows on the New run screen as the other Options refusals do; the form keeps its text and nothing is sent.
//! The screens with the option and with a refusal are pinned at 80x24, 120x40 and 200x60.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::Api;
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::tui::{App, DirectSettings, Effect, Msg, Screen, perform_with_env};
use home::{Home, ham_env, home, text};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::Value;
use std::sync::Arc;
use support::{Fake, REGION, creds};

const ENDPOINT: &str = "/v1/direct/runs";
const PROMPT: &str = "keep the window small";
const SIZES: [(u16, u16); 3] = [(80, 24), (120, 40), (200, 60)];

fn press(app: &mut App, c: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(c, KeyModifiers::NONE))
}

fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        assert!(
            press(app, KeyCode::Char(ch)).is_empty(),
            "typing {ch:?} caused effects"
        );
    }
}

fn ctrl_s(app: &mut App) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
}

/// The screen as text, without the version tag at the end of row 0 (it changes with every release), each line trimmed.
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

fn squashed(text: &str) -> String {
    text.replace(['│', '┌', '┐', '└', '┘', '─'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn snapshot_sizes(app: &App, name: &str) {
    for (w, h) in SIZES {
        insta::assert_snapshot!(format!("{name}_{w}x{h}"), screen_text(app, w, h));
    }
}

/// The composer with the prompt, target `--s3-only`, and the focus on the Options box.
fn at_options() -> App {
    let mut app = App::new_direct(
        "i16c".into(),
        None,
        DirectSettings {
            no_rules: true,
            // The option names Claude Sonnet 5.5 in these tests, whatever the default model is.
            prefs: ham_core::models::ModelPrefs {
                env: None,
                config: Some("sonnet".into()),
            },
            ..DirectSettings::default()
        },
    );
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    type_text(&mut app, PROMPT);
    press(&mut app, KeyCode::Tab); // Target
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Right); // --s3-only
    press(&mut app, KeyCode::Tab); // Repository
    press(&mut app, KeyCode::Tab); // Base ref
    press(&mut app, KeyCode::Tab); // Options
    app
}

/// The composer's submit of `typed` in the Options box: the one effect it gives.
fn submitted(typed: &str) -> (ham_core::command::DirectArgs, String) {
    let mut app = at_options();
    type_text(&mut app, typed);
    let effects = ctrl_s(&mut app);
    let [Effect::SubmitDirect { args, nonce }] = effects.as_slice() else {
        panic!(
            "expected one submit, got {effects:?}; the screen is:\n{}",
            screen_text(&app, 200, 40)
        );
    };
    (args.clone(), nonce.clone())
}

fn put_engine_file(h: &Home, content: &str) {
    std::fs::create_dir_all(h.config.join("ham/engines")).unwrap();
    std::fs::write(h.config.join("ham/engines/cline.toml"), content).unwrap();
}

fn env_of(h: &Home) -> impl Fn(&str) -> Option<String> + Sync + use<> {
    let (config_dir, home_dir) = (h.config.display().to_string(), h.root.display().to_string());
    move |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(config_dir.clone()),
        "HOME" => Some(home_dir.clone()),
        _ => None,
    }
}

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
}

/// The body and the Idempotency-Key the stage got from one start.
fn sent(fake: &Fake) -> (Value, String) {
    let posts = fake.mem.posts(ENDPOINT);
    assert_eq!(posts.len(), 1, "one start");
    let key = posts[0]
        .headers
        .get("idempotency-key")
        .cloned()
        .unwrap_or_default();
    (serde_json::from_slice(&posts[0].body).unwrap(), key)
}

/// The composer's start of `typed` in the Options box, sent through the real submit, with the engine file `file`.
async fn composer_start(typed: &str, file: Option<&str>, label: &str) -> (Value, String) {
    let (args, nonce) = submitted(typed);
    let fake = Fake::start_with(true).await;
    let h = home(&fake, label);
    if let Some(f) = file {
        put_engine_file(&h, f);
    }
    let env = env_of(&h);
    let msg = perform_with_env(
        &api(&fake),
        &h.root,
        Effect::SubmitDirect { args, nonce },
        &env,
    )
    .await
    .unwrap();
    assert!(
        matches!(msg, Msg::Started(Ok(_))),
        "the run did not start: {msg:?}"
    );
    sent(&fake)
}

/// `ham "<prompt>" --s3-only --direct ...` with `extra`, the real binary against the local API, with the composer's nonce and wait.
async fn command_line_start(extra: &[&str], file: Option<&str>, label: &str) -> (Value, String) {
    let fake = Fake::start_with(true).await;
    let h = home(&fake, label);
    if let Some(f) = file {
        put_engine_file(&h, f);
    }
    let mut words = vec![
        PROMPT,
        "--s3-only",
        "--direct",
        "--json",
        "--no-rules",
        "--input-wait",
        "30",
    ];
    words.extend_from_slice(extra);
    // The composer's first start of a session sends the nonce `<session nonce>-0`.
    let o = ham_env(&h, &words, &[("HAMH_IDEMPOTENCY_NONCE", "i16c-0")]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    sent(&fake)
}

#[test]
fn i16c_the_options_box_takes_the_option_and_the_parser_reads_it() {
    let (args, _) = submitted("--context 200000");
    let back = format!("{args:?}");
    assert!(back.contains("context: Some("), "{back}");
    let (args, _) = submitted("--context sonnet=max");
    assert!(format!("{args:?}").contains("context: Some("), "{args:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i16c_the_options_box_sends_the_body_and_key_of_the_command_line_and_of_the_file_key() {
    let (tui, tui_key) = composer_start("--context 200000", None, "i16c-tui").await;
    assert_eq!(
        tui["engineConfig"],
        serde_json::json!({"engine": "cline", "schema": 1, "settings": {"context": {"window_tokens": 200000}}}),
        "{tui}"
    );
    let model = tui["model"].as_str().unwrap().to_string();
    let (cli, cli_key) = command_line_start(
        &["--model", &model, "--context", "200000"],
        None,
        "i16c-cli",
    )
    .await;
    assert_eq!(tui, cli);
    assert_eq!(tui_key, cli_key);
    assert!(!tui_key.is_empty());
    // The key of the engine file with the same value: the same request and the same key.
    let (file, file_key) = command_line_start(
        &["--model", &model],
        Some("schema = 1\n[context]\nwindow_tokens = 200000\n"),
        "i16c-file",
    )
    .await;
    assert_eq!(file, cli);
    assert_eq!(file_key, cli_key);
    // Over the file's own key, keeping the file's other keys.
    let (over, _) = composer_start(
        "--context 120000",
        Some("schema = 1\n[reasoning]\neffort = \"low\"\n[context]\nwindow_tokens = 500000\n"),
        "i16c-tui-over",
    )
    .await;
    assert_eq!(
        over["engineConfig"]["settings"],
        serde_json::json!({"context": {"window_tokens": 120000}, "reasoning": {"effort": "low"}}),
        "{over}"
    );
}

/// Types `typed` in the Options box and presses Ctrl-S: nothing may start, the form keeps its text, and the screen shows the refusal.
fn refused_on_screen(app: &mut App, typed: &str, want: &str) {
    type_text(app, typed);
    let effects = ctrl_s(app);
    assert!(effects.is_empty(), "{typed:?} started a run: {effects:?}");
    assert_eq!(app.screen(), Screen::Composer);
    let shown = screen_text(app, 200, 60);
    assert!(
        squashed(&shown).contains(want),
        "{typed:?}: want {want:?}\n{shown}"
    );
    assert!(shown.contains(typed), "the form keeps its text: {shown}");
    assert!(shown.contains(PROMPT), "the form keeps the prompt: {shown}");
}

#[test]
fn i16c_a_value_above_the_window_another_model_and_a_word_show_on_the_new_run_screen_and_nothing_starts()
 {
    for (typed, want) in [
        (
            "--context 1000001",
            "--context 1,000,001 exceeds the 1,000,000-token context window for Claude Sonnet 5.5.",
        ),
        ("--context opus=200000", "opus"),
        ("--context 0", "a positive whole number or max"),
        ("--context abc", "a positive whole number or max"),
        ("--context", "--context needs a value"),
    ] {
        let mut app = at_options();
        refused_on_screen(&mut app, typed, want);
    }
}

#[test]
fn i16c_a_start_on_the_second_engine_with_the_option_is_refused_on_the_screen() {
    let mut app = at_options();
    // Back to the Target field: the down key moves the Engine box to the second engine.
    for _ in 0..3 {
        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    }
    press(&mut app, KeyCode::Down);
    for _ in 0..3 {
        press(&mut app, KeyCode::Tab);
    }
    refused_on_screen(
        &mut app,
        "--context 200000",
        "OpenCode has no context window setting",
    );
}

#[test]
fn i16c_the_composer_with_the_option_and_with_a_refusal_at_three_sizes() {
    // The refusal first: a start that goes out has no refusal to show.
    let mut app = at_options();
    type_text(&mut app, "--context 1000001");
    let effects = ctrl_s(&mut app);
    assert!(effects.is_empty(), "the start was not refused: {effects:?}");
    snapshot_sizes(&app, "i16c_composer_context_refused");
    let mut app = at_options();
    type_text(&mut app, "--context 200000");
    snapshot_sizes(&app, "i16c_composer_context");
}

/// Issue 654's path: a start line typed in the message box of a run opens the New run form with its options in the Options box (`option_text`),
/// and the form's Ctrl-S sends them. The keys come at a calm pace (one every 50 ms), so no key reads as a paste.
#[test]
fn i16c_a_start_line_typed_in_the_message_box_keeps_the_option_in_the_form_and_the_request() {
    // Issue 520: the New run screen opens on the whole form here, as it did before the prompt view.
    let mut app = crate::formfx::on_form(App::new_direct(
        "i16c".into(),
        None,
        DirectSettings {
            prefs: ham_core::models::ModelPrefs {
                env: None,
                config: Some("sonnet".into()),
            },
            ..DirectSettings::default()
        },
    ));
    app.open_run("01K6A0000000000000000000R1");
    let base = std::time::Instant::now();
    let mut ms = 0u64;
    let mut at = |step: u64| {
        ms += step;
        base + std::time::Duration::from_millis(ms)
    };
    app.handle_key_at(
        KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE),
        at(50),
    );
    at(5_000);
    for ch in format!("ham \"{PROMPT}\" --s3-only --direct --context sonnet=200000").chars() {
        let effects =
            app.handle_key_at(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), at(50));
        assert!(effects.is_empty(), "typing {ch:?} caused {effects:?}");
    }
    let effects = app.handle_key_at(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), at(250));
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(app.screen(), Screen::Composer);
    let shown = screen_text(&app, 120, 40);
    assert!(shown.contains("--context sonnet=200000"), "{shown}");
    let effects = ctrl_s(&mut app);
    let [Effect::SubmitDirect { args, .. }] = effects.as_slice() else {
        panic!("expected a submit from the form, got {effects:?}\n{shown}");
    };
    assert!(format!("{args:?}").contains("context: Some("), "{args:?}");
}

/// The command line refuses before anything is sent: exit 1 (the code of a start whose settings name nothing, as for an unknown `--model`), the
/// sentence on standard error, and no request at the stage.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i16c_the_command_line_refuses_above_the_window_another_model_and_opencode_with_nothing_sent()
 {
    for (extra, want) in [
        (
            vec!["--context", "1000001"],
            "--context 1,000,001 exceeds the 1,000,000-token context window for Claude Sonnet 5.5.",
        ),
        (
            vec!["--context", "opus=200000"],
            "this run's model is Claude Sonnet 5.5",
        ),
        (
            vec!["--engine", "opencode", "--context", "200000"],
            "OpenCode has no context window setting",
        ),
    ] {
        let fake = Fake::start_with(true).await;
        let h = home(&fake, "i16c-cli-refused");
        let mut words = vec![PROMPT, "--s3-only", "--direct", "--no-rules"];
        words.extend(extra.iter().copied());
        let o = ham_env(&h, &words, &[("HAMH_MODEL", "sonnet")]).await;
        let err = text(&o.stderr);
        assert_eq!(o.status.code(), Some(1), "{extra:?}: {err}");
        assert!(err.contains(want), "{extra:?}: {err}");
        assert!(
            fake.mem.posts(ENDPOINT).is_empty(),
            "{extra:?}: a request was sent"
        );
    }
}

/// Review of issue 16: `ham continue <runId> '<text>' --context <n>` with the real binary sends the window in the follow-up's request, over the
/// engine file's key, and a number above the window stops the follow-up with nothing sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i16c_ham_continue_sends_the_window_of_the_run_and_refuses_one_above_it() {
    let fake = Fake::start_with(true).await;
    let h = home(&fake, "i16c-continue");
    put_engine_file(&h, "schema = 1\n[context]\nwindow_tokens = 500000\n");
    let o = ham_env(
        &h,
        &[PROMPT, "--s3-only", "--direct", "--json", "--no-rules"],
        &[],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let first: Value = serde_json::from_str(text(&o.stdout).lines().next().unwrap()).unwrap();
    let run = first["runId"].as_str().unwrap().to_string();
    fake.mem.finish_run(&run);
    fake.mem.put_object(
        &harness_protocol::store::s3::verified_bundle_key(&run),
        format!("# v2 git bundle\n9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b refs/heads/harness/{run}\n\nPACK").into_bytes(),
    );
    let o = ham_env(
        &h,
        &[
            "continue",
            &run,
            "now the docs",
            "--no-rules",
            "--json",
            "--context",
            "120000",
        ],
        &[],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let posts = fake.mem.posts(ENDPOINT);
    assert_eq!(posts.len(), 2);
    let sent: Value = serde_json::from_slice(&posts[1].body).unwrap();
    assert!(sent["continueFrom"].is_object(), "{sent}");
    assert_eq!(
        sent["engineConfig"]["settings"]["context"]["window_tokens"], 120000,
        "{sent}"
    );
    let o = ham_env(
        &h,
        &[
            "continue",
            &run,
            "now the docs",
            "--no-rules",
            "--context",
            "1000001",
        ],
        &[],
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    assert!(
        text(&o.stderr).contains("exceeds the 1,000,000-token context window"),
        "{}",
        text(&o.stderr)
    );
    assert_eq!(
        fake.mem.posts(ENDPOINT).len(),
        2,
        "the refused follow-up sent nothing"
    );
}
