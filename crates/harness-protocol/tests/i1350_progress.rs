//! Issue 1350 (protocol 1.90.0): `RunSummary` gains `progress`, the newest event the run's session recorded as the service read it and
//! its age in whole seconds by the service's clock (`{"eventId": <ULID>, "ageS": <seconds>}`). Both fields are required when the member is
//! there; a member that does not parse as that, or whose `eventId` is no ULID, reads as absent and never fails the whole summary, so a
//! malformed member from a stage cannot make the run list unreadable. A summary without the member is byte for byte one of 1.89.0, and an
//! older client reads the member as an unknown one (`RunSummary` has no `deny_unknown_fields`).
#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::RunSummary;
use serde_json::{Value, json};

const RUN: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
const EVENT: &str = "01M5A2R7K3000000000000000E";

/// The owner of the test summaries: an STS role ARN whose account field is built at run time, so the file holds no account number.
fn owner() -> String {
    format!("arn:aws:sts::{}:assumed-role/Admin/me", "0".repeat(12))
}

fn body(extra: Value) -> Value {
    let mut v = json!({
        "runId": RUN, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-16T10:00:00Z", "ownerPrincipalArn": owner()
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

fn round_trip(v: &Value) -> Value {
    let s: RunSummary = serde_json::from_value(v.clone()).unwrap();
    serde_json::to_value(&s).unwrap()
}

#[test]
fn i1350_the_summary_takes_progress_and_writes_it_back() {
    let v = body(json!({"progress": {"eventId": EVENT, "ageS": 1_260}}));
    let back = round_trip(&v);
    assert_eq!(
        back["progress"],
        json!({"eventId": EVENT, "ageS": 1_260}),
        "TRIGGER: the summary keeps progress: {back}"
    );
    // Beside `sessionSilentSince`: the two are separate observations.
    let both = body(
        json!({"progress": {"eventId": EVENT, "ageS": 0}, "sessionSilentSince": "2026-12-16T10:20:00Z"}),
    );
    let back = round_trip(&both);
    assert_eq!(back["progress"]["ageS"], json!(0), "{back}");
    assert_eq!(back["sessionSilentSince"], json!("2026-12-16T10:20:00Z"));
}

#[test]
fn i1350_a_malformed_progress_reads_as_absent_and_the_summary_still_parses() {
    for bad in [
        json!({"eventId": EVENT, "ageS": "1260"}),
        json!({"eventId": "not-a-ulid", "ageS": 5}),
        json!({"eventId": EVENT}),
        json!({"ageS": 5}),
        json!({"eventId": EVENT, "ageS": -1}),
        json!("1260"),
        json!(null),
        json!([EVENT, 5]),
    ] {
        let v = body(json!({"progress": bad.clone()}));
        let s: RunSummary = serde_json::from_value(v.clone())
            .unwrap_or_else(|e| panic!("a malformed progress {bad} failed the whole summary: {e}"));
        let back = serde_json::to_value(&s).unwrap();
        assert!(
            back.get("progress").is_none(),
            "{bad} reads as absent: {back}"
        );
        assert_eq!(back["runId"], json!(RUN));
    }
    // A member that holds more than the two fields keeps the two (no `deny_unknown_fields`).
    let more = body(json!({"progress": {"eventId": EVENT, "ageS": 7, "later": true}}));
    assert_eq!(
        round_trip(&more)["progress"],
        json!({"eventId": EVENT, "ageS": 7}),
        "TRIGGER: a member with an extra field keeps its two fields"
    );
}

#[test]
fn i1350_a_1_89_0_summary_parses_and_writes_back_byte_for_byte() {
    // A body as a 1.89.0 stage answers it, with the members that stage writes, and none of 1.90.0.
    let text = body(json!({
        "sessionSilentSince": "2026-12-16T10:20:00Z", "session": 2, "watchSession": "s1",
        "watchAcks": ["01M5A2R7K3000000000000000A"], "baseRef": "main", "requiredBaseSha": "ab".repeat(20)
    }))
    .to_string();
    let s: RunSummary = serde_json::from_str(&text).unwrap();
    let back = serde_json::to_value(&s).unwrap();
    assert_eq!(back, serde_json::from_str::<Value>(&text).unwrap());
    assert!(back.get("progress").is_none());
    let again: RunSummary = serde_json::from_value(back.clone()).unwrap();
    assert_eq!(
        serde_json::to_string(&again).unwrap(),
        serde_json::to_string(&s).unwrap()
    );
}

#[test]
fn i1350_the_contract_names_run_progress_with_both_fields_required() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let schemas = &docs["openapi-v1.json"]["components"]["schemas"];
    let member = &schemas["RunSummary"]["properties"]["progress"];
    let text = member.to_string();
    assert!(
        text.contains("RunProgress"),
        "TRIGGER: RunSummary.progress is a RunProgress: {member}"
    );
    let description = member["description"].as_str().unwrap_or_default();
    assert!(
        description.contains("1.90.0") && description.contains("issue 1350"),
        "{member}"
    );
    let progress = &schemas["RunProgress"];
    let mut required: Vec<&str> = progress["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    required.sort_unstable();
    assert_eq!(required, ["ageS", "eventId"], "{progress}");
    assert!(
        !schemas["RunSummary"]["required"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "progress"),
        "the member is optional"
    );
}
