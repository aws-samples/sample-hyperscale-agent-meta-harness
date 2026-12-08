//! Issue 1198 in control-api: `POST /v1/direct/runs` with the switch of the one more try at `high` after a content filter at `xhigh` or `max`
//! (`contentFilterLowerEffort`, from the user's `run.content_filter_lower_effort`). `false` is stored as sent, so the worker reads it in the stored
//! request; `true` is the default said out loud and is stored as no member, so the stored request of a default run is byte for byte the
//! one of the version before. A value that is no boolean is refused before anything is written.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use harness_protocol::store::s3;
use serde_json::{Value, json};

fn body(extra: Value) -> Value {
    let mut b = json!({
        "prompt": "Repair the parser and its tests",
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

fn stored_bytes(w: &World, run_id: &str) -> Vec<u8> {
    w.objects.lock().unwrap()[&s3::request_key(run_id)].clone()
}

#[tokio::test]
async fn i1198_lower_effort_false_is_stored_and_true_is_dropped() {
    let w = World::new();
    let (status, off) = start(&w, "e-1", &body(json!({"contentFilterLowerEffort": false}))).await;
    assert_eq!(status, 201, "{off}");
    let kept: Value =
        serde_json::from_slice(&stored_bytes(&w, off["runId"].as_str().unwrap())).unwrap();
    assert_eq!(kept["contentFilterLowerEffort"], json!(false), "{kept}");
    let (status, plain) = start(&w, "e-2", &body(json!({}))).await;
    assert_eq!(status, 201, "{plain}");
    let (status, said) = start(&w, "e-3", &body(json!({"contentFilterLowerEffort": true}))).await;
    assert_eq!(status, 201, "{said}");
    let a = stored_bytes(&w, plain["runId"].as_str().unwrap());
    let b = stored_bytes(&w, said["runId"].as_str().unwrap());
    assert!(
        serde_json::from_slice::<Value>(&b)
            .unwrap()
            .get("contentFilterLowerEffort")
            .is_none(),
        "`true` is the default and is stored as no member"
    );
    assert_eq!(a, b);
}

#[tokio::test]
async fn i1198_a_switch_that_is_no_boolean_is_refused_and_nothing_is_written() {
    let w = World::new();
    let before = w.objects.lock().unwrap().len();
    let (status, out) = start(&w, "e-9", &body(json!({"contentFilterLowerEffort": "off"}))).await;
    assert_eq!(status, 400, "{out}");
    assert_eq!(w.objects.lock().unwrap().len(), before);
}
