//! `POST /v1/direct/runs` with the `uploads` member (issue 1146, protocol 1.74.0): files of the user's own that do not fit in one request.
//!
//! The stage writes the run and starts it only when every listed file is under the run's own input with its size. Until then it answers `202`
//! with the one file it waits for (the first missing one, in the order of the request) and a presigned PUT whose signed headers fix the length,
//! the SHA-256 and that the object is new; the client PUTs it and sends the same start again with the same key. A list the one check refuses is
//! a `400 invalid-attachments` before anything is written. A request without the member never lists the bucket.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use control_api::aws::S3Blobs;
use control_api::handler::Blobs;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::goal::{GoalStatus, ResumeMode};
use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::time::Duration;

/// The SHA-256 of the seven bytes `launch!`.
const SHA: &str = "304ee9ca05b8865f152893529c76c724d8fc06e3e5b8fb3403ad85e285663efd";

fn body(uploads: Option<Value>) -> Value {
    let mut b = json!({
        "prompt": "Add percent_change(a, b) with tests",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": []
    });
    if let Some(u) = uploads {
        b["uploads"] = u;
    }
    b
}

fn one(name: &str, size: u64) -> Value {
    json!({"name": name, "size": size, "sha256": SHA})
}

async fn start(w: &World, key: &str, b: &Value) -> (u16, Value) {
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

fn put_object(w: &World, key: &str, size: usize) {
    w.objects
        .lock()
        .unwrap()
        .insert(key.into(), vec![b'x'; size]);
}

fn lists(w: &World) -> usize {
    w.calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.starts_with("list "))
        .count()
}

#[tokio::test]
async fn i1146_a_missing_file_gets_a_202_with_one_presigned_put_and_no_execution() {
    let w = World::default();
    let (status, v) = start(&w, "k1", &body(Some(json!([one("launch.tgz", 7)])))).await;
    assert_eq!(status, 202, "{v}");
    let run = v["runId"].as_str().unwrap().to_string();
    assert_eq!(v["upload"]["name"], "launch.tgz");
    assert!(
        v["upload"]["url"]
            .as_str()
            .unwrap()
            .contains("input/upload/launch.tgz"),
        "{v}"
    );
    assert!(
        w.started.lock().unwrap().is_empty(),
        "no execution starts while a file is missing"
    );
    assert_eq!(w.runs.lock().unwrap().len(), 1, "the run is written");
    let puts = w.presigned_puts.lock().unwrap().clone();
    assert_eq!(
        puts,
        vec![(
            s3::upload_key(&run, "launch.tgz"),
            7,
            "ME7pygW4hl8VKJNSnHbHJNj8BuPluPs0A62F4oVmPv0=".to_string(),
            Duration::from_secs(900)
        )]
    );
    // The stored request carries the list, so the worker knows what to read and check.
    let stored = w
        .objects
        .lock()
        .unwrap()
        .get(&s3::request_key(&run))
        .cloned()
        .unwrap();
    let stored: StartDirectRunRequest = serde_json::from_slice(&stored).unwrap();
    assert_eq!(stored.uploads.len(), 1);
}

#[tokio::test]
async fn i1146_the_same_start_after_the_put_starts_the_run_with_a_201() {
    let w = World::default();
    let b = body(Some(json!([one("launch.tgz", 7)])));
    let (_, first) = start(&w, "k1", &b).await;
    let run = first["runId"].as_str().unwrap().to_string();
    put_object(&w, &s3::upload_key(&run, "launch.tgz"), 7);
    let (status, v) = start(&w, "k1", &b).await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(v["runId"], run.as_str());
    assert!(v.get("upload").is_none(), "{v}");
    assert_eq!(w.started.lock().unwrap().clone(), vec![run]);
    assert_eq!(w.runs.lock().unwrap().len(), 1, "one run for one key");
}

