//! Issue 518: the reserved model name `latest` in `ham` itself. `ham config` shows a `latest` from `HAMH_MODEL` or the file as the word, never as
//! today's id; the terminal app asks the stage for its default models when the strongest set value is `latest`, as it does when nothing is set,
//! and a start line typed in the app with `--model latest` resolves as the shell does when `HAMH_MODEL` or `default_model` is set.
#![allow(clippy::unwrap_used)]

use crate::chat_support::{
    Clock, RUN, detail, pages, press, press_mod, screen, send, start_events,
};
use crossterm::event::{KeyCode, KeyModifiers};
use ham::api::Api;
use ham::config_cmd::effective;
use ham::http::{ControlPlane, Response, TransportError};
use ham_core::config::{Config, parse_config};
use ham_core::request::Origin;
use ham_core::settings::Key;
use harness_protocol::common::Engine;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const GLM: &str = "us.zai.glm-5.3";
const OPUS: &str = "us.anthropic.claude-opus-5-5";

#[test]
fn i518_ham_config_shows_latest_from_the_environment_as_the_word() {
    for typed in ["latest", " LATEST ", "Latest"] {
        let env = |k: &str| (k == "HAMH_MODEL").then(|| typed.to_string());
        let e = effective(&Config::default(), &env, Key::DefaultModel);
        assert_eq!(e.value, "latest", "HAMH_MODEL={typed:?}");
        assert_eq!(e.origin, Origin::Env("HAMH_MODEL"));
        assert!(e.set);
    }
    // An alias in the variable is still shown as its full id.
    let env = |k: &str| (k == "HAMH_MODEL").then(|| "opus".to_string());
    assert_eq!(
        effective(&Config::default(), &env, Key::DefaultModel).value,
        OPUS
    );
}

#[test]
fn i518_ham_config_shows_latest_from_the_file_as_the_word() {
    let none = |_: &str| None;
    for word in ["latest", "Latest", "LATEST"] {
        let cfg = parse_config(&format!("default_model = \"{word}\"\n")).unwrap();
        let e = effective(&cfg, &none, Key::DefaultModel);
        assert_eq!(e.value, "latest", "default_model = {word:?}");
        assert_eq!(e.origin, Origin::File);
    }
}

/// A stage whose default model of the default engine is GLM 5.3; it counts the reads of its list.
struct Stage {
    calls: Mutex<u32>,
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        assert_eq!(method, "GET");
        *self.calls.lock().unwrap() += 1;
        let list = control_api::direct_models::stage_list_of(Some(GLM), None, None);
        Ok(Response {
            status: 200,
            headers: BTreeMap::new(),
            body: serde_json::to_vec(&list).unwrap(),
        })
    }
    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("not used".into()))
    }
}

