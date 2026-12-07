//! Prompt help in the New run form, against the fake control plane (the real `control-api` handler over the stand-in of the helper).
//!
//! With `run.prompt_help` on, Ctrl-S asks the helper once for a clearer wording of the prompt, whatever its length, and starts nothing:
//! the form shows that the helper is asked, and Enter sends the typed text at once. A suggestion is shown beside the typed text: Enter
//! sends the typed text, `s` sends the suggestion, Esc goes back to the form. When the helper has nothing to add or the stage serves no
//! prompt help, the run starts with the typed text and no line. When the helper fails or is slow, the run starts with the typed text and
//! one line says so. A stage of a release before the route answers 404: the run starts, one line names `ham update`, once, and that
//! backend is not asked again. A late answer starts nothing and opens nothing. A prompt that holds a credential shape, the key off and a
//! form whose own check fails make no call.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::{Api, PROMPT_HELP_WAIT, Retry};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::tui::{App, DirectSettings, Effect, HelpAnswer, Msg, Screen, help_answer, perform};
use ham_core::models::ModelPrefs;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use support::{Fake, HelpScript, REGION, creds};

const PROMPT: &str = "fix the flaky login test";
const CLEARER: &str = "Find out why the login test fails some of the time and fix the cause. Keep what the test checks.";
const ASKING: &str = "Asking the helper for a clearer prompt";
const ASKING_KEYS: &str = "Enter send yours now · Esc back";
const PANEL: &str = "Prompt help: nothing is sent yet";
const PANEL_KEYS: &str = "Enter send yours · s send the suggestion · Esc back to the form";
const FAILED_LINE: &str = "Prompt help was not available; your prompt was sent as typed.";
const UPDATE_LINE: &str = "Prompt help needs a newer backend: run `ham update`.";
const ROUTE: &str = "/v1/prompt-help";
const START: &str = "/v1/direct/runs";

async fn stage(script: HelpScript) -> Arc<Fake> {
    let fake = Fake::start_with(true).await;
    fake.mem.inner.lock().unwrap().help = script;
    fake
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

fn press(app: &mut App, c: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(c, KeyModifiers::NONE))
}

fn ctrl_s(app: &mut App) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
}

fn screen_text(app: &App) -> String {
    let (w, h) = (140u16, 50u16);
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

/// The New run form with `prompt` typed and the target that needs no repository, with prompt help switched as `on` says.
fn form(prompt: &str, on: bool) -> App {
    let mut app = App::new_direct(
        "nonce-1".into(),
        None,
        DirectSettings {
            prefs: ModelPrefs::default(),
            rules: None,
            no_rules: true,
        },
    );
    app.set_prompt_help(on);
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    app.handle_paste(prompt.to_string());
    press(&mut app, KeyCode::Tab); // Target
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Right); // no repository
    app
}

fn is_ask(e: &Effect) -> bool {
    matches!(e, Effect::PromptHelp { .. })
}

fn is_start(e: &Effect) -> bool {
    matches!(
        e,
        Effect::SubmitDirect { .. } | Effect::SubmitDirectOn { .. }
    )
}

/// Performs the asks and the starts among `effects` against the stage, gives each answer to the app, and returns what the answers asked
/// for next. The reads of the run screen that follow a start are left out.
async fn step(app: &mut App, a: &Api<HttpsPlane>, dir: &Path, effects: Vec<Effect>) -> Vec<Effect> {
    let mut next = Vec::new();
    for e in effects {
        if is_ask(&e) || is_start(&e) {
            let msg = perform(a, dir, e).await.unwrap();
            next.extend(app.update(msg));
        }
    }
    next
}

fn asks(fake: &Fake) -> usize {
    fake.mem.posts(ROUTE).len()
}

