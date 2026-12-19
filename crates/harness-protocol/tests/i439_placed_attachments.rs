//! Issue 439 (protocol 1.90.0): the delivered run summary did not list the attachments the run placed. `DirectSummary` and `DirectEvidence`
//! gain the optional `placedAttachments`, one `{name, bytes}` per placed file and never its text; it is left out when empty, so the summary of
//! a run without attachments is byte for byte one of 1.89.0, and `to_evidence` copies it into the evidence the packager renders.

#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{DirectSummary, HeadSource, PlacedAttachment};
use serde_json::{Value, json};

/// A summary of 1.89.0: no member of 1.90.0.
fn summary_json() -> Value {
    json!({
        "schemaVersion": 1,
        "runId": "01K6A0000000000000000000S7", "agentId": "direct", "turn": 1,
        "outcome": "reported_done", "label": "Cline reported done", "detail": null, "stopReason": "end_turn",
        "turnOutcome": "completed", "clineMessage": "Done.", "error": null,
        "model": {"id": "us.anthropic.claude-sonnet-5-5", "region": "us-east-1", "pinned": "us.anthropic.claude-sonnet-5-5"},
        "engine": {"name": "cline", "version": "3.0.71", "binarySha256": "cd".repeat(32)},
        "rules": [], "rulesPreflight": {"ran": true, "ms": 812},
        "request": {"sha256": "9f".repeat(32), "promptBytes": 20},
        "nudge": {"requested": false, "honored": false}, "usage": null, "toolCalls": 3,
        "timing": {"startedAt": "2026-11-16T03:46:50Z", "endedAt": "2026-11-16T03:50:00Z", "wallS": 190, "promptS": 180, "maxSilentGapS": 20},
        "git": {"baseSha": "1".repeat(40), "headSha": "2".repeat(40), "committedByHarness": true, "filesChanged": 2,
                "bundleUri": "s3://bucket/runs/01K6A0000000000000000000S7/agents/direct/turns/1/bundle", "bundleBytes": 1234},
        "snapshots": {"count": 1, "lastAt": "2026-11-16T03:49:00Z"},
        "packages": {"enabled": false, "requests": 0, "bytes": 0, "byPrefix": {}, "statuses": {}},
        "faultHint": null,
        "versions": {"agentd": "0.1.0", "protocol": "1.89.0"}
    })
}

#[test]
fn i439_a_1_89_0_summary_reads_and_writes_back_byte_for_byte() {
    let text = serde_json::to_string(&summary_json()).unwrap();
    let s: DirectSummary = serde_json::from_str(&text).unwrap();
    assert!(s.placed_attachments.is_empty());
    let back: Value = serde_json::to_value(&s).unwrap();
    assert_eq!(back, summary_json());
    assert!(back.get("placedAttachments").is_none());
    let e = s.to_evidence(HeadSource::Final);
    assert!(
        serde_json::to_value(&e)
            .unwrap()
            .get("placedAttachments")
            .is_none()
    );
}

#[test]
fn i439_the_summary_lists_each_placed_file_by_name_and_bytes_and_the_evidence_keeps_it() {
    let mut v = summary_json();
    v["placedAttachments"] =
        json!([{"name": "notes.md", "bytes": 42}, {"name": "data.csv", "bytes": 8}]);
    let s: DirectSummary = serde_json::from_value(v).unwrap();
    assert_eq!(
        s.placed_attachments,
        vec![
            PlacedAttachment {
                name: "notes.md".into(),
                bytes: 42
            },
            PlacedAttachment {
                name: "data.csv".into(),
                bytes: 8
            },
        ]
    );
    s.validate().unwrap();
    let ev = serde_json::to_value(s.to_evidence(HeadSource::Final)).unwrap();
    assert_eq!(
        ev["placedAttachments"],
        json!([{"name": "notes.md", "bytes": 42}, {"name": "data.csv", "bytes": 8}])
    );
    // A placed file has a name and a size and nothing else: no text member is read.
    let mut with_text = summary_json();
    with_text["placedAttachments"] = json!([{"name": "notes.md", "bytes": 42, "text": "secret"}]);
    let s: Result<DirectSummary, _> = serde_json::from_value(with_text);
    if let Ok(s) = s {
        assert!(!serde_json::to_string(&s).unwrap().contains("secret"));
    }
}

#[test]
fn i439_the_contract_files_name_the_member() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let runtime = &docs["runtime.schema.json"]["$defs"];
    assert!(
        runtime["DirectSummary"]["properties"]
            .get("placedAttachments")
            .is_some()
    );
    assert!(
        runtime["PlacedAttachment"]["properties"]
            .get("bytes")
            .is_some()
    );
}