/// The stage's default model of the default engine that the terminal app read for `cfg` and `env`, and how many times it read the list.
async fn read(cfg: &Config, env: &dyn Fn(&str) -> Option<String>) -> (Option<String>, u32) {
    let plane = Arc::new(Stage {
        calls: Mutex::new(0),
    });
    let (models, _) = ham::cli::stage_choices_for_tui(&Api::new(plane.clone()), cfg, env).await;
    let calls = *plane.calls.lock().unwrap();
    (
        models.for_engine(Engine::DEFAULT).map(str::to_string),
        calls,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518_the_terminal_app_reads_the_stage_models_for_latest_as_for_unset() {
    // The engine is set, so only the model decides whether the list is read.
    let file = |model: Option<&str>| Config {
        default_model: model.map(str::to_string),
        default_engine: Some("cline".into()),
        ..Config::default()
    };
    let none = |_: &str| None;
    let env_latest = |k: &str| (k == "HAMH_MODEL").then(|| " Latest ".to_string());
    let glm = (Some(GLM.to_string()), 1);
    assert_eq!(
        read(&file(None), &none).await,
        glm,
        "nothing set, as before"
    );
    assert_eq!(read(&file(Some("latest")), &none).await, glm);
    assert_eq!(read(&file(None), &env_latest).await, glm);
    // HAMH_MODEL=latest over default_model = opus still asks.
    assert_eq!(read(&file(Some("opus")), &env_latest).await, glm);
    // A named model asks nothing, as before.
    assert_eq!(read(&file(Some("opus")), &none).await, (None, 0));
    // The one-model read of the composer too.
    let plane = Arc::new(Stage {
        calls: Mutex::new(0),
    });
    let got = ham::cli::stage_model_for_tui(&Api::new(plane), &file(Some("latest")), &none).await;
    assert_eq!(got.as_deref(), Some(GLM));
}

/// The start line typed in the app, and the same words as the shell takes them.
const LATEST_LINE: &str = "ham \"build x\" --s3-only --direct --model latest";
const LATEST_ARGS: [&str; 5] = ["build x", "--s3-only", "--direct", "--model", "latest"];

/// The terminal app as `ham` makes it for `cfg` and `env` against `api`: the user's model settings and the stage's defaults the start reads
/// and lays (`cli::stage_choices_for_tui`, then `set_stage_engine` and `set_stage_models`, as `cli::tui_dashboard` does), then the run screen
/// in typing mode.
async fn app_as_started<P: ControlPlane>(
    api: &Api<P>,
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
) -> (ham::tui::App, Clock) {
    let mut app = ham::tui::App::new_direct(
        "n".into(),
        None,
        ham::tui::DirectSettings {
            prefs: ham::config_cmd::model_prefs(env, cfg),
            ..ham::tui::DirectSettings::default()
        },
    );
    let (models, engine) = ham::cli::stage_choices_for_tui(api, cfg, env).await;
    app.set_stage_engine(engine);
    app.set_stage_models(models);
    app.set_now(1_792_000_000);
    app.open_run(RUN);
    app.update(pages(start_events()));
    app.update(detail());
    let mut clock = Clock::new();
    press(&mut app, &mut clock, KeyCode::Char('i'), 50);
    clock.after(5_000);
    (app, clock)
}

/// Performs `effects` as the event loop does (`tui::perform`) and gives each answer back to the app.
async fn settle<P: ControlPlane + 'static>(
    app: &mut ham::tui::App,
    api: &Api<P>,
    effects: Vec<ham::tui::Effect>,
) {
    let mut queue = effects;
    while let Some(e) = queue.pop() {
        if let Some(msg) = ham::tui::perform(api, std::path::Path::new("."), e).await {
            queue.extend(app.update(msg));
        }
    }
}

/// The model the shell resolves for `ham "build x" --s3-only --direct --model latest` with `cfg` and `env` against `api`, as the start command does.
async fn shell_model<P: ControlPlane>(
    api: &Api<P>,
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
) -> String {
    let ham_core::command::Command::StartDirect(args) =
        ham_core::command::parse(&LATEST_ARGS).unwrap().command
    else {
        panic!("not a start");
    };
    let served = if ham_core::request::wants_stage_model(cfg, env, &args)
        || ham_core::request::wants_stage_engine_of(cfg, &args)
    {
        api.direct_models().await.ok()
    } else {
        None
    };
    ham_core::request::resolve_run_settings_with_stage_list(cfg, env, &args, false, served.as_ref())
        .unwrap()
        .model
        .id
}

/// The two setups that choose the model: `HAMH_MODEL=opus`, and `default_model = "opus"` in the file. The engine is set, so the start reads
/// the stage only when the model is the stage's to choose.
fn chosen_setups() -> Vec<(Config, Option<String>)> {
    let engine = Config {
        default_engine: Some("cline".into()),
        ..Config::default()
    };
    vec![
        (engine.clone(), Some("opus".to_string())),
        (
            Config {
                default_model: Some("opus".into()),
                ..engine
            },
            None,
        ),
    ]
}

/// The model of the one start among `effects`.
fn submitted_model(effects: &[ham::tui::Effect]) -> Option<String> {
    match effects {
        [ham::tui::Effect::SubmitDirect { args, .. }] => args.model.clone(),
        other => panic!("expected a submit, got {other:?}"),
    }
}

/// Issue 518, one precedence everywhere: with `HAMH_MODEL` or `default_model` set, a start line typed in the app with `--model latest` opens
/// the New run form on the stage's default model (GLM 5.3, not the list's default row), the model the shell resolves for the same inputs. The
/// app reads the stage's defaults for that line (one `GET /v1/direct/models`); it reads nothing at start, where nothing names latest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix_a_typed_latest_with_the_model_set_opens_on_the_stage_default_as_the_shell_does() {
    for (cfg, hamh_model) in chosen_setups() {
        let env = move |k: &str| (k == "HAMH_MODEL").then(|| hamh_model.clone()).flatten();
        let plane = Arc::new(Stage {
            calls: Mutex::new(0),
        });
        let api = Api::new(plane.clone());
        let (mut app, mut clock) = app_as_started(&api, &cfg, &env).await;
        assert_eq!(
            *plane.calls.lock().unwrap(),
            0,
            "nothing names latest at start"
        );
        let effects = send(&mut app, &mut clock, LATEST_LINE);
        assert_eq!(app.screen(), ham::tui::Screen::Composer);
        settle(&mut app, &api, effects).await;
        let shell = shell_model(&api, &cfg, &env).await;
        assert_eq!(shell, GLM, "the shell takes the stage's default");
        assert_eq!(
            app.chosen_model(),
            Some(shell.as_str()),
            "{cfg:?}: the typed latest opens on the stage's default, as the shell resolves it:\n{}",
            screen(&app)
        );
        // One read for the line, one for the shell's resolution above.
        assert_eq!(*plane.calls.lock().unwrap(), 2, "one read for the line");
        let submit = press_mod(
            &mut app,
            &mut clock,
            KeyCode::Char('s'),
            KeyModifiers::CONTROL,
            60,
        );
        assert_eq!(submitted_model(&submit).as_deref(), Some(GLM));
    }
}

/// Issue 518: while the stage's defaults for a typed `--model latest` are being read, Submit sends nothing (the form shows the `HAMH_MODEL`
/// pick, which the shell would not start on) and the form names the typed latest; once the answer is in, Submit sends the stage's default.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix_submit_waits_for_the_stage_default_of_a_typed_latest() {
    let (cfg, hamh_model) = chosen_setups().remove(0);
    let env = move |k: &str| (k == "HAMH_MODEL").then(|| hamh_model.clone()).flatten();
    let plane = Arc::new(Stage {
        calls: Mutex::new(0),
    });
    let api = Api::new(plane.clone());
    let (mut app, mut clock) = app_as_started(&api, &cfg, &env).await;
    let effects = send(&mut app, &mut clock, LATEST_LINE);
    let early = press_mod(
        &mut app,
        &mut clock,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
        60,
    );
    assert!(
        !early
            .iter()
            .any(|e| matches!(e, ham::tui::Effect::SubmitDirect { .. })),
        "no start before the stage's default is read: {early:?}"
    );
    assert!(
        screen(&app).contains("--model latest:"),
        "the form names the typed latest: {}",
        screen(&app)
    );
    settle(&mut app, &api, effects).await;
    let submit = press_mod(
        &mut app,
        &mut clock,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
        60,
    );
    assert_eq!(submitted_model(&submit).as_deref(), Some(GLM));
    assert_eq!(*plane.calls.lock().unwrap(), 1, "one read for the line");
}

/// A stage whose list cannot be read: every call is answered 403.
struct Refusing;

impl ControlPlane for Refusing {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        Ok(Response {
            status: 403,
            headers: BTreeMap::new(),
            body: br#"{"code":"forbidden","message":"the profile may not call this stage"}"#
                .to_vec(),
        })
    }
    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("not used".into()))
    }
}

