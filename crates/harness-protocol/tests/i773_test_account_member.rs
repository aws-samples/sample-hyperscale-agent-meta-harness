//! Issue 773 part A (protocol 1.90.0): a run asks for the stage's test-account access with the start member `testAccount`
//! (`ham ... --direct --test-account`). `true` is the only value that is sent and stored; absent (the default) is left out, so a request
//! without it is byte for byte one of 1.89.0. control-api stores it on the Run item as `testAccount: true` for an operator of a stage
//! with the authority; a Run item without it is byte for byte one of 1.89.0. A worker image of 1.89.0 does not read the member, so the
//! image row of 1.90.0 reads it and the row of 1.89.0 does not.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::image_rows::{row_of, this_build, unread_request};
use harness_protocol::store::RunItem;
use harness_protocol::target::E2E_ACCOUNT;
use serde_json::{Value, json};

/// A start body of 1.89.0: every member a client of that version may send for a plain repository run, in the order serde writes them.
fn body_1_89() -> String {
    r#"{"prompt":"Add percent_change(a, b) with tests","target":{"mode":"repo","repo":"cc:hamh-e2e-app"},"baseRef":"main","model":"global.anthropic.claude-sonnet-5-5","rules":[],"keepUploads":true}"#
        .to_string()
}

/// A Run item of 1.89.0 as control-api writes it, in the order serde writes its members.
fn item_1_89() -> String {
    format!(
        "{{\"runId\":\"01K6A0000000000000000000T7\",\"ownerPrincipalArn\":\"arn:aws:sts::{E2E_ACCOUNT}:assumed-role/Operator/me\",\"promptSha256\":\"{}\",\"target\":{{\"mode\":\"repo\",\"repo\":\"cc:hamh-e2e-app\"}},\"baseRef\":\"main\",\"status\":\"active\",\"phase\":\"planning\",\"enginePolicyVersion\":0,\"createdAt\":\"2026-12-16T10:00:00Z\",\"version\":1}}",
        "ab".repeat(32)
    )
}

fn with_member(body: &str) -> Value {
    let mut v: Value = serde_json::from_str(body).unwrap();
    v["testAccount"] = json!(true);
    v
}

#[test]
fn i773_a_start_body_of_1_89_0_parses_and_writes_back_byte_for_byte() {
    let body = body_1_89();
    let r: StartDirectRunRequest = serde_json::from_str(&body).unwrap();
    assert_eq!(serde_json::to_string(&r).unwrap(), body);
}

#[test]
fn i773_a_run_item_of_1_89_0_parses_and_writes_back_byte_for_byte() {
    let item = item_1_89();
    let r: RunItem = serde_json::from_str(&item).unwrap();
    assert_eq!(serde_json::to_string(&r).unwrap(), item);
}

#[test]
fn i773_the_start_request_takes_test_account_and_writes_it_back() {
    let v = with_member(&body_1_89());
    let r: StartDirectRunRequest =
        serde_json::from_value(v.clone()).expect("TRIGGER: the start request takes testAccount");
    let back = serde_json::to_value(&r).unwrap();
    assert_eq!(back["testAccount"], json!(true), "{back}");
    assert_eq!(back, v);
}

#[test]
fn i773_the_run_item_keeps_test_account() {
    let v = with_member(&item_1_89());
    let r: RunItem = serde_json::from_value(v.clone()).unwrap();
    let back = serde_json::to_value(&r).unwrap();
    assert_eq!(back["testAccount"], json!(true), "{back}");
    assert_eq!(back, v);
}

#[test]
fn i773_the_summary_does_not_gain_the_member() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let summary = &docs["openapi-v1.json"]["components"]["schemas"]["RunSummary"];
    assert!(
        summary["properties"].get("testAccount").is_none(),
        "{summary}"
    );
}

#[test]
fn i773_the_image_row_of_1_90_0_reads_the_member_and_the_row_of_1_89_0_does_not() {
    let stored = with_member(&body_1_89());
    assert_eq!(this_build().protocol, "1.92.0");
    assert!(
        unread_request(&stored, this_build()).is_empty(),
        "{:?}",
        unread_request(&stored, this_build())
    );
    let older = row_of("1.89.0").unwrap();
    assert!(
        unread_request(&stored, older)
            .iter()
            .any(|m| m.contains("testAccount")),
        "{:?}",
        unread_request(&stored, older)
    );
}

#[test]
fn i773_the_contract_files_name_the_member() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.92.0");
    let start = &docs["openapi-v1.json"]["components"]["schemas"]["StartDirectRunRequest"];
    let text = start["properties"]["testAccount"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(
        text.contains("1.90.0") && text.contains("test-account access"),
        "{}",
        start["properties"]
    );
    let item = docs["items.schema.json"].to_string();
    assert!(
        item.contains("testAccount"),
        "the Run item schema names testAccount"
    );
}