#[tokio::test]
async fn i1146_the_answer_names_the_first_missing_file_in_the_order_of_the_request() {
    let w = World::default();
    let b = body(Some(json!([
        one("a.tgz", 7),
        one("b.tgz", 7),
        one("c.tgz", 7)
    ])));
    let (_, first) = start(&w, "k1", &b).await;
    assert_eq!(first["upload"]["name"], "a.tgz");
    let run = first["runId"].as_str().unwrap().to_string();
    put_object(&w, &s3::upload_key(&run, "a.tgz"), 7);
    put_object(&w, &s3::upload_key(&run, "c.tgz"), 7);
    let (status, v) = start(&w, "k1", &b).await;
    assert_eq!(
        (status, v["upload"]["name"].as_str()),
        (202, Some("b.tgz")),
        "{v}"
    );
    assert!(w.started.lock().unwrap().is_empty());
}

#[tokio::test]
async fn i1146_an_object_of_another_size_counts_as_missing() {
    let w = World::default();
    let b = body(Some(json!([one("launch.tgz", 7)])));
    let (_, first) = start(&w, "k1", &b).await;
    let run = first["runId"].as_str().unwrap().to_string();
    put_object(&w, &s3::upload_key(&run, "launch.tgz"), 6);
    let (status, v) = start(&w, "k1", &b).await;
    assert_eq!(
        (status, v["upload"]["name"].as_str()),
        (202, Some("launch.tgz")),
        "{v}"
    );
    assert!(w.started.lock().unwrap().is_empty());
}