/// Issue 518: when the stage's defaults for a typed `--model latest` cannot be read, the form neither stays held nor keeps the `HAMH_MODEL`
/// pick: it opens on the list's default row (what a start resolves to with no stage list), says why, and Submit sends that row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix_a_failed_read_for_a_typed_latest_opens_on_the_list_default_and_says_so() {
    let (cfg, hamh_model) = chosen_setups().remove(0);
    let env = move |k: &str| (k == "HAMH_MODEL").then(|| hamh_model.clone()).flatten();
    let api = Api::new(Arc::new(Refusing));
    let (mut app, mut clock) = app_as_started(&api, &cfg, &env).await;
    let effects = send(&mut app, &mut clock, LATEST_LINE);
    settle(&mut app, &api, effects).await;
    let list_default = ham_core::models::builtin()
        .default_model()
        .unwrap()
        .id
        .clone();
    assert_eq!(app.chosen_model(), Some(list_default.as_str()));
    assert!(
        screen(&app).contains("could not be read"),
        "the form says why: {}",
        screen(&app)
    );
    let submit = press_mod(
        &mut app,
        &mut clock,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
        60,
    );
    assert_eq!(submitted_model(&submit), Some(list_default));
}

/// Issue 518: `HAMH_MODEL` names a model this build does not know, so the form opens on the list's default row as a fallback that Submit
/// refuses until it is confirmed. A typed `--model latest` beats the variable, as the shell's start does: when it resolves to that same row
/// (the stage's list cannot be read), the form starts on it with no confirmation, as `ham "<prompt>" --model latest` would.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix_a_typed_latest_needs_no_confirmation_of_a_bad_hamh_model() {
    let cfg = chosen_setups().remove(0).0;
    let env = |k: &str| (k == "HAMH_MODEL").then(|| "nosuchmodel".to_string());
    let api = Api::new(Arc::new(Refusing));
    let (mut app, mut clock) = app_as_started(&api, &cfg, &env).await;
    let effects = send(&mut app, &mut clock, LATEST_LINE);
    settle(&mut app, &api, effects).await;
    let list_default = ham_core::models::builtin()
        .default_model()
        .unwrap()
        .id
        .clone();
    assert_eq!(shell_model(&api, &cfg, &env).await, list_default);
    let submit = press_mod(
        &mut app,
        &mut clock,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
        60,
    );
    assert!(
        matches!(submit.as_slice(), [ham::tui::Effect::SubmitDirect { .. }]),
        "the start goes out on the shell's model, unconfirmed: {submit:?}\n{}",
        screen(&app)
    );
    assert_eq!(submitted_model(&submit), Some(list_default));
}

/// Issue 518: an answer that comes after the form was opened again (Esc, then a new form with no `--model`) changes nothing on the new form
/// and holds none of its Submits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix_a_late_answer_leaves_a_newer_form_alone() {
    let (cfg, hamh_model) = chosen_setups().remove(0);
    let env = move |k: &str| (k == "HAMH_MODEL").then(|| hamh_model.clone()).flatten();
    let plane = Arc::new(Stage {
        calls: Mutex::new(0),
    });
    let api = Api::new(plane);
    let (mut app, mut clock) = app_as_started(&api, &cfg, &env).await;
    let late = send(&mut app, &mut clock, LATEST_LINE);
    press(&mut app, &mut clock, KeyCode::Esc, 60);
    let effects = press(&mut app, &mut clock, KeyCode::Char('n'), 60);
    assert_eq!(app.screen(), ham::tui::Screen::Composer, "{effects:?}");
    for c in "build y".chars() {
        press(&mut app, &mut clock, KeyCode::Char(c), 60);
    }
    let opus = app.chosen_model().map(str::to_string);
    assert_eq!(opus.as_deref(), Some(OPUS), "HAMH_MODEL picks the new form");
    settle(&mut app, &api, late).await;
    assert_eq!(app.chosen_model(), opus.as_deref());
    let submit = press_mod(
        &mut app,
        &mut clock,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
        60,
    );
    assert_eq!(submitted_model(&submit), opus);
}

/// A stage whose default model of the default engine is `.0`.
struct Serving(&'static str);

impl ControlPlane for Serving {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let list = control_api::direct_models::stage_list_of(Some(self.0), None, None);
        Ok(Response {
            status: 200,
            headers: BTreeMap::new(),
            body: serde_json::to_vec(&list).unwrap(),
        })
    }
    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("not used".into()))
    }
}

/// Issue 518: when the stage's default for a typed `--model latest` is a model this build does not list, the shell refuses the start. Submit
/// sends nothing too (never the `HAMH_MODEL` pick the form shows) and the form names the refused latest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix_a_typed_latest_the_shell_refuses_is_refused_by_submit() {
    let (cfg, hamh_model) = chosen_setups().remove(0);
    let env = move |k: &str| (k == "HAMH_MODEL").then(|| hamh_model.clone()).flatten();
    let api = Api::new(Arc::new(Serving("us.example.no-such-model")));
    let ham_core::command::Command::StartDirect(args) =
        ham_core::command::parse(&LATEST_ARGS).unwrap().command
    else {
        panic!("not a start");
    };
    let served = api.direct_models().await.ok();
    assert!(
        ham_core::request::resolve_run_settings_with_stage_list(
            &cfg,
            &env,
            &args,
            false,
            served.as_ref()
        )
        .is_err(),
        "the shell refuses the start"
    );
    let (mut app, mut clock) = app_as_started(&api, &cfg, &env).await;
    let effects = send(&mut app, &mut clock, LATEST_LINE);
    settle(&mut app, &api, effects).await;
    let submit = press_mod(
        &mut app,
        &mut clock,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
        60,
    );
    assert!(
        !submit
            .iter()
            .any(|e| matches!(e, ham::tui::Effect::SubmitDirect { .. })),
        "no start on the HAMH_MODEL pick: {submit:?}"
    );
    assert!(
        screen(&app).contains("--model latest:"),
        "the form names the refused latest: {}",
        screen(&app)
    );
}

/// Issue 518: the refusal of a typed latest belongs to the form it was typed into: a new form opened after Esc (no `--model`) starts on its
/// own pick.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix_a_refused_latest_does_not_hold_the_next_form() {
    let (cfg, hamh_model) = chosen_setups().remove(0);
    let env = move |k: &str| (k == "HAMH_MODEL").then(|| hamh_model.clone()).flatten();
    let api = Api::new(Arc::new(Serving("us.example.no-such-model")));
    let (mut app, mut clock) = app_as_started(&api, &cfg, &env).await;
    let effects = send(&mut app, &mut clock, LATEST_LINE);
    settle(&mut app, &api, effects).await;
    press(&mut app, &mut clock, KeyCode::Esc, 60);
    press(&mut app, &mut clock, KeyCode::Char('n'), 60);
    assert_eq!(app.screen(), ham::tui::Screen::Composer);
    for c in "build y".chars() {
        press(&mut app, &mut clock, KeyCode::Char(c), 60);
    }
    let submit = press_mod(
        &mut app,
        &mut clock,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
        60,
    );
    assert_eq!(submitted_model(&submit).as_deref(), Some(OPUS));
}

