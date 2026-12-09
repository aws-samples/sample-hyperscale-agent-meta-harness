//! Issues 1130 and 1138 (protocol 1.70.0): the resumes on the chosen route after the engine's own idle timeout, in the start request.
//!
//! One thing changed on the wire: the start request takes the member `idleTimeoutRetries`, a count from 0 to
//! [`MAX_IDLE_TIMEOUT_RETRIES`]. Absent means the worker's default ([`DEFAULT_IDLE_TIMEOUT_RETRIES`]), so a request without the member is
//! byte for byte the request of protocol 1.69.0. [`idle_timeout_retries_ok`] is the one check of the count: a count above the most is
//! refused, never moved to the most.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{
    DEFAULT_IDLE_TIMEOUT_RETRIES, MAX_IDLE_TIMEOUT_RETRIES, idle_timeout_retries_ok,
};
use serde_json::{Value, json};

const AS_1_69_0: &str = "{\"prompt\":\"Return every word in upper case.\",\"target\":{\"mode\":\"s3-only\"},\"model\":\"us.anthropic.claude-sonnet-5-5\",\"rules\":[]}";

fn start(extra: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    let mut v = json!({
        "prompt": "Return every word in upper case.",
        "target": {"mode": "s3-only"},
        "model": "us.anthropic.claude-sonnet-5-5",
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v)
}

fn docs() -> std::collections::BTreeMap<&'static str, Value> {
    harness_protocol::export::all_schemas()
        .into_iter()
        .collect()
}

#[test]
fn i1130_the_protocol_is_1_81_0_in_both_openapi_documents() {
    assert_eq!(PROTOCOL_VERSION, "1.81.0");
    let d = docs();
    assert_eq!(d["openapi-v1.json"]["info"]["version"], "1.81.0");
    assert_eq!(d["openapi-internal.json"]["info"]["version"], "1.81.0");
}

#[test]
fn i1130_a_request_without_the_member_is_the_request_of_1_69_0() {
    let r = start(json!({})).unwrap();
    assert_eq!(r.idle_timeout_retries, None);
    assert_eq!(serde_json::to_string(&r).unwrap(), AS_1_69_0);
}

#[test]
fn i1130_every_count_from_0_to_the_most_round_trips() {
    for n in 0..=MAX_IDLE_TIMEOUT_RETRIES {
        let r = start(json!({"idleTimeoutRetries": n})).unwrap();
        assert_eq!(r.idle_timeout_retries, Some(n));
        let back: Value = serde_json::to_value(&r).unwrap();
        assert_eq!(back["idleTimeoutRetries"], json!(n));
        assert!(idle_timeout_retries_ok(n), "{n}");
    }
}

#[test]
fn i1130_the_check_refuses_a_count_above_the_most_and_the_numbers_are_pinned() {
    assert_eq!(DEFAULT_IDLE_TIMEOUT_RETRIES, 1);
    assert_eq!(MAX_IDLE_TIMEOUT_RETRIES, 6);
    assert!(idle_timeout_retries_ok(DEFAULT_IDLE_TIMEOUT_RETRIES));
    assert!(!idle_timeout_retries_ok(MAX_IDLE_TIMEOUT_RETRIES + 1));
    assert!(!idle_timeout_retries_ok(u32::MAX));
    // A negative or fractional count is no count: the request does not parse.
    assert!(start(json!({"idleTimeoutRetries": -1})).is_err());
    assert!(start(json!({"idleTimeoutRetries": 1.5})).is_err());
}

#[test]
fn i1130_the_openapi_document_names_the_member_of_the_start_request() {
    let d = docs();
    let props =
        &d["openapi-v1.json"]["components"]["schemas"]["StartDirectRunRequest"]["properties"];
    let m = &props["idleTimeoutRetries"];
    assert!(m.is_object(), "{props}");
    let text = m.to_string();
    assert!(text.contains("idle timeout"), "{text}");
    assert!(text.contains("1.70.0"), "{text}");
}
