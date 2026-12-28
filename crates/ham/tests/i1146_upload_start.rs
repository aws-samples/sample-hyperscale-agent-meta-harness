//! Issue 1146: a start whose request lists files to upload. The stage answers `202` with the one file it waits for and a presigned PUT; `ham`
//! PUTs that file, streamed from the disk with exactly the headers the stage named, and sends the same start again with the same key and body,
//! until the stage answers `201`. A stage that predates the member is named with the two ways out, and the request is never sent again without
//! it. A file the bucket refuses as changed, a file the stage keeps asking for, and a file the start did not list end the start with a sentence.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, ApiError, Retry, predates_uploads_words};
use ham::http::{ControlPlane, Response, TransportError};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::start::start_direct_with_files;
use ham_core::attachments::LocalUpload;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::Upload;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const RUN: &str = "01K6A0000000000000000000S7";
const URL: &str = "https://bucket.example/runs/01K6A0000000000000000000S7/input/upload/launch.tgz?X-Amz-Signature=abc";

/// One start the stand-in received: its headers and its body.
type Start = (Vec<(String, String)>, Vec<u8>);
/// One PUT the stand-in received: the URL, the headers and the bytes that arrived.
type Put = (String, BTreeMap<String, String>, Vec<u8>);

#[derive(Default)]
struct Stage {
    /// The answers of the start, in order: a status and a body.
    answers: Mutex<VecDeque<(u16, Value)>>,
    /// The answers of the bucket to a PUT, in order.
    puts: Mutex<VecDeque<(u16, String)>>,
    /// Each start: its headers and body.
    starts: Mutex<Vec<Start>>,
    /// Each PUT: the URL, the headers and the bytes that arrived.
    put_calls: Mutex<Vec<Put>>,
}

