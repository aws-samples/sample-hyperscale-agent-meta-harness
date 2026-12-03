//! The settings of the memory guard against a stage of an older release. A key of the guard that the user set reaches the
//! start request inside the member `memoryGuard`, and a stage that predates the member refuses the whole request: its strict
//! request type answers `400 bad-request` with the fixed phrase "the body has a member this API does not know (line 1, column N)",
//! which names the place of the member and not its name. `ham` reads the place in the body it sent, finds the member there, and
//! names the keys the user set and the two ways out. The request is never sent again without the member. A user who keeps the
//! defaults sends no member, and that request starts on such a stage.
//!
//! The older stage here is a plane that reads the body as the stage would: it parses the bytes with the strict request type of the
//! protocol after the member's name is replaced by a name of the same length that the type does not know, so the line and the
//! column of its answer are the parser's own numbers for that body.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, ApiError, predates_memory_guard_words};
use ham::http::{ControlPlane, Response, TransportError};
use ham::start::start_direct;
use ham_core::command::{Command, parse};
use ham_core::config::parse_config;
use ham_core::request::{DirectInputs, resolve_run_settings};
use harness_protocol::api::v1::StartDirectRunRequest;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const RUN: &str = "01M5A2R7K3C9XJ4D8E6FNEWRUN";
const MEMBER: &str = "\"memoryGuard\"";
/// A name of the same length that the request type does not know: the stand-in for "a member this stage does not know yet".
const UNKNOWN: &str = "\"memoryGuarZ\"";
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
                    e.to_string().starts_with("unknown field `memoryGuarZ`"),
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

/// The request `ham` builds for a start with this config file, through the one function that resolves a run.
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1034_a_stage_that_predates_the_settings_is_named_with_the_keys_and_the_two_ways_out() {
    for (config, keys) in [
        (
            "configVersion = 1\n[run]\nmemory_guard = false\n",
            "run.memory_guard",
        ),
        (
            "configVersion = 1\n[run]\nmemory_guard_floor_mib = 512\n",
            "run.memory_guard_floor_mib",
        ),
        (
            "configVersion = 1\n[run]\nmemory_guard_floor_mib = 512\nmemory_guard_every_ms = 250\n",
            "run.memory_guard_floor_mib and run.memory_guard_every_ms",
        ),
        (
            "configVersion = 1\n[run]\nmemory_guard = false\nmemory_guard_floor_mib = 512\nmemory_guard_every_ms = 250\n",
            "run.memory_guard, run.memory_guard_floor_mib and run.memory_guard_every_ms",
        ),
    ] {
        let stage = Stage::older();
        let api = Api::new(stage.clone());
        let e = start_direct(&api, &request(config), "n1")
            .await
            .unwrap_err();
        let bodies = stage.bodies();
        assert!(
            bodies[0]["memoryGuard"].is_object(),
            "TRIGGER PRESENT: the request carried the member: {}",
            bodies[0]
        );
        let shown = e.to_string();
        for words in [
            "this stage predates the memory guard's settings",
            &format!("so it cannot start a run with {keys} set"),
            "run `ham config unset` for each of them",
            "or update the stage (run ham update; ask the person who runs the stage if that is not you)",
        ] {
            assert!(shown.contains(words), "{words:?} is not in: {shown}");
        }
        assert!(
            !shown.contains("memoryGuard"),
            "the member's name is no word for the user: {shown}"
        );
        assert!(
            matches!(&e, ApiError::Http { status: 400, error } if error.code == "stage-predates-memory-guard"),
            "{e:?}"
        );
        assert_eq!(
            bodies.len(),
            1,
            "the request is not sent again without the member"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1034_a_user_who_keeps_the_defaults_starts_on_a_stage_that_predates_the_settings() {
    for config in [
        "configVersion = 1\n",
        "configVersion = 1\n[run]\nmemory_guard = true\nmemory_guard_floor_mib = 1024\nmemory_guard_every_ms = 100\n",
    ] {
        let stage = Stage::older();
        let api = Api::new(stage.clone());
        let started = start_direct(&api, &request(config), "n1").await.unwrap();
        assert_eq!(started.run_id, RUN, "{config:?}");
        assert!(stage.bodies()[0].get("memoryGuard").is_none(), "{config:?}");
    }
}

#[test]
fn b1034_the_words_name_one_two_or_three_keys() {
    assert_eq!(
        predates_memory_guard_words(&["run.memory_guard"]),
        "this stage predates the memory guard's settings, so it cannot start a run with run.memory_guard set; run `ham config unset` for each of them or update the stage (run ham update; ask the person who runs the stage if that is not you)"
    );
    assert!(predates_memory_guard_words(&["a", "b"]).contains("with a and b set;"));
    assert!(predates_memory_guard_words(&["a", "b", "c"]).contains("with a, b and c set;"));
}
