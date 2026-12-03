//! One start request that holds both newer members against a stage of an older release. `ham` keeps two
//! refusals of a stage that predates a member, one behind the other: the switch of the goal text (`promptAsGoal` in the `goal`
//! member) and the settings of the memory guard (the `memoryGuard` member). Each reads the place the stage's answer names in the
//! body that was sent. A user who set both sends ONE request with both members, and the refusal must name the member the stage
//! does not know: a stage that knows the goal-text switch and not the guard's settings is named for the guard's settings, a stage
//! that knows the guard's settings and not the switch is named for the switch, and a stage that knows neither is named for the
//! member that comes first in the body. The request is never sent again without a member.
//!
//! The older stage is the stand-in of `b1034_memory_guard_start.rs`: a plane that parses the bytes with the strict request type of
//! the protocol after each member's name it predates is replaced by a name of the same length that the type does not know, so the
//! line and the column of its answer are the parser's own numbers for that body.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, ApiError};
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
const PHRASE: &str = "the body has a member this API does not know";
/// The user set the goal-text switch and one key of the guard: the request carries both members.
const BOTH: &str =
    "configVersion = 1\n[run]\nprompt_as_goal = false\nmemory_guard_floor_mib = 512\n";
/// Each member and a name of the same length that the request type does not know.
const GUARD: (&str, &str) = ("\"memoryGuard\"", "\"memoryGuarZ\"");
const GOAL_SWITCH: (&str, &str) = ("\"promptAsGoal\"", "\"promptAsGoaZ\"");

struct Stage {
    /// The members this stage predates.
    unknown: Vec<(&'static str, &'static str)>,
    calls: Mutex<Vec<Vec<u8>>>,
}

impl Stage {
    fn older(unknown: &[(&'static str, &'static str)]) -> Arc<Stage> {
        Arc::new(Stage {
            unknown: unknown.to_vec(),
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

    fn as_the_older_type_reads_it(&self, body: &[u8]) -> (u16, String) {
        let mut text = String::from_utf8(body.to_vec()).unwrap();
        for (name, other) in &self.unknown {
            text = text.replace(name, other);
        }
        match serde_json::from_str::<StartDirectRunRequest>(&text) {
            Ok(_) => (201, json!({"runId": RUN, "status": "active"}).to_string()),
            Err(e) => (
                400,
                json!({
                    "code": "bad-request",
                    "message": format!("StartDirectRunRequest: {PHRASE} (line {}, column {})", e.line(), e.column()),
                })
                .to_string(),
            ),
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
        let (status, answer) = self.as_the_older_type_reads_it(&body);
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

fn request(config: &str) -> StartDirectRunRequest {
    let Command::StartDirect(args) = parse(&["Add a health check", "--s3-only", "--direct"])
        .unwrap()
        .command
    else {
        panic!("not a start");
    };
    let cfg = parse_config(config).unwrap();
    let run = resolve_run_settings(&cfg, &|_| None, &args, false).unwrap();
    run.request(DirectInputs::default()).unwrap()
}

/// The code of the refusal and the number of requests that reached the stage.
async fn code_of(unknown: &[(&'static str, &'static str)]) -> (String, usize) {
    let stage = Stage::older(unknown);
    let api = Api::new(stage.clone());
    let e = start_direct(&api, &request(BOTH), "n1").await.unwrap_err();
    let bodies = stage.bodies();
    assert!(
        bodies[0]["memoryGuard"].is_object() && bodies[0]["goal"]["promptAsGoal"] == json!(false),
        "TRIGGER PRESENT: the request carried both members: {}",
        bodies[0]
    );
    match e {
        ApiError::Http { status: 400, error } => (error.code, bodies.len()),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1034_a_stage_that_knows_the_goal_switch_and_not_the_guard_is_named_for_the_guard() {
    let (code, sent) = code_of(&[GUARD]).await;
    assert_eq!(code, "stage-predates-memory-guard");
    assert_eq!(sent, 1, "the request is not sent again without the member");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1034_a_stage_that_knows_neither_is_named_for_the_member_that_comes_first_in_the_body() {
    let (code, sent) = code_of(&[GUARD, GOAL_SWITCH]).await;
    assert_eq!(code, "stage-predates-prompt-as-goal");
    assert_eq!(sent, 1, "the request is not sent again without the member");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1034_a_stage_that_knows_the_guard_and_not_the_goal_switch_is_named_for_the_goal_switch() {
    let (code, sent) = code_of(&[GOAL_SWITCH]).await;
    assert_eq!(code, "stage-predates-prompt-as-goal");
    assert_eq!(sent, 1, "the request is not sent again without the member");
}
