//! `POST /v1/direct/runs` and what it stores of the `memoryGuard` member. The guard is on with its defaults unless the
//! request says otherwise. What a request says that is the default (`enabled: true`, the default floor, the default interval) is
//! stored as no member, so the stored request of a default run is the one of the protocol version before, which a worker image
//! that predates the member reads. What differs from the default is stored as sent.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use harness_protocol::store::s3;
use serde_json::{Value, json};

async fn stored_text(member: Value) -> String {
    let w = World::new();
    let body = json!({
        "prompt": "Add percent_change(a, b) with tests",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": [],
        "memoryGuard": member
    });
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &body.to_string());
    r.headers.insert("idempotency-key".into(), "k-1".into());
    let out = control_api::handler::handle(r, &deps(&w)).await;
    assert_eq!(out.status, 201, "{}", out.body);
    let v: Value = serde_json::from_str(&out.body).unwrap();
    let g = w.objects.lock().unwrap();
    String::from_utf8_lossy(&g[&s3::request_key(v["runId"].as_str().unwrap())]).to_string()
}

#[tokio::test]
async fn b1034_the_defaults_said_out_loud_are_stored_as_no_member() {
    for member in [
        json!({}),
        json!({"enabled": true}),
        json!({"floorMib": 1024}),
        json!({"intervalMs": 100}),
        json!({"enabled": true, "floorMib": 1024, "intervalMs": 100}),
    ] {
        let text = stored_text(member.clone()).await;
        assert!(!text.contains("memoryGuard"), "{member}: {text}");
    }
}

#[tokio::test]
async fn b1034_what_differs_from_the_default_is_stored_and_the_rest_is_not() {
    for (member, kept) in [
        (
            json!({"enabled": false}),
            "\"memoryGuard\":{\"enabled\":false}",
        ),
        (
            json!({"enabled": true, "floorMib": 512}),
            "\"memoryGuard\":{\"floorMib\":512}",
        ),
        (
            json!({"floorMib": 1024, "intervalMs": 250}),
            "\"memoryGuard\":{\"intervalMs\":250}",
        ),
        (
            json!({"enabled": false, "floorMib": 128, "intervalMs": 500}),
            "\"memoryGuard\":{\"enabled\":false,\"floorMib\":128,\"intervalMs\":500}",
        ),
        // A number at its default is not stored, also beside the switch.
        (
            json!({"enabled": false, "floorMib": 1024}),
            "\"memoryGuard\":{\"enabled\":false}",
        ),
    ] {
        let text = stored_text(member.clone()).await;
        assert!(text.contains(kept), "{member}: {text}");
    }
}
