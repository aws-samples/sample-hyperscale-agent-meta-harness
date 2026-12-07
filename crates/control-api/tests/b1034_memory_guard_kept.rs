//! A run that `POST /v1/runs/{runId}/retry` or `POST /v1/runs/{runId}/resume` starts keeps the settings of the memory
//! guard of the run it comes from. Both routes start from the stored request of that run (`runs/<id>/input/request.json`), which
//! holds what differs from the defaults (`b1034_memory_guard_stored.rs`). The stand-in behind `Store`, `Blobs` and `Execution` is
//! the one the other chat-client routes use; the handlers are the real ones.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use harness_protocol::goal::ResumeMode;
use harness_protocol::store::s3;
use serde_json::{Value, json};

const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const BASE: &str = "1111111111111111111111111111111111111111";

fn bundle(head: &str, run: &str) -> Vec<u8> {
    let mut b =
        format!("# v2 git bundle\n-{BASE} base subject\n{head} refs/heads/harness/{run}\n\nPACK")
            .into_bytes();
    b.extend(std::iter::repeat_n(7u8, 3000));
    b
}

/// A start request with the member `memoryGuard` as given, or without it.
fn body(member: Option<&Value>) -> Value {
    let mut b = json!({
        "prompt": "Add percent_change(a, b) with tests",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": [],
        "inputWaitS": 1800
    });
    if let Some(member) = member {
        b["memoryGuard"] = member.clone();
    }
    b
}

async fn post(w: &World, path: &str, key: &str, body: &str) -> (u16, Value) {
    let mut r = request(ME, "POST", path, &[], body);
    r.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

/// A run started through the real handler, so its request was stored by the real code.
async fn start(w: &World, member: Option<&Value>) -> String {
    let (status, v) = post(w, "/v1/direct/runs", "k-1", &body(member).to_string()).await;
    assert_eq!(status, 201, "{v}");
    v["runId"].as_str().unwrap().to_string()
}

/// The member `memoryGuard` of the stored request of `run`: `Null` when the request holds none.
fn stored_member(w: &World, run: &str) -> Value {
    let g = w.objects.lock().unwrap();
    let request: Value = serde_json::from_slice(&g[&s3::request_key(run)]).unwrap();
    request["memoryGuard"].clone()
}

/// What a run is started with, and what its stored request holds of it: only what differs from the defaults.
fn cases() -> Vec<(Option<Value>, Value)> {
    vec![
        (None, Value::Null),
        (
            Some(json!({"enabled": true, "floorMib": 1024})),
            Value::Null,
        ),
        (Some(json!({"enabled": false})), json!({"enabled": false})),
        (
            Some(json!({"floorMib": 512, "intervalMs": 250})),
            json!({"floorMib": 512, "intervalMs": 250}),
        ),
        (
            Some(json!({"enabled": false, "floorMib": 128, "intervalMs": 500})),
            json!({"enabled": false, "floorMib": 128, "intervalMs": 500}),
        ),
    ]
}

#[tokio::test]
async fn b1034_a_retry_keeps_the_memory_guard_settings_of_the_blocked_run() {
    for (member, kept) in cases() {
        let w = World::new();
        let id = start(&w, member.as_ref()).await;
        assert_eq!(stored_member(&w, &id), kept, "the first run: {member:?}");
        w.runs.lock().unwrap().get_mut(&id).unwrap().status =
            serde_json::from_value(json!("blocked")).unwrap();
        let (status, v) = post(
            &w,
            &format!("/v1/runs/{id}/retry"),
            &format!("retry-{id}"),
            "{}",
        )
        .await;
        assert_eq!(status, 201, "{v}");
        let new = v["runId"].as_str().unwrap();
        assert_ne!(new, id);
        assert_eq!(
            stored_member(&w, new),
            kept,
            "the run a retry starts: {member:?}"
        );
    }
}

#[tokio::test]
async fn b1034_a_resume_keeps_the_memory_guard_settings_of_the_stopped_run() {
    for (member, kept) in cases() {
        let w = World::new();
        let id = start(&w, member.as_ref()).await;
        {
            let mut runs = w.runs.lock().unwrap();
            let run = runs.get_mut(&id).unwrap();
            run.status = serde_json::from_value(json!("paused")).unwrap();
            run.status_reason =
                Some("total_time: the run used the total time it was given".to_string());
            run.resume_mode = Some(ResumeMode::FollowUp);
            run.slice = Some(3);
        }
        w.put_object(&s3::verified_bundle_key(&id), bundle(HEAD, &id));
        let (status, v) = post(
            &w,
            &format!("/v1/runs/{id}/resume"),
            &format!("resume-{id}"),
            "{}",
        )
        .await;
        assert_eq!(status, 201, "{v}");
        let new = v["runId"].as_str().unwrap();
        assert_ne!(new, id);
        assert_eq!(
            stored_member(&w, new),
            kept,
            "the run a resume starts: {member:?}"
        );
    }
}
