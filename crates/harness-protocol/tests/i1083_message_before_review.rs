//! Issue 1083 (protocol 1.69.0): the review round sends the engine one more prompt after the work turn ended with a message. When the
//! round ran and the run did not fall back to the turn before it, the run's last message is the round's answer, and the work turn's last
//! message would be lost. `summary.json` and the evidence the packager renders keep it as `messageBeforeReview`, beside `clineMessage`.
//! A run without it (no round, a round that was skipped, or a failed round, whose run keeps the turn before) has no member, so its
//! summary and its evidence are byte for byte what they were.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::direct::{
    DirectEvidence, DirectSummary, DirectSummaryError, HeadSource, MAX_CLINE_MESSAGE_CHARS,
};
use serde_json::{Value, json};

const WORK: &str = "| Item | Command | Exit |\n| A1 | pytest -q | 0 |";
const ANSWER: &str = "The review found one defect and I fixed it.";

fn summary_json(before: Option<&str>) -> Value {
    let mut v = json!({
        "schemaVersion": 1,
        "runId": "01K6A0000000000000000000S7", "agentId": "direct", "turn": 1,
        "outcome": "reported_done",
        "label": "Cline reported done",
        "detail": null,
        "stopReason": "end_turn",
        "turnOutcome": "completed",
        "clineMessage": ANSWER,
        "error": null,
        "model": {"id": "us.anthropic.claude-sonnet-5-5", "region": "us-east-1", "pinned": "us.anthropic.claude-sonnet-5-5"},
        "engine": {"name": "cline", "version": "3.0.71", "binarySha256": "cd".repeat(32)},
        "rules": [],
        "rulesPreflight": {"ran": true, "ms": 812},
        "request": {"sha256": "9f".repeat(32), "promptBytes": 20},
        "nudge": {"requested": false, "honored": false},
        "usage": null,
        "toolCalls": 3,
        "timing": {"startedAt": "2026-11-16T03:46:50Z", "endedAt": "2026-11-16T03:50:00Z", "wallS": 190, "promptS": 180, "maxSilentGapS": 20},
        "git": {"baseSha": "1".repeat(40), "headSha": "2".repeat(40), "committedByHarness": true, "filesChanged": 2,
                "bundleUri": "s3://bucket/runs/01K6A0000000000000000000S7/agents/direct/turns/1/bundle", "bundleBytes": 1234},
        "snapshots": {"count": 1, "lastAt": "2026-11-16T03:49:00Z"},
        "packages": {"enabled": false, "requests": 0, "bytes": 0, "byPrefix": {}, "statuses": {}},
        "faultHint": null,
        "versions": {"agentd": "0.1.0", "protocol": "1.69.0"},
        "review": {"status": "ran", "seconds": 40, "result": "completed"}
    });
    if let Some(m) = before {
        v["messageBeforeReview"] = json!(m);
    }
    v
}

#[test]
fn i1083_the_protocol_is_1_72_0() {
    assert_eq!(PROTOCOL_VERSION, "1.72.0");
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.72.0");
    assert_eq!(docs["openapi-internal.json"]["info"]["version"], "1.72.0");
}

#[test]
fn i1083_the_summary_and_the_evidence_keep_the_message_before_the_review_round() {
    let s: DirectSummary = serde_json::from_value(summary_json(Some(WORK))).unwrap();
    s.validate().unwrap();
    let back = serde_json::to_value(&s).unwrap();
    assert_eq!(back["messageBeforeReview"], WORK);
    assert_eq!(back["clineMessage"], ANSWER);
    let e: DirectEvidence = s.to_evidence(HeadSource::Final);
    let ev = serde_json::to_value(&e).unwrap();
    assert_eq!(ev["messageBeforeReview"], WORK);
    assert_eq!(ev["clineMessage"], ANSWER);
    // And back: a reader of the evidence gets the same two texts.
    let again: DirectEvidence = serde_json::from_value(ev).unwrap();
    assert_eq!(
        serde_json::to_value(&again).unwrap()["messageBeforeReview"],
        WORK
    );
}

#[test]
fn i1083_a_run_without_it_has_no_member_in_the_summary_or_the_evidence() {
    let s: DirectSummary = serde_json::from_value(summary_json(None)).unwrap();
    assert!(
        serde_json::to_value(&s)
            .unwrap()
            .get("messageBeforeReview")
            .is_none()
    );
    let e = s.to_evidence(HeadSource::Final);
    assert!(
        serde_json::to_value(&e)
            .unwrap()
            .get("messageBeforeReview")
            .is_none()
    );
}

#[test]
fn i1083_a_message_before_the_review_round_over_the_limit_of_a_message_is_refused() {
    let at = "x".repeat(MAX_CLINE_MESSAGE_CHARS);
    let s: DirectSummary = serde_json::from_value(summary_json(Some(&at))).unwrap();
    assert_eq!(s.validate(), Ok(()));
    let over = "x".repeat(MAX_CLINE_MESSAGE_CHARS + 1);
    let s: DirectSummary = serde_json::from_value(summary_json(Some(&over))).unwrap();
    assert_eq!(s.validate(), Err(DirectSummaryError::MessageTooLong));
}

#[test]
fn i1083_the_contract_file_describes_the_member() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let runtime = docs["runtime.schema.json"].to_string();
    assert!(
        runtime.contains("messageBeforeReview"),
        "the summary's member is in the contract"
    );
}
