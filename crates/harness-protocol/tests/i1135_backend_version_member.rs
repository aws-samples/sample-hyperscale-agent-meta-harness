//! Issue 1135 (protocol 1.71.0): the Run item records the backend version the stage reported when control-api created the run
//! (`RunItem.backendVersion`), and the evidence the delivery prints carries it (`DirectEvidence.backendVersion`). Both members are optional
//! and lenient: an item or an evidence without them reads and writes as before.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::DirectEvidence;
use harness_protocol::store::{RunItem, backend_version_ok};
use serde_json::{Value, json};

fn item() -> Value {
    json!({
        "runId": "01K6A0000000000000000000S7", "ownerPrincipalArn": "arn:aws:sts::123456789012:assumed-role/Dev/me",
        "promptSha256": "cd".repeat(32), "target": {"mode": "s3-only"}, "status": "active", "phase": "planning",
        "enginePolicyVersion": 0, "createdAt": "2026-12-03T18:00:00Z", "version": 1
    })
}

fn evidence() -> Value {
    json!({
        "outcome": "reported_done", "label": "Cline reported done", "modelId": "us.anthropic.claude-opus-5-5",
        "rules": [], "headSource": "final", "modelSwitches": 0
    })
}

#[test]
fn i1135_an_item_without_the_member_reads_and_writes_as_before() {
    let run: RunItem = serde_json::from_value(item()).unwrap();
    assert_eq!(run.backend_version, None);
    assert!(
        serde_json::to_value(&run)
            .unwrap()
            .get("backendVersion")
            .is_none()
    );
}

#[test]
fn i1135_an_item_with_the_member_keeps_it() {
    let mut v = item();
    v["backendVersion"] = json!("5.47");
    let run: RunItem = serde_json::from_value(v).unwrap();
    assert_eq!(run.backend_version.as_deref(), Some("5.47"));
    assert_eq!(
        serde_json::to_value(&run).unwrap()["backendVersion"],
        "5.47"
    );
}

#[test]
fn i1135_the_evidence_member_is_left_out_when_absent_and_kept_when_set() {
    let ev: DirectEvidence = serde_json::from_value(evidence()).unwrap();
    assert_eq!(ev.backend_version, None);
    assert!(
        serde_json::to_value(&ev)
            .unwrap()
            .get("backendVersion")
            .is_none()
    );
    let mut v = evidence();
    v["backendVersion"] = json!("5.47");
    let ev: DirectEvidence = serde_json::from_value(v).unwrap();
    assert_eq!(serde_json::to_value(&ev).unwrap()["backendVersion"], "5.47");
}

#[test]
fn i1135_a_backend_version_is_digits_a_dot_and_two_digits() {
    for ok in ["5.47", "0.01", "12.00", "1234.99"] {
        assert!(backend_version_ok(ok), "{ok}");
    }
    for bad in [
        "", "5", "5.4", "5.470", "v5.47", "5.47 ", " 5.47", "5.4x", "12345.01", ".47", "5.47|x",
        "5.47\n",
    ] {
        assert!(!backend_version_ok(bad), "{bad:?}");
    }
}