/// The prompts of the starts the stage got, in order.
fn started(fake: &Fake) -> Vec<String> {
    fake.mem
        .posts(START)
        .iter()
        .map(|seen| {
            let body: Value = serde_json::from_slice(&seen.body).unwrap();
            body["prompt"].as_str().unwrap().to_string()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b668_ctrl_s_asks_once_shows_that_the_helper_is_asked_and_then_both_texts() {
    let fake = stage(HelpScript::Suggest(CLEARER.into())).await;
    let (a, dir) = (api(&fake), support::scratch("b668-form-panel"));
    let mut app = form(PROMPT, true);
    let fx = ctrl_s(&mut app);
    assert_eq!(fx.len(), 1, "{fx:?}");
    let Effect::PromptHelp { prompt, .. } = &fx[0] else {
        panic!("Ctrl-S did not ask the helper: {fx:?}")
    };
    assert_eq!(prompt, PROMPT);
    // Nothing is sent yet, and the form says that the helper is asked and what Enter and Esc do.
    let text = screen_text(&app);
    assert!(text.contains(ASKING), "{text}");
    assert!(text.contains(ASKING_KEYS), "{text}");
    assert!(!text.contains("submitting"), "{text}");
    assert_eq!((asks(&fake), started(&fake).len()), (0, 0));

    let fx = step(&mut app, &a, &dir, fx).await;
    assert!(fx.is_empty(), "a suggestion starts nothing: {fx:?}");
    assert_eq!(asks(&fake), 1, "asked once");
    assert_eq!(fake.mem.inner.lock().unwrap().help_asked, [PROMPT]);
    let text = screen_text(&app);
    for part in [
        PANEL,
        "Yours",
        PROMPT,
        "Suggested",
        "Find out why the login test fails",
        PANEL_KEYS,
    ] {
        assert!(text.contains(part), "the panel holds {part:?}:\n{text}");
    }
    assert!(!text.contains(ASKING), "{text}");
    assert_eq!(app.screen(), Screen::Composer);
    assert!(started(&fake).is_empty(), "nothing is sent yet");
    assert_eq!(PROMPT_HELP_WAIT, Duration::from_secs(10));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b668_enter_starts_the_typed_text_and_s_starts_the_suggestion() {
    // Enter in the panel: the typed text.
    let fake = stage(HelpScript::Suggest(CLEARER.into())).await;
    let (a, dir) = (api(&fake), support::scratch("b668-form-enter"));
    let mut app = form(PROMPT, true);
    let fx = ctrl_s(&mut app);
    step(&mut app, &a, &dir, fx).await;
    let fx = press(&mut app, KeyCode::Enter);
    assert!(fx.len() == 1 && is_start(&fx[0]), "{fx:?}");
    step(&mut app, &a, &dir, fx).await;
    assert_eq!(started(&fake), [PROMPT]);
    assert_ne!(app.screen(), Screen::Composer, "the run is open");
    assert!(!screen_text(&app).contains("Prompt help"), "no line");

    // `s` in the panel: the suggestion. Before a suggestion is shown `s` does nothing.
    let fake = stage(HelpScript::Suggest(CLEARER.into())).await;
    let (a, dir) = (api(&fake), support::scratch("b668-form-s"));
    let mut app = form(PROMPT, true);
    let fx = ctrl_s(&mut app);
    assert!(press(&mut app, KeyCode::Char('s')).is_empty());
    assert!(
        screen_text(&app).contains(ASKING),
        "the ask is still up after s"
    );
    step(&mut app, &a, &dir, fx).await;
    let fx = press(&mut app, KeyCode::Char('s'));
    assert!(fx.len() == 1 && is_start(&fx[0]), "{fx:?}");
    step(&mut app, &a, &dir, fx).await;
    assert_eq!(started(&fake), [CLEARER]);
    assert_eq!(asks(&fake), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b668_nothing_to_add_starts_the_typed_text_with_no_line() {
    let fake = stage(HelpScript::Nothing).await;
    let (a, dir) = (api(&fake), support::scratch("b668-form-nothing"));
    let mut app = form(PROMPT, true);
    let fx = ctrl_s(&mut app);
    let fx = step(&mut app, &a, &dir, fx).await;
    assert!(fx.len() == 1 && is_start(&fx[0]), "{fx:?}");
    step(&mut app, &a, &dir, fx).await;
    assert_eq!((asks(&fake), started(&fake)), (1, vec![PROMPT.to_string()]));
    assert!(!screen_text(&app).contains("Prompt help"), "no line");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b668_a_stage_without_prompt_help_starts_the_run_as_typed_with_no_line_and_is_not_asked_again()
 {
    // The stand-in's default: a stage whose model row holds no smoke record for the purpose answers `off`.
    let fake = stage(HelpScript::Off).await;
    let (a, dir) = (api(&fake), support::scratch("b668-form-off"));
    let mut app = form(PROMPT, true);
    let fx = ctrl_s(&mut app);
    assert!(fx.len() == 1 && is_ask(&fx[0]), "{fx:?}");
    let fx = step(&mut app, &a, &dir, fx).await;
    assert!(
        fx.len() == 1 && is_start(&fx[0]),
        "off starts the run: {fx:?}"
    );
    assert!(!screen_text(&app).contains("Prompt help"), "no line");
    // The start is answered with a failure here, so the form stays: the next Ctrl-S starts at once, with no call of the route.
    app.update(Msg::Started(Err("the stage refused the start".into())));
    assert_eq!(app.screen(), Screen::Composer);
    let fx = ctrl_s(&mut app);
    assert!(fx.len() == 1 && is_start(&fx[0]), "not asked again: {fx:?}");
    step(&mut app, &a, &dir, fx).await;
    assert_eq!((asks(&fake), started(&fake)), (1, vec![PROMPT.to_string()]));
    assert!(!screen_text(&app).contains("Prompt help"), "no line");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b668_a_helper_that_fails_or_is_slow_starts_the_typed_text_with_the_notice() {
    for (script, label) in [
        (HelpScript::Failed, "b668-form-failed"),
        (HelpScript::Unavailable, "b668-form-unavailable"),
    ] {
        let fake = stage(script).await;
        let (a, dir) = (api(&fake), support::scratch(label));
        let mut app = form(PROMPT, true);
        let fx = ctrl_s(&mut app);
        let fx = step(&mut app, &a, &dir, fx).await;
        assert!(fx.len() == 1 && is_start(&fx[0]), "{label}: {fx:?}");
        step(&mut app, &a, &dir, fx).await;
        assert_eq!((asks(&fake), started(&fake)), (1, vec![PROMPT.to_string()]));
        let text = screen_text(&app);
        assert!(text.contains(FAILED_LINE), "{label}:\n{text}");
    }

    // An answer that does not come within the client's limit is a failure. The limit of the app is 10 s; this call takes a shorter one.
    let fake = stage(HelpScript::Suggest(CLEARER.into())).await;
    fake.faults
        .prompt_help_delay_ms
        .store(600, Ordering::SeqCst);
    let a = api(&fake);
    let slow = a
        .prompt_help_within(PROMPT, Duration::from_millis(80))
        .await;
    assert!(slow.is_err(), "TRIGGER PRESENT: no answer in time");
    assert_eq!(help_answer(slow), HelpAnswer::Failed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b668_an_older_stage_starts_the_run_names_ham_update_once_and_is_not_asked_again() {
    let fake = stage(HelpScript::Suggest(CLEARER.into())).await;
    fake.faults
        .prompt_help_missing
        .store(true, Ordering::SeqCst);
    let (a, dir) = (api(&fake), support::scratch("b668-form-older"));
    let mut app = form(PROMPT, true);
    let fx = ctrl_s(&mut app);
    let fx = step(&mut app, &a, &dir, fx).await;
    assert!(fx.len() == 1 && is_start(&fx[0]), "{fx:?}");
    // The start fails here, so the form stays: the second Ctrl-S starts at once and makes no call of the route.
    app.update(Msg::Started(Err("the stage refused the start".into())));
    let fx = ctrl_s(&mut app);
    assert!(fx.len() == 1 && is_start(&fx[0]), "not asked again: {fx:?}");
    step(&mut app, &a, &dir, fx).await;
    assert_eq!(asks(&fake), 1, "one call answered 404, none after it");
    assert_eq!(started(&fake), [PROMPT]);
    assert!(
        fake.mem.inner.lock().unwrap().help_asked.is_empty(),
        "TRIGGER PRESENT: the stage has no such route, so its helper was never reached"
    );

    // The line is shown with the start that followed the 404, once.
    let fake = stage(HelpScript::Off).await;
    fake.faults
        .prompt_help_missing
        .store(true, Ordering::SeqCst);
    let (a, dir) = (api(&fake), support::scratch("b668-form-older-line"));
    let mut app = form(PROMPT, true);
    let fx = ctrl_s(&mut app);
    let fx = step(&mut app, &a, &dir, fx).await;
    step(&mut app, &a, &dir, fx).await;
    let text = screen_text(&app);
    assert!(text.contains(UPDATE_LINE), "{text}");
    assert!(!text.contains(FAILED_LINE), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b668_a_long_prompt_is_asked_once_and_starts_as_typed() {
    let long = "Add a retry to the upload step and keep the order of the parts. ".repeat(40);
    let long = long.trim().to_string();
    assert!(
        long.chars().count() > 2_000,
        "TRIGGER PRESENT: more characters than the helper reads"
    );
    let fake = stage(HelpScript::Suggest(CLEARER.into())).await;
    let (a, dir) = (api(&fake), support::scratch("b668-form-long"));
    let mut app = form(&long, true);
    let fx = ctrl_s(&mut app);
    assert!(
        fx.len() == 1 && is_ask(&fx[0]),
        "there is no length rule in the form: {fx:?}"
    );
    let fx = step(&mut app, &a, &dir, fx).await;
    assert!(fx.len() == 1 && is_start(&fx[0]), "{fx:?}");
    step(&mut app, &a, &dir, fx).await;
    assert_eq!(asks(&fake), 1, "asked once");
    assert!(
        fake.mem.inner.lock().unwrap().help_asked.is_empty(),
        "the helper is not asked about a prompt it cannot read whole"
    );
    assert_eq!(started(&fake), [long]);
    assert!(!screen_text(&app).contains("Prompt help"), "no line");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b668_a_credential_shape_the_key_off_and_a_form_error_make_no_call() {
    let fake = stage(HelpScript::Suggest(CLEARER.into())).await;
    let (a, dir) = (api(&fake), support::scratch("b668-form-no-call"));
    // A word shaped like an access key id, built at run time so that no such word stands in the repository.
    let key = ["AK", "IA", "ABCDEFGHIJKLMNOP"].concat();
    let with_key = format!("deploy with the key {key} and report");
    for (prompt, on, why) in [
        (with_key.as_str(), true, "a credential shape"),
        (PROMPT, false, "the key off"),
    ] {
        let mut app = form(prompt, on);
        let fx = ctrl_s(&mut app);
        assert!(fx.len() == 1 && is_start(&fx[0]), "{why}: {fx:?}");
        step(&mut app, &a, &dir, fx).await;
    }
    // A check of the form fails: its error shows at once, before any call. Here the target needs a repository and none is given.
    let mut app = form(PROMPT, true);
    press(&mut app, KeyCode::Left); // back to a target that needs a repository
    let fx = ctrl_s(&mut app);
    assert!(fx.is_empty(), "{fx:?}");
    let text = screen_text(&app);
    assert!(text.contains("error:"), "{text}");
    assert!(!text.contains(ASKING), "{text}");

    // A blank prompt.
    let mut app = form("   ", true);
    assert!(ctrl_s(&mut app).is_empty());
    assert!(screen_text(&app).contains("a prompt is required"));
    assert_eq!(asks(&fake), 0, "no call of the route in any of these");
}

// ---- Test 18: late answers.

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b668_esc_goes_back_to_the_form_and_a_late_answer_starts_and_opens_nothing() {
    let fake = stage(HelpScript::Suggest(CLEARER.into())).await;
    let (a, dir) = (api(&fake), support::scratch("b668-form-esc"));
    let mut app = form(PROMPT, true);
    let first = ctrl_s(&mut app);
    let Effect::PromptHelp { id: first_id, .. } = first[0].clone() else {
        panic!("{first:?}")
    };
    assert!(press(&mut app, KeyCode::Esc).is_empty());
    let text = screen_text(&app);
    assert_eq!(app.screen(), Screen::Composer, "Esc goes back to the form");
    assert!(text.contains(PROMPT), "the typed text stays:\n{text}");
    assert!(!text.contains(ASKING), "{text}");

    // The answer of the ask that Esc dropped: a suggestion opens nothing, and `ok` with nothing to add starts nothing.
    let fx = step(&mut app, &a, &dir, first).await;
    assert!(fx.is_empty(), "{fx:?}");
    assert!(!screen_text(&app).contains(PANEL));
    for late in [HelpAnswer::Nothing, HelpAnswer::Off, HelpAnswer::Failed] {
        let fx = app.update(Msg::PromptHelp {
            id: first_id,
            answer: late.clone(),
        });
        assert!(fx.is_empty(), "{late:?} starts nothing: {fx:?}");
    }
    assert!(started(&fake).is_empty());

    // A new Ctrl-S is a new ask; the older ask's answer changes nothing, and the new ask's answer opens the panel.
    let second = ctrl_s(&mut app);
    let Effect::PromptHelp { id: second_id, .. } = second[0].clone() else {
        panic!("{second:?}")
    };
    assert_ne!(first_id, second_id, "an ask id is never used twice");
    let fx = app.update(Msg::PromptHelp {
        id: first_id,
        answer: HelpAnswer::Nothing,
    });
    assert!(fx.is_empty(), "{fx:?}");
    assert!(
        screen_text(&app).contains(ASKING),
        "the new ask is still up"
    );
    step(&mut app, &a, &dir, second).await;
    assert!(screen_text(&app).contains(PANEL));
    // An answer for the ask whose panel shows changes nothing either.
    let fx = app.update(Msg::PromptHelp {
        id: second_id,
        answer: HelpAnswer::Nothing,
    });
    assert!(fx.is_empty(), "{fx:?}");
    assert!(screen_text(&app).contains(PANEL));
    assert!(started(&fake).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b668_enter_while_the_helper_is_asked_starts_one_run_and_the_late_answer_none() {
    let fake = stage(HelpScript::Failed).await;
    let (a, dir) = (api(&fake), support::scratch("b668-form-enter-now"));
    let mut app = form(PROMPT, true);
    let ask = ctrl_s(&mut app);
    let fx = press(&mut app, KeyCode::Enter);
    assert!(
        fx.len() == 1 && is_start(&fx[0]),
        "Enter sends at once: {fx:?}"
    );
    step(&mut app, &a, &dir, fx).await;
    assert_eq!(started(&fake), [PROMPT]);
    // The ask's answer comes after the start: a failure. It starts no second run and says no line.
    let fx = step(&mut app, &a, &dir, ask).await;
    assert!(fx.is_empty(), "{fx:?}");
    assert_eq!(started(&fake).len(), 1, "exactly one run");
    assert!(!screen_text(&app).contains(FAILED_LINE));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b668_ctrl_s_and_other_keys_while_the_helper_is_asked_do_nothing() {
    let fake = stage(HelpScript::Suggest(CLEARER.into())).await;
    let mut app = form(PROMPT, true);
    // Back to the Prompt box: a key or a paste that got through would change the typed text.
    press(&mut app, KeyCode::BackTab);
    app.handle_paste(" and more".into());
    assert!(
        screen_text(&app).contains("login test and more"),
        "TRIGGER PRESENT: before the ask a paste lands in the Prompt box"
    );
    let ask = ctrl_s(&mut app);
    assert_eq!(ask.len(), 1);
    assert!(ctrl_s(&mut app).is_empty(), "a second Ctrl-S asks nobody");
    for key in [KeyCode::Char('x'), KeyCode::Tab, KeyCode::Backspace] {
        assert!(press(&mut app, key).is_empty(), "{key:?}");
    }
    assert!(app.handle_paste("more words".into()).is_empty());
    let text = screen_text(&app);
    assert!(text.contains(ASKING), "the ask is still up:\n{text}");
    assert!(text.contains(PROMPT), "{text}");
    assert!(
        !text.contains("more words"),
        "a paste changes nothing:\n{text}"
    );
    assert!(
        !text.contains("and morex"),
        "a key changes nothing:\n{text}"
    );
    assert_eq!(asks(&fake), 0, "nothing was performed: no call");
}
