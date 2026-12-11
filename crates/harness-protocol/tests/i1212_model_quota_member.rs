//! The tokens-per-minute quota of a model in the stage's own account, on each row of `GET /v1/direct/models` (issue 1212, protocol 1.82.0).
//!
//! `ModelRow.tpmQuota` is optional and left out when absent, so a row the stage did not ask about (and every row of the compiled list that
//! `ham models --json` prints) is byte for byte the row of 1.81.0. It holds the Service Quotas code, the account, the Region, the state (`zero`,
//! `available` or `unread`), the value as a whole number when it was read and the reason when it was not. The row and the list allow members they do
//! not know, so a client of 1.81.0 reads a list that holds it.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::v1::{ModelList, ModelRow};
use serde_json::{Value, json};

/// A row as protocol 1.81.0 wrote it.
fn row_1_81() -> Value {
    json!({
        "id": "us.zai.glm-5.3", "name": "GLM 5.3", "vendor": "zai", "alias": "glm", "protocol": "converse", "region": "us-east-1",
        "contextTokens": 1_048_576, "maxOutputTokens": 128_000, "selectable": true, "default": false
    })
}

fn docs() -> std::collections::BTreeMap<&'static str, Value> {
    harness_protocol::export::all_schemas()
        .into_iter()
        .collect()
}

#[test]
fn i1212_the_protocol_is_1_84_0_in_both_openapi_documents() {
    assert_eq!(PROTOCOL_VERSION, "1.84.0");
    let docs = docs();
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.84.0");
    assert_eq!(docs["openapi-internal.json"]["info"]["version"], "1.84.0");
}

#[test]
fn i1212_a_row_without_the_member_reads_and_writes_as_in_1_81_0() {
    let row: ModelRow = serde_json::from_value(row_1_81()).unwrap();
    assert_eq!(serde_json::to_value(&row).unwrap(), row_1_81());
}

#[test]
fn i1212_each_state_rides_on_the_row_both_ways() {
    let cases = [
        json!({"code": "L-4A544964", "account": "123456789012", "region": "us-east-1", "state": "zero", "value": 0}),
        json!({"code": "L-31AB82D0", "account": "123456789012", "region": "us-east-1", "state": "available", "value": 30_000_000u64}),
        json!({"code": "L-A4430697", "account": "123456789012", "region": "us-east-1", "state": "unread", "reason": "the read was throttled"}),
    ];
    for wire in cases {
        let mut v = row_1_81();
        v["tpmQuota"] = wire.clone();
        let row: ModelRow = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(&row).unwrap(),
            v,
            "the member is kept: {wire}"
        );
        let list: ModelList =
            serde_json::from_value(json!({"default": "us.zai.glm-5.3", "models": [v.clone()]}))
                .unwrap();
        assert_eq!(
            serde_json::to_value(&list).unwrap()["models"][0],
            v,
            "{wire}"
        );
    }
    // A state the protocol does not name, and a value that is no whole number, are refused.
    for bad in [
        json!({"code": "L-4A544964", "account": "123456789012", "region": "us-east-1", "state": "maybe"}),
        json!({"code": "L-4A544964", "account": "123456789012", "region": "us-east-1", "state": "zero", "value": 0.5}),
    ] {
        let mut v = row_1_81();
        v["tpmQuota"] = bad.clone();
        assert!(serde_json::from_value::<ModelRow>(v).is_err(), "{bad}");
    }
}

#[test]
fn i1212_the_openapi_document_names_the_member_as_optional_and_keeps_unknown_members_allowed() {
    let docs = docs();
    let schemas = &docs["openapi-v1.json"]["components"]["schemas"];
    let row = &schemas["ModelRow"];
    assert!(row["properties"].get("tpmQuota").is_some(), "{row}");
    let required: Vec<&Value> = row["required"]
        .as_array()
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    assert!(!required.iter().any(|r| *r == "tpmQuota"), "{row}");
    assert_ne!(
        row.get("additionalProperties"),
        Some(&json!(false)),
        "{row}"
    );
    let quota = &schemas["ModelQuota"];
    let text = quota.to_string();
    for word in ["code", "account", "region", "state", "value", "reason"] {
        assert!(quota["properties"].get(word).is_some(), "{word}: {quota}");
    }
    let state = schemas["QuotaState"].to_string();
    for word in ["zero", "available", "unread"] {
        assert!(
            state.contains(&format!("\"{word}\"")),
            "{word}: {state} {text}"
        );
    }
}
