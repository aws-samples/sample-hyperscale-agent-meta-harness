//! Issue 1432 (protocol 1.91.0): `ham ... --attach <file>` takes a file of no byte. A review loop attaches the diff since the previous review,
//! which is empty when a fix round changed nothing outside `.ham/`, and `ham` refused the whole start (`--attach "<file>" is empty`).
//!
//! Through the real paths of `tests/attach_call_sites.rs` (the real `ham` binary against the local `/v1` API that runs the control-api handler,
//! and the composer through `perform`): `ham run`, `ham continue <run> --review <text> --attach`, the composer and `--check` send the empty
//! item, and control-api stores it.
//!
//! Against a stage before 1.91.0, which answers the empty item with 400 `invalid-attachments` and the words of `AttachmentProblem::Empty`
//! (the base's exact words, built here from `AttachmentError::new`), the start and the check end with `ham`'s own 409
//! `empty-attachments-needs-update` and one sentence, keep the stage's request id, send the request once and PUT nothing. Every other 400
//! keeps the stage's own words.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham::api::{
    Api, ApiError, EMPTY_ATTACHMENTS_NEEDS_UPDATE, Retry, predates_empty_attachments_words,
};
use ham::http::{ControlPlane, Response, TransportError};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::tui::{Effect, Msg, perform};
use ham_core::attachments::LocalUpload;
use ham_core::command::{Command, parse};
use ham_core::update::{asks_for_update, needs_update_sentence_ok};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{Attachment, AttachmentError, AttachmentProblem, Upload};
use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{AKID, Fake, REGION, SECRET, TOKEN, creds};

const MODEL: &str = "global.anthropic.claude-sonnet-5-5";
const PROMPT: &str = "Answer the review";
const ENDPOINT: &str = "/v1/direct/runs";
const NOTES: &str = "Fix the two findings of the review.\n";
const EMPTY: &str = "change-since-previous-review.diff";
/// The SHA-256 of no bytes.
const EMPTY_SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const BASE: &str = "1111111111111111111111111111111111111111";
const REQUEST_ID: &str = "req-0001-older-stage";

struct Home {
    root: support::Scratch,
}

fn home(fake: &Fake, label: &str) -> Home {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join(".config/ham")).unwrap();
    std::fs::write(
        root.join(".config/ham/config.toml"),
        format!(
            "apiEndpoint = \"{}\"\nregion = \"{}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint, REGION
        ),
    )
    .unwrap();
    let script = root.join("creds.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho '{{\"Version\": 1, \"AccessKeyId\": \"{AKID}\", \"SecretAccessKey\": \"{SECRET}\", \"SessionToken\": \"{TOKEN}\", \"Expiration\": \"2099-01-01T00:00:00Z\"}}'\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {}\n",
            crate::support::script::shell_line(&script),
            REGION
        ),
    )
    .unwrap();
    std::fs::write(root.join("aws-credentials"), "").unwrap();
    std::fs::create_dir_all(root.join("downloads")).unwrap();
    Home { root }
}

async fn ham(h: &Home, args: &[String]) -> Output {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_ham"));
    cmd.env_clear();
    for (k, v) in std::env::vars() {
        if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
            cmd.env(k, v);
        }
    }
    cmd.args(args)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("TMPDIR", &h.root)
        .env("HOME", &h.root)
        .env("HAMH_DOWNLOAD_DIR", h.root.join("downloads"))
        .env("AWS_CONFIG_FILE", h.root.join("aws-config"))
        .env(
            "AWS_SHARED_CREDENTIALS_FILE",
            h.root.join("aws-credentials"),
        )
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .unwrap()
}

fn shown(o: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(ToString::to_string).collect()
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> String {
    let p = dir.join(name);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, bytes).unwrap();
    p.display().to_string()
}

/// The note and the empty diff, in that order.
fn files(dir: &Path) -> Vec<String> {
    vec![
        write(dir, "review/review-notes.md", NOTES.as_bytes()),
        write(dir, &format!("review/{EMPTY}"), b""),
    ]
}

fn expected_items() -> Value {
    json!([
        {"name": "review-notes.md", "sha256": Attachment::new("x", NOTES).sha256, "size": NOTES.len(), "content": NOTES},
        {"name": EMPTY, "sha256": EMPTY_SHA, "size": 0, "content": ""},
    ])
}

