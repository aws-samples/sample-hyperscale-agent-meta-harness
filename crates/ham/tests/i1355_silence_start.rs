//! Issue 1355: a run's own silence limit against a stage of an older release. `run.silence_minutes` and `--silence-minutes` reach the start
//! request as the member `providerSilenceS` (protocol 1.88.0), and a stage that predates the member refuses the whole request: its strict
//! request type answers `400 bad-request` with the fixed phrase "the body has a member this API does not know (line 1, column N)". `ham`
//! reads the place in the body it sent, finds the member there, and says in one sentence that the stage predates a per-run silence limit,
//! the value it cannot take, and the ways out. The request is never sent again without the member. A user who sets neither sends no member,
//! and that request starts on such a stage.
//!
//! The older stage here is a plane that reads the body as the stage would: it parses the bytes with the strict request type of the
//! protocol after the member's name is replaced by a name of the same length that the type does not know.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, ApiError, predates_run_silence_words};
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
const MEMBER: &str = "\"providerSilenceS\"";
/// A name of the same length that the request type does not know: the stand-in for "a member this stage does not know yet".
const UNKNOWN: &str = "\"providerSilenceZ\"";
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
                    e.to_string()
                        .starts_with("unknown field `providerSilenceZ`"),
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

/// The request `ham` builds for a start with this config file and these extra words, through the one function that resolves a run.
fn request(config: &str, extra: &[&str]) -> StartDirectRunRequest {
    let mut words = vec![
        "Think for a long time, then add the tests",
        "--s3-only",
        "--direct",
    ];
    words.extend_from_slice(extra);
    let Command::StartDirect(args) = parse(&words).unwrap().command else {
        panic!("not a start");
    };
    let cfg = parse_config(config).unwrap();
    let run = resolve_run_settings(&cfg, &|_| None, &args, false).unwrap();
    run.request(DirectInputs::default()).unwrap()
}

async fn refused(config: &str, extra: &[&str], seconds: u32) -> String {
    let stage = Stage::older();
    let api = Api::new(stage.clone());
    let e = start_direct(&api, &request(config, extra), "n1")
        .await
        .unwrap_err();
    let bodies = stage.bodies();
    assert_eq!(
        bodies[0]["providerSilenceS"],
        json!(seconds),
        "TRIGGER PRESENT: the request carried the member: {}",
        bodies[0]
    );
    assert_eq!(
        bodies.len(),
        1,
        "the request is not sent again without the member"
    );
    assert!(
        matches!(&e, ApiError::Http { status: 400, error } if error.code == "stage-predates-run-silence"),
        "{e:?}"
    );
    e.to_string()
}

fn says_the_one_sentence(shown: &str, minutes: u32) {
    for words in [
        "this stage predates a per-run silence limit".to_string(),
        format!("so it cannot start a run with run.silence_minutes = {minutes} (or --silence-minutes {minutes})"),
        "run `ham config unset run.silence_minutes`, drop --silence-minutes".to_string(),
        "or update the stage (run ham update; ask the person who runs the stage if that is not you)".to_string(),
    ] {
        assert!(shown.contains(&words), "{words:?} is not in: {shown}");
    }
    assert!(
        !shown.contains("providerSilenceS"),
        "the member's name is no word for the user: {shown}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1355_a_stage_that_predates_the_member_is_named_for_the_key() {
    let shown = refused(
        "configVersion = 1\n[run]\nsilence_minutes = 60\n",
        &[],
        3_600,
    )
    .await;
    says_the_one_sentence(&shown, 60);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1355_a_stage_that_predates_the_member_is_named_for_the_option() {
    let shown = refused("configVersion = 1\n", &["--silence-minutes", "30"], 1_800).await;
    says_the_one_sentence(&shown, 30);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1355_a_user_who_sets_neither_starts_on_a_stage_that_predates_the_member() {
    let stage = Stage::older();
    let api = Api::new(stage.clone());
    let started = start_direct(&api, &request("configVersion = 1\n", &[]), "n1")
        .await
        .unwrap();
    assert_eq!(started.run_id, RUN);
    assert!(stage.bodies()[0].get("providerSilenceS").is_none());
}

#[test]
fn i1355_the_words_name_the_key_and_the_option() {
    assert_eq!(
        predates_run_silence_words(45),
        "this stage predates a per-run silence limit, so it cannot start a run with run.silence_minutes = 45 (or --silence-minutes 45); run `ham config unset run.silence_minutes`, drop --silence-minutes, or update the stage (run ham update; ask the person who runs the stage if that is not you)"
    );
}
