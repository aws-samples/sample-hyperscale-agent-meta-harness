//! Point 10: the stage's own default model for OpenCode in the terminal app and on the command line. `ham::cli::stage_choices_for_tui`
//! reads every engine's stage default with the one `GET /v1/direct/models` the app already made; the New run form on OpenCode shows the stage's
//! OpenCode default and its start names it; a follow-up on OpenCode takes it from the job, which carries the stage defaults the session read; a
//! start of `ham` on OpenCode with nothing set runs it, and `ham models --server` selects it.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::Api;
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::ext::{Done, Job, perform_with_env};
use ham::tui::{App, DirectSettings, Effect, Screen};
use ham_core::config::Config;
use ham_core::models::{StageModels, builtin_catalog};
use harness_protocol::common::Engine;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const GLM: &str = "us.zai.glm-5.3";
const NEW: &str = "01M5A2R7K3C9XJ4D8E6FNEWRUN";
const RUN: &str = "01K6A0000000000000000000R1";

/// A selectable model of OpenCode that is neither OpenCode's own default nor the default engine's.
fn other_opencode() -> String {
    let list = builtin_catalog().for_engine(Engine::OPENCODE).unwrap();
    let own = list.default_model().unwrap().id.clone();
    list.models()
        .iter()
        .find(|m| m.selectable() && m.id != own)
        .unwrap()
        .id
        .clone()
}

fn both() -> StageModels {
    let mut models = StageModels::of_default_engine(Some(GLM));
    models.set(Engine::OPENCODE, Some(&other_opencode()));
    models
}

