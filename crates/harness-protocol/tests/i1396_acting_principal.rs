//! Issue 1396 (protocol 1.90.0): a stage may name controller roles (`CONTROLLER_PRINCIPALS`) that use every run route on any run of the
//! stage. What a controller writes on another owner's run is recorded under the acting role, in one optional member, `actingPrincipalArn`:
//!
//! * on `RunSummary` (openapi-v1.json) and `RunItem` (items.schema.json): the controller that started this run from another owner's run (a
//!   follow-up, a resume or a retry), which the source run's owner keeps;
//! * on `CancelRecorded` (openapi-v1.json): the controller whose cancel was recorded, in the cancel's answer and in the `cancel-recorded`
//!   event;
//! * on `MessageView` (openapi-v1.json): the sender of a message when it is not the run's owner, filled from `MessageItem.principalArn`.
//!
//! The member is left out when absent, so every body of the run owner's action is byte for byte one of 1.89.0, and none of the types
//! refuses an unknown member, so an older `ham` reads every answer.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::{CancelRecorded, RunSummary};
use harness_protocol::messages::{MessageItem, MessageView};
use harness_protocol::store::RunItem;
use harness_protocol::target::{E2E_ACCOUNT, E2E_REGION};
use serde_json::{Value, json};

const RUN: &str = "01M9ZQ0000000000000000R396";

/// The role a stage names in `CONTROLLER_PRINCIPALS`, in the stage's own account.
fn controller() -> String {
    format!("arn:aws:iam::{E2E_ACCOUNT}:role/neutral-controller")
}

/// The session of the run's owner.
fn owner() -> String {
    format!("arn:aws:sts::{E2E_ACCOUNT}:assumed-role/Admin/owner-session")
}

/// A body of 1.89.0 parses, and writes back byte for byte, with the member absent.
fn unchanged<T: serde::Serialize + serde::de::DeserializeOwned>(body: &str) -> T {
    let parsed: T = serde_json::from_str(body).unwrap();
    assert_eq!(serde_json::to_string(&parsed).unwrap(), body);
    parsed
}

/// The bodies below are as 1.89.0 writes them: the members in the order of the types, the optional ones that are absent left out.
fn summary_1_89_0() -> String {
    format!(
        r#"{{"runId":"{RUN}","status":"active","phase":"planning","target":{{"mode":"s3-only"}},"createdAt":"2026-12-16T09:00:00Z","ownerPrincipalArn":"{}","continueFrom":"01M9ZQ0000000000000000S396"}}"#,
        owner()
    )
}

fn cancel_1_89_0() -> String {
    r#"{"requestedAt":"2026-12-16T09:05:00Z","session":1,"sessionLive":true,"lastHeartbeatAt":"2026-12-16T09:04:30Z","lostAfter":"2026-12-16T09:14:30Z"}"#
        .to_string()
}

fn message_1_89_0() -> String {
    r#"{"messageId":"01M9ZQ0000000000000000M396","seq":1,"mode":"next","state":"pending","text":"the user's words","epoch":"s1","epochNo":1,"acceptedAt":"2026-12-16T09:01:00Z","updatedAt":"2026-12-16T09:01:00Z"}"#
        .to_string()
}

fn with(body: &str, member: &str, value: &str) -> Value {
    let mut v: Value = serde_json::from_str(body).unwrap();
    v[member] = json!(value);
    v
}

#[test]
fn i1396_a_1_89_0_summary_parses_and_writes_back_byte_for_byte() {
    let s: RunSummary = unchanged(&summary_1_89_0());
    assert!(
        serde_json::to_value(&s)
            .unwrap()
            .get("actingPrincipalArn")
            .is_none()
    );
}

#[test]
fn i1396_a_1_89_0_cancel_record_parses_and_writes_back_byte_for_byte() {
    let c: CancelRecorded = unchanged(&cancel_1_89_0());
    assert!(
        serde_json::to_value(&c)
            .unwrap()
            .get("actingPrincipalArn")
            .is_none()
    );
}

#[test]
fn i1396_a_1_89_0_message_view_parses_and_writes_back_byte_for_byte() {
    let m: MessageView = unchanged(&message_1_89_0());
    assert!(
        serde_json::to_value(&m)
            .unwrap()
            .get("actingPrincipalArn")
            .is_none()
    );
}

