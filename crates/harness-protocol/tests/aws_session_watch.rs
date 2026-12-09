//! Issue 1245 (protocol 1.82.0): the wire of a session watch. A start request may name a session (`watchSession`); the summary of a run
//! carries the session and the acknowledged transition ids (`watchSession`, `watchAcks`), both left out for a run without a session; the
//! route `POST /v1/runs/{runId}/watch/ack` (`ackWatchTransition`) records one acknowledgment. A request without the member is byte for byte
//! the request of 1.81.0.
#![allow(clippy::unwrap_used)]

use harness_protocol::api::V1_ROUTES;
use harness_protocol::api::v1::{RunSummary, StartDirectRunRequest};
use serde_json::{Value, json};

fn request(extra: Value) -> Value {
    let mut b = json!({
        "prompt": "Add percent_change", "target": {"mode": "s3-only"},
        "model": "global.anthropic.claude-sonnet-5-5", "rules": []
    });
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    b
}

fn summary(extra: Value) -> Value {
    let mut s = json!({
        "runId": "01K5ZQ4T8M3N6P7R9S0V1W2X3Y", "status": "active", "phase": "planning",
        "target": {"mode": "s3-only"}, "createdAt": "2026-12-09T09:00:00Z",
        "ownerPrincipalArn": "caller"
    });
    for (k, v) in extra.as_object().unwrap() {
        s[k] = v.clone();
    }
    s
}

#[test]
fn i1245_a_start_request_takes_a_session_and_one_without_it_is_unchanged() {
    let with = request(json!({"watchSession": "s1"}));
    let parsed: StartDirectRunRequest = serde_json::from_value(with.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&parsed).unwrap()["watchSession"],
        json!("s1")
    );
    let plain = request(json!({}));
    let parsed: StartDirectRunRequest = serde_json::from_value(plain.clone()).unwrap();
    let text = serde_json::to_string(&parsed).unwrap();
    assert!(!text.contains("watchSession"), "{text}");
}

#[test]
fn i1245_a_summary_carries_the_session_and_its_acks_and_leaves_both_out_without_a_session() {
    let ids = json!(["01M5A2R7K3000000000000000A", "01M5A2R7K3000000000000000B"]);
    let with: RunSummary =
        serde_json::from_value(summary(json!({"watchSession": "s1", "watchAcks": ids}))).unwrap();
    let back = serde_json::to_value(&with).unwrap();
    assert_eq!(back["watchSession"], json!("s1"), "{back}");
    assert_eq!(back["watchAcks"], ids, "{back}");
    let plain: RunSummary = serde_json::from_value(summary(json!({}))).unwrap();
    let back = serde_json::to_value(&plain).unwrap();
    assert!(
        back.get("watchSession").is_none() && back.get("watchAcks").is_none(),
        "{back}"
    );
}

#[test]
fn i1245_the_ack_route_is_in_the_route_table() {
    let route = V1_ROUTES
        .iter()
        .find(|r| r.path == "/v1/runs/{runId}/watch/ack")
        .expect("the ack route is listed");
    assert_eq!(route.method, "POST");
    assert_eq!(route.operation_id, "ackWatchTransition");
    let doc = harness_protocol::export::all_schemas()
        .into_iter()
        .find(|(n, _)| *n == "openapi-v1.json")
        .unwrap()
        .1;
    let op = &doc["paths"]["/v1/runs/{runId}/watch/ack"]["post"];
    assert_eq!(op["operationId"], json!("ackWatchTransition"), "{op}");
    let text = op.to_string();
    assert!(text.contains("requestBody"), "{text}");
}
