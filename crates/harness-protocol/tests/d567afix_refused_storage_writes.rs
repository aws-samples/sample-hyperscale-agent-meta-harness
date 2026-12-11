//! Issues 567 and 938 (protocol 1.84.0, unpublished): the evidence member that counts the writes the session storage refused is named
//! `refusedStorageWrites` on the wire (`refused_storage_writes` in Rust), so that no schema word reaches the worker's storage test switch
//! (the guard of `crates/agentd/tests/b881_test_switch.rs`). The member is a `u32` count and 0 is left out.

#![allow(clippy::unwrap_used)]

use harness_protocol::direct::DirectEvidence;
use serde_json::{Value, json};

fn evidence_json() -> Value {
    json!({
        "outcome": "reported_done", "label": "Cline reported done", "modelId": "us.anthropic.claude-sonnet-5-5",
        "rules": [], "headSource": "final"
    })
}

#[test]
fn d567afix_the_evidence_serializes_refused_storage_writes_and_leaves_zero_out() {
    let mut counted = evidence_json();
    counted["refusedStorageWrites"] = json!(3);
    let e: DirectEvidence = serde_json::from_value(counted.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        counted,
        "the count is serialized as refusedStorageWrites"
    );
    let mut zero = evidence_json();
    zero["refusedStorageWrites"] = json!(0);
    let e: DirectEvidence = serde_json::from_value(zero).unwrap();
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        evidence_json(),
        "0 is left out"
    );
}

#[test]
fn d567afix_the_runtime_schema_names_refused_storage_writes() {
    // The words the switch guard refuses in a schema are its own business (`b881_test_switch.rs`); this test pins the new name.
    let docs: std::collections::BTreeMap<&'static str, Value> =
        harness_protocol::export::all_schemas()
            .into_iter()
            .collect();
    let runtime = &docs["runtime.schema.json"];
    let member = &runtime["$defs"]["DirectEvidence"]["properties"]["refusedStorageWrites"];
    assert_eq!(member["type"], "integer", "{member}");
    assert_eq!(member["format"], "uint32", "{member}");
}
