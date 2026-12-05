//! The stage's own default engine in the terminal app (issue 1065): `ham::cli::stage_defaults_for_tui` reads the stage's default model and engine
//! with one `GET /v1/direct/models`, only when the user set nothing that chooses one of them. The New run form's Engine box then takes the stage's
//! engine after `default_engine`, and a start from the box names it, so the run starts on the engine the box shows.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::Api;
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::{App, DirectSettings, Effect, Screen};
use ham_core::config::Config;
use harness_protocol::common::Engine;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const GLM: &str = "us.zai.glm-5.3";

/// A stage that serves its own default model and engine, and keeps the paths it was asked.
struct Stage {
    paths: Mutex<Vec<String>>,
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.paths.lock().unwrap().push(format!("{method} {path}"));
        let list = control_api::direct_models::stage_list_with(Some(GLM), Some(Engine::OPENCODE));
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

fn stage() -> Arc<Stage> {
    Arc::new(Stage {
        paths: Mutex::new(Vec::new()),
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1065_the_terminal_app_reads_the_stages_engine_with_its_model_in_one_request() {
    let plane = stage();
    let api = Api::new(plane.clone());
    let none = |_: &str| None;
    let got = ham::cli::stage_defaults_for_tui(&api, &Config::default(), &none).await;
    assert_eq!(got, (Some(GLM.to_string()), Some("opencode".to_string())));
    assert_eq!(*plane.paths.lock().unwrap(), ["GET /v1/direct/models"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1065_what_the_user_set_is_not_asked_for() {
    let none = |_: &str| None;
    // A model of the user's own: the request still asks for the engine, and the model is not taken.
    let plane = stage();
    let cfg = Config {
        default_model: Some("sonnet".into()),
        ..Config::default()
    };
    let got = ham::cli::stage_defaults_for_tui(&Api::new(plane.clone()), &cfg, &none).await;
    assert_eq!(got, (None, Some("opencode".to_string())));
    assert_eq!(plane.paths.lock().unwrap().len(), 1);
    // An engine of the user's own: the request asks for the model alone.
    let plane = stage();
    let cfg = Config {
        default_engine: Some("cline".into()),
        ..Config::default()
    };
    let got = ham::cli::stage_defaults_for_tui(&Api::new(plane.clone()), &cfg, &none).await;
    assert_eq!(got, (Some(GLM.to_string()), None));
    // Both set: no request at all.
    let plane = stage();
    let cfg = Config {
        default_model: Some("sonnet".into()),
        default_engine: Some("cline".into()),
        ..Config::default()
    };
    let got = ham::cli::stage_defaults_for_tui(&Api::new(plane.clone()), &cfg, &none).await;
    assert_eq!(got, (None, None));
    assert!(plane.paths.lock().unwrap().is_empty());
}

fn key(app: &mut App, code: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}

/// A New run form on a stage whose default engine is OpenCode and whose default model is GLM 5.3, with a prompt typed.
fn form(file_engine: Option<&str>) -> App {
    let mut app = App::new_direct(
        "nonce-1".into(),
        Some("cc:hamh-e2e-python-calc".into()),
        DirectSettings {
            no_rules: true,
            ..DirectSettings::default()
        },
    );
    app.set_default_engine(file_engine);
    app.set_stage_engine(Some("opencode".into()));
    app.set_stage_model(Some(GLM.into()));
    key(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    for ch in "Add a percent_change function".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    app
}

/// The engine the start of the form carries.
fn submitted_engine(app: &mut App) -> Option<String> {
    let effects = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    match effects.as_slice() {
        [Effect::SubmitDirect { args, .. }] => args.engine.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn i1065_the_form_starts_on_the_stages_engine_and_names_it_in_the_start() {
    let mut app = form(None);
    assert_eq!(app.composer_engine(), "opencode");
    // The stage's default model is Cline's, so the form's model is OpenCode's own default.
    assert_ne!(app.chosen_model(), Some(GLM));
    assert_eq!(submitted_engine(&mut app).as_deref(), Some("opencode"));
}

#[test]
fn i1065_the_users_default_engine_beats_the_stages_engine() {
    let mut app = form(Some("cline"));
    assert_eq!(app.composer_engine(), "cline");
    assert_eq!(app.chosen_model(), Some(GLM));
    // The start leaves the engine to the file, as before the stage named one.
    assert_eq!(submitted_engine(&mut app), None);
}

#[test]
fn i1065_an_engine_picked_by_hand_stays_when_the_stages_engine_arrives() {
    let mut app = App::new_direct("nonce-1".into(), None, DirectSettings::default());
    key(&mut app, KeyCode::Char('n'));
    key(&mut app, KeyCode::Tab); // Target, where Down and Up move the engine
    key(&mut app, KeyCode::Down);
    let picked = app.composer_engine();
    assert_eq!(
        picked, "opencode",
        "the premise: the hand pick moved the box"
    );
    app.set_stage_engine(Some("cline".into()));
    assert_eq!(app.composer_engine(), picked);
}

/// The screen of the app as text, wide enough that the form's error stands on one line.
fn screen_text(app: &App) -> String {
    let (w, h) = (400u16, 40u16);
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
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

// Issue 1065: a stage default engine this ham does not offer stops the start of the New run form, as it stops one from the command line, with
// the command line's sentence, which names ham update; the form sends nothing.
#[test]
fn i1065_a_stage_engine_this_ham_does_not_offer_stops_the_start_and_names_ham_update() {
    let mut app = App::new_direct(
        "nonce-1".into(),
        Some("cc:hamh-e2e-python-calc".into()),
        DirectSettings {
            no_rules: true,
            ..DirectSettings::default()
        },
    );
    app.set_default_engine(None);
    app.set_stage_engine(Some("a-later-engine".into()));
    key(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    for ch in "Add a percent_change function".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    let effects = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    assert!(effects.is_empty(), "{effects:?}");
    let text = screen_text(&app);
    assert!(text.contains("this ham does not offer it"), "{text}");
    assert!(text.contains("ham update"), "{text}");
}
