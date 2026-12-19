//! Issue 1399 (protocol 1.90.0): every Run item control-api creates holds `startInputs`, the inputs of its start request that a follow-up
//! keeps: the `readRepos` as the request named them, the file names of its `attachments` (then of its `uploads`) and its `compute`. A start
//! without any stores `{}`, so an absent member means a run stored before 1.90.0. `GET /v1/runs/{id}` names it in the summary as the item
//! holds it, and an item without the member gives a summary without it. A retry is created from its own request through the same path.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, get, request};
use harness_protocol::direct::Attachment;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

const HARNESS: &str = "cc:hamh-e2e-harness";
const DATA: &str = "cc:hamh-e2e-data";

fn body(extra: Value) -> Value {
    let mut b = json!({
        "prompt": "Run the evaluation and write the report",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": []
    });
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    b
}

fn full() -> Value {
    body(json!({
        "readRepos": [{"repo": HARNESS, "ref": "eval"}, {"repo": DATA}],
        "attachments": [serde_json::to_value(Attachment::new("brief.md", "Score each case.\n")).unwrap()],
        "compute": {"mode": "instances"}
    }))
}

fn world() -> World {
    let w = World::new();
    w.allow(HARNESS);
    w.allow(DATA);
    w.instances.store(true, Ordering::SeqCst);
    w
}

async fn post(w: &World, path: &str, key: &str, b: &Value) -> (u16, Value) {
    let mut r = request(ME, "POST", path, &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

fn item_inputs(w: &World, run_id: &str) -> Value {
    serde_json::to_value(&w.runs.lock().unwrap()[run_id])
        .unwrap()
        .get("startInputs")
        .cloned()
        .unwrap_or(Value::Null)
}

fn expected() -> Value {
    json!({
        "readRepos": [{"repo": HARNESS, "ref": "eval"}, {"repo": DATA}],
        "attachments": ["brief.md"],
        "compute": {"mode": "instances"}
    })
}

#[tokio::test]
async fn i1399_a_start_stores_its_inputs_on_the_run_and_the_read_of_the_run_names_them() {
    let w = world();
    let (status, v) = post(&w, "/v1/direct/runs", "k-full", &full()).await;
    assert_eq!(status, 201, "{v}");
    let run_id = v["runId"].as_str().unwrap().to_string();
    assert_eq!(item_inputs(&w, &run_id), expected());
    let (status, one) = get(&w, ME, &format!("/v1/runs/{run_id}"), &[]).await;
    assert_eq!(status, 200, "{one}");
    assert_eq!(one["summary"]["startInputs"], expected(), "{one}");
    let text = one.to_string();
    assert!(!text.contains("Score each case"), "no content: {text}");
}

#[tokio::test]
async fn i1399_a_start_without_any_stores_the_empty_object() {
    let w = world();
    let (status, v) = post(&w, "/v1/direct/runs", "k-none", &body(json!({}))).await;
    assert_eq!(status, 201, "{v}");
    let run_id = v["runId"].as_str().unwrap().to_string();
    assert_eq!(item_inputs(&w, &run_id), json!({}));
    let (_, one) = get(&w, ME, &format!("/v1/runs/{run_id}"), &[]).await;
    assert_eq!(one["summary"]["startInputs"], json!({}), "{one}");
}

#[tokio::test]
async fn i1399_an_item_without_the_member_gives_a_summary_without_it() {
    let w = world();
    let (status, v) = post(&w, "/v1/direct/runs", "k-old", &full()).await;
    assert_eq!(status, 201, "{v}");
    let run_id = v["runId"].as_str().unwrap().to_string();
    // The item as a stage of 1.89.0 wrote it.
    w.runs
        .lock()
        .unwrap()
        .get_mut(&run_id)
        .unwrap()
        .start_inputs = None;
    let (status, one) = get(&w, ME, &format!("/v1/runs/{run_id}"), &[]).await;
    assert_eq!(status, 200, "{one}");
    assert!(one["summary"].get("startInputs").is_none(), "{one}");
}

#[tokio::test]
async fn i1399_a_retry_is_created_with_the_inputs_of_its_own_request() {
    let w = world();
    let (status, v) = post(&w, "/v1/direct/runs", "k-blocked", &full()).await;
    assert_eq!(status, 201, "{v}");
    let id = v["runId"].as_str().unwrap().to_string();
    w.runs.lock().unwrap().get_mut(&id).unwrap().status =
        serde_json::from_value(json!("blocked")).unwrap();
    let (status, v) = post(
        &w,
        &format!("/v1/runs/{id}/retry"),
        &format!("retry-{id}"),
        &json!({}),
    )
    .await;
    assert_eq!(status, 201, "{v}");
    let new = v["runId"].as_str().unwrap().to_string();
    assert_ne!(new, id);
    assert_eq!(item_inputs(&w, &new), expected());
}