fn body_of(fake: &Fake, path: &str, n: usize) -> Value {
    serde_json::from_slice(&fake.mem.posts(path)[n].body).unwrap()
}

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 3,
        base: Duration::from_millis(10),
    })
}

fn attach(mut line: Vec<String>, files: &[String]) -> Vec<String> {
    for f in files {
        line.push("--attach".into());
        line.push(f.clone());
    }
    line
}

// ---- the real paths ---------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1432_ham_run_sends_an_empty_file_and_control_api_stores_it() {
    let fake = Fake::start_with(true).await;
    let h = home(&fake, "i1432-run");
    let line = words(&[
        PROMPT,
        "--s3-only",
        "--direct",
        "--model",
        MODEL,
        "--json",
        "--no-rules",
    ]);
    let o = ham(&h, &attach(line, &files(&h.root))).await;
    assert_eq!(o.status.code(), Some(0), "{}", shown(&o));
    let first: Value =
        serde_json::from_str(String::from_utf8_lossy(&o.stdout).lines().next().unwrap()).unwrap();
    assert_eq!(body_of(&fake, ENDPOINT, 0)["attachments"], expected_items());
    let stored = fake.mem.stored_request_of(first["runId"].as_str().unwrap());
    assert_eq!(stored["attachments"], expected_items(), "{stored}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1432_the_check_of_a_start_with_an_empty_file_is_admissible() {
    let fake = Fake::start_with(true).await;
    let h = home(&fake, "i1432-check");
    let line = words(&[
        PROMPT,
        "--s3-only",
        "--direct",
        "--model",
        MODEL,
        "--json",
        "--no-rules",
        "--check",
    ]);
    let o = ham(&h, &attach(line, &files(&h.root))).await;
    assert_eq!(o.status.code(), Some(0), "{}", shown(&o));
    let check = "/v1/direct/runs/check";
    assert_eq!(body_of(&fake, check, 0)["attachments"], expected_items());
    let answer: Value =
        serde_json::from_str(String::from_utf8_lossy(&o.stdout).lines().next().unwrap()).unwrap();
    assert_eq!(answer["admissible"], json!(true), "{answer}");
    assert!(fake.mem.posts(ENDPOINT).is_empty(), "a check starts no run");
}

fn bundle(run: &str) -> Vec<u8> {
    let mut b = format!("# v2 git bundle\n{HEAD} refs/heads/harness/{run}\n\nPACK").into_bytes();
    b.extend(std::iter::repeat_n(7u8, 2000));
    b
}

