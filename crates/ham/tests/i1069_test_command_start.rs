//! The run's own test command file (`--test-command <file>`): `ham` reads the file, checks it with the one check of the protocol before
//! anything is sent, and sends its text unread as the start request's `testCommand`. A stage that predates the member refuses the whole
//! request with its strict request type (`400 bad-request` and the fixed phrase that names the place of the member); `ham` finds the member
//! there and says that the stage predates it and the two ways out. The request is never sent again without the member.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, ApiError, predates_test_command_words};
use ham::http::{ControlPlane, Response, TransportError};
use ham::rules_cmd::read_test_command;
use ham::start::start_direct;
use ham_core::command::{Command, parse};
use ham_core::config::parse_config;
use ham_core::request::{DirectInputs, resolve_run_settings};
use harness_protocol::api::v1::StartDirectRunRequest;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const RUN: &str = "01K6A0000000000000000000S7";
const MEMBER: &str = "\"testCommand\"";
/// A name of the same length that the request type does not know: the stand-in for "a member this stage does not know yet".
const UNKNOWN: &str = "\"testCommanZ\"";
const PHRASE: &str = "the body has a member this API does not know";
const SENT: &str =
    "setup: uv sync --frozen\nuv run --frozen --no-sync python -m pytest -q tests/test_a.py\n";

fn scratch(label: &str) -> PathBuf {
    loop {
        let candidate = std::env::temp_dir().join(format!(
            "i1069-{label}-{}-{}",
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
    }
}

#[test]
fn i1069_the_file_is_read_and_checked_before_anything_is_sent() {
    let d = scratch("read");
    let good = d.join("acceptance.txt");
    std::fs::write(&good, SENT).unwrap();
    assert_eq!(
        read_test_command(good.to_str().unwrap()).as_deref(),
        Ok(SENT)
    );
    let bad = d.join("setup-only.txt");
    std::fs::write(&bad, "setup: npm ci\n").unwrap();
    let why = read_test_command(bad.to_str().unwrap()).unwrap_err();
    assert!(why.contains("names no test command"), "{why}");
    assert!(why.contains("setup-only.txt"), "{why}");
    let missing = d.join("missing.txt");
    let why = read_test_command(missing.to_str().unwrap()).unwrap_err();
    assert!(
        why.contains("missing.txt") && why.contains("cannot be read"),
        "{why}"
    );
    let why = read_test_command(d.to_str().unwrap()).unwrap_err();
    assert!(why.contains("is not a file"), "{why}");
}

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
                    e.to_string().starts_with("unknown field `testCommanZ`"),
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

/// The request `ham` builds for a start whose inputs carry `test_command`, through the one function that resolves a run.
fn request(test_command: Option<&str>) -> StartDirectRunRequest {
    let Command::StartDirect(args) = parse(&["Add a health check", "--s3-only", "--direct"])
        .unwrap()
        .command
    else {
        panic!("not a start");
    };
    let cfg = parse_config("configVersion = 1\n").unwrap();
    let run = resolve_run_settings(&cfg, &|_| None, &args, false).unwrap();
    run.request(DirectInputs {
        test_command: test_command.map(str::to_string),
        ..DirectInputs::default()
    })
    .unwrap()
}

#[test]
fn i1069_the_request_carries_the_text_unread_and_only_when_a_file_was_given() {
    assert_eq!(request(Some(SENT)).test_command.as_deref(), Some(SENT));
    let v = serde_json::to_value(request(None)).unwrap();
    assert!(v.get("testCommand").is_none(), "{v}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1069_a_stage_that_predates_the_member_is_named_with_the_option_and_the_two_ways_out() {
    let stage = Stage::older();
    let api = Api::new(stage.clone());
    let e = start_direct(&api, &request(Some(SENT)), "n1")
        .await
        .unwrap_err();
    let bodies = stage.bodies();
    assert!(
        bodies[0]["testCommand"].is_string(),
        "TRIGGER PRESENT: the request carried the member: {}",
        bodies[0]
    );
    let shown = e.to_string();
    assert!(shown.contains(&predates_test_command_words()), "{shown}");
    assert!(
        !shown.contains("testCommand"),
        "the member's name is no word for the user: {shown}"
    );
    assert!(
        matches!(&e, ApiError::Http { status: 400, error } if error.code == "stage-predates-test-command"),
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
    let started = start_direct(&api, &request(None), "n1").await.unwrap();
    assert_eq!(started.run_id, RUN);
}

#[test]
fn i1069_the_words_name_the_option_and_the_two_ways_out() {
    assert_eq!(
        predates_test_command_words(),
        "this stage predates the test commands sent with a run, so it cannot start a run with --test-command; start the run without it or update the stage (run ham update; ask the person who runs the stage if that is not you)"
    );
}

/// The three places that start a run read the file through `direct_inputs_for`, so the text reaches the inputs, and a file that cannot be
/// read stops the start there.
#[test]
fn i1069_a_start_reads_the_file_into_its_inputs_and_stops_on_a_file_it_cannot_read() {
    let root = scratch("inputs");
    let rules = root.join("ham").join("rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("a.md"), "# my rules\n").unwrap();
    let file = root.join("acceptance.txt");
    std::fs::write(&file, SENT).unwrap();
    let config = root.display().to_string();
    let env = move |k: &str| (k == "XDG_CONFIG_HOME").then(|| config.clone());
    let path = file.display().to_string();
    let Command::StartDirect(mut args) = parse(&[
        "Add a health check",
        "--s3-only",
        "--direct",
        "--test-command",
        &path,
    ])
    .unwrap()
    .command
    else {
        panic!("not a start");
    };
    let inputs = ham::rules_cmd::direct_inputs_for(&env, &args).unwrap();
    assert_eq!(inputs.test_command.as_deref(), Some(SENT));
    args.test_command_file = Some(root.join("missing.txt").display().to_string());
    let e = match ham::rules_cmd::direct_inputs_for(&env, &args) {
        Err(e) => e.to_string(),
        Ok(_) => panic!("a missing file was read"),
    };
    assert!(
        e.contains("missing.txt") && e.contains("cannot be read"),
        "{e}"
    );
}
