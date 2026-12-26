//! Issue 1399 (protocol 1.90.0): the inputs a run was started with that a follow-up keeps. [`StartInputs::of`] reads them from a start
//! request: the `readRepos` as the request named them, the file names of `attachments` and then of `uploads` in the request's order (names
//! only, never content, size or hash), and `compute` as the request sent it. A request without any gives `{}`. `RunItem` and `RunSummary`
//! gain `startInputs`, left out when absent, so an item and a summary of 1.89.0 parse and serialise byte for byte as before.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::{RunSummary, StartDirectRunRequest};
use harness_protocol::start_inputs::StartInputs;
use harness_protocol::store::RunItem;
use harness_protocol::target::{E2E_ACCOUNT, E2E_REGION};
use serde_json::{Value, json};

const RUN: &str = "01M9ZA0000000000000000Q399";
const CONTENT: &str = "the notes of the evaluation\n";

fn owner() -> String {
    format!("arn:aws:sts::{E2E_ACCOUNT}:assumed-role/Builder/session")
}

fn start(extra: Value) -> StartDirectRunRequest {
    let mut v = json!({"prompt": "Add the report", "target": {"mode": "s3-only"}, "model": "global.anthropic.claude-sonnet-5-5"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

fn full() -> StartDirectRunRequest {
    let attachment = harness_protocol::direct::Attachment::new("notes.md", CONTENT);
    start(json!({
        "readRepos": [{"repo": "cc:hamh-e2e-harness", "ref": "eval"}, {"repo": "cc:hamh-e2e-data"}],
        "attachments": [serde_json::to_value(&attachment).unwrap()],
        "uploads": [{"name": "dataset.tar", "size": 9_000_000, "sha256": "ab".repeat(32)}],
        "compute": {"mode": "instances", "containerSignals": ["default"]}
    }))
}

#[test]
fn i1399_start_inputs_name_the_repositories_the_file_names_in_order_and_the_compute() {
    let inputs = StartInputs::of(&full());
    let v = serde_json::to_value(&inputs).unwrap();
    assert_eq!(
        v,
        json!({
            "readRepos": [{"repo": "cc:hamh-e2e-harness", "ref": "eval"}, {"repo": "cc:hamh-e2e-data"}],
            "attachments": ["notes.md", "dataset.tar"],
            "compute": {"mode": "instances", "containerSignals": ["default"]}
        }),
        "{v}"
    );
    let text = v.to_string();
    for word in [
        CONTENT.trim(),
        "sha256",
        "size",
        "9000000",
        &"ab".repeat(32),
    ] {
        assert!(!text.contains(word), "{word:?} is in {text}");
    }
}

#[test]
fn i1399_a_request_without_any_gives_the_empty_object() {
    let inputs = StartInputs::of(&start(json!({})));
    assert_eq!(inputs, StartInputs::default());
    assert_eq!(serde_json::to_string(&inputs).unwrap(), "{}");
}

#[test]
fn i1399_a_summary_and_an_item_of_1_89_0_parse_and_serialise_byte_for_byte() {
    // The bodies in the order the types write their members, as a 1.89.0 service sent and stored them.
    let summary_text = format!(
        r#"{{"runId":"{RUN}","status":"complete","phase":"green","target":{{"mode":"s3-only"}},"createdAt":"2026-12-16T10:00:00Z","ownerPrincipalArn":"{}","uploads":1}}"#,
        owner()
    );
    let summary: RunSummary = serde_json::from_str(&summary_text).unwrap();
    assert_eq!(summary.start_inputs, None);
    assert_eq!(serde_json::to_string(&summary).unwrap(), summary_text);
    let item_text = format!(
        r#"{{"runId":"{RUN}","ownerPrincipalArn":"{}","promptSha256":"{}","target":{{"mode":"s3-only"}},"status":"complete","phase":"green","enginePolicyVersion":0,"createdAt":"2026-12-16T10:00:00Z","version":3}}"#,
        owner(),
        "cd".repeat(32)
    );
    let item: RunItem = serde_json::from_str(&item_text).unwrap();
    assert_eq!(item.start_inputs, None);
    assert_eq!(serde_json::to_string(&item).unwrap(), item_text);
}

#[test]
fn i1399_the_summary_and_the_item_carry_the_member_and_an_empty_one_as_the_empty_object() {
    let inputs = StartInputs::of(&full());
    let summary: RunSummary = serde_json::from_value(json!({
        "runId": RUN, "status": "complete", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-16T10:00:00Z", "ownerPrincipalArn": owner(),
        "startInputs": serde_json::to_value(&inputs).unwrap()
    }))
    .unwrap();
    assert_eq!(summary.start_inputs.as_ref(), Some(&inputs));
    let mut empty = summary.clone();
    empty.start_inputs = Some(StartInputs::default());
    assert_eq!(
        serde_json::to_value(&empty).unwrap()["startInputs"],
        json!({})
    );
    let item: RunItem = serde_json::from_value(json!({
        "runId": RUN, "ownerPrincipalArn": owner(), "promptSha256": "cd".repeat(32), "target": {"mode": "s3-only"},
        "status": "active", "phase": "planning", "enginePolicyVersion": 0, "createdAt": "2026-12-16T10:00:00Z", "version": 1,
        "startInputs": {}
    }))
    .unwrap();
    assert_eq!(item.start_inputs, Some(StartInputs::default()));
    assert!(!E2E_REGION.is_empty());
}

#[test]
fn i1399_the_contract_files_name_the_member_with_its_version_and_issue() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.93.0");
    let summary = &docs["openapi-v1.json"]["components"]["schemas"]["RunSummary"];
    let text = summary["properties"]["startInputs"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(
        text.contains("1.90.0") && text.contains("issue 1399"),
        "{}",
        summary["properties"]
    );
    let items = docs["items.schema.json"].to_string();
    assert!(items.contains("startInputs"), "the Run item names it");
}
