//! Issue 470: `POST /v1/direct/runs` with the switch of the repair attempt (`secretRepair`, protocol 1.81.0, from the user's
//! `run.secret_repair`). `false` is stored as sent, so the run machine's `plan-repair` reads it and starts no repair session; `true` is
//! the default said out loud and is stored as no member, so the stored request of a default run is byte for byte the one of protocol
//! 1.80.0.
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

fn stored_bytes(w: &World, run_id: &str) -> Vec<u8> {
    w.objects.lock().unwrap()[&s3::request_key(run_id)].clone()
}

#[tokio::test]
async fn b458_off_is_stored_as_sent_and_on_is_stored_as_no_member() {
    let w = World::new();
    let (status, off) = start(&w, "k-1", &body(json!({"secretRepair": false}))).await;
    assert_eq!(status, 201, "{off}");
    let kept: Value =
        serde_json::from_slice(&stored_bytes(&w, off["runId"].as_str().unwrap())).unwrap();
    assert_eq!(kept["secretRepair"], json!(false), "{kept}");
    let (status, plain) = start(&w, "k-2", &body(json!({}))).await;
    assert_eq!(status, 201, "{plain}");
    let (status, said) = start(&w, "k-3", &body(json!({"secretRepair": true}))).await;
    assert_eq!(status, 201, "{said}");
    let a = stored_bytes(&w, plain["runId"].as_str().unwrap());
    let b = stored_bytes(&w, said["runId"].as_str().unwrap());
    assert_eq!(
        a, b,
        "`true` is the default: the stored request is the default one"
    );
    assert!(!String::from_utf8(b).unwrap().contains("secretRepair"));
    // A value that is no boolean is refused before anything is written.
    let (status, v) = start(&w, "k-4", &body(json!({"secretRepair": "off"}))).await;
    assert_eq!(status, 400, "{v}");
}
