//! Issue 524 (Codex as an engine): the real `ham` binary and the TUI while the Codex row of the roadmap is not available. `ham --engine codex`,
//! `ham config set default_engine codex`, `ham engine codex` and `/engine codex` each give the one sentence that Codex is not available yet and
//! name the engines a person can choose; nothing is sent and nothing is written. A stage whose list holds smoked Codex rows changes none of it:
//! the client's own table decides.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;
#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::tui::{Effect, Screen};
use home::{ham, text};
use support::Fake;

const NOT_YET: &str = "Codex is not available yet; the engines you can choose are cline, opencode";

/// A stage list that holds a smoked Codex row on the Mantle Responses route (its id the Mantle route `aws-mantle/<base id>`), as a later
/// stage may serve it.
fn stage_with_codex_rows() -> String {
    let mut v = serde_json::to_value(ham_core::models::builtin_catalog().list()).unwrap();
    v["models"].as_array_mut().unwrap().push(serde_json::json!({
        "id": "aws-mantle/openai.gpt-6.2-sol", "name": "GPT-6.2 Sol", "vendor": "openai", "alias": "sol",
        "protocol": "mantle-responses", "region": "us-east-1", "contextTokens": 920000,
        "maxOutputTokens": 128000, "selectable": true, "default": true, "engine": "codex"
    }));
    v["defaultEngine"] = serde_json::json!("codex");
    v.to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524g_ham_engine_codex_flag_gives_the_not_yet_available_sentence_and_sends_nothing() {
    let fake = Fake::start_with(true).await;
    *fake.faults.models_answer.lock().unwrap() = Some(stage_with_codex_rows());
    let h = home::home(&fake, "i524g-flag");
    let o = ham(
        &h,
        &[
            "Add a function",
            "--direct",
            "--s3-only",
            "--no-rules",
            "--engine",
            "codex",
        ],
    )
    .await;
    assert_eq!(
        o.status.code(),
        Some(2),
        "{}{}",
        text(&o.stdout),
        text(&o.stderr)
    );
    let err = text(&o.stderr);
    assert!(err.contains(NOT_YET), "{err}");
    assert!(
        fake.mem.posts("/v1/direct/runs").is_empty(),
        "a run was started"
    );
    // A start with no engine on that stage is refused too: the stage's default engine is no choice of this ham, and the run never starts on it.
    let o = ham(
        &h,
        &["Add a function", "--direct", "--s3-only", "--no-rules"],
    )
    .await;
    assert_ne!(
        o.status.code(),
        Some(0),
        "{}{}",
        text(&o.stdout),
        text(&o.stderr)
    );
    assert!(text(&o.stderr).contains(NOT_YET), "{}", text(&o.stderr));
    assert!(
        fake.mem.posts("/v1/direct/runs").is_empty(),
        "a run was started"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524g_default_engine_codex_and_ham_engine_codex_say_not_available_yet() {
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i524g-config");
    let before = std::fs::read_to_string(h.config.join("ham/config.toml")).unwrap();
    let o = ham(&h, &["config", "set", "default_engine", "codex"]).await;
    // `ham config set` refuses a value with exit 1, as it does for a model it does not list (`model_choice.rs`).
    assert_eq!(
        o.status.code(),
        Some(1),
        "{}{}",
        text(&o.stdout),
        text(&o.stderr)
    );
    assert!(text(&o.stderr).contains(NOT_YET), "{}", text(&o.stderr));
    let after = std::fs::read_to_string(h.config.join("ham/config.toml")).unwrap();
    assert_eq!(before, after, "the file was written");
    let o = ham(&h, &["engine", "codex"]).await;
    assert_eq!(
        o.status.code(),
        Some(2),
        "{}{}",
        text(&o.stdout),
        text(&o.stderr)
    );
    let out = text(&o.stdout);
    assert!(out.contains("Codex (codex) is not available yet"), "{out}");
    assert!(out.contains("cline, opencode"), "{out}");
}

#[test]
fn i524g_slash_engine_codex_changes_nothing_and_says_not_available_yet() {
    let (mut app, mut clock) = chat_support::ready();
    let effects = chat_support::send(&mut app, &mut clock, "/engine codex");
    assert!(
        effects
            .iter()
            .all(|e| !matches!(e, Effect::SubmitDirect { .. })),
        "{effects:?}"
    );
    let shown = chat_support::screen(&app)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(shown.contains(NOT_YET), "{shown}");
    crate::formfx::form_layout(&mut app);
    chat_support::send(&mut app, &mut clock, "/new");
    assert_eq!(app.screen(), Screen::Composer);
    let composer = chat_support::screen(&app);
    assert!(composer.contains("(•) Cline"), "{composer}");
    assert!(
        !composer.contains("Codex"),
        "the chooser offers Codex: {composer}"
    );
}
