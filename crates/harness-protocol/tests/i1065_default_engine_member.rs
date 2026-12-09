//! The stage's own default engine in the model list (issue 1065, protocol 1.75.0).
//!
//! `ModelList.defaultEngine` is optional and left out when absent, so the list of a stage that has no default engine is byte for byte the
//! list of 1.74.0. It carries the engine's profile name, as every other engine member does. The list keeps no rule against unknown members,
//! so a client of 1.74.0 reads a list that holds it and keeps its own built-in engine.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::v1::ModelList;
use harness_protocol::common::Engine;
use serde_json::{Value, json};

/// A model list as protocol 1.74.0 wrote it.
fn list_1_74() -> Value {
    json!({"default": "a.one", "models": []})
}

fn docs() -> std::collections::BTreeMap<&'static str, Value> {
    harness_protocol::export::all_schemas()
        .into_iter()
        .collect()
}

#[test]
fn i1065_the_protocol_is_1_81_0_in_both_openapi_documents() {
    assert_eq!(PROTOCOL_VERSION, "1.81.0");
    let docs = docs();
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.81.0");
    assert_eq!(docs["openapi-internal.json"]["info"]["version"], "1.81.0");
}

#[test]
fn i1065_a_list_without_a_stage_engine_reads_and_writes_as_in_1_74_0() {
    let old: ModelList = serde_json::from_value(list_1_74()).unwrap();
    assert_eq!(old.default_engine, None);
    assert_eq!(serde_json::to_value(&old).unwrap(), list_1_74());
}

#[test]
fn i1065_the_stage_engine_rides_as_default_engine() {
    let mut v = list_1_74();
    v["defaultEngine"] = json!("opencode");
    let list: ModelList = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(list.default_engine, Some(Engine::OPENCODE));
    assert_eq!(serde_json::to_value(&list).unwrap(), v);
}

#[test]
fn i1065_the_openapi_document_names_the_member_as_optional_and_keeps_unknown_members_allowed() {
    let docs = docs();
    let s = &docs["openapi-v1.json"]["components"]["schemas"]["ModelList"];
    assert!(s["properties"].get("defaultEngine").is_some(), "{s}");
    let required: Vec<&Value> = s["required"]
        .as_array()
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    assert!(!required.iter().any(|r| *r == "defaultEngine"), "{s}");
    // A reader of 1.74.0 ignores the member only because the list allows members it does not know.
    assert_ne!(s.get("additionalProperties"), Some(&json!(false)), "{s}");
}
