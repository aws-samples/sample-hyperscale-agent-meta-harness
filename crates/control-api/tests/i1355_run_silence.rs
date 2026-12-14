//! Issue 1355: `POST /v1/direct/runs` with a run's own silence limit (protocol 1.88.0): `providerSilenceS`, the seconds Cline may go
//! without output before the harness cancels the prompt, from the user's `run.silence_minutes` or `--silence-minutes`. A value outside
//! 60 to 3,600 is a 400 that names the member, the range and what leaving it out means, before anything is written. A good value is
//! stored as sent, so run-session reads exactly what the user set; a request without the member stores none.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use harness_protocol::store::s3;
use serde_json::{Value, json};

fn body(extra: Value) -> Value {
    let mut b = json!({
        "prompt": "Add percent_change(a, b) with tests",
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

fn untouched(w: &World) {
    assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
    assert!(w.idem.lock().unwrap().is_empty(), "no claim was written");
    assert!(w.started.lock().unwrap().is_empty(), "no execution started");
    assert_eq!(w.count("blob_put"), 0, "no blob was written");
}

/// The stored start request of the run, as JSON.
fn stored(w: &World, run_id: &str) -> Value {
    let g = w.objects.lock().unwrap();
    serde_json::from_slice(&g[&s3::request_key(run_id)]).unwrap()
}

#[tokio::test]
async fn i1355_a_limit_inside_the_range_is_stored_as_sent() {
    for s in [60u32, 900, 3_600] {
        let w = World::new();
        let (status, v) = start(&w, "k-1", &body(json!({"providerSilenceS": s}))).await;
        assert_eq!(status, 201, "{s}: {v}");
        let kept = stored(&w, v["runId"].as_str().unwrap());
        assert_eq!(kept["providerSilenceS"], json!(s), "{kept}");
    }
}

#[tokio::test]
async fn i1355_a_request_without_the_member_stores_none() {
    let w = World::new();
    let (status, v) = start(&w, "k-2", &body(json!({}))).await;
    assert_eq!(status, 201, "{v}");
    let kept = stored(&w, v["runId"].as_str().unwrap());
    assert!(kept.get("providerSilenceS").is_none(), "{kept}");
}

#[tokio::test]
async fn i1355_a_limit_outside_the_range_is_refused_with_one_sentence_and_nothing_is_written() {
    for s in [0u32, 59, 3_601] {
        let w = World::new();
        let (status, v) = start(&w, "k-3", &body(json!({"providerSilenceS": s}))).await;
        assert_eq!(status, 400, "{s}: {v}");
        assert_eq!(v["code"], "bad-request", "{s}: {v}");
        let message = v["message"].as_str().unwrap();
        assert!(
            message.starts_with(&format!(
                "providerSilenceS is {s} seconds; it must be 60 to 3600"
            )) && message.contains("leaving it out means the stage's value"),
            "{s}: {message}"
        );
        untouched(&w);
    }
}