/// The app with a typed `--model latest` that the shell refuses (the stage's default is a model this build does not list) and `HAMH_MODEL=opus`,
/// after one Submit that refused it: the form shows the Model field with the `HAMH_MODEL` pick (Claude Opus 5.5) and the focus there.
async fn refused_on_the_model_field() -> (ham::tui::App, Clock) {
    let (cfg, hamh_model) = chosen_setups().remove(0);
    let env = move |k: &str| (k == "HAMH_MODEL").then(|| hamh_model.clone()).flatten();
    let api = Api::new(Arc::new(Serving("us.example.no-such-model")));
    let (mut app, mut clock) = app_as_started(&api, &cfg, &env).await;
    let effects = send(&mut app, &mut clock, LATEST_LINE);
    settle(&mut app, &api, effects).await;
    let refused = press_mod(
        &mut app,
        &mut clock,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
        60,
    );
    assert!(refused.is_empty(), "the refusal sends nothing: {refused:?}");
    assert_eq!(app.chosen_model(), Some(OPUS));
    assert_eq!(app.composer().focus, ham::tui::Field::Model);
    (app, clock)
}

/// Issue 518: after Submit refused a typed latest, a key on the Model field that picks the model already on screen (Home and Up on the first
/// row, Enter, which confirms it) is a pick by hand: the next Submit starts the run on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix2_a_key_that_picks_the_model_on_screen_lets_submit_start() {
    for key in [KeyCode::Home, KeyCode::Up, KeyCode::Enter] {
        let (mut app, mut clock) = refused_on_the_model_field().await;
        press(&mut app, &mut clock, key, 60);
        assert_eq!(app.chosen_model(), Some(OPUS), "{key:?} keeps the row");
        let submit = press_mod(
            &mut app,
            &mut clock,
            KeyCode::Char('s'),
            KeyModifiers::CONTROL,
            60,
        );
        assert!(
            matches!(submit.as_slice(), [ham::tui::Effect::SubmitDirect { .. }]),
            "{key:?}: the start goes out on the model picked by hand: {submit:?}\n{}",
            screen(&app)
        );
        assert_eq!(submitted_model(&submit).as_deref(), Some(OPUS));
    }
}

/// Issue 518: after Submit refused a typed latest, a click on the row of the Model list that is already picked is a pick by hand: the next
/// Submit starts the run on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix2_a_click_on_the_model_on_screen_lets_submit_start() {
    let (mut app, mut clock) = refused_on_the_model_field().await;
    let text = screen(&app);
    let y = text
        .lines()
        .position(|l| l.contains("Claude Opus 5.5") && l.contains(" ctx "))
        .unwrap_or_else(|| panic!("the Opus row is not on the screen:\n{text}"));
    click(&mut app, 8, u16::try_from(y).unwrap());
    assert_eq!(app.chosen_model(), Some(OPUS), "the click keeps the row");
    let submit = press_mod(
        &mut app,
        &mut clock,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
        60,
    );
    assert!(
        matches!(submit.as_slice(), [ham::tui::Effect::SubmitDirect { .. }]),
        "the start goes out on the model picked by hand: {submit:?}\n{}",
        screen(&app)
    );
    assert_eq!(submitted_model(&submit).as_deref(), Some(OPUS));
}

/// A press and release of the left button at `x`, `y`.
fn click(app: &mut ham::tui::App, x: u16, y: u16) -> Vec<ham::tui::Effect> {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let at = std::time::Instant::now();
    let mut effects = Vec::new();
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        effects.extend(app.handle_mouse_at(
            MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            },
            at,
        ));
    }
    effects
}

/// Issue 518: the refusal of a typed latest belongs to the engine the line was typed for. Moving the Engine box by hand drops it: the form
/// follows its boxes from then on, and Submit starts on the model the form shows for the new engine.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix2_moving_the_engine_box_drops_a_refused_latest() {
    let (mut app, mut clock) = refused_on_the_model_field().await;
    // Model, Options, Base, Repository, Target: the Engine box moves with Up and Down on the Target field.
    for _ in 0..4 {
        press(&mut app, &mut clock, KeyCode::BackTab, 60);
    }
    assert_eq!(app.composer().focus, ham::tui::Field::Target);
    press(&mut app, &mut clock, KeyCode::Down, 60);
    assert_eq!(app.composer_engine(), "opencode");
    let submit = press_mod(
        &mut app,
        &mut clock,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
        60,
    );
    match submit.as_slice() {
        [ham::tui::Effect::SubmitDirect { args, .. }] => {
            assert_eq!(args.engine.as_deref(), Some("opencode"));
            assert_eq!(args.model.as_deref(), app.chosen_model());
        }
        other => panic!(
            "the start goes out on the moved Engine box: {other:?}\n{}",
            screen(&app)
        ),
    }
}

const SOL: &str = "us.openai.gpt-6.2-sol";

/// One backend's stand-in stage: `GET /v1/direct/models` serves the list whose default model of the default engine is `.0`, and `.1` counts
/// those reads.
struct Listing(&'static str, Arc<Mutex<u32>>);

impl ControlPlane for Listing {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let mut headers = BTreeMap::new();
        headers.insert("x-hamh-backend-version".to_string(), "5.74".to_string());
        let (status, body) = if (method, path) == ("GET", "/v1/direct/models") {
            *self.1.lock().unwrap() += 1;
            (
                200,
                serde_json::to_vec(&control_api::direct_models::stage_list_of(
                    Some(self.0),
                    None,
                    None,
                ))
                .unwrap(),
            )
        } else {
            (200, br#"{"runs": []}"#.to_vec())
        };
        Ok(Response {
            status,
            headers,
            body,
        })
    }
    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("not used".into()))
    }
}

