//! An attachment that is not text against a stage of an older release (protocol 1.69.0). `ham ... --attach <file>` sends a file that is not
//! UTF-8 text as an item with `encoding: "base64"`. A stage that predates the member refuses the whole request: its strict request type answers
//! `400 bad-request` with the fixed phrase "the body has a member this API does not know (line 1, column N)", which names the place of the
//! member and not its name. `ham` reads the place in the body it sent, finds the member there, and names the files and the two ways out. The
//! request is never sent again without the member: such a stage cannot place the file's bytes. A request with text files only carries no
//! such member, and it starts on such a stage.
//!
//! The older stage here is a plane that reads the body as the stage would: it parses the bytes with the strict request type of the protocol
//! after the member's name is replaced by a name of the same length that the type does not know, so the line and the column of its answer
//! are the parser's own numbers for that body.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, ApiError, predates_binary_attachments_words};
use ham::http::{ControlPlane, Response, TransportError};
use ham::start::start_direct;
use ham_core::command::{Command, parse};
use ham_core::config::parse_config;
use ham_core::request::{DirectInputs, resolve_run_settings};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::Attachment;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const RUN: &str = "01K6A0000000000000000000S7";
const MEMBER: &str = "\"encoding\"";
/// A name of the same length that the request type does not know: the stand-in for "a member this stage does not know yet".
const UNKNOWN: &str = "\"encodinZ\"";
const PHRASE: &str = "the body has a member this API does not know";

struct Stage {
    calls: Mutex<Vec<Vec<u8>>>,
    /// The words of a stage before the fixed phrases: serde's own, which name the member.
    serde_words: bool,
}

impl Stage {
    fn older(serde_words: bool) -> Arc<Stage> {
        Arc::new(Stage {
            calls: Mutex::new(Vec::new()),
            serde_words,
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
        let text = String::from_utf8(body.to_vec())
            .unwrap()
            .replace(MEMBER, UNKNOWN);
        match serde_json::from_str::<StartDirectRunRequest>(&text) {
            Ok(_) => (201, json!({"runId": RUN, "status": "active"}).to_string()),
            Err(e) => {
                assert!(
                    e.to_string().starts_with("unknown field `encodinZ`"),
                    "the stand-in refuses the one member only: {e}"
                );
                let message = if self.serde_words {
                    format!(
                        "StartDirectRunRequest: {}",
                        e.to_string().replace("encodinZ", "encoding")
                    )
                } else {
                    format!(
                        "StartDirectRunRequest: {PHRASE} (line {}, column {})",
                        e.line(),
                        e.column()
                    )
                };
                (
                    400,
                    json!({"code": "bad-request", "message": message}).to_string(),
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

/// The request `ham` builds for a start with these attachments, through the one function that resolves a run.
fn request(attachments: Vec<Attachment>) -> StartDirectRunRequest {
    let Command::StartDirect(args) = parse(&["Add a loader test", "--s3-only", "--direct"])
        .unwrap()
        .command
    else {
        panic!("not a start");
    };
    let cfg = parse_config("configVersion = 1\n").unwrap();
    let run = resolve_run_settings(&cfg, &|_| None, &args, false).unwrap();
    let inputs = DirectInputs {
        attachments,
        ..DirectInputs::default()
    };
    run.request(inputs).unwrap()
}

fn data() -> Attachment {
    Attachment::binary("data.parquet", b"PAR1\x00\xff")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1074_a_stage_that_predates_binary_attachments_is_named_with_the_files_and_the_two_ways_out()
 {
    for serde_words in [false, true] {
        for (items, named) in [
            (vec![data()], "data.parquet"),
            (
                vec![
                    Attachment::new("notes.md", "the loader reads data.parquet\n"),
                    data(),
                    Attachment::binary("model.bin", b"\x00\x01"),
                ],
                "data.parquet and model.bin",
            ),
        ] {
            let stage = Stage::older(serde_words);
            let api = Api::new(stage.clone());
            let e = start_direct(&api, &request(items), "n1").await.unwrap_err();
            let bodies = stage.bodies();
            assert!(
                bodies[0]["attachments"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|a| a["encoding"] == "base64"),
                "TRIGGER PRESENT: the request carried the member: {}",
                bodies[0]
            );
            let shown = e.to_string();
            for words in [
                "this stage predates attachments that are not text",
                &format!("so it cannot start a run with {named} attached"),
                "attach text files only",
                "or update the stage (run ham update; ask the person who runs the stage if that is not you)",
            ] {
                assert!(shown.contains(words), "{words:?} is not in: {shown}");
            }
            assert!(
                matches!(&e, ApiError::Http { status: 400, error } if error.code == "stage-predates-binary-attachments"),
                "{e:?}"
            );
            assert_eq!(
                bodies.len(),
                1,
                "the request is not sent again without the member"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1074_a_request_with_text_files_only_starts_on_a_stage_that_predates_binary_attachments() {
    let stage = Stage::older(false);
    let api = Api::new(stage.clone());
    let items = vec![Attachment::new("notes.md", "plain text\n")];
    let started = start_direct(&api, &request(items), "n1").await.unwrap();
    assert_eq!(started.run_id, RUN);
    let body = &stage.bodies()[0];
    assert!(body["attachments"][0].get("encoding").is_none(), "{body}");
}

#[test]
fn i1074_the_words_name_one_or_more_files() {
    assert_eq!(
        predates_binary_attachments_words(&["data.parquet"]),
        "this stage predates attachments that are not text, so it cannot start a run with data.parquet attached; attach text files only or update the stage (run ham update; ask the person who runs the stage if that is not you)"
    );
    assert!(
        predates_binary_attachments_words(&["a", "b", "c"]).contains("with a, b and c attached;")
    );
}

/// A stage that answers every call with one fixed status and body.
struct Fixed(u16, String);

impl ControlPlane for Fixed {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        Ok(Response {
            status: self.0,
            headers: BTreeMap::new(),
            body: self.1.clone().into_bytes(),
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

/// The phrase of an older stage at a place that is not the member, and another 400 altogether, to a start with a file that is not text:
/// neither is taken for a stage that predates binary attachments.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1074_another_refusal_keeps_the_words_of_the_stage() {
    for text in [
        json!({"code": "bad-request", "message": format!("StartDirectRunRequest: {PHRASE} (line 1, column 3)")}).to_string(),
        json!({"code": "invalid-rules", "message": "rules: a name is not allowed"}).to_string(),
    ] {
        let api = Api::new(Arc::new(Fixed(400, text.clone())));
        let e = start_direct(&api, &request(vec![data()]), "n4").await.unwrap_err();
        assert!(
            !matches!(&e, ApiError::Http { error, .. } if error.code == "stage-predates-binary-attachments"),
            "{text}: {e:?}"
        );
    }
}
