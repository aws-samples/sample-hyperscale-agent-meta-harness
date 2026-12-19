//! Issue 616: `POST /v1/direct/runs` with a run's own command window (protocol 1.90.0): `commandWindowS`, how far back the evidence that a
//! command is running reaches, from the user's `run.command_window_minutes`. 0 judges each interval alone; otherwise 5 to 86,400 seconds. A
//! value outside that is a 422 in one sentence that names the member and the range, before anything is written. A good value is stored as
//! sent, so the worker reads exactly what the user set; a request without the member stores none.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use harness_protocol::store::s3;
use serde_json::{Value, json};

fn body(extra: Value) -> Value {
    let mut b = json!({
        "prompt": "Run the slow suite and fix what fails",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": []
    });
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    b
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

fn stored(w: &World, run_id: &str) -> Value {
    let g = w.objects.lock().unwrap();
    serde_json::from_slice(&g[&s3::request_key(run_id)]).unwrap()
}

#[tokio::test]
async fn i616_a_window_inside_the_range_is_stored_as_sent() {
    for s in [0u32, 5, 1_800, 14_400, 86_400] {
        let w = World::new();
        let (status, v) = start(&w, "k-1", &body(json!({"commandWindowS": s}))).await;
        assert_eq!(status, 201, "{s}: {v}");
        let kept = stored(&w, v["runId"].as_str().unwrap());
        assert_eq!(kept["commandWindowS"], json!(s), "{kept}");
    }
}

#[tokio::test]
async fn i616_a_request_without_the_member_stores_none() {
    let w = World::new();
    let (status, v) = start(&w, "k-2", &body(json!({}))).await;
    assert_eq!(status, 201, "{v}");
    let kept = stored(&w, v["runId"].as_str().unwrap());
    assert!(kept.get("commandWindowS").is_none(), "{kept}");
}

#[tokio::test]
async fn i616_a_window_outside_the_range_is_a_422_in_one_sentence_and_nothing_is_written() {
    for s in [1u32, 4, 86_401] {
        let w = World::new();
        let (status, v) = start(&w, "k-3", &body(json!({"commandWindowS": s}))).await;
        assert_eq!(status, 422, "{s}: {v}");
        assert_eq!(v["code"], "invalid-command-window", "{s}: {v}");
        let message = v["message"].as_str().unwrap();
        assert!(
            message.starts_with(&format!(
                "commandWindowS is {s} seconds; it must be 0 or 5 to 86400"
            )),
            "{s}: {message}"
        );
        assert!(
            !message.trim_end_matches('.').contains(". "),
            "one sentence: {message}"
        );
        assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
        assert!(w.started.lock().unwrap().is_empty(), "no execution started");
        assert_eq!(w.count("blob_put"), 0, "no blob was written");
    }
}

/// Issue 616, the review of the command window: the bound is the longest command grace, 86,400 s; 86,400 is stored, 86,401 is a 422.
#[tokio::test]
async fn i616_the_window_bound_is_86400_seconds() {
    let w = World::new();
    let (status, v) = start(&w, "k-4", &body(json!({"commandWindowS": 86_400}))).await;
    assert_eq!(status, 201, "{v}");
    let kept = stored(&w, v["runId"].as_str().unwrap());
    assert_eq!(kept["commandWindowS"], json!(86_400), "{kept}");
    let w = World::new();
    let (status, v) = start(&w, "k-5", &body(json!({"commandWindowS": 86_401}))).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], "invalid-command-window", "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .starts_with("commandWindowS is 86401 seconds; it must be 0 or 5 to 86400"),
        "{v}"
    );
    assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
}
