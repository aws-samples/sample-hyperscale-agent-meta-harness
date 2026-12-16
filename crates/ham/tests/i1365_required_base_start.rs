//! Issue 1365: `--base <branch>@<commit>` against a stage of an older release, and what `ham` prints. The member `requiredBaseSha`
//! (protocol 1.89.0) reaches the start request, and a stage that predates it refuses the whole request: its strict request type answers
//! `400 bad-request` with the fixed phrase "the body has a member this API does not know (line 1, column N)". `ham` finds the member at
//! that place in the body it sent and says in one sentence that the stage predates a pinned start commit and names `ham update`. The request
//! is never sent again without the member: a run that started from another commit than the one asked for is what the option prevents.
//!
//! The older stage here reads the body as the stage would: it parses the bytes with the strict request type after the member's name is
//! replaced by a name of the same length that the type does not know.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, ApiError, predates_required_base_words};
use ham::http::{ControlPlane, Response, TransportError};
use ham::start::start_direct;
use ham_core::command::{Command, parse};
use ham_core::config::parse_config;
use ham_core::request::{DirectInputs, resolve_run_settings};
use harness_protocol::api::v1::StartDirectRunRequest;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const RUN: &str = "01K6A0000000000000000000S7";
const SHA: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const MEMBER: &str = "\"requiredBaseSha\"";
/// A name of the same length that the request type does not know: the stand-in for "a member this stage does not know yet".
const UNKNOWN: &str = "\"requiredBaseShZ\"";
const PHRASE: &str = "the body has a member this API does not know";

struct Stage {
    calls: Mutex<Vec<Vec<u8>>>,
}

impl Stage {
    fn older() -> Arc<Stage> {
        Arc::new(Stage {
            calls: Mutex::new(Vec::new()),
        })
    }

    fn bodies(&self) -> Vec<Value> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|b| serde_json::from_slice(b).unwrap())
            .collect()
    }

    fn as_the_older_type_reads_it(body: &[u8]) -> (u16, String) {
        let text = String::from_utf8(body.to_vec())
            .unwrap()
            .replace(MEMBER, UNKNOWN);
        match serde_json::from_str::<StartDirectRunRequest>(&text) {
            Ok(_) => (201, json!({"runId": RUN, "status": "active"}).to_string()),
            Err(e) => {
                assert!(
                    e.to_string().starts_with("unknown field `requiredBaseShZ`"),
                    "the stand-in refuses the one member only: {e}"
                );
                (
                    400,
                    json!({
                        "code": "bad-request",
                        "message": format!("StartDirectRunRequest: {PHRASE} (line {}, column {})", e.line(), e.column()),
                    })
                    .to_string(),
                )
            }
        }
    }
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let (status, answer) = Stage::as_the_older_type_reads_it(&body);
        self.calls.lock().unwrap().push(body);
        Ok(Response {
            status,
            headers: BTreeMap::new(),
            body: answer.into_bytes(),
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

/// The request `ham` builds for a start of `cc:hamh-e2e-app` from `base`, through the one function that resolves a run.
fn request(base: &str) -> StartDirectRunRequest {
    let words = [
        "Add percent_change(a, b) with tests",
        "--repo",
        "cc:hamh-e2e-app",
        "--base",
        base,
        "--direct",
    ];
    let Command::StartDirect(args) = parse(&words).unwrap().command else {
        panic!("not a start");
    };
    let cfg = parse_config("configVersion = 1\n").unwrap();
    let run = resolve_run_settings(&cfg, &|_| None, &args, false).unwrap();
    run.request(DirectInputs::default()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1365_a_stage_that_predates_the_member_names_ham_update_and_is_not_asked_again() {
    let stage = Stage::older();
    let api = Api::new(stage.clone());
    let e = start_direct(&api, &request(&format!("main@{SHA}")), "n1")
        .await
        .unwrap_err();
    let bodies = stage.bodies();
    assert_eq!(
        bodies[0]["requiredBaseSha"], SHA,
        "TRIGGER PRESENT: the request carried the member: {}",
        bodies[0]
    );
    assert_eq!(bodies[0]["baseRef"], "main");
    assert_eq!(
        bodies.len(),
        1,
        "the request is not sent again without the member"
    );
    assert!(
        matches!(&e, ApiError::Http { status: 400, error } if error.code == "stage-predates-required-base"),
        "{e:?}"
    );
    let shown = e.to_string();
    assert!(shown.contains(&predates_required_base_words()), "{shown}");
    assert!(
        !shown.contains("requiredBaseSha"),
        "the member's name is no word for the user: {shown}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1365_a_base_without_a_commit_starts_on_a_stage_that_predates_the_member() {
    let stage = Stage::older();
    let api = Api::new(stage.clone());
    let started = start_direct(&api, &request("main"), "n1").await.unwrap();
    assert_eq!(started.run_id, RUN);
    assert!(stage.bodies()[0].get("requiredBaseSha").is_none());
}

#[test]
fn i1365_the_words_name_the_option_and_ham_update() {
    assert_eq!(
        predates_required_base_words(),
        "this stage predates a pinned start commit, so it cannot start a run with --base <branch>@<commit>; update the stage with ham update (ask the person who runs the stage if that is not you), or start the run with --base <branch> alone"
    );
}