#[tokio::test]
async fn i1146_a_list_the_check_refuses_is_a_400_before_anything_is_written() {
    for (uploads, attachments) in [
        (json!([one(".env", 7)]), json!([])),
        (json!([one("a.tgz", 5 * 1024 * 1024 * 1024 + 1)]), json!([])),
        (
            json!([{"name": "a.tgz", "size": 7, "sha256": "ABC"}]),
            json!([]),
        ),
        (
            json!([one("Notes.md", 7)]),
            json!([{"name": "notes.md", "size": 1, "sha256": "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb", "content": "a"}]),
        ),
    ] {
        let w = World::default();
        let mut b = body(Some(uploads.clone()));
        b["attachments"] = attachments;
        let (status, v) = start(&w, "k1", &b).await;
        assert_eq!(
            (status, v["code"].as_str()),
            (400, Some("invalid-attachments")),
            "{uploads} {v}"
        );
        assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
        assert!(w.idem.lock().unwrap().is_empty(), "no claim was written");
        assert!(w.presigned_puts.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn i1146_a_request_without_the_member_never_lists_the_bucket() {
    let w = World::default();
    let (status, _) = start(&w, "k1", &body(None)).await;
    assert_eq!(status, 201);
    assert_eq!(lists(&w), 0);
    assert_eq!(w.started.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn i1146_a_held_run_starts_its_hold_once_every_file_is_there() {
    let w = World::default();
    let mut b = body(Some(json!([one("launch.tgz", 7)])));
    // A time 30 days ahead, within the 364 days a stage holds a run.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 30 * 86_400;
    b["startWhen"] = json!({"at": control_api::ids::rfc3339(secs)});
    let (status, first) = start(&w, "k1", &b).await;
    assert_eq!(status, 202, "{first}");
    assert!(
        w.held.lock().unwrap().is_empty(),
        "no hold starts while a file is missing"
    );
    let run = first["runId"].as_str().unwrap().to_string();
    put_object(&w, &s3::upload_key(&run, "launch.tgz"), 7);
    let (status, _) = start(&w, "k1", &b).await;
    assert_eq!(status, 201);
    assert_eq!(w.held.lock().unwrap().len(), 1);
    assert!(w.started.lock().unwrap().is_empty());
}

#[tokio::test]
async fn i1146_a_listing_that_fails_answers_503_and_starts_nothing() {
    let w = World::default();
    w.objects_down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, v) = start(&w, "k1", &body(Some(json!([one("launch.tgz", 7)])))).await;
    assert_eq!(status, 503, "{v}");
    assert!(w.started.lock().unwrap().is_empty());
    assert!(w.presigned_puts.lock().unwrap().is_empty());
}

fn s3_with(creds: aws_sdk_s3::config::Credentials) -> S3Blobs {
    S3Blobs {
        client: aws_sdk_s3::Client::from_conf(
            aws_sdk_s3::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_s3::config::Region::new("us-west-2"))
                .credentials_provider(creds.clone())
                .build(),
        ),
        bucket: "hamh-test-harness-bucket".into(),
        credentials: Some(aws_sdk_s3::config::SharedCredentialsProvider::new(creds)),
        signer: None,
    }
}

fn query_param(url: &str, name: &str) -> Option<String> {
    url.split_once('?')?
        .1
        .split('&')
        .find_map(|kv| kv.strip_prefix(&format!("{name}=")).map(str::to_string))
}

#[tokio::test]
async fn i1146_the_presigned_put_signs_the_length_the_hash_and_that_the_object_is_new() {
    let b = s3_with(aws_sdk_s3::config::Credentials::new(
        "AKIDTESTONLY",
        "test-secret-not-a-key",
        None,
        None,
        "test",
    ));
    let key = "runs/01K6A0000000000000000000S7/input/upload/launch.tgz";
    let hash = "ME7pygW4hl8VKJNSnHbHJNj8BuPluPs0A62F4oVmPv0=";
    let out = b
        .presign_put(key, 496_020_572, hash, None, Duration::from_secs(900))
        .await
        .unwrap();
    assert!(out.url.contains(key), "{}", out.url);
    assert_eq!(
        query_param(&out.url, "X-Amz-Expires").as_deref(),
        Some("900")
    );
    assert_eq!(
        out.headers.get("content-length").map(String::as_str),
        Some("496020572")
    );
    assert_eq!(
        out.headers.get("x-amz-checksum-sha256").map(String::as_str),
        Some(hash)
    );
    assert_eq!(
        out.headers.get("if-none-match").map(String::as_str),
        Some("*")
    );
    let signed = query_param(&out.url, "X-Amz-SignedHeaders").unwrap();
    let signed: Vec<&str> = signed.split("%3B").collect();
    for name in [
        "content-length",
        "host",
        "if-none-match",
        "x-amz-checksum-sha256",
    ] {
        assert!(signed.contains(&name), "{name} is not signed: {signed:?}");
    }
    // The client sends exactly these headers: each one is signed, so S3 refuses a request that changes one, and no header carries a checksum
    // the SDK computed over an empty body.
    for name in out.headers.keys() {
        assert!(
            signed.contains(&name.as_str()),
            "{name} is sent but not signed: {signed:?}"
        );
        assert!(!name.contains("crc"), "{name}");
    }
}

#[tokio::test]
async fn i1146_a_presign_that_fails_answers_503_and_starts_nothing() {
    let w = World::default();
    w.presign_down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, v) = start(&w, "k1", &body(Some(json!([one("launch.tgz", 7)])))).await;
    assert_eq!(status, 503, "{v}");
    assert!(w.started.lock().unwrap().is_empty());
}

#[tokio::test]
async fn i1146_the_listing_reads_every_page_of_the_prefix() {
    let w = World::default();
    let b = body(Some(json!([one("zz.tgz", 7)])));
    let (_, first) = start(&w, "k1", &b).await;
    let run = first["runId"].as_str().unwrap().to_string();
    // More objects than one page holds (1,000), with the listed file after them in key order.
    for i in 0..1001 {
        put_object(&w, &s3::upload_key(&run, &format!("a{i:04}.bin")), 1);
    }
    put_object(&w, &s3::upload_key(&run, "zz.tgz"), 7);
    let (status, v) = start(&w, "k1", &b).await;
    assert_eq!(status, 201, "{v}");
    assert!(lists(&w) >= 3, "two pages and the first look");
}

/// A store that keeps every default of the trait: it cannot presign a PUT.
struct Bare;

impl Blobs for Bare {
    async fn put(
        &self,
        key: &str,
        _body: &[u8],
    ) -> Result<String, control_api::handler::StoreError> {
        Ok(format!("s3://bare/{key}"))
    }
    fn bucket(&self) -> &str {
        "bare"
    }
    async fn presign_get(
        &self,
        _key: &str,
        _ttl: Duration,
    ) -> Result<harness_protocol::api::v1::DownloadUrlResponse, control_api::handler::StoreError>
    {
        Err(control_api::handler::StoreError::Unavailable("bare".into()))
    }
}

#[tokio::test]
async fn i1146_a_store_that_cannot_presign_a_put_says_so() {
    let e = Bare
        .presign_put(
            "runs/x/input/upload/a.tgz",
            7,
            "c2hh",
            None,
            Duration::from_secs(900),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(e, control_api::handler::StoreError::Unavailable(ref why) if why.contains("cannot presign a PUT")),
        "{e:?}"
    );
}

#[tokio::test]
async fn i1146_a_presigned_put_never_claims_to_outlive_its_session_credentials() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let lapse = std::time::UNIX_EPOCH + Duration::from_secs(now + 300);
    let b = s3_with(aws_sdk_s3::config::Credentials::new(
        "AKIDTESTSESSION",
        "test-secret-not-a-key",
        Some("test-session-token".into()),
        Some(lapse),
        "test",
    ));
    let out = b
        .presign_put(
            "runs/01K6A0000000000000000000S7/input/upload/a.tgz",
            7,
            "ME7pygW4hl8VKJNSnHbHJNj8BuPluPs0A62F4oVmPv0=",
            None,
            Duration::from_secs(900),
        )
        .await
        .unwrap();
    assert!(query_param(&out.url, "X-Amz-Security-Token").is_some());
    assert_eq!(out.expires_at, control_api::ids::rfc3339(now + 300));
}

// The retry and the resume of a run whose request listed uploads (the check of issue 1146, M1). Both routes start a NEW run with the stored
// request, and the files were uploaded under the earlier run's id, so the new run would wait for them for ever. The routes refuse such a
// request with 409 `uploads-not-carried` and one sentence, before the claim of the key, so a refused call leaves nothing behind.

/// A run with one upload, started through the real handler: 202, the PUT (a stand-in object), then 201.
async fn started_with_upload(w: &World) -> String {
    let b = body(Some(json!([one("launch.tgz", 7)])));
    let (first, v1) = start(w, "k1", &b).await;
    assert_eq!(first, 202, "{v1}");
    let run = v1["runId"].as_str().unwrap().to_string();
    put_object(w, &s3::upload_key(&run, "launch.tgz"), 7);
    let (second, v2) = start(w, "k1", &b).await;
    assert_eq!(second, 201, "{v2}");
    run
}

async fn post_route(w: &World, path: &str, key: &str) -> (u16, Value) {
    let mut r = request(ME, "POST", path, &[], "{}");
    r.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

/// A stand-in git bundle whose one ref is the delivered head of `run`.
fn delivered(run: &str) -> Vec<u8> {
    let base = "1111111111111111111111111111111111111111";
    let head = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
    let mut b =
        format!("# v2 git bundle\n-{base} base subject\n{head} refs/heads/harness/{run}\n\nPACK")
            .into_bytes();
    b.extend(std::iter::repeat_n(7u8, 3000));
    b
}

/// What a refused call must leave as it was: the executions, the runs, the claims and the presigned PUTs.
fn counts(w: &World) -> (usize, usize, usize, usize) {
    (
        w.started.lock().unwrap().len(),
        w.runs.lock().unwrap().len(),
        w.idem.lock().unwrap().len(),
        w.presigned_puts.lock().unwrap().len(),
    )
}

#[tokio::test]
async fn i1146_a_retry_of_a_blocked_run_with_uploads_is_refused_before_its_claim() {
    let w = World::default();
    let run = started_with_upload(&w).await;
    w.runs.lock().unwrap().get_mut(&run).unwrap().status = GoalStatus::Blocked;
    let before = counts(&w);
    // The same key twice: a refused retry claims nothing, so the second call is refused the same way.
    for _ in 0..2 {
        let (status, v) = post_route(
            &w,
            &format!("/v1/runs/{run}/retry"),
            &format!("retry-{run}"),
        )
        .await;
        assert_eq!(
            (status, v["code"].as_str()),
            (409, Some("uploads-not-carried")),
            "TRIGGER PRESENT: the stored request lists an upload: {v}"
        );
        let m = v["message"].as_str().unwrap();
        assert!(
            m.contains(&run) && m.contains("retry") && m.contains("--attach"),
            "{m}"
        );
        assert!(!m.contains("ham update"), "no update helps here: {m}");
    }
    assert_eq!(counts(&w), before, "no execution, run, claim or PUT more");
}

#[tokio::test]
async fn i1146_a_resume_of_a_paused_run_with_uploads_is_refused_before_its_claim() {
    let w = World::default();
    let run = started_with_upload(&w).await;
    {
        let mut runs = w.runs.lock().unwrap();
        let r = runs.get_mut(&run).unwrap();
        r.status = GoalStatus::Paused;
        r.status_reason = Some("total_time: the run used the total time it was given".to_string());
        r.resume_mode = Some(ResumeMode::FollowUp);
        r.slice = Some(3);
    }
    w.put_object(&s3::verified_bundle_key(&run), delivered(&run));
    let before = counts(&w);
    for _ in 0..2 {
        let (status, v) = post_route(
            &w,
            &format!("/v1/runs/{run}/resume"),
            &format!("resume-{run}"),
        )
        .await;
        assert_eq!(
            (status, v["code"].as_str()),
            (409, Some("uploads-not-carried")),
            "TRIGGER PRESENT: the stored request lists an upload: {v}"
        );
        let m = v["message"].as_str().unwrap();
        assert!(
            m.contains(&run) && m.contains("ham continue") && m.contains("--attach"),
            "{m}"
        );
    }
    assert_eq!(counts(&w), before, "no execution, run, claim or PUT more");
}

#[tokio::test]
async fn i1146_a_run_with_uploads_is_still_refused_for_its_status_first() {
    let w = World::default();
    let run = started_with_upload(&w).await;
    let (status, v) = post_route(
        &w,
        &format!("/v1/runs/{run}/retry"),
        &format!("retry-{run}"),
    )
    .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some("run-active")),
        "{v}"
    );
    let (status, v) = post_route(
        &w,
        &format!("/v1/runs/{run}/resume"),
        &format!("resume-{run}"),
    )
    .await;
    assert_eq!(status, 409, "{v}");
    assert_ne!(v["code"].as_str(), Some("uploads-not-carried"), "{v}");
}