#[test]
fn i1396_the_summary_and_the_run_item_carry_the_controller_that_started_the_run() {
    let body = with(&summary_1_89_0(), "actingPrincipalArn", &controller());
    let s: RunSummary = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&s).unwrap(),
        body,
        "the summary keeps the member"
    );
    let item: RunItem = serde_json::from_value(json!({
        "runId": RUN, "ownerPrincipalArn": owner(), "promptSha256": "ab".repeat(32), "target": {"mode": "s3-only"},
        "status": "active", "phase": "planning", "enginePolicyVersion": 0, "createdAt": "2026-12-16T09:00:00Z", "version": 1,
        "continueFrom": "01M9ZQ0000000000000000S396", "actingPrincipalArn": controller()
    }))
    .unwrap();
    let back = serde_json::to_value(&item).unwrap();
    assert_eq!(
        back["actingPrincipalArn"],
        json!(controller()),
        "the Run item keeps the member"
    );
    let mut plain = back.clone();
    plain.as_object_mut().unwrap().remove("actingPrincipalArn");
    let plain: RunItem = serde_json::from_value(plain).unwrap();
    assert!(
        serde_json::to_value(&plain)
            .unwrap()
            .get("actingPrincipalArn")
            .is_none()
    );
}

#[test]
fn i1396_the_cancel_record_carries_the_controller_whose_cancel_was_recorded() {
    let body = with(&cancel_1_89_0(), "actingPrincipalArn", &controller());
    let c: CancelRecorded = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&c).unwrap(),
        body,
        "the cancel record keeps the member"
    );
}

#[test]
fn i1396_the_message_view_carries_the_sender_that_is_not_the_owner() {
    let body = with(&message_1_89_0(), "actingPrincipalArn", &controller());
    let m: MessageView = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&m).unwrap(),
        body,
        "the message view keeps the member"
    );
}

/// The view of a stored message names its sender: `MessageItem.principalArn`, which the item keeps on every message. The control plane
/// leaves the member out of an answer when that sender is the run's owner.
#[test]
fn i1396_the_view_of_a_message_item_names_its_sender() {
    let session = format!("arn:aws:sts::{E2E_ACCOUNT}:assumed-role/neutral-controller/s1");
    let item: MessageItem = serde_json::from_value(json!({
        "runId": RUN, "messageId": "01M9ZQ0000000000000000M396", "seq": 1, "principalArn": session, "text": "the user's words",
        "mode": "next", "epochNo": 0, "state": "pending", "payloadSha256": "cd".repeat(32), "acceptedAt": "2026-12-16T09:01:00Z",
        "updatedAt": "2026-12-16T09:01:00Z", "history": [], "version": 1
    }))
    .unwrap();
    let view = serde_json::to_value(item.view()).unwrap();
    assert_eq!(view["actingPrincipalArn"], json!(session), "{view}");
}

#[test]
fn i1396_the_contract_files_name_each_member_and_the_version() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    assert_eq!(harness_protocol::PROTOCOL_VERSION, "1.93.0");
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.93.0");
    assert_eq!(docs["openapi-internal.json"]["info"]["version"], "1.93.0");
    for name in ["RunSummary", "CancelRecorded", "MessageView"] {
        let t = &docs["openapi-v1.json"]["components"]["schemas"][name];
        let text = t["properties"]["actingPrincipalArn"]["description"]
            .as_str()
            .unwrap_or_default();
        assert!(
            text.contains("1.90.0") && text.contains("issue 1396"),
            "{name}: {}",
            t["properties"]
        );
        let required: Vec<&str> = t["required"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        assert!(
            !required.contains(&"actingPrincipalArn"),
            "{name}: the member is optional"
        );
    }
    let items = docs["items.schema.json"].to_string();
    assert!(
        items.contains("actingPrincipalArn"),
        "RunItem in items.schema.json names the member"
    );
    // The account and Region are the build's own; the member holds a role ARN of that account.
    assert!(!E2E_REGION.is_empty() && controller().contains(E2E_ACCOUNT));
}
