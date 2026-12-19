//! Review of issue 1350: the chat box reads `run.watch_no_progress_after_minutes` as the shell does. A typed
//! `/watch --session s1 --until no_progress` with the setting in the file is a command the box hands to its runner (which says a session
//! watch runs in a shell), never the refusal that asks for the setting the file already holds. Without the setting the refusal stands. A
//! write of the setting on the Settings screen reaches the box at once.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;
#[allow(unused_imports)]
use crate::support;

use ham::tui::settings::{self, Job, Op};
use ham::tui::{Effect, Msg};
use ham_core::config::parse_config;
use ham_core::settings::Key;

const LINE: &str = "/watch --session s1 --until no_progress";
const ASKS: &str = "no_progress needs a threshold";

fn runs_it(effects: &[Effect]) -> bool {
    effects.iter().any(
        |e| matches!(e, Effect::RunCommand { argv, .. } if argv.iter().any(|a| a == "--until")),
    )
}

fn told(app: &mut ham::tui::App, text: &str) {
    let no_env = |_: &str| None;
    ham::cli::apply_ui_settings(app, &no_env, &parse_config(text).unwrap());
}

#[test]
fn d1350pfix_the_box_takes_the_threshold_of_the_file() {
    let (mut app, mut clock) = chat_support::ready();
    told(
        &mut app,
        "configVersion = 1\n[run]\nwatch_no_progress_after_minutes = 20\n",
    );
    let effects = chat_support::send(&mut app, &mut clock, LINE);
    let shown = chat_support::screen(&app);
    assert!(
        runs_it(&effects) && !shown.contains(ASKS),
        "TRIGGER: the box refused a threshold the file holds: {effects:?}\n{shown}"
    );
}

#[test]
fn d1350pfix_without_the_setting_the_box_refuses_as_the_shell_does() {
    let (mut app, mut clock) = chat_support::ready();
    told(&mut app, "configVersion = 1\n");
    let effects = chat_support::send(&mut app, &mut clock, LINE);
    assert!(!runs_it(&effects), "{effects:?}");
    assert!(
        chat_support::screen(&app).contains(ASKS),
        "{}",
        chat_support::screen(&app)
    );
}

#[test]
fn d1350pfix_a_write_on_the_settings_screen_reaches_the_box_at_once() {
    let root = support::scratch("d1350pfix-box-write");
    std::fs::create_dir_all(root.join("cfg/ham")).unwrap();
    std::fs::write(root.join("cfg/ham/config.toml"), "configVersion = 1\n").unwrap();
    let cfg = root.join("cfg").display().to_string();
    let env = move |k: &str| (k == "XDG_CONFIG_HOME").then(|| cfg.clone());
    let (mut app, mut clock) = chat_support::ready();
    told(&mut app, "configVersion = 1\n");
    // The screen reads the file, then writes the key, as its Enter hands both to the event loop.
    app.update(Msg::Settings(settings::perform(&env, Job::Load)));
    let done = settings::perform(
        &env,
        Job::Apply {
            key: Key::RunWatchNoProgressAfterMinutes,
            op: Op::Set("20".into()),
        },
    );
    app.update(Msg::Settings(done));
    assert!(
        std::fs::read_to_string(root.join("cfg/ham/config.toml"))
            .unwrap()
            .contains("watch_no_progress_after_minutes = 20")
    );
    let effects = chat_support::send(&mut app, &mut clock, LINE);
    assert!(
        runs_it(&effects),
        "TRIGGER: the box kept the threshold it started with: {effects:?}\n{}",
        chat_support::screen(&app)
    );
}
