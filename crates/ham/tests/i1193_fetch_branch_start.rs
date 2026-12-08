//! Issue 1193: `--fetch-branch <branch>` puts the request's `fetchBranches`. A stage that predates the member refuses the whole request with
//! its strict request type (`400 bad-request` and the fixed phrase that names the place of the member); `ham` finds the member there and
//! says in one sentence that the stage needs `ham update`. The request is never sent again without the member: such a stage would start
//! the run without the branches the prompt may count on.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, ApiError, predates_fetch_branches_words};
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
const MEMBER: &str = "\"fetchBranches\"";
/// A name of the same length that the request type does not know: the stand-in for "a member this stage does not know yet".
const UNKNOWN: &str = "\"fetchBrancheZ\"";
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
                    e.to_string().starts_with("unknown field `fetchBrancheZ`"),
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

/// The request `ham` builds for a start with these extra words, through the one function that resolves a run.
fn request(extra: &[&str]) -> StartDirectRunRequest {
    let mut argv = vec![
        "Merge the login branch",
        "--repo",
        "cc:hamh-e2e-app",
        "--direct",
    ];
    argv.extend_from_slice(extra);
    let Command::StartDirect(args) = parse(&argv).unwrap().command else {
        panic!("not a start");
    };
    let cfg = parse_config("configVersion = 1\n").unwrap();
    let run = resolve_run_settings(&cfg, &|_| None, &args, false).unwrap();
    run.request(DirectInputs::default()).unwrap()
}

#[test]
fn i1193_the_resolved_request_carries_the_list_and_only_when_the_option_was_given() {
    let r = request(&["--fetch-branch", "feature/login", "--fetch-branch", "main"]);
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["fetchBranches"], json!(["feature/login", "main"]));
    let plain = serde_json::to_value(request(&[])).unwrap();
    assert!(plain.get("fetchBranches").is_none(), "{plain}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1193_a_stage_that_predates_the_member_says_it_needs_ham_update_and_never_drops_it() {
    let stage = Stage::older();
    let api = Api::new(stage.clone());
    let e = start_direct(&api, &request(&["--fetch-branch", "feature/login"]), "n1")
        .await
        .unwrap_err();
    let bodies = stage.bodies();
    assert!(
        bodies[0]["fetchBranches"].is_array(),
        "TRIGGER PRESENT: the request carried the member: {}",
        bodies[0]
    );
    let shown = e.to_string();
    assert!(shown.contains(&predates_fetch_branches_words()), "{shown}");
    assert!(
        !shown.contains("fetchBranches"),
        "the member's name is no word for the user: {shown}"
    );
    assert!(
        matches!(&e, ApiError::Http { status: 400, error } if error.code == "stage-predates-fetch-branches"),
        "{e:?}"
    );
    assert_eq!(
        bodies.len(),
        1,
        "the request is not sent again without the member"
    );
    // Without the option, the same start reaches such a stage.
    let stage = Stage::older();
    let api = Api::new(stage.clone());
    let started = start_direct(&api, &request(&[]), "n1").await.unwrap();
    assert_eq!(started.run_id, RUN);
}

#[test]
fn i1193_the_words_are_one_sentence_that_names_the_option_and_ham_update() {
    let words = predates_fetch_branches_words();
    assert_eq!(
        words,
        "this stage predates branches fetched into a run, so it cannot start a run with --fetch-branch; update the stage with ham update (ask the person who runs the stage if that is not you), or start the run without it"
    );
    assert!(!words.contains(". "), "one sentence: {words}");
}
