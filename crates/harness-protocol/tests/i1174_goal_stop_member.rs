//! Issue 1174 (protocol 1.78.0): the summary names the goal loop's stop.
//!
//! One thing changed on the wire: `DirectSummary` takes the member `goalStop` (`DirectGoalStop`), written by the worker when the goal
//! loop's brake ended the run: the brake's rule word and `workFiles`, how many files of the delivered work differ from the run's base
//! when the harness's own record paths are left out (committed or not). run-session reads it to end such a run `stalled`, never the words
//! of the detail. A run the goal loop did not stop leaves the member out, so its summary is byte for byte one of protocol 1.77.0, and a
//! summary written before the member reads as none.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::direct::{
    DirectGoalStop, DirectSummary, DirectSummaryError, GOAL_NO_PROGRESS_RULES,
};
use serde_json::{Value, json};

const RUN: &str = "01K6A0000000000000000000S7";
const DETAIL: &str = "The harness ended the run: Cline made no progress in 20 minutes: no file changed and 31 of 40 tool calls counted as no progress. Rule: round-no-progress.";

fn summary_json() -> Value {
    json!({
        "schemaVersion": 1,
        "runId": RUN, "agentId": "direct", "turn": 1,
        "outcome": "stopped_other",
        "label": "Cline stopped: the harness ended the run (Cline made no progress in 20 minutes: no file changed and 31 of 40 tool calls counted as no progress)",
        "detail": DETAIL,
        "stopReason": "cancelled",
        "turnOutcome": "completed",
        "clineMessage": "I read the parser.",
        "error": null,
        "model": {"id": "us.anthropic.claude-opus-5-5", "region": "us-east-1", "pinned": "us.anthropic.claude-opus-5-5"},
        "engine": {"name": "cline", "version": "3.0.71", "binarySha256": "cd".repeat(32)},
        "rules": [{"name": "00-my-rules.md", "sha256": "ef".repeat(32), "bytes": 2943}],
        "rulesPreflight": {"ran": true, "ms": 812},
        "request": {"sha256": "9f".repeat(32), "promptBytes": 123},
        "nudge": {"requested": false, "honored": false},
        "usage": {"inputTokens": 1000, "outputTokens": 200, "cacheReadInputTokens": 30, "cacheWriteInputTokens": 4},
        "toolCalls": 41,
        "timing": {"startedAt": "2026-12-04T07:20:00Z", "endedAt": "2026-12-04T08:50:00Z", "wallS": 5400, "promptS": 5380, "maxSilentGapS": 84},
        "git": {"baseSha": "1".repeat(40), "headSha": "2".repeat(40), "committedByHarness": true, "filesChanged": 3,
                "bundleUri": format!("s3://example-bucket/runs/{RUN}/agents/direct/turns/1/bundle"), "bundleBytes": 123_456},
        "snapshots": {"count": 5, "lastAt": "2026-12-04T08:45:00Z"},
        "packages": {"enabled": true, "requests": 0, "bytes": 0, "byPrefix": {}, "statuses": {}},
        "faultHint": null,
        "versions": {"agentd": "0.1.0", "protocol": "1.78.0"}
    })
}

fn stop(rule: &str, work_files: Option<u32>) -> DirectGoalStop {
    DirectGoalStop {
        rule: rule.into(),
        work_files,
    }
}

#[test]
fn i1174_the_summary_carries_the_goal_loops_stop() {
    let mut v = summary_json();
    v["goalStop"] = json!({"rule": "round-no-progress", "workFiles": 0});
    let s: DirectSummary = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(s.goal_stop, Some(stop("round-no-progress", Some(0))));
    assert_eq!(
        serde_json::to_value(&s).unwrap(),
        v,
        "TRIGGER PRESENT: the summary drops goalStop"
    );
    s.validate().unwrap();
}

#[test]
fn i1174_a_stop_whose_tree_was_not_counted_leaves_work_files_out() {
    let v = serde_json::to_value(stop("no-progress", None)).unwrap();
    assert_eq!(v, json!({"rule": "no-progress"}));
    let back: DirectGoalStop = serde_json::from_value(v).unwrap();
    assert_eq!(back.work_files, None);
}

#[test]
fn i1174_a_summary_without_the_stop_is_the_summary_of_1_77_0() {
    let s: DirectSummary = serde_json::from_value(summary_json()).unwrap();
    assert_eq!(s.goal_stop, None);
    assert_eq!(serde_json::to_value(&s).unwrap(), summary_json());
}

#[test]
fn i1174_validate_refuses_a_rule_that_is_not_a_plain_word() {
    for bad in ["", "Round No Progress", "no_progress!", &"x".repeat(33)] {
        let mut v = summary_json();
        v["goalStop"] = json!({"rule": bad, "workFiles": 0});
        let s: DirectSummary = serde_json::from_value(v).unwrap();
        assert_eq!(
            s.validate(),
            Err(DirectSummaryError::GoalStopInvalid),
            "{bad:?}"
        );
    }
}

#[test]
fn i1174_only_a_no_progress_rule_with_no_work_file_left_no_work() {
    assert_eq!(
        GOAL_NO_PROGRESS_RULES,
        [
            "round-no-progress",
            "no-progress",
            "text-only-stall",
            "dead-loop"
        ]
    );
    for rule in GOAL_NO_PROGRESS_RULES {
        assert!(stop(rule, Some(0)).left_no_work(), "{rule}");
        assert!(!stop(rule, Some(1)).left_no_work(), "{rule}");
        // Unknown is never "no change".
        assert!(!stop(rule, None).left_no_work(), "{rule}");
    }
    for rule in [
        "blocked-twice",
        "unfinished-claim",
        "goal-cleared",
        "later-rule",
    ] {
        assert!(!stop(rule, Some(0)).left_no_work(), "{rule}");
    }
}

#[test]
fn i1174_the_protocol_is_1_79_0() {
    assert_eq!(PROTOCOL_VERSION, "1.79.0");
}

#[test]
fn i1174_a_schema_of_the_contract_names_the_member() {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/runtime.schema.json"),
    )
    .unwrap();
    assert!(
        text.contains("\"goalStop\""),
        "runtime.schema.json names goalStop"
    );
    assert!(
        text.contains("\"DirectGoalStop\""),
        "runtime.schema.json defines DirectGoalStop"
    );
}
