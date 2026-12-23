//! Issue 518: a start line typed in the terminal app with `--model latest` opens the New run form as a line without `--model` does: the form keeps
//! its own pick (the stage's default or the list's default row; its index, its source and its fallback mark), shows no notice, and its Submit
//! sends that concrete model, never the word. A line that names a model still picks it, and a name the list does not know still shows a notice.
//! With `HAMH_MODEL` set, the typed `--model latest` still opens on that default: the flag beats the variable, as in the shell.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::*;
use crossterm::event::{KeyCode, KeyModifiers};
use ham::tui::{App, Effect, Screen};

const GLM: &str = "us.zai.glm-5.3";
/// The default row of the list, and the model `HAMH_MODEL` names in these tests: another one.
const OWN: &str = ham_core::models::DEFAULT_MODEL_ID;
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";

/// The run screen in typing mode, with the stage's default model `stage` when given.
fn app_on(stage: Option<&str>) -> (App, Clock) {
    let (mut app, clock) = ready();
    if let Some(id) = stage {
        app.set_stage_model(Some(id.to_string()));
    }
    (app, clock)
}

/// Types the start line and sends it: the New run form opens with nothing sent.
fn open_form(app: &mut App, clock: &mut Clock, line: &str) -> String {
    let effects = send(app, clock, line);
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(app.screen(), Screen::Composer);
    screen(app)
}

/// The model the form's Submit carries.
fn submitted(app: &mut App, clock: &mut Clock) -> Option<String> {
    let effects = press_mod(app, clock, KeyCode::Char('s'), KeyModifiers::CONTROL, 60);
    match effects.as_slice() {
        [Effect::SubmitDirect { args, .. }] => args.model.clone(),
        other => panic!("expected a submit, got {other:?}"),
    }
}

#[test]
fn i518_the_form_takes_model_latest_as_no_model_and_keeps_its_own_pick() {
    for stage in [None, Some(GLM)] {
        let want = stage.unwrap_or(OWN);
        // The form a line without --model opens: the reference.
        let (mut plain, mut clock) = app_on(stage);
        let plain_text = open_form(&mut plain, &mut clock, "ham \"build x\" --s3-only --direct");
        assert_eq!(plain.chosen_model(), Some(want));
        let plain_title = plain_text
            .lines()
            .find(|l| l.contains("Model"))
            .map(str::to_string);
        for typed in ["latest", "LaTeSt", "\"Latest \""] {
            let (mut app, mut clock) = app_on(stage);
            let line = format!("ham \"build x\" --s3-only --direct --model {typed}");
            let text = open_form(&mut app, &mut clock, &line);
            assert_eq!(app.chosen_model(), Some(want), "{stage:?} {typed}");
            assert!(!text.contains("--model"), "no notice: {text}");
            assert!(
                !text.to_ascii_lowercase().contains("unknown model"),
                "{text}"
            );
            // The Model box reads as it does for a line without --model (its source is not "chosen here").
            assert!(!text.contains("chosen here"), "{text}");
            assert_eq!(
                text.lines()
                    .find(|l| l.contains("Model"))
                    .map(str::to_string),
                plain_title,
                "{text}"
            );
            assert_eq!(submitted(&mut app, &mut clock).as_deref(), Some(want));
        }
    }
}

/// The run screen in typing mode as [`app_on`] makes it, with `HAMH_MODEL` set to `env`.
fn app_with_env(env: &str, stage: Option<&str>) -> (App, Clock) {
    let settings = ham::tui::DirectSettings {
        prefs: ham_core::models::ModelPrefs {
            env: Some(env.to_string()),
            config: None,
        },
        ..ham::tui::DirectSettings::default()
    };
    let mut app = App::new_direct("n".into(), None, settings);
    app.set_now(1_792_000_000);
    app.open_run(RUN);
    app.update(pages(start_events()));
    app.update(detail());
    let mut clock = Clock::new();
    press(&mut app, &mut clock, KeyCode::Char('i'), 50);
    clock.after(5_000);
    if let Some(id) = stage {
        app.set_stage_model(Some(id.to_string()));
    }
    (app, clock)
}

/// Issue 518, one precedence everywhere: a line typed in the app with `--model latest` resolves as the shell does. The typed flag beats
/// `HAMH_MODEL` (and `default_model`), so the form opens on the stage's default or the list's default row, never on the `HAMH_MODEL` pick.
#[test]
fn i518_a_typed_model_latest_beats_hamh_model_as_the_shell_does() {
    for stage in [None, Some(GLM)] {
        let want = stage.unwrap_or(OWN);
        let (mut app, mut clock) = app_with_env("sonnet", stage);
        let line = "ham \"build x\" --s3-only --direct --model latest";
        let text = open_form(&mut app, &mut clock, line);
        assert_eq!(
            app.chosen_model(),
            Some(want),
            "{stage:?}: the typed latest is the stage or list default, not HAMH_MODEL's {SONNET}:\n{text}"
        );
        assert!(!text.contains("--model"), "no notice: {text}");
        assert_eq!(submitted(&mut app, &mut clock).as_deref(), Some(want));
    }
}

/// Issue 518, review: a typed `--model latest` that names no model this build can start (the stage's default is a model this build does not
/// list) is never taken as no `--model`: the form says so on its notice row, as it does for a named model it cannot pick, so the `HAMH_MODEL`
/// pick on the screen is not sent without a word.
#[test]
fn i518_a_typed_latest_that_resolves_to_no_model_is_named_on_the_form() {
    let (mut app, mut clock) = app_with_env("sonnet", Some("us.example.no-such-model"));
    let text = open_form(
        &mut app,
        &mut clock,
        "ham \"build x\" --s3-only --direct --model latest",
    );
    assert!(
        text.contains("--model latest:"),
        "the form names the refused latest: {text}"
    );
}

#[test]
fn i518_the_form_still_picks_a_named_model_and_names_an_unknown_one() {
    let (mut app, mut clock) = app_on(Some(GLM));
    let text = open_form(
        &mut app,
        &mut clock,
        "ham \"build x\" --s3-only --direct --model sonnet",
    );
    assert_eq!(app.chosen_model(), Some(SONNET));
    assert!(text.contains("chosen here"), "{text}");
    let (mut app, mut clock) = app_on(None);
    let text = open_form(
        &mut app,
        &mut clock,
        "ham \"build x\" --s3-only --direct --model nosuchmodel",
    );
    assert!(text.contains("--model nosuchmodel"), "{text}");
    assert_eq!(app.chosen_model(), Some(OWN));
}
