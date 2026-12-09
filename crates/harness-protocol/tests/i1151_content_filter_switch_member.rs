//! Issue 1151 (protocol 1.73.0): a run can switch off the move to another model of the same vendor after the provider's content filter
//! blocked a response. The start request takes `contentFilterSwitch: false` (the user's `run.content_filter_switch`); only `false` is ever
//! sent or stored, so a request that keeps the default is byte for byte the request of protocol 1.70.0.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::v1::StartDirectRunRequest;
use serde_json::{Value, json};

fn start(extra: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    let mut v = json!({"prompt": "Repair the parser.", "target": {"mode": "s3-only"}, "model": "us.anthropic.claude-opus-5-5"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v)
}

#[test]
fn i1151_the_protocol_is_1_82_0() {
    assert_eq!(PROTOCOL_VERSION, "1.82.0");
}

#[test]
fn i1151_a_start_request_takes_the_switch_and_a_default_request_has_no_member() {
    let off = start(json!({"contentFilterSwitch": false})).unwrap();
    assert_eq!(off.content_filter_switch, Some(false));
    assert_eq!(
        serde_json::to_value(&off).unwrap()["contentFilterSwitch"],
        false
    );
    let default = start(json!({})).unwrap();
    assert_eq!(default.content_filter_switch, None);
    assert!(
        serde_json::to_value(&default)
            .unwrap()
            .get("contentFilterSwitch")
            .is_none()
    );
    for bad in [json!("off"), json!(0), json!({"enabled": false})] {
        assert!(
            start(json!({"contentFilterSwitch": bad})).is_err(),
            "a value that is no boolean is refused"
        );
    }
}

#[test]
fn i1151_the_contract_file_names_the_key() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let text = docs["openapi-v1.json"].to_string();
    assert!(text.contains("contentFilterSwitch"));
    assert!(
        text.contains("run.content_filter_switch"),
        "the description of contentFilterSwitch names the key"
    );
}

// The check of issue 1151 (minor m1): the attempts and the switches of the summary carry the class word `content_filter`, so the contract's
// descriptions of the two members name it.
#[test]
fn i1151_the_class_words_of_a_try_and_a_switch_name_content_filter() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let runtime = &docs["runtime.schema.json"];
    for (def, member) in [("DirectAttempt", "retryClass"), ("DirectSwitch", "class")] {
        let d = runtime["$defs"][def]["properties"][member]["description"]
            .as_str()
            .unwrap_or_default();
        assert!(d.contains("`content_filter`"), "{def}.{member}: {d:?}");
    }
}

#[test]
fn i1151_the_switch_class_names_the_model_the_person_chose() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let d =
        docs["runtime.schema.json"]["$defs"]["DirectSwitch"]["properties"]["class"]["description"]
            .as_str()
            .unwrap_or_default();
    for word in [
        "`transient`",
        "`permanent`",
        "`unavailable`",
        "`content_filter`",
        "`user`",
    ] {
        assert!(d.contains(word), "DirectSwitch.class lacks {word}: {d:?}");
    }
}