/// A stage that serves its default engine, GLM 5.3 as its default model of Cline and [`other_opencode`] as its default model of OpenCode, and
/// keeps what it was asked; a start is answered with a new run.
struct Stage {
    engine: Option<Engine>,
    calls: Mutex<Vec<(String, String, Value)>>,
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.calls.lock().unwrap().push((
            method.to_string(),
            path.to_string(),
            serde_json::from_slice(&body).unwrap_or(Value::Null),
        ));
        let (status, body) = if method == "GET" {
            let list = control_api::direct_models::stage_list_of(
                Some(GLM),
                self.engine,
                Some(&other_opencode()),
            );
            (200, serde_json::to_vec(&list).unwrap())
        } else {
            let answer = json!({"runId": NEW, "status": "active"});
            (202, serde_json::to_vec(&answer).unwrap())
        };
        Ok(Response {
            status,
            headers: BTreeMap::new(),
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

fn stage(engine: Option<Engine>) -> Arc<Stage> {
    Arc::new(Stage {
        engine,
        calls: Mutex::new(Vec::new()),
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_the_terminal_app_reads_every_engines_stage_default_in_one_request() {
    let plane = stage(Some(Engine::OPENCODE));
    let none = |_: &str| None;
    let (models, engine) =
        ham::cli::stage_choices_for_tui(&Api::new(plane.clone()), &Config::default(), &none).await;
    assert_eq!(engine.as_deref(), Some("opencode"));
    // The list also marks Codex's own default (issue 1332 added the Codex rows; the stage chose nothing for Codex), and the read keeps it.
    let codex = Engine::new("codex").unwrap();
    let mut want = both();
    want.set(
        codex,
        builtin_catalog()
            .for_engine(codex)
            .and_then(|l| l.default_model())
            .map(|m| m.id.as_str()),
    );
    assert_eq!(models, want);
    assert_eq!(plane.calls.lock().unwrap().len(), 1);
    // A model of the user's own: no stage model is taken, for either engine.
    let cfg = Config {
        default_model: Some("sonnet".into()),
        ..Config::default()
    };
    let (models, _) = ham::cli::stage_choices_for_tui(&Api::new(stage(None)), &cfg, &none).await;
    assert_eq!(models, StageModels::default());
    // The pair the app read before this setting is still the default engine's model and the engine.
    let got =
        ham::cli::stage_defaults_for_tui(&Api::new(stage(None)), &Config::default(), &none).await;
    assert_eq!(got, (Some(GLM.to_string()), None));
}

fn key(app: &mut App, code: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}

/// A New run form on a stage with the given default engine and both default models, with a prompt typed.
fn form(stage_engine: Option<&str>, file_engine: Option<&str>) -> App {
    let mut app = App::new_direct(
        "nonce-1".into(),
        Some("cc:hamh-e2e-python-calc".into()),
        DirectSettings {
            no_rules: true,
            ..DirectSettings::default()
        },
    );
    app.set_default_engine(file_engine);
    app.set_stage_engine(stage_engine.map(str::to_string));
    app.set_stage_models(both());
    key(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    for ch in "Add a percent_change function".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    app
}

/// The model the start of the form carries.
fn submitted_model(app: &mut App) -> Option<String> {
    let effects = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    match effects.as_slice() {
        [Effect::SubmitDirect { args, .. }] => args.model.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn b1062_the_form_on_opencode_shows_and_starts_the_stages_opencode_default() {
    let oc = other_opencode();
    for (stage_engine, file_engine) in [(Some("opencode"), None), (None, Some("opencode"))] {
        let mut app = form(stage_engine, file_engine);
        assert_eq!(app.composer_engine(), "opencode");
        assert_eq!(app.chosen_model(), Some(oc.as_str()));
        assert_eq!(submitted_model(&mut app).as_deref(), Some(oc.as_str()));
    }
}

#[test]
fn b1062_the_form_on_cline_keeps_the_stages_cline_default() {
    let mut app = form(None, None);
    assert_eq!(app.composer_engine(), "cline");
    assert_eq!(app.chosen_model(), Some(GLM));
    assert_eq!(submitted_model(&mut app).as_deref(), Some(GLM));
}

fn env_with_rules(label: &str) -> impl Fn(&str) -> Option<String> {
    let root = loop {
        let candidate = std::env::temp_dir().join(format!(
            "ham-b1062-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        match std::fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", candidate.display()),
        }
    };
    let rules = root.join("config/ham/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("10-tdd.md"), "Write the test first.\n").unwrap();
    let config = root.join("config");
    move |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(config.display().to_string()),
        "HOME" => Some(root.display().to_string()),
        _ => None,
    }
}

/// The model of the one start a follow-up job on `engine` with `models` sent, after checking it made no other request.
async fn follow_up_model(engine: Option<&str>, models: StageModels, label: &str) -> String {
    let plane = stage(None);
    let env = env_with_rules(label);
    let job = Job::StartFollowUp {
        run_id: RUN.into(),
        text: "now add the docs".into(),
        head: None,
        engine: engine.map(str::to_string),
        model: None,
        stage_models: models,
        start_inputs: None,
    };
    match perform_with_env(&Api::new(plane.clone()), job, &env).await {
        Done::FollowUpStarted { result, .. } => assert_eq!(result, Ok(NEW.to_string())),
        other => panic!("{other:?}"),
    }
    let calls = plane.calls.lock().unwrap().clone();
    assert_eq!(
        calls.len(),
        1,
        "one request and no read of the list: {calls:?}"
    );
    // With run.wait_for_stage_update on (the default), the start asks to wait in the stage's queue during an update.
    assert_eq!(calls[0].1, "/v1/direct/runs?duringUpdate=wait");
    calls[0].2["model"].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1062_a_follow_up_on_opencode_runs_the_stages_opencode_default_in_one_request() {
    let oc = other_opencode();
    let own = builtin_catalog()
        .for_engine(Engine::OPENCODE)
        .unwrap()
        .default_model()
        .unwrap()
        .id
        .clone();
    assert_eq!(follow_up_model(Some("opencode"), both(), "fu-oc").await, oc);
    assert_eq!(
        follow_up_model(Some("cline"), both(), "fu-cline").await,
        GLM
    );
    // Without a stage default for OpenCode the follow-up on OpenCode keeps OpenCode's own default.
    let cline_only = StageModels::of_default_engine(Some(GLM));
    assert_eq!(
        follow_up_model(Some("opencode"), cline_only, "fu-none").await,
        own
    );
}