// Issue 1157, point 3: the run's row and its detail name how many files it was started with that ham uploaded, so a client can tell
// that a retry or a resume of it is refused before it asks.
#[tokio::test]
async fn i1157_a_run_started_with_uploads_says_so_in_its_row_and_its_detail() {
    let w = World::default();
    let run = started_with_upload(&w).await;
    let (status, detail) = chat_support::get(&w, ME, &format!("/v1/runs/{run}"), &[]).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["summary"]["uploads"], json!(1), "{detail}");
    let (status, list) = chat_support::get(&w, ME, "/v1/runs", &[]).await;
    assert_eq!(status, 200, "{list}");
    let row = list["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["runId"] == run.as_str())
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(row["uploads"], json!(1), "{list}");
}

#[tokio::test]
async fn i1157_a_run_started_without_uploads_has_no_such_member() {
    let w = World::default();
    let (status, v) = start(&w, "k1", &body(None)).await;
    assert_eq!(status, 201, "{v}");
    let run = v["runId"].as_str().unwrap().to_string();
    let (status, detail) = chat_support::get(&w, ME, &format!("/v1/runs/{run}"), &[]).await;
    assert_eq!(status, 200, "{detail}");
    assert!(detail["summary"].get("uploads").is_none(), "{detail}");
}
