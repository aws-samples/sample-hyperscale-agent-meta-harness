//! Issue 1145: a held run against a stage of an older release, and the `ham runs` line of a run that waits. A start with `--start-at` or
//! `--after` reaches the request as the member `startWhen`, and a stage that predates the member refuses the whole request: its strict
//! request type answers `400 bad-request` with the fixed phrase "the body has a member this API does not know (line 1, column N)". `ham`
//! finds the member in the body it sent and says that the stage cannot hold the run, and the two ways out. The request is never sent again
//! without the member: a run that was meant to wait must not start at once.
//!
//! The older stage here is a plane that reads the body as the stage would: it parses the bytes with the strict request type of the
//! protocol after the member's name is replaced by a name of the same length that the type does not know.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, ApiError, predates_held_runs_words};
use ham::cli::runs_line;
use ham::http::{ControlPlane, Response, TransportError};
use ham::start::start_direct;
use ham_core::command::{Command, parse};
use ham_core::config::parse_config;
use ham_core::request::{DirectInputs, resolve_run_settings};
use harness_protocol::api::v1::{RunSummary, StartDirectRunRequest};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const RUN: &str = "01K6A0000000000000000000S7";
const MEMBER: &str = "\"startWhen\"";
/// A name of the same length that the request type does not know: the stand-in for "a member this stage does not know yet".
const UNKNOWN: &str = "\"startWheN\"";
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
                    e.to_string().starts_with("unknown field `startWheN`"),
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

/// The request `ham` builds for a start with these options, through the one function that resolves a run.
fn request(extra: &[&str]) -> StartDirectRunRequest {
    let mut a = vec!["Add a health check", "--s3-only", "--direct"];
    a.extend_from_slice(extra);
    let Command::StartDirect(args) = parse(&a).unwrap().command else {
        panic!("not a start");
    };
    let cfg = parse_config("configVersion = 1\n").unwrap();
    let run = resolve_run_settings(&cfg, &|_| None, &args, false).unwrap();
    run.request(DirectInputs::default()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1145_a_stage_that_predates_held_runs_is_named_and_the_run_does_not_start_at_once() {
    let stage = Stage::older();
    let api = Api::new(stage.clone());
    let e = start_direct(
        &api,
        &request(&["--after", "01K6A0000000000000000000S8"]),
        "n1",
    )
    .await
    .unwrap_err();
    let bodies = stage.bodies();
    assert_eq!(
        bodies[0]["startWhen"],
        json!({"afterRun": "01K6A0000000000000000000S8"}),
        "TRIGGER PRESENT: the request carried the member: {}",
        bodies[0]
    );
    let shown = e.to_string();
    for words in [
        "this stage predates held runs, so it cannot hold this run until run 01K6A0000000000000000000S8 delivers",
        "start the run without --start-at and --after",
        "or update the stage (run ham update; ask the person who runs the stage if that is not you)",
    ] {
        assert!(shown.contains(words), "{words:?} is not in: {shown}");
    }
    assert!(
        !shown.contains("startWhen"),
        "the member's name is no word for the user: {shown}"
    );
    assert!(
        matches!(&e, ApiError::Http { status: 400, error } if error.code == "stage-predates-held-runs"),
        "{e:?}"
    );
    assert_eq!(
        bodies.len(),
        1,
        "the request is not sent again without the member"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1145_a_start_without_the_options_starts_on_a_stage_that_predates_the_member() {
    let stage = Stage::older();
    let api = Api::new(stage.clone());
    let started = start_direct(&api, &request(&[]), "n1").await.unwrap();
    assert_eq!(started.run_id, RUN);
    assert!(stage.bodies()[0].get("startWhen").is_none());
}

#[test]
fn i1145_the_words_name_the_condition() {
    assert_eq!(
        predates_held_runs_words("2027-01-05T09:00:00Z"),
        "this stage predates held runs, so it cannot hold this run until 2027-01-05T09:00:00Z; start the run without --start-at and --after, or update the stage (run ham update; ask the person who runs the stage if that is not you)"
    );
}

fn summary(status: &str, start_when: Value) -> RunSummary {
    serde_json::from_value(json!({
        "runId": RUN, "status": status, "phase": "planning", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-04T00:00:00Z", "ownerPrincipalArn": "arn:aws:iam::123456789012:role/dev",
        "startWhen": start_when,
    }))
    .unwrap()
}

#[test]
fn i1145_the_runs_line_of_a_waiting_run_says_what_it_waits_for() {
    let line = runs_line(&summary("active", json!({"at": "2027-01-05T09:00:00Z"})));
    assert!(
        line.contains(" \u{b7} waits to start at 2027-01-05T09:00:00Z"),
        "{line}"
    );
    let line = runs_line(&summary(
        "active",
        json!({"afterRun": "01K6A0000000000000000000S8"}),
    ));
    assert!(
        line.contains(" \u{b7} waits to start when run 01K6A0000000000000000000S8 delivers"),
        "{line}"
    );
    assert!(
        line.starts_with(RUN),
        "the id stays the first field: {line}"
    );
    let line = runs_line(&summary(
        "blocked",
        json!({"afterRun": "01K6A0000000000000000000S8"}),
    ));
    assert!(
        !line.contains("waits to start"),
        "a run that ended waits for nothing: {line}"
    );
}

/// A held run that never started (blocked: the run before it did not deliver, or the stage stopped holding it; cleared: cancelled while
/// it waited) keeps its condition in the summary, and its line says that it did not start and what it waited for.
#[test]
fn r1145_the_runs_line_of_a_held_run_that_never_started_says_so() {
    let line = runs_line(&summary(
        "blocked",
        json!({"afterRun": "01K6A0000000000000000000S8"}),
    ));
    assert!(
        line.contains(" \u{b7} did not start (waited for run 01K6A0000000000000000000S8)"),
        "{line}"
    );
    let line = runs_line(&summary("blocked", json!({"at": "2027-01-05T09:00:00Z"})));
    assert!(
        line.contains(" \u{b7} did not start (waited for 2027-01-05T09:00:00Z)"),
        "{line}"
    );
    let line = runs_line(&summary(
        "cleared",
        json!({"afterRun": "01K6A0000000000000000000S8"}),
    ));
    assert!(
        line.contains(" \u{b7} did not start (waited for run 01K6A0000000000000000000S8)"),
        "{line}"
    );
    assert!(
        line.starts_with(RUN),
        "the id stays the first field: {line}"
    );
}