impl Stage {
    fn with(answers: Vec<(u16, Value)>, puts: Vec<(u16, &str)>) -> Arc<Stage> {
        Arc::new(Stage {
            answers: Mutex::new(answers.into()),
            puts: Mutex::new(puts.into_iter().map(|(s, b)| (s, b.to_string())).collect()),
            ..Stage::default()
        })
    }
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.starts.lock().unwrap().push((headers.to_vec(), body));
        let (status, answer) = self
            .answers
            .lock()
            .unwrap()
            .pop_front()
            .expect("one answer more than the stage has");
        Ok(Response {
            status,
            headers: BTreeMap::new(),
            body: answer.to_string().into_bytes(),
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
        url: &str,
        headers: &BTreeMap<String, String>,
        path: &Path,
    ) -> Result<Response, TransportError> {
        let bytes = std::fs::read(path).unwrap();
        self.put_calls
            .lock()
            .unwrap()
            .push((url.to_string(), headers.clone(), bytes));
        let (status, body) = self
            .puts
            .lock()
            .unwrap()
            .pop_front()
            .expect("one PUT more than the bucket has");
        // Status 0 stands for a connection that dropped, 1 for a URL the transport will not call.
        match status {
            0 => return Err(TransportError::Network(body)),
            1 => return Err(TransportError::Refused(body)),
            _ => {}
        }
        Ok(Response {
            status,
            headers: BTreeMap::new(),
            body: body.into_bytes(),
        })
    }
}

fn file(tag: &str, bytes: &[u8]) -> (PathBuf, LocalUpload) {
    let dir = loop {
        let candidate = std::env::temp_dir().join(format!(
            "i1146-start-{tag}-{}-{}",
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
    };
    let path = dir.join("launch.tgz");
    std::fs::write(&path, bytes).unwrap();
    let sha: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let up = LocalUpload {
        path: path.clone(),
        item: Upload {
            name: "launch.tgz".into(),
            size: bytes.len() as u64,
            sha256: sha,
        },
    };
    (dir, up)
}

fn request(up: &LocalUpload) -> StartDirectRunRequest {
    serde_json::from_value(json!({
        "prompt": "Build the release sets", "target": {"mode": "s3-only"}, "model": "us.anthropic.claude-sonnet-5-5", "rules": [],
        "uploads": [up.item],
    }))
    .unwrap()
}

fn waiting(name: &str) -> (u16, Value) {
    (
        202,
        json!({"runId": RUN, "status": "active", "upload": {"name": name, "url": URL,
            "headers": {"content-length": "11", "if-none-match": "*", "x-amz-checksum-sha256": "c2hh"}, "expiresAt": "2026-12-04T22:15:00Z"}}),
    )
}

fn started() -> (u16, Value) {
    (201, json!({"runId": RUN, "status": "active"}))
}

fn quick() -> Retry {
    Retry {
        attempts: 3,
        base: Duration::from_millis(1),
    }
}

fn key_of(headers: &[(String, String)]) -> Option<String> {
    headers
        .iter()
        .find(|(k, _)| k == "idempotency-key")
        .map(|(_, v)| v.clone())
}

#[tokio::test]
async fn i1146_the_file_is_put_with_the_stages_headers_and_the_same_start_follows_until_201() {
    let (dir, up) = file("ok", b"launch data");
    let stage = Stage::with(vec![waiting("launch.tgz"), started()], vec![(200, "")]);
    let api = Api::new(stage.clone()).with_retry(quick());
    let s = start_direct_with_files(&api, &request(&up), "n1", None, std::slice::from_ref(&up))
        .await
        .unwrap();
    assert_eq!(s.run_id, RUN);
    let puts = stage.put_calls.lock().unwrap().clone();
    assert_eq!(
        puts.len(),
        1,
        "TRIGGER PRESENT: one PUT of the waiting file"
    );
    assert_eq!(puts[0].0, URL);
    assert_eq!(
        puts[0].1.get("if-none-match").map(String::as_str),
        Some("*")
    );
    assert_eq!(
        puts[0].1.len(),
        3,
        "exactly the headers the stage named: {:?}",
        puts[0].1
    );
    assert_eq!(puts[0].2, b"launch data");
    let starts = stage.starts.lock().unwrap().clone();
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[0].1, starts[1].1, "the same body");
    assert_eq!(key_of(&starts[0].0), key_of(&starts[1].0), "the same key");
    assert!(key_of(&starts[0].0).is_some());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn i1146_a_put_whose_answer_says_the_object_is_there_already_goes_on_with_the_start() {
    let (dir, up) = file("412", b"launch data");
    let stage = Stage::with(
        vec![waiting("launch.tgz"), started()],
        vec![(412, "<Error><Code>PreconditionFailed</Code></Error>")],
    );
    let api = Api::new(stage.clone()).with_retry(quick());
    let s =
        start_direct_with_files(&api, &request(&up), "n1", None, std::slice::from_ref(&up)).await;
    assert_eq!(s.unwrap().run_id, RUN);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn i1146_an_expired_url_is_asked_for_again() {
    let (dir, up) = file("expired", b"launch data");
    let stage = Stage::with(
        vec![waiting("launch.tgz"), waiting("launch.tgz"), started()],
        vec![
            (
                403,
                "<Error><Code>AccessDenied</Code><Message>Request has expired</Message></Error>",
            ),
            (200, ""),
        ],
    );
    let api = Api::new(stage.clone()).with_retry(quick());
    let s =
        start_direct_with_files(&api, &request(&up), "n1", None, std::slice::from_ref(&up)).await;
    assert_eq!(s.unwrap().run_id, RUN);
    assert_eq!(stage.put_calls.lock().unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn i1146_a_file_that_changed_after_it_was_hashed_ends_the_start_with_a_sentence() {
    let (dir, up) = file("changed", b"launch data");
    let stage = Stage::with(
        vec![waiting("launch.tgz")],
        vec![(400, "<Error><Code>BadDigest</Code></Error>")],
    );
    let api = Api::new(stage.clone()).with_retry(quick());
    let e = start_direct_with_files(&api, &request(&up), "n1", None, std::slice::from_ref(&up))
        .await
        .unwrap_err();
    let shown = e.to_string();
    assert!(
        shown.contains("launch.tgz") && shown.contains("changed"),
        "{shown}"
    );
    assert!(
        matches!(&e, ApiError::Http { error, .. } if error.code == "upload-changed"),
        "{e:?}"
    );
    assert_eq!(
        stage.starts.lock().unwrap().len(),
        1,
        "no start after the refusal"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn i1146_a_file_the_stage_keeps_asking_for_ends_after_the_retry_count() {
    let (dir, up) = file("again", b"launch data");
    let stage = Stage::with(vec![waiting("launch.tgz"); 4], vec![(200, ""); 3]);
    let api = Api::new(stage.clone()).with_retry(quick());
    let e = start_direct_with_files(&api, &request(&up), "n1", None, std::slice::from_ref(&up))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, ApiError::Http { error, .. } if error.code == "upload-not-taken"),
        "{e:?}"
    );
    assert!(e.to_string().contains("launch.tgz"), "{e}");
    assert_eq!(
        stage.put_calls.lock().unwrap().len(),
        3,
        "three tries, the retry count"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn i1146_a_file_the_start_did_not_list_is_never_sent() {
    let (dir, up) = file("unlisted", b"launch data");
    let stage = Stage::with(vec![waiting("other.tgz")], vec![]);
    let api = Api::new(stage.clone()).with_retry(quick());
    let e = start_direct_with_files(&api, &request(&up), "n1", None, std::slice::from_ref(&up))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("other.tgz"), "{e}");
    assert!(stage.put_calls.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn i1146_a_stage_that_predates_the_member_is_named_with_the_two_ways_out() {
    let (dir, up) = file("older", b"launch data");
    let stage = Stage::with(
        vec![(
            400,
            json!({"code": "bad-request", "message": "StartDirectRunRequest: unknown field `uploads`, expected one of ..."}),
        )],
        vec![],
    );
    let api = Api::new(stage.clone()).with_retry(quick());
    let e = start_direct_with_files(&api, &request(&up), "n1", None, std::slice::from_ref(&up))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, ApiError::Http { status: 400, error } if error.code == "stage-predates-uploads"),
        "{e:?}"
    );
    assert!(e.to_string().contains(&predates_uploads_words()), "{e}");
    assert_eq!(
        stage.starts.lock().unwrap().len(),
        1,
        "the request is not sent again without the member"
    );
    assert!(stage.put_calls.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn i1146_the_words_for_an_older_stage_name_ham_update_and_the_way_without_the_upload() {
    let w = predates_uploads_words();
    assert!(w.contains("run ham update"), "{w}");
    assert!(w.contains("--attach"), "{w}");
}

/// The PUT of the live transport, against one loopback listener that reads the request as it arrives and answers 200: the file arrives whole, in
/// more than one piece of the body, with exactly the headers the stage named, and with no signature of the client's own (the URL is presigned).
#[tokio::test]
async fn i1146_the_live_transport_streams_the_whole_file_with_the_named_headers() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = crate::support::reachable::reachable_tokio_listener();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut got = Vec::new();
        let mut buf = vec![0u8; 1 << 16];
        let head_end = loop {
            let n = sock.read(&mut buf).await.unwrap();
            assert!(n > 0, "the connection ended before the head");
            got.extend_from_slice(&buf[..n]);
            if let Some(i) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
        };
        let head = String::from_utf8(got[..head_end].to_vec()).unwrap();
        let len: usize = head
            .lines()
            .find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("content-length: ")
                    .map(|v| v.trim().parse().unwrap())
            })
            .unwrap();
        while got.len() < head_end + len {
            let n = sock.read(&mut buf).await.unwrap();
            assert!(n > 0, "the connection ended before the body");
            got.extend_from_slice(&buf[..n]);
        }
        sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
            .await
            .unwrap();
        (head, got[head_end..].to_vec())
    });
    let bytes: Vec<u8> = (0..(3usize << 20) + 5).map(|i| (i % 251) as u8).collect();
    let (dir, up) = file("live", &bytes);
    let plane = HttpsPlane::new(
        &format!("http://127.0.0.1:{port}"),
        Signer::new(
            "us-west-2",
            aws_credential_types::Credentials::new(
                "AKIDTESTONLY",
                "test-secret-not-a-key",
                None,
                None,
                "test",
            ),
        ),
    )
    .unwrap();
    let headers: BTreeMap<String, String> = [
        ("content-length".to_string(), bytes.len().to_string()),
        ("if-none-match".to_string(), "*".to_string()),
        ("x-amz-checksum-sha256".to_string(), "c2hh".to_string()),
    ]
    .into_iter()
    .collect();
    let url =
        format!("http://127.0.0.1:{port}/runs/{RUN}/input/upload/launch.tgz?X-Amz-Signature=abc");
    let r = plane.put_file(&url, &headers, &up.path).await.unwrap();
    assert_eq!(r.status, 200);
    let (head, body) = server.await.unwrap();
    assert!(
        head.starts_with(&format!(
            "PUT /runs/{RUN}/input/upload/launch.tgz?X-Amz-Signature=abc HTTP/1.1\r\n"
        )),
        "{head}"
    );
    let lower = head.to_ascii_lowercase();
    assert!(
        lower.contains("if-none-match: *") && lower.contains("x-amz-checksum-sha256: c2hh"),
        "{head}"
    );
    assert!(
        !lower.contains("authorization:") && !lower.contains("x-amz-date:"),
        "{head}"
    );
    assert_eq!(body.len(), bytes.len());
    assert!(body == bytes, "the whole file, byte for byte");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn i1146_a_put_the_bucket_refuses_otherwise_ends_the_start_with_its_code() {
    let (dir, up) = file("refused", b"launch data");
    let stage = Stage::with(
        vec![waiting("launch.tgz")],
        vec![(400, "<Error><Code>InvalidRequest</Code></Error>")],
    );
    let api = Api::new(stage.clone()).with_retry(quick());
    let e = start_direct_with_files(&api, &request(&up), "n1", None, std::slice::from_ref(&up))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, ApiError::Http { status: 400, error } if error.code == "upload-refused"),
        "{e:?}"
    );
    assert!(e.to_string().contains("InvalidRequest"), "{e}");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn i1146_a_dropped_connection_or_a_fault_of_the_store_is_settled_by_the_next_start() {
    let (dir, up) = file("dropped", b"launch data");
    let stage = Stage::with(
        vec![
            waiting("launch.tgz"),
            waiting("launch.tgz"),
            waiting("launch.tgz"),
            started(),
        ],
        vec![
            (0, "the connection dropped"),
            (503, "<Error><Code>SlowDown</Code></Error>"),
            (200, ""),
        ],
    );
    let api = Api::new(stage.clone()).with_retry(quick());
    let s =
        start_direct_with_files(&api, &request(&up), "n1", None, std::slice::from_ref(&up)).await;
    assert_eq!(s.unwrap().run_id, RUN);
    assert_eq!(stage.put_calls.lock().unwrap().len(), 3);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn i1146_a_put_the_transport_will_not_send_ends_the_start() {
    let (dir, up) = file("transport", b"launch data");
    let stage = Stage::with(
        vec![waiting("launch.tgz")],
        vec![(1, "not a URL ham calls")],
    );
    let api = Api::new(stage.clone()).with_retry(quick());
    let e = start_direct_with_files(&api, &request(&up), "n1", None, std::slice::from_ref(&up))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, ApiError::Transport(TransportError::Refused(_))),
        "{e:?}"
    );
    assert_eq!(stage.starts.lock().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

/// A plane that keeps every default of the trait: it cannot upload.
struct NoPut;

impl ControlPlane for NoPut {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("not used".into()))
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

#[tokio::test]
async fn i1146_a_transport_without_uploads_refuses_one() {
    let e = NoPut
        .put_file(URL, &BTreeMap::new(), Path::new("launch.tgz"))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, TransportError::Refused(why) if why.contains("cannot upload a file")),
        "{e:?}"
    );
}

#[tokio::test]
async fn i1146_the_live_transport_refuses_a_file_it_cannot_open() {
    let plane = HttpsPlane::new(
        "http://127.0.0.1:9",
        Signer::new(
            "us-west-2",
            aws_credential_types::Credentials::new(
                "AKIDTESTONLY",
                "test-secret-not-a-key",
                None,
                None,
                "test",
            ),
        ),
    )
    .unwrap();
    let missing = std::env::temp_dir().join(format!(
        "i1146-missing-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let e = plane
        .put_file("http://127.0.0.1:9/upload", &BTreeMap::new(), &missing)
        .await
        .unwrap_err();
    assert!(
        matches!(&e, TransportError::Refused(why) if why.contains("not found") || why.contains("NotFound")),
        "{e:?}"
    );
}

/// The plane of one backend of a set: it records the PUTs it is given.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<String>>>);

impl ControlPlane for Recorder {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("not used".into()))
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
        url: &str,
        _headers: &BTreeMap<String, String>,
        _path: &Path,
    ) -> Result<Response, TransportError> {
        self.0.lock().unwrap().push(url.to_string());
        Ok(Response {
            status: 200,
            headers: BTreeMap::new(),
            body: Vec::new(),
        })
    }
}

#[tokio::test]
async fn i1146_a_set_of_backends_sends_the_put_through_a_backend_plane() {
    let seen = Recorder::default();
    let plane = seen.clone();
    let factory = move |_d: ham_core::backends::BackendDef| -> ham::backends::BoxBuild<Recorder> {
        let p = plane.clone();
        Box::pin(async move { Ok(p) })
    };
    let defs = ["work", "home"]
        .iter()
        .map(|alias| ham_core::backends::BackendDef {
            alias: (*alias).into(),
            api_endpoint: Some(format!("https://{alias}.example/direct")),
            region: None,
            aws_profile: Some((*alias).into()),
            customer_content: false,
        })
        .collect();
    let set = ham::backends::Backends::connect(defs, Some("work".into()), factory)
        .await
        .unwrap();
    let r = set
        .put_file(URL, &BTreeMap::new(), Path::new("launch.tgz"))
        .await
        .unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(seen.0.lock().unwrap().clone(), vec![URL.to_string()]);
}

// The check of issue 1146 (M1): a retry or a resume answered with a file to upload (a 202 with `upload`) started nothing, because the new run
// waits for files ham uploaded for the earlier run. The answer is an error with the stage's 202 and the code `uploads-not-carried`, its words
// name both runs, and nothing is uploaded.
const SOURCE: &str = "01K6A0000000000000000000R2";

fn not_carried(e: ApiError) -> String {
    match e {
        ApiError::Http { status, error } => {
            assert_eq!(
                (status, error.code.as_str()),
                (202, "uploads-not-carried"),
                "TRIGGER PRESENT: the answer waits for a file"
            );
            error.message
        }
        other => panic!("not an answer of the stage: {other}"),
    }
}

#[tokio::test]
async fn i1146_a_retry_answered_with_a_file_to_upload_is_no_start() {
    let stage = Stage::with(vec![waiting("launch.tgz")], vec![]);
    let api = Api::new(stage.clone()).with_retry(quick());
    let m = not_carried(api.retry_run(SOURCE).await.unwrap_err());
    assert!(
        m.contains(SOURCE)
            && m.contains(RUN)
            && m.contains("start a new run with the same --attach"),
        "{m}"
    );
    assert!(
        stage.put_calls.lock().unwrap().is_empty(),
        "nothing is uploaded"
    );
    assert_eq!(stage.starts.lock().unwrap().len(), 1, "one call");
}

#[tokio::test]
async fn i1146_a_resume_answered_with_a_file_to_upload_is_no_start() {
    let stage = Stage::with(vec![waiting("launch.tgz")], vec![]);
    let api = Api::new(stage.clone()).with_retry(quick());
    let m = not_carried(api.resume_run(SOURCE).await.unwrap_err());
    assert!(
        m.contains(RUN) && m.contains(&format!("ham continue {SOURCE}")),
        "{m}"
    );
    assert!(
        stage.put_calls.lock().unwrap().is_empty(),
        "nothing is uploaded"
    );
    assert_eq!(stage.starts.lock().unwrap().len(), 1, "one call");
}

#[tokio::test]
async fn i1146_a_retry_and_a_resume_that_start_still_return_the_new_run() {
    let stage = Stage::with(vec![started(), started()], vec![]);
    let api = Api::new(stage.clone()).with_retry(quick());
    assert_eq!(api.retry_run(SOURCE).await.unwrap().run_id, RUN);
    assert_eq!(api.resume_run(SOURCE).await.unwrap().run_id, RUN);
}

// Issue 1157, point 6: a stage that predates `keepUploads` keeps every uploaded file until its teardown, which is what --keep-uploads
// asks for, so a start it refuses for that member alone is sent again without it, and the files are uploaded as before.
#[tokio::test]
async fn i1157_a_stage_that_predates_keep_uploads_gets_the_start_again_without_the_member() {
    let (_dir, up) = file("older-keep", b"launch data");
    let stage = Stage::with(
        vec![
            (
                400,
                json!({"code": "bad-request", "message": "StartDirectRunRequest: unknown field `keepUploads`, expected one of ..."}),
            ),
            waiting("launch.tgz"),
            started(),
        ],
        vec![(200, "")],
    );
    let api = Api::new(stage.clone()).with_retry(quick());
    let mut v = serde_json::to_value(request(&up)).unwrap();
    v["keepUploads"] = json!(true);
    let req: StartDirectRunRequest = serde_json::from_value(v).unwrap();
    let s = start_direct_with_files(&api, &req, "n1", None, std::slice::from_ref(&up))
        .await
        .unwrap();
    assert_eq!(s.run_id, RUN);
    let starts = stage.starts.lock().unwrap().clone();
    assert_eq!(
        starts.len(),
        3,
        "the refused start, then the start without the member until 201"
    );
    let first: Value = serde_json::from_slice(&starts[0].1).unwrap();
    assert_eq!(first["keepUploads"], json!(true));
    for later in &starts[1..] {
        let body: Value = serde_json::from_slice(&later.1).unwrap();
        assert!(body.get("keepUploads").is_none(), "{body}");
        assert_eq!(body["uploads"], first["uploads"]);
    }
    assert_eq!(key_of(&starts[0].0), key_of(&starts[1].0), "the same key");
    assert_eq!(
        stage.put_calls.lock().unwrap().len(),
        1,
        "the file is uploaded once"
    );
}

#[tokio::test]
async fn i1157_a_start_without_keep_uploads_refused_for_another_member_is_not_sent_again() {
    let (_dir, up) = file("older-other", b"launch data");
    let stage = Stage::with(
        vec![(
            400,
            json!({"code": "bad-request", "message": "StartDirectRunRequest: unknown field `keepUploads`, expected one of ..."}),
        )],
        vec![],
    );
    let api = Api::new(stage.clone()).with_retry(quick());
    let e = start_direct_with_files(&api, &request(&up), "n1", None, std::slice::from_ref(&up))
        .await
        .unwrap_err();
    assert!(matches!(&e, ApiError::Http { status: 400, .. }), "{e:?}");
    assert_eq!(
        stage.starts.lock().unwrap().len(),
        1,
        "a request without the member is never sent again"
    );
}

/// Issue 1525: a bucket that throttles every PUT is named, instead of a stage that waits.
#[tokio::test]
async fn i1525_an_upload_throttled_to_the_end_names_s3() {
    let (dir, up) = file("slow", b"launch data");
    let slow = (503, "<Error><Code>SlowDown</Code></Error>");
    let stage = Stage::with(vec![waiting("launch.tgz"); 4], vec![slow; 3]);
    let api = Api::new(stage.clone()).with_retry(quick());
    let up = std::slice::from_ref(&up);
    let e = start_direct_with_files(&api, &request(&up[0]), "n1", None, up)
        .await
        .unwrap_err()
        .to_string();
    let said = "S3 asked to slow down (too many requests at once); wait a minute, then try again";
    assert!(e.contains(said) && e.contains("launch.tgz"), "{e}");
    let _ = std::fs::remove_dir_all(dir);
}

/// Issue 1525: a throttle that passed is not what a later wait of the stage is told with.
#[tokio::test]
async fn i1525_a_throttle_that_passed_is_not_told() {
    let (dir, up) = file("passed", b"launch data");
    let slow = (503, "<Error><Code>SlowDown</Code></Error>");
    let puts = vec![slow, (200, ""), (200, "")];
    let stage = Stage::with(vec![waiting("launch.tgz"); 4], puts);
    let api = Api::new(stage.clone()).with_retry(quick());
    let up = std::slice::from_ref(&up);
    let e = start_direct_with_files(&api, &request(&up[0]), "n1", None, up)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("3 times; start the run again"), "{e}");
    let _ = std::fs::remove_dir_all(dir);
}