/// The two backends of the tests below: `work` (the first, the plane's default) serves `work` as its default model, `spare` serves
/// `spare`; the counters count each one's reads of its list.
struct Two {
    api: Api<ham::backends::Backends<Listing>>,
    work: Arc<Mutex<u32>>,
    spare: Arc<Mutex<u32>>,
}

async fn two(work: &'static str, spare: &'static str) -> Two {
    use ham::backends::{Backends, BoxBuild, BuildFailure};
    use ham_core::backends::BackendDef;
    let (wc, sc) = (Arc::new(Mutex::new(0)), Arc::new(Mutex::new(0)));
    let mut planes: BTreeMap<String, Listing> = BTreeMap::new();
    planes.insert("work".into(), Listing(work, Arc::clone(&wc)));
    planes.insert("spare".into(), Listing(spare, Arc::clone(&sc)));
    let planes = Arc::new(Mutex::new(planes));
    let def = |alias: &str| BackendDef {
        alias: alias.into(),
        api_endpoint: Some(format!("https://{alias}.example/direct")),
        region: None,
        aws_profile: Some(alias.into()),
        customer_content: false,
    };
    let factory = move |d: BackendDef| -> BoxBuild<Listing> {
        let r = planes.lock().unwrap().remove(&d.alias).ok_or(BuildFailure {
            text: format!("no plane for {}", d.alias),
            credentials: false,
        });
        Box::pin(async move { r })
    };
    let plane = Backends::connect(
        vec![def("work"), def("spare")],
        Some("work".into()),
        factory,
    )
    .await
    .unwrap();
    Two {
        api: Api::new(Arc::new(plane)),
        work: wc,
        spare: sc,
    }
}

/// The terminal app as `cli::tui_session` makes it for a client with the backends of `t`, started on `start_on` with `HAMH_MODEL=opus`:
/// the start read of the stage's defaults through that backend (none, since `HAMH_MODEL` chooses the model), the backends attached, then the
/// run screen in typing mode.
async fn app_on_backends(t: &Two, start_on: &str) -> (ham::tui::App, Clock) {
    app_on_backends_with(t, start_on, "opus").await
}

/// [`app_on_backends`] with `HAMH_MODEL` set to `hamh_model`.
async fn app_on_backends_with(t: &Two, start_on: &str, hamh_model: &str) -> (ham::tui::App, Clock) {
    let cfg = chosen_setups().remove(0).0;
    let env = |k: &str| (k == "HAMH_MODEL").then(|| hamh_model.to_string());
    let mut app = ham::tui::App::new_direct(
        "n".into(),
        None,
        ham::tui::DirectSettings {
            prefs: ham::config_cmd::model_prefs(&env, &cfg),
            ..ham::tui::DirectSettings::default()
        },
    );
    let (models, engine) =
        ham::cli::stage_choices_for_tui_on(&t.api, Some(start_on), &cfg, &env).await;
    app.set_stage_engine(engine);
    app.set_stage_models(models);
    ham::tui::attach_backends(&mut app, t.api.plane(), Some(start_on.into()));
    app.set_now(1_792_000_000);
    app.open_run(RUN);
    app.update(pages(start_events()));
    app.update(detail());
    let mut clock = Clock::new();
    press(&mut app, &mut clock, KeyCode::Char('i'), 50);
    clock.after(5_000);
    (app, clock)
}

fn reads(c: &Arc<Mutex<u32>>) -> u32 {
    *c.lock().unwrap()
}

fn latest_reads(effects: &[ham::tui::Effect]) -> usize {
    effects
        .iter()
        .filter(|e| matches!(e, ham::tui::Effect::ReadLatestModels { .. }))
        .count()
}

/// Issue 518 with several backends: two backends whose default models differ, the form started on the second one (`spare`), `HAMH_MODEL` set.
/// A typed `--model latest` opens the form on the picked backend's stage default (GPT-6.2 Sol), never on the other backend's (GLM 5.3) nor on
/// the `HAMH_MODEL` pick, and Submit starts on that backend with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix2_with_two_backends_a_typed_latest_opens_on_the_picked_backends_default() {
    let t = two(GLM, SOL).await;
    let (mut app, mut clock) = app_on_backends(&t, "spare").await;
    assert_eq!(
        reads(&t.work) + reads(&t.spare),
        0,
        "nothing names latest at start"
    );
    let effects = send(&mut app, &mut clock, LATEST_LINE);
    settle(&mut app, &t.api, effects).await;
    assert_eq!(
        app.chosen_model(),
        Some(SOL),
        "the picked backend's default:\n{}",
        screen(&app)
    );
    assert_eq!(reads(&t.work), 0, "the other backend is not asked");
    let submit = press_mod(
        &mut app,
        &mut clock,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
        60,
    );
    match submit.as_slice() {
        [ham::tui::Effect::SubmitDirectOn { backend, args, .. }] => {
            assert_eq!(backend, "spare");
            assert_eq!(args.model.as_deref(), Some(SOL));
        }
        other => panic!("expected a start on spare, got {other:?}\n{}", screen(&app)),
    }
}

/// Issue 518 with several backends: the form's own read of the picked backend's list serves a typed `--model latest` (one
/// `GET /v1/direct/models`, no second read for the line), and a list already held serves it at once, with no read at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix2_a_typed_latest_is_served_by_the_backend_list_the_form_reads_or_holds() {
    let t = two(GLM, SOL).await;
    let (mut app, mut clock) = app_on_backends(&t, "spare").await;
    // The first opening reads spare's list; the typed latest waits for that read instead of sending its own.
    let effects = send(&mut app, &mut clock, LATEST_LINE);
    assert_eq!(latest_reads(&effects), 0, "no read of its own: {effects:?}");
    settle(&mut app, &t.api, effects).await;
    assert_eq!(app.chosen_model(), Some(SOL), "{}", screen(&app));
    assert_eq!(reads(&t.spare), 1, "one read of spare's list");
    // Opened again, the held list serves the line: nothing is read.
    press(&mut app, &mut clock, KeyCode::Esc, 60);
    app.open_run(RUN);
    press(&mut app, &mut clock, KeyCode::Char('i'), 60);
    clock.after(5_000);
    let effects = send(&mut app, &mut clock, LATEST_LINE);
    assert!(
        effects.is_empty(),
        "the held list serves the line: {effects:?}"
    );
    assert_eq!(app.chosen_model(), Some(SOL), "{}", screen(&app));
    let submit = press_mod(
        &mut app,
        &mut clock,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
        60,
    );
    assert!(
        matches!(submit.as_slice(), [ham::tui::Effect::SubmitDirectOn { args, .. }] if args.model.as_deref() == Some(SOL)),
        "{submit:?}"
    );
    assert_eq!(reads(&t.spare), 1);
    assert_eq!(reads(&t.work), 0);
}

