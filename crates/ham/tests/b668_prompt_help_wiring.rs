//! Prompt help: the terminal app is told the setting `run.prompt_help` at its start, by the same function the command line
//! calls (`cli::apply_ui_settings`). An app that was never told asks nobody, so without this call prompt help would never ask in the
//! product while every test that sets the switch itself stayed green.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::cli::apply_ui_settings;
use ham::tui::{App, DirectSettings, Effect, Screen};
use ham_core::config::{Config, set_key};
use ham_core::models::ModelPrefs;

const PROMPT: &str = "fix the flaky login test";

fn no_env(_: &str) -> Option<String> {
    None
}

fn press(app: &mut App, c: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(c, KeyModifiers::NONE))
}

/// The app as the command line sets it up from `cfg`, then the New run form filled in and Ctrl-S pressed: what the form asks for.
fn ctrl_s_with(cfg: &Config) -> Vec<Effect> {
    let mut app = App::new_direct(
        "nonce-1".into(),
        None,
        DirectSettings {
            prefs: ModelPrefs::default(),
            rules: None,
            no_rules: true,
        },
    );
    apply_ui_settings(&mut app, &no_env, cfg);
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    app.handle_paste(PROMPT.to_string());
    press(&mut app, KeyCode::Tab); // Target
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Right); // no repository
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
}

#[test]
fn b668_the_app_is_told_run_prompt_help_as_the_command_line_sets_it_up() {
    // A person who changed nothing: prompt help is on, and Ctrl-S on the form asks the helper and starts nothing.
    let fx = ctrl_s_with(&Config::default());
    assert!(
        matches!(fx.as_slice(), [Effect::PromptHelp { prompt, .. }] if prompt == PROMPT),
        "the default asks the helper: {fx:?}"
    );

    // `run.prompt_help = false`: the run starts with the typed text and nobody is asked.
    let off = set_key(&Config::default(), "run.prompt_help", "false").unwrap();
    let fx = ctrl_s_with(&off);
    assert!(
        matches!(fx.as_slice(), [Effect::SubmitDirect { args, .. }] if args.prompt == PROMPT),
        "off starts the run as typed: {fx:?}"
    );

    // The key written as true is the default again.
    let on = set_key(&off, "run.prompt_help", "true").unwrap();
    let fx = ctrl_s_with(&on);
    assert!(
        matches!(fx.as_slice(), [Effect::PromptHelp { .. }]),
        "{fx:?}"
    );
}
