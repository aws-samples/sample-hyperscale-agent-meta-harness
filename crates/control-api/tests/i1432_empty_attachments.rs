//! Issue 1432 (protocol 1.91.0): a zero-byte attachment is valid. control-api calls the one check of `ham` and agentd, so a start with an empty
//! file beside a non-empty one is a 201 that stores both items as sent; `POST /v1/direct/runs/check` answers as for any accepted start; a resume
//! and a retry of such a run start a new run whose stored request holds the empty item unchanged (neither sends files: control-api starts the
//! new run from the stored request). An upload of size 0 waits for its object and starts the run when the empty object is there.
//!
//! The stand-in behind `Store`, `Blobs` and `Execution` is the one the other chat-client routes use; the handlers are the real ones.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::Attachment;
use harness_protocol::goal::ResumeMode;
use harness_protocol::store::s3;
use serde_json::{Value, json};

const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const BASE: &str = "1111111111111111111111111111111111111111";
/// The SHA-256 of no bytes.
const EMPTY_SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn items() -> Vec<Attachment> {
    vec![
        Attachment::new("review-notes.md", "Fix the two findings of the review.\n"),
        Attachment::new("change-since-previous-review.diff", ""),
    ]
}

fn body() -> Value {
    json!({
        "prompt": "Answer the review",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": [],
        "attachments": items()
    })
}

async fn send(w: &World, r: control_api::handler::V1Request) -> (u16, Value) {
    let out = control_api::handler::handle(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

async fn start(w: &World, key: &str, b: &Value) -> (u16, Value) {
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    send(w, r).await
}

async fn follow(w: &World, route: &str, run: &str) -> (u16, Value) {
    let mut r = request(ME, "POST", &format!("/v1/runs/{run}/{route}"), &[], "{}");
    r.headers
        .insert("idempotency-key".into(), format!("{route}-{run}"));
    send(w, r).await
}

fn stored_text(w: &World, run: &str) -> String {
    let g = w.objects.lock().unwrap();
    String::from_utf8(g[&s3::request_key(run)].clone()).unwrap()
}

fn stored(w: &World, run: &str) -> StartDirectRunRequest {
    serde_json::from_str(&stored_text(w, run)).unwrap()
}

fn empty_item_text() -> String {
    format!(
        "{{\"name\":\"change-since-previous-review.diff\",\"sha256\":\"{EMPTY_SHA}\",\"size\":0,\"content\":\"\"}}"
    )
}

#[tokio::test]
async fn i1432_a_start_with_an_empty_file_beside_another_is_201_and_stores_both_as_sent() {
    let w = World::new();
    let (status, v) = start(&w, "k-1", &body()).await;
    assert_eq!(status, 201, "{v}");
    let run = v["runId"].as_str().unwrap();
    assert_eq!(stored(&w, run).attachments, items());
    assert!(
        stored_text(&w, run).contains(&empty_item_text()),
        "{}",
        stored_text(&w, run)
    );
    assert_eq!(*w.started.lock().unwrap(), vec![run.to_string()]);
}

#[tokio::test]
async fn i1432_the_check_of_a_start_with_an_empty_file_answers_as_for_any_accepted_start() {
    let w = World::new();
    let r = request(
        ME,
        "POST",
        "/v1/direct/runs/check",
        &[],
        &body().to_string(),
    );
    let (status, v) = send(&w, r).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["admissible"], json!(true), "{v}");
    assert_eq!(v["reasons"], json!([]), "{v}");
    // The same check without the empty file gives the same answer.
    let w2 = World::new();
    let mut plain = body();
    plain["attachments"] = json!([items()[0].clone()]);
    let r = request(ME, "POST", "/v1/direct/runs/check", &[], &plain.to_string());
    assert_eq!(send(&w2, r).await, (status, v));
    assert!(w.runs.lock().unwrap().is_empty(), "the check writes no run");
}

fn bundle(run: &str) -> Vec<u8> {
    let mut b =
        format!("# v2 git bundle\n-{BASE} base subject\n{HEAD} refs/heads/harness/{run}\n\nPACK")
            .into_bytes();
    b.extend(std::iter::repeat_n(7u8, 3000));
    b
}

#[tokio::test]
async fn i1432_a_resume_of_a_run_with_an_empty_file_stores_the_item_unchanged() {
    let w = World::new();
    let (status, v) = start(&w, "k-1", &body()).await;
    assert_eq!(status, 201, "{v}");
    let id = v["runId"].as_str().unwrap().to_string();
    {
        let mut runs = w.runs.lock().unwrap();
        let run = runs.get_mut(&id).unwrap();
        run.status = serde_json::from_value(json!("paused")).unwrap();
        run.status_reason = Some("total_time: the run used the total time it was given".into());
        run.resume_mode = Some(ResumeMode::FollowUp);
        run.slice = Some(2);
    }
    w.put_object(&s3::verified_bundle_key(&id), bundle(&id));
    let (status, v) = follow(&w, "resume", &id).await;
    assert_eq!(status, 201, "{v}");
    let new = v["runId"].as_str().unwrap();
    assert_ne!(new, id);
    assert_eq!(stored(&w, new).attachments, items());
    assert!(stored_text(&w, new).contains(&empty_item_text()));
}

#[tokio::test]
async fn i1432_a_retry_of_a_blocked_run_with_an_empty_file_stores_the_same_request() {
    let w = World::new();
    let (status, v) = start(&w, "k-1", &body()).await;
    assert_eq!(status, 201, "{v}");
    let id = v["runId"].as_str().unwrap().to_string();
    w.runs.lock().unwrap().get_mut(&id).unwrap().status =
        serde_json::from_value(json!("blocked")).unwrap();
    let (status, v) = follow(&w, "retry", &id).await;
    assert_eq!(status, 201, "{v}");
    let new = v["runId"].as_str().unwrap();
    assert_ne!(new, id);
    assert_eq!(stored_text(&w, new), stored_text(&w, &id));
    assert_eq!(stored(&w, new).attachments, items());
}

#[tokio::test]
async fn i1432_an_upload_of_size_0_waits_for_its_object_and_then_starts() {
    let w = World::new();
    let mut b = json!({"prompt": "Answer the review", "target": {"mode": "s3-only"}, "model": SONNET, "rules": []});
    b["uploads"] = json!([{"name": "empty.tgz", "size": 0, "sha256": EMPTY_SHA}]);
    let (status, v) = start(&w, "k-1", &b).await;
    assert_eq!(status, 202, "{v}");
    let run = v["runId"].as_str().unwrap().to_string();
    assert_eq!(v["upload"]["name"], "empty.tgz", "{v}");
    w.put_object(&s3::upload_key(&run, "empty.tgz"), Vec::new());
    let (status, v) = start(&w, "k-1", &b).await;
    assert_eq!(status, 201, "{v}");
    assert_eq!(v["runId"], json!(run));
    assert_eq!(stored(&w, &run).uploads[0].size, 0);
}