/// Issue 518 with several backends: a typed `--model latest` the picked backend refuses (its default is a model this build does not list) is
/// dropped when the Backend box is moved by hand: the form follows its boxes from then on, and Submit starts on the other backend.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix2_moving_the_backend_box_drops_a_refused_latest() {
    let t = two(SOL, "us.example.no-such-model").await;
    let (mut app, mut clock) = app_on_backends(&t, "spare").await;
    let effects = send(&mut app, &mut clock, LATEST_LINE);
    settle(&mut app, &t.api, effects).await;
    let refused = press_mod(
        &mut app,
        &mut clock,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
        60,
    );
    assert!(refused.is_empty(), "spare refuses the latest: {refused:?}");
    // The refusal shows the Model field; the Backend box is the field before it.
    assert_eq!(app.composer().focus, ham::tui::Field::Model);
    press(&mut app, &mut clock, KeyCode::BackTab, 60);
    assert_eq!(app.composer().focus, ham::tui::Field::Backend);
    let effects = press(&mut app, &mut clock, KeyCode::Right, 60);
    settle(&mut app, &t.api, effects).await;
    let submit = press_mod(
        &mut app,
        &mut clock,
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
        60,
    );
    match submit.as_slice() {
        [ham::tui::Effect::SubmitDirectOn { backend, args, .. }] => {
            assert_eq!(backend, "work");
            assert_eq!(args.model.as_deref(), app.chosen_model());
        }
        other => panic!(
            "the start goes out on the moved Backend box: {other:?}\n{}",
            screen(&app)
        ),
    }
}

/// The app with `HAMH_MODEL=opus` right after a typed `--model latest` whose read of the stage's defaults is still out (the effects of the
/// line are returned unperformed), the form shown with the focus on the Model field.
async fn waiting_on_the_model_field() -> (
    ham::tui::App,
    Clock,
    Api<Stage>,
    Arc<Stage>,
    Vec<ham::tui::Effect>,
) {
    let (cfg, hamh_model) = chosen_setups().remove(0);
    let env = move |k: &str| (k == "HAMH_MODEL").then(|| hamh_model.clone()).flatten();
    let plane = Arc::new(Stage {
        calls: Mutex::new(0),
    });
    let api = Api::new(plane.clone());
    let (mut app, mut clock) = app_as_started(&api, &cfg, &env).await;
    let late = send(&mut app, &mut clock, LATEST_LINE);
    assert_eq!(latest_reads(&late), 1, "the line reads the stage: {late:?}");
    // Tab shows the form at Target; Repository, Base ref, Options, Model.
    for _ in 0..5 {
        press(&mut app, &mut clock, KeyCode::Tab, 300);
    }
    assert_eq!(app.composer().focus, ham::tui::Field::Model);
    assert_eq!(app.chosen_model(), Some(OPUS));
    (app, clock, api, plane, late)
}

fn ctrl_s(app: &mut ham::tui::App, clock: &mut Clock) -> Vec<ham::tui::Effect> {
    press_mod(app, clock, KeyCode::Char('s'), KeyModifiers::CONTROL, 60)
}

/// Issue 518: a model picked by hand while the read for a typed latest is out ends the wait: Submit starts at once on that model, the one
/// already on screen too (Home, Up, Enter) or another row (Down), and the late answer leaves the pick alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix2_a_key_pick_while_the_read_is_out_lets_submit_start_at_once() {
    for key in [KeyCode::Home, KeyCode::Up, KeyCode::Enter, KeyCode::Down] {
        let (mut app, mut clock, api, _, late) = waiting_on_the_model_field().await;
        press(&mut app, &mut clock, key, 60);
        let picked = app.chosen_model().map(str::to_string);
        let submit = ctrl_s(&mut app, &mut clock);
        assert!(
            matches!(submit.as_slice(), [ham::tui::Effect::SubmitDirect { .. }]),
            "{key:?}: the start goes out at once on the model picked by hand: {submit:?}\n{}",
            screen(&app)
        );
        assert_eq!(submitted_model(&submit), picked, "{key:?}");
        settle(&mut app, &api, late).await;
        assert_eq!(
            app.chosen_model().map(str::to_string),
            picked,
            "{key:?}: the late answer leaves the hand pick"
        );
    }
}

/// Issue 518: a click on the row already picked while the read for a typed latest is out ends the wait as a key pick does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix2_a_click_pick_while_the_read_is_out_lets_submit_start_at_once() {
    let (mut app, mut clock, api, _, late) = waiting_on_the_model_field().await;
    let text = screen(&app);
    let y = text
        .lines()
        .position(|l| l.contains("Claude Opus 5.5") && l.contains(" ctx "))
        .unwrap_or_else(|| panic!("the Opus row is not on the screen:\n{text}"));
    click(&mut app, 8, u16::try_from(y).unwrap());
    let submit = ctrl_s(&mut app, &mut clock);
    assert_eq!(
        submitted_model(&submit).as_deref(),
        Some(OPUS),
        "{}",
        screen(&app)
    );
    settle(&mut app, &api, late).await;
    assert_eq!(
        app.chosen_model(),
        Some(OPUS),
        "the late answer leaves the click"
    );
}

