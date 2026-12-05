//! The stage's own default model for the terminal app (issue 1065): `ham::cli::stage_model_for_tui` asks the stage (`GET /v1/direct/models`) only when nothing
//! the user set chooses the model, and a list that cannot be read leaves the built-in default.
#![allow(clippy::unwrap_used)]

use ham::api::Api;
use ham::http::{ControlPlane, Response, TransportError};
use ham_core::config::Config;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const STAGE_MODEL: &str = "us.anthropic.claude-opus-5-5";

/// A stage that answers every call with `status` and `body`, and keeps the paths it was asked.
struct Stage {
    status: u16,
    body: Vec<u8>,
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
        Ok(Response {
            status: self.status,
            headers: BTreeMap::new(),
            body: self.body.clone(),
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

fn stage(status: u16, body: Vec<u8>) -> Arc<Stage> {
    Arc::new(Stage {
        status,
        body,
        paths: Mutex::new(Vec::new()),
    })
}

fn with_default() -> Vec<u8> {
    serde_json::to_vec(&control_api::direct_models::stage_list(Some(STAGE_MODEL))).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1065_the_terminal_app_reads_the_stages_default_when_nothing_is_set() {
    let plane = stage(200, with_default());
    let api = Api::new(plane.clone());
    let none = |_: &str| None;
    let got = ham::cli::stage_model_for_tui(&api, &Config::default(), &none).await;
    assert_eq!(got.as_deref(), Some(STAGE_MODEL));
    assert_eq!(*plane.paths.lock().unwrap(), ["GET /v1/direct/models"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1065_a_model_the_user_set_means_no_request() {
    let plane = stage(200, with_default());
    let api = Api::new(plane.clone());
    let cfg = Config {
        default_model: Some("sonnet".into()),
        ..Config::default()
    };
    let none = |_: &str| None;
    assert_eq!(ham::cli::stage_model_for_tui(&api, &cfg, &none).await, None);
    let variable = |k: &str| (k == "HAMH_MODEL").then(|| "sonnet".to_string());
    assert_eq!(
        ham::cli::stage_model_for_tui(&api, &Config::default(), &variable).await,
        None
    );
    assert!(plane.paths.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1065_a_list_that_cannot_be_read_leaves_the_built_in_default() {
    let plane = stage(
        404,
        br#"{"code":"not-found","message":"no such route"}"#.to_vec(),
    );
    let api = Api::new(plane.clone());
    let none = |_: &str| None;
    assert_eq!(
        ham::cli::stage_model_for_tui(&api, &Config::default(), &none).await,
        None
    );
}

// m6 of the check of issue 1065: with several backends, each stage serves its own default model; the app reads it through the backend its New run
// form starts on (`--backend` or `default_backend`), and with none named through the client's own target.
const OTHER_MODEL: &str = "us.zai.glm-5.3";

#[derive(Default)]
struct TwoStages {
    asked: Mutex<Vec<Option<String>>>,
}

impl ControlPlane for TwoStages {
    async fn call(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.call_on(None, method, path, headers, body).await
    }
    async fn call_on(
        &self,
        target: Option<&str>,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.asked.lock().unwrap().push(target.map(str::to_string));
        let default = if target == Some("b") {
            OTHER_MODEL
        } else {
            STAGE_MODEL
        };
        Ok(Response {
            status: 200,
            headers: BTreeMap::new(),
            body: serde_json::to_vec(&control_api::direct_models::stage_list(Some(default)))
                .unwrap(),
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1065_m6_the_terminal_app_reads_the_default_of_the_backend_it_starts_on() {
    let plane = Arc::new(TwoStages::default());
    let api = Api::new(plane.clone());
    let none = |_: &str| None;
    let cfg = Config::default();
    let got = ham::cli::stage_model_for_tui_on(&api, Some("b"), &cfg, &none).await;
    assert_eq!(got.as_deref(), Some(OTHER_MODEL));
    let got = ham::cli::stage_model_for_tui_on(&api, None, &cfg, &none).await;
    assert_eq!(got.as_deref(), Some(STAGE_MODEL));
    assert_eq!(*plane.asked.lock().unwrap(), [Some("b".to_string()), None]);
}