/// A run that finished and delivered `HEAD` from `BASE`, with its change record: what `ham continue <run> --review` reviews.
async fn delivered(fake: &Fake) -> String {
    let req: StartDirectRunRequest = serde_json::from_value(json!({"prompt": "Add a percent_change function", "target": {"mode": "s3-only"}, "model": MODEL})).unwrap();
    let run = api(fake)
        .start_direct_run(&req, "k-reviewed")
        .await
        .unwrap()
        .run_id;
    fake.mem.finish_run(&run);
    fake.mem
        .put_object(&s3::verified_bundle_key(&run), bundle(&run));
    let changes = json!({"schemaVersion": 1, "runId": run, "headSha": HEAD, "base": {"kind": "commit", "sha": BASE},
           "total": 1, "omitted": 0, "files": [{"path": "src/calc.py", "status": "M"}]});
    fake.mem.put_object(
        &ham_core::head::changes_key(&run),
        changes.to_string().into_bytes(),
    );
    run
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1432_ham_continue_review_sends_an_empty_diff_and_control_api_stores_it() {
    let fake = Fake::start_with(true).await;
    let h = home(&fake, "i1432-review");
    let reviewed = delivered(&fake).await;
    let before = fake.mem.posts(ENDPOINT).len();
    let line = words(&[
        "continue",
        &reviewed,
        "--review",
        "Look at the change since the previous review.",
        "--model",
        MODEL,
        "--no-rules",
        "--no-follow",
        "--json",
    ]);
    let o = ham(&h, &attach(line, &files(&h.root))).await;
    let posts = fake.mem.posts(ENDPOINT);
    assert_eq!(posts.len(), before + 1, "one start: {}", shown(&o));
    let sent: Value = serde_json::from_slice(&posts[before].body).unwrap();
    assert_eq!(sent["attachments"], expected_items(), "{sent}");
    assert_eq!(sent["continueFrom"]["runId"], json!(reviewed), "{sent}");
    let first: Value =
        serde_json::from_str(String::from_utf8_lossy(&o.stdout).lines().next().unwrap()).unwrap();
    let stored = fake.mem.stored_request_of(first["runId"].as_str().unwrap());
    assert_eq!(stored["attachments"], expected_items(), "{stored}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1432_the_composer_sends_an_empty_file_and_control_api_stores_it() {
    let fake = Fake::start_with(true).await;
    let dir = support::scratch("i1432-composer");
    let line = words(&[
        "--prompt",
        PROMPT,
        "--s3-only",
        "--no-rules",
        "--direct",
        "--model",
        MODEL,
    ]);
    let Command::StartDirect(args) = parse(&attach(line, &files(&dir))).unwrap().command else {
        panic!("the words do not make a direct start");
    };
    let msg = perform(
        &api(&fake),
        &dir,
        Effect::SubmitDirect {
            args,
            nonce: "i1432-composer".into(),
        },
    )
    .await
    .unwrap();
    let Msg::Started(Ok(started)) = msg else {
        panic!("the run did not start: {msg:?}");
    };
    assert_eq!(body_of(&fake, ENDPOINT, 0)["attachments"], expected_items());
    let stored = fake.mem.stored_request_of(&started.run_id);
    assert_eq!(stored["attachments"], expected_items(), "{stored}");
}

// ---- a stage before 1.91.0 --------------------------------------------------------------------------------------------------

/// A stage that answers every call with one fixed status and body, and counts the calls and the uploads it is asked for.
struct Older {
    status: u16,
    body: String,
    calls: Mutex<Vec<(String, String)>>,
    puts: Mutex<u32>,
}

impl Older {
    fn new(status: u16, body: Value) -> Arc<Older> {
        Arc::new(Older {
            status,
            body: body.to_string(),
            calls: Mutex::new(Vec::new()),
            puts: Mutex::new(0),
        })
    }

    /// The base's exact refusal of the empty file `name`: 400 `invalid-attachments` with the words of the shared check.
    fn refusing_empty(name: &str) -> Arc<Older> {
        Older::new(
            400,
            json!({"code": "invalid-attachments", "message": AttachmentError::new(Some(name), AttachmentProblem::Empty).to_string(), "requestId": REQUEST_ID}),
        )
    }

    fn calls(&self) -> Vec<(String, String)> {
        self.calls.lock().unwrap().clone()
    }
}

impl ControlPlane for Older {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.calls
            .lock()
            .unwrap()
            .push((method.to_string(), path.to_string()));
        Ok(Response {
            status: self.status,
            headers: BTreeMap::new(),
            body: self.body.clone().into_bytes(),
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
    async fn put_file(
        &self,
        _url: &str,
        _headers: &BTreeMap<String, String>,
        _path: &Path,
    ) -> Result<Response, TransportError> {
        *self.puts.lock().unwrap() += 1;
        Err(TransportError::Refused("no upload may happen".into()))
    }
}

fn request(attachments: Vec<Attachment>, uploads: Vec<Upload>) -> StartDirectRunRequest {
    let mut v =
        json!({"prompt": PROMPT, "target": {"mode": "s3-only"}, "model": MODEL, "rules": []});
    v["attachments"] = json!(attachments);
    if !uploads.is_empty() {
        v["uploads"] = json!(uploads);
    }
    serde_json::from_value(v).unwrap()
}

fn needs_update(e: &ApiError) -> (u16, String, String, Option<String>) {
    match e {
        ApiError::Http { status, error } => (
            *status,
            error.code.clone(),
            error.message.clone(),
            error.request_id.clone(),
        ),
        other => panic!("not an HTTP answer: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1432_an_older_stage_s_refusal_of_an_empty_file_is_the_409_sentence_before_any_upload() {
    let stage = Older::refusing_empty(EMPTY);
    let a = Api::new(stage.clone());
    let req = request(
        vec![
            Attachment::new("review-notes.md", NOTES),
            Attachment::new(EMPTY, ""),
        ],
        vec![Upload {
            name: "large.tgz".into(),
            size: 7,
            sha256: EMPTY_SHA.into(),
        }],
    );
    let local = vec![LocalUpload {
        path: PathBuf::from("/nonexistent/large.tgz"),
        item: req.uploads[0].clone(),
    }];
    let e = a
        .start_direct_run_with_files(&req, "k-older", None, &local)
        .await
        .unwrap_err();
    let (status, code, message, id) = needs_update(&e);
    assert_eq!(status, 409);
    assert_eq!(code, EMPTY_ATTACHMENTS_NEEDS_UPDATE);
    assert_eq!(code, "empty-attachments-needs-update");
    assert_eq!(message, predates_empty_attachments_words(&[EMPTY]));
    assert_eq!(id.as_deref(), Some(REQUEST_ID));
    let calls = stage.calls();
    assert_eq!(calls.len(), 1, "the request is sent once: {calls:?}");
    assert_eq!(calls[0].0, "POST");
    assert!(calls[0].1.starts_with(ENDPOINT), "{calls:?}");
    assert_eq!(*stage.puts.lock().unwrap(), 0, "nothing is uploaded");
    assert_eq!(
        e.to_string(),
        format!("HTTP 409: {message} (empty-attachments-needs-update)")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1432_the_check_on_an_older_stage_is_the_same_409_sentence() {
    let stage = Older::refusing_empty(EMPTY);
    let a = Api::new(stage.clone());
    let req = request(vec![Attachment::new(EMPTY, "")], vec![]);
    let e = a.check_direct_run(&req).await.unwrap_err();
    let (status, code, message, id) = needs_update(&e);
    assert_eq!(
        (status, code.as_str()),
        (409, EMPTY_ATTACHMENTS_NEEDS_UPDATE)
    );
    assert_eq!(message, predates_empty_attachments_words(&[EMPTY]));
    assert_eq!(id.as_deref(), Some(REQUEST_ID));
    assert_eq!(stage.calls().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1432_an_empty_upload_refused_by_an_older_stage_is_the_409_sentence() {
    let stage = Older::refusing_empty("empty.tgz");
    let a = Api::new(stage.clone());
    let up = Upload {
        name: "empty.tgz".into(),
        size: 0,
        sha256: EMPTY_SHA.into(),
    };
    let req = request(vec![], vec![up]);
    let e = a.start_direct_run(&req, "k-up").await.unwrap_err();
    let (status, code, message, _) = needs_update(&e);
    assert_eq!(
        (status, code.as_str()),
        (409, EMPTY_ATTACHMENTS_NEEDS_UPDATE)
    );
    assert_eq!(message, predates_empty_attachments_words(&["empty.tgz"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1432_another_400_keeps_the_stage_s_own_words() {
    let other_rule = AttachmentError::new(Some(EMPTY), AttachmentProblem::ShaMismatch).to_string();
    let bad_name =
        AttachmentError::new(Some("my notes.md"), AttachmentProblem::BadName).to_string();
    let empty_words_of_another_file =
        AttachmentError::new(Some("notes.md"), AttachmentProblem::Empty).to_string();
    for (code, message) in [
        ("invalid-attachments", bad_name.as_str()),
        ("invalid-attachments", other_rule.as_str()),
        ("invalid-attachments", empty_words_of_another_file.as_str()),
        ("invalid-rules", "rules: a name is not allowed"),
        (
            "bad-request",
            AttachmentError::new(Some(EMPTY), AttachmentProblem::Empty)
                .to_string()
                .as_str(),
        ),
    ] {
        let stage = Older::new(400, json!({"code": code, "message": message}));
        let a = Api::new(stage.clone());
        let req = request(vec![Attachment::new(EMPTY, "")], vec![]);
        let e = a.start_direct_run(&req, "k-other").await.unwrap_err();
        let (status, got_code, got_message, _) = needs_update(&e);
        assert_eq!(
            (status, got_code.as_str(), got_message.as_str()),
            (400, code, message),
            "{code} {message}"
        );
        let e = a.check_direct_run(&req).await.unwrap_err();
        assert_eq!(needs_update(&e).1, code, "{code} {message}");
    }
    // A request with no empty file keeps the stage's words even when they are the words of an empty file.
    let stage = Older::refusing_empty(EMPTY);
    let a = Api::new(stage);
    let req = request(vec![Attachment::new("notes.md", NOTES)], vec![]);
    let e = a.start_direct_run(&req, "k-full").await.unwrap_err();
    assert_eq!(needs_update(&e).1, "invalid-attachments");
}

#[test]
fn i1432_the_sentence_names_the_first_empty_file_and_fits_an_answer_that_asks_for_an_update() {
    assert_eq!(
        predates_empty_attachments_words(&[EMPTY]),
        "this stage predates empty attachments, so it cannot take change-since-previous-review.diff; give the file a byte or update the stage (run ham update; ask the person who runs the stage if that is not you)"
    );
    assert_eq!(
        predates_empty_attachments_words(&["a.diff", "b.diff", "c.diff"]),
        "this stage predates empty attachments, so it cannot take a.diff and the other empty files; give the files a byte or update the stage (run ham update; ask the person who runs the stage if that is not you)"
    );
    assert!(asks_for_update(EMPTY_ATTACHMENTS_NEEDS_UPDATE));
    let forty = "a".repeat(40);
    assert_eq!(
        predates_empty_attachments_words(&[&forty]).chars().count(),
        210
    );
    assert_eq!(
        predates_empty_attachments_words(&[&forty, "b"])
            .chars()
            .count(),
        237
    );
    let longest = format!("{}.diff", "x".repeat(250));
    assert_eq!(longest.len(), 255);
    let odd = "r\u{e9}view-\u{1b}[31m.diff";
    let many: Vec<String> = (0..200).map(|i| format!("empty-{i}.diff")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    for names in [
        vec![EMPTY],
        vec![longest.as_str()],
        vec![longest.as_str(), EMPTY],
        vec![odd],
        many.clone(),
    ] {
        let s = predates_empty_attachments_words(&names);
        assert!(needs_update_sentence_ok(&s), "{} {s}", s.chars().count());
        assert!(s.ends_with("or update the stage (run ham update; ask the person who runs the stage if that is not you)"));
        assert!(!s.contains('"'), "{s}");
    }
    // A name that is not printable ASCII is cut and made printable as the stage's words cut it.
    let s = predates_empty_attachments_words(&[odd]);
    assert!(s.contains("cannot take r?view-?[31m.diff;"), "{s}");
}

// ---- what the user sees on a stage before 1.91.0 ----------------------------------------------------------------------------

/// The line the user guide quotes for a start on a stage before protocol 1.91.0, with the file's name in place of `<file>`.
fn older_stage_line(file: &str) -> String {
    format!(
        "HTTP 409: this stage predates empty attachments, so it cannot take {file}; give the file a byte or update the stage (run ham update; ask the person who runs the stage if that is not you) (empty-attachments-needs-update)"
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1432_the_command_line_on_an_older_stage_prints_the_409_line_and_starts_nothing() {
    let fake = Fake::start_with(true).await;
    fake.faults
        .predates_empty_attachments
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let h = home(&fake, "i1432-older-cli");
    let line = words(&[
        PROMPT,
        "--s3-only",
        "--direct",
        "--model",
        MODEL,
        "--no-rules",
    ]);
    let o = ham(&h, &attach(line.clone(), &files(&h.root))).await;
    assert_eq!(o.status.code(), Some(1), "{}", shown(&o));
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(err.contains(&older_stage_line(EMPTY)), "{err}");
    assert_eq!(fake.mem.posts(ENDPOINT).len(), 1, "the start is sent once");
    assert!(fake.mem.run_ids().is_empty(), "no run was made");
    // Under --json the object carries ham's own code and the status 409.
    let mut json_line = line;
    json_line.push("--json".into());
    let o = ham(&h, &attach(json_line, &files(&h.root))).await;
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    let v: Value = serde_json::from_str(out.lines().last().unwrap_or_default())
        .unwrap_or_else(|e| panic!("{e}: {out}"));
    assert_eq!(v["error"]["code"], "empty-attachments-needs-update", "{v}");
    assert_eq!(v["error"]["httpStatus"], 409, "{v}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1432_the_composer_on_an_older_stage_shows_the_409_line() {
    let fake = Fake::start_with(true).await;
    fake.faults
        .predates_empty_attachments
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let dir = support::scratch("i1432-older-composer");
    let line = words(&[
        "--prompt",
        PROMPT,
        "--s3-only",
        "--no-rules",
        "--direct",
        "--model",
        MODEL,
    ]);
    let Command::StartDirect(args) = parse(&attach(line, &files(&dir))).unwrap().command else {
        panic!("the words do not make a direct start");
    };
    let msg = perform(
        &api(&fake),
        &dir,
        Effect::SubmitDirect {
            args,
            nonce: "i1432-older-composer".into(),
        },
    )
    .await
    .unwrap();
    let Msg::Started(Err(said)) = msg else {
        panic!("the start did not fail: {msg:?}");
    };
    assert!(said.contains(&older_stage_line(EMPTY)), "{said}");
    assert_eq!(fake.mem.posts(ENDPOINT).len(), 1);
}