/// Issue 518: moving the Engine box by hand while the read for a typed latest is out ends the wait: Submit starts at once on the boxes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix2_moving_the_engine_box_while_the_read_is_out_lets_submit_start_at_once() {
    let (mut app, mut clock, _, _, _) = waiting_on_the_model_field().await;
    for _ in 0..4 {
        press(&mut app, &mut clock, KeyCode::BackTab, 60);
    }
    assert_eq!(app.composer().focus, ham::tui::Field::Target);
    press(&mut app, &mut clock, KeyCode::Down, 60);
    assert_eq!(app.composer_engine(), "opencode");
    let submit = ctrl_s(&mut app, &mut clock);
    match submit.as_slice() {
        [ham::tui::Effect::SubmitDirect { args, .. }] => {
            assert_eq!(args.engine.as_deref(), Some("opencode"));
        }
        other => panic!("the start goes out at once: {other:?}\n{}", screen(&app)),
    }
}

/// Issue 518: the event loop performs `Effect::ReadLatestModels` with a backend on that backend alone (`Api::on`), and answers with the id
/// of the effect: the other backend is not asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix2_a_latest_read_with_a_backend_reads_that_backend_alone() {
    let t = two(GLM, SOL).await;
    for (alias, want) in [("spare", SOL), ("work", GLM)] {
        let (w0, s0) = (reads(&t.work), reads(&t.spare));
        let msg = ham::tui::perform(
            &t.api,
            std::path::Path::new("."),
            ham::tui::Effect::ReadLatestModels {
                id: 7,
                backend: Some(alias.into()),
            },
        )
        .await;
        match msg {
            Some(ham::tui::Msg::LatestModels { id, result }) => {
                assert_eq!(id, 7);
                assert_eq!(result.unwrap().default, want, "{alias}");
            }
            other => panic!("{alias}: {other:?}"),
        }
        let (w, s) = (reads(&t.work) - w0, reads(&t.spare) - s0);
        assert_eq!(
            (w, s),
            if alias == "spare" { (0, 1) } else { (1, 0) },
            "{alias}: one read, of that backend"
        );
    }
}

/// Issue 518 with several backends: `HAMH_MODEL` names a model this build does not know, so the form opens on the list's default row as a
/// fallback that Submit asks to confirm. When the picked backend's stage default is that same row, the typed `--model latest` chose it: the
/// answer of the form's own read of that backend's list, laid before the line takes it, leaves no confirmation behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix2_a_typed_latest_answered_by_the_form_read_needs_no_confirmation() {
    let list_default: &'static str = Box::leak(
        ham_core::models::builtin()
            .default_model()
            .unwrap()
            .id
            .clone()
            .into_boxed_str(),
    );
    let t = two(GLM, list_default).await;
    let (mut app, mut clock) = app_on_backends_with(&t, "spare", "nosuchmodel").await;
    let effects = send(&mut app, &mut clock, LATEST_LINE);
    assert_eq!(
        latest_reads(&effects),
        0,
        "the form's read serves the line: {effects:?}"
    );
    settle(&mut app, &t.api, effects).await;
    assert_eq!(app.chosen_model(), Some(list_default));
    let submit = ctrl_s(&mut app, &mut clock);
    match submit.as_slice() {
        [ham::tui::Effect::SubmitDirectOn { backend, args, .. }] => {
            assert_eq!(backend, "spare");
            assert_eq!(args.model.as_deref(), Some(list_default));
        }
        other => panic!(
            "the start goes out unconfirmed: {other:?}\n{}",
            screen(&app)
        ),
    }
}

/// Issue 518 with several backends: `HAMH_MODEL` names a model this build does not know, so the form opens on the list's default row as a
/// fallback, and the typed `--model latest` waits for the picked backend's list, which is still being read. Enter on the Model field confirms
/// the row: it is the user's pick from then on, so the list that arrives afterwards does not put the fallback back, and Submit starts at once
/// on that row with no second confirmation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix3_confirming_the_row_while_the_backend_read_is_out_needs_no_second_confirmation() {
    let list_default: &'static str = Box::leak(
        ham_core::models::builtin()
            .default_model()
            .unwrap()
            .id
            .clone()
            .into_boxed_str(),
    );
    let t = two(GLM, SOL).await;
    let (mut app, mut clock) = app_on_backends_with(&t, "spare", "nosuchmodel").await;
    let out = send(&mut app, &mut clock, LATEST_LINE);
    assert_eq!(
        latest_reads(&out),
        0,
        "the form's read serves the line: {out:?}"
    );
    // Tab shows the form at Target; Repository, Base ref, Options, Backend, Model.
    for _ in 0..6 {
        press(&mut app, &mut clock, KeyCode::Tab, 300);
    }
    assert_eq!(app.composer().focus, ham::tui::Field::Model);
    assert_eq!(app.chosen_model(), Some(list_default));
    press(&mut app, &mut clock, KeyCode::Enter, 60);
    assert_eq!(
        app.composer().direct.source,
        ham::tui::PickSource::Here,
        "Enter on the row makes it the user's pick"
    );
    // The read of spare's list answers after the confirmation.
    settle(&mut app, &t.api, out).await;
    assert_eq!(app.chosen_model(), Some(list_default), "{}", screen(&app));
    let submit = ctrl_s(&mut app, &mut clock);
    match submit.as_slice() {
        [ham::tui::Effect::SubmitDirectOn { backend, args, .. }] => {
            assert_eq!(backend, "spare");
            assert_eq!(args.model.as_deref(), Some(list_default));
        }
        other => panic!(
            "the confirmed row starts with no second confirmation: {other:?}\n{}",
            screen(&app)
        ),
    }
}

/// Issue 518: a pick of the row already on screen (Home and Up on the first row, Enter, a click) is the user's pick, by key and by mouse
/// alike: its source is `Here` and the title line says "chosen here", after a refused typed latest and while its read is out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix3_a_pick_of_the_row_on_screen_is_chosen_here() {
    for key in [KeyCode::Home, KeyCode::Up, KeyCode::Enter] {
        let (mut app, mut clock) = refused_on_the_model_field().await;
        press(&mut app, &mut clock, key, 60);
        assert_eq!(app.chosen_model(), Some(OPUS), "{key:?} keeps the row");
        assert_eq!(
            app.composer().direct.source,
            ham::tui::PickSource::Here,
            "{key:?} after a refused latest"
        );
        assert!(
            screen(&app).contains("chosen here"),
            "{key:?}\n{}",
            screen(&app)
        );
        let (mut app, mut clock, _, _, _) = waiting_on_the_model_field().await;
        press(&mut app, &mut clock, key, 60);
        assert_eq!(
            app.composer().direct.source,
            ham::tui::PickSource::Here,
            "{key:?} while the read is out"
        );
    }
    let (mut app, _) = refused_on_the_model_field().await;
    let y = opus_row(&app);
    click(&mut app, 8, y);
    assert_eq!(app.chosen_model(), Some(OPUS), "the click keeps the row");
    assert_eq!(app.composer().direct.source, ham::tui::PickSource::Here);
    assert!(screen(&app).contains("chosen here"), "{}", screen(&app));
    // The title line names the pick's source.
    let text = screen(&app);
    assert!(
        text.lines()
            .next()
            .unwrap()
            .contains("Claude Opus 5.5 (chosen here)"),
        "{text}"
    );
}

