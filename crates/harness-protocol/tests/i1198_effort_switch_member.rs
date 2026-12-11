//! Issue 1198 (protocol 1.79.0): after the provider's content filter blocks a response at the reasoning effort `xhigh` or `max`, the
//! worker tries the same model once more at `high`. That step is a switch of its own kind, `effort`, in `DirectSummary.switches`, and a
//! run can switch the step off with `contentFilterLowerEffort: false` (the user's `run.content_filter_lower_effort`); only `false` is
//! ever sent or stored, so a request that keeps the default is byte for byte the request of protocol 1.78.0.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{DirectSwitch, DirectSwitchKind};
use serde_json::{Value, json};

fn start(extra: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    let mut v = json!({"prompt": "Count to ten.", "target": {"mode": "s3-only"}, "model": "global.anthropic.claude-sonnet-5-5"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v)
}

#[test]
fn i1198_the_protocol_is_1_84_0() {
    assert_eq!(PROTOCOL_VERSION, "1.84.0");
}

#[test]
fn i1198_a_switch_of_kind_effort_reads_and_writes_its_word() {
    let kind: DirectSwitchKind = serde_json::from_value(json!("effort")).unwrap();
    assert_eq!(serde_json::to_value(kind).unwrap(), "effort");
    let switch: DirectSwitch = serde_json::from_value(json!({
        "n": 1,
        "at": "2026-12-07T12:40:00Z",
        "from": "global.anthropic.claude-sonnet-5-5",
        "to": "global.anthropic.claude-sonnet-5-5",
        "kind": "effort",
        "class": "content_filter"
    }))
    .unwrap();
    assert_eq!(switch.kind, kind);
}

#[test]
fn i1198_a_start_request_takes_the_switch_and_a_default_request_has_no_member() {
    let off = start(json!({"contentFilterLowerEffort": false})).unwrap();
    assert_eq!(
        serde_json::to_value(&off).unwrap()["contentFilterLowerEffort"],
        false
    );
    let default = start(json!({})).unwrap();
    assert!(
        serde_json::to_value(&default)
            .unwrap()
            .get("contentFilterLowerEffort")
            .is_none()
    );
    for bad in [json!("off"), json!(0), json!({"enabled": false})] {
        assert!(
            start(json!({"contentFilterLowerEffort": bad})).is_err(),
            "a value that is no boolean is refused"
        );
    }
}

#[test]
fn i1198_the_contract_files_name_the_kind_and_the_key() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let v1 = docs["openapi-v1.json"].to_string();
    assert!(v1.contains("contentFilterLowerEffort"));
    assert!(
        v1.contains("run.content_filter_lower_effort"),
        "the description of contentFilterLowerEffort names the key"
    );
    let runtime = docs["runtime.schema.json"].to_string();
    assert!(
        runtime.contains("\"effort\""),
        "DirectSwitchKind lists effort"
    );
}