/// The screen row of the Claude Opus 5.5 row of the Model list.
fn opus_row(app: &ham::tui::App) -> u16 {
    let text = screen(app);
    let y = text
        .lines()
        .position(|l| l.contains("Claude Opus 5.5") && l.contains(" ctx "))
        .unwrap_or_else(|| panic!("the Opus row is not on the screen:\n{text}"));
    u16::try_from(y).unwrap()
}

/// Issue 518: a click pick ends the wait and the refusal of a typed latest, and with them the lines they put on the form: the notice that
/// Submit waits for the stage's default, and the error that asks for a pick on the Model field. A click is no key, so only the pick clears
/// them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix3_a_click_pick_clears_the_lines_of_the_typed_latest() {
    // While the read is out: Submit says it waits.
    let (mut app, mut clock, api, _, late) = waiting_on_the_model_field().await;
    assert!(ctrl_s(&mut app, &mut clock).is_empty());
    assert!(
        screen(&app).contains("Submit waits for it"),
        "{}",
        screen(&app)
    );
    let y = opus_row(&app);
    click(&mut app, 8, y);
    assert_eq!(app.composer().notice, None, "{}", screen(&app));
    assert!(
        !screen(&app).contains("Submit waits for it"),
        "{}",
        screen(&app)
    );
    // The late answer of the read, after the click, brings the line back and leaves the pick made by hand alone.
    settle(&mut app, &api, late).await;
    assert_eq!(app.composer().notice, None, "{}", screen(&app));
    assert_eq!(app.composer().direct.source, ham::tui::PickSource::Here);
    // After a refused latest: Submit asks for a pick on the Model field.
    let (mut app, _) = refused_on_the_model_field().await;
    let error = app.composer().error.clone().unwrap_or_default();
    assert!(
        error.starts_with("--model latest: ")
            && error.ends_with("; pick a model on the Model field"),
        "{error}"
    );
    let y = opus_row(&app);
    click(&mut app, 8, y);
    assert_eq!(app.composer().error, None, "{}", screen(&app));
    assert!(
        !screen(&app).contains("pick a model on the Model field"),
        "{}",
        screen(&app)
    );
}

/// Issue 518: with the whole form shown at once (`ui.new_run_layout = "form"`), the notice of a refused typed latest is on the form before
/// any key; a click pick ends the refusal and clears that notice too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix3_a_click_pick_clears_the_notice_of_a_refused_latest() {
    let (cfg, hamh_model) = chosen_setups().remove(0);
    let env = move |k: &str| (k == "HAMH_MODEL").then(|| hamh_model.clone()).flatten();
    let api = Api::new(Arc::new(Serving("us.example.no-such-model")));
    let (mut app, mut clock) = app_as_started(&api, &cfg, &env).await;
    crate::formfx::form_layout(&mut app);
    let effects = send(&mut app, &mut clock, LATEST_LINE);
    settle(&mut app, &api, effects).await;
    let notice = app.composer().notice.clone().unwrap_or_default();
    assert!(
        notice.starts_with("--model latest: "),
        "the refusal's notice: {notice:?}\n{}",
        screen(&app)
    );
    assert!(
        screen(&app).contains("--model latest: unknown model"),
        "{}",
        screen(&app)
    );
    // The notice is under the form's fields: below the Model list and the Submit line.
    let text = screen(&app);
    let row = |needle: &str| text.lines().position(|l| l.contains(needle));
    assert!(
        row("--model latest: unknown model") > row("[ Submit ]")
            && row("[ Submit ]") > row("Claude Opus 5.5"),
        "{text}"
    );
    let y = opus_row(&app);
    click(&mut app, 8, y);
    assert_eq!(app.composer().notice, None, "{}", screen(&app));
    assert!(
        !screen(&app).contains("--model latest: unknown model"),
        "{}",
        screen(&app)
    );
    let submit = ctrl_s(&mut app, &mut clock);
    assert_eq!(submitted_model(&submit).as_deref(), Some(OPUS));
}

/// Issue 518: a click pick clears only the lines of the typed latest. A notice or an error the form shows for another reason stays: here a
/// notice put on the form while the read is out, and Submit's "a prompt is required" after a refused latest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i518fix3_a_click_pick_keeps_a_line_that_is_not_the_latests() {
    let (mut app, _, _, _, _) = waiting_on_the_model_field().await;
    app.say("another line");
    let y = opus_row(&app);
    click(&mut app, 8, y);
    assert_eq!(app.composer().notice.as_deref(), Some("another line"));
    let (mut app, mut clock) = refused_on_the_model_field().await;
    // Model, Options, Base, Repository, Target, Prompt: Ctrl-C empties the prompt, so Submit refuses it before the latest.
    for _ in 0..5 {
        press(&mut app, &mut clock, KeyCode::BackTab, 60);
    }
    assert_eq!(app.composer().focus, ham::tui::Field::Prompt);
    press_mod(
        &mut app,
        &mut clock,
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
        60,
    );
    assert!(ctrl_s(&mut app, &mut clock).is_empty());
    assert_eq!(
        app.composer().error.as_deref(),
        Some("a prompt is required")
    );
    let y = opus_row(&app);
    click(&mut app, 8, y);
    assert_eq!(
        app.composer().error.as_deref(),
        Some("a prompt is required"),
        "{}",
        screen(&app)
    );
}
