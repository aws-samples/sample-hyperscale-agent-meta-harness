//! Issue 1110 (protocol 1.73.0): the summary lists the rounds of the goal loop.
//!
//! One thing changed on the wire: `DirectSummary` takes the member `goalRounds`, the rounds the worker read in the goal loop's rounds log
//! (the rounds a prompt of the harness started and the rounds the goal plugin started by itself, which have no try in `attempts`): for each
//! the engine process it ran in, its number there, the engine's times of its start and end, the engine's word for its end and its model
//! calls; at most `MAX_DIRECT_ATTEMPTS`, the first and the last ones, with how many were left out between them. A run whose loop wrote no
//! round leaves the member out, so its summary is byte for byte one of protocol 1.72.0, and a summary written before the member reads as none.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::direct::{
    DirectGoalRound, DirectGoalRounds, DirectSummary, DirectSummaryError, MAX_DIRECT_ATTEMPTS,
    MAX_DIRECT_DETAIL_CHARS,
};
use serde_json::{Value, json};

const RUN: &str = "01K6A0000000000000000000S7";

fn summary_json() -> Value {
    json!({
        "schemaVersion": 1,
        "runId": RUN, "agentId": "direct", "turn": 1,
        "outcome": "reported_done",
        "label": "Cline reported done",
        "detail": null,
        "stopReason": "end_turn",
        "turnOutcome": "completed",
        "clineMessage": "Added percent_change(a, b) and its tests.",
        "error": null,
        "model": {"id": "us.anthropic.claude-opus-5-5", "region": "us-east-1", "pinned": "us.anthropic.claude-opus-5-5"},
        "engine": {"name": "cline", "version": "3.0.71", "binarySha256": "cd".repeat(32)},
        "rules": [{"name": "00-my-rules.md", "sha256": "ef".repeat(32), "bytes": 2943}],
        "rulesPreflight": {"ran": true, "ms": 812},
        "request": {"sha256": "9f".repeat(32), "promptBytes": 123},
        "nudge": {"requested": false, "honored": false},
        "usage": {"inputTokens": 1000, "outputTokens": 200, "cacheReadInputTokens": 30, "cacheWriteInputTokens": 4},
        "toolCalls": 41,
        "timing": {"startedAt": "2026-12-02T22:31:40Z", "endedAt": "2026-12-03T00:34:05Z", "wallS": 7338, "promptS": 7300, "maxSilentGapS": 84},
        "git": {"baseSha": "1".repeat(40), "headSha": "2".repeat(40), "committedByHarness": false, "filesChanged": 12,
                "bundleUri": format!("s3://example-bucket/runs/{RUN}/agents/direct/turns/1/bundle"), "bundleBytes": 123_456},
        "snapshots": {"count": 5, "lastAt": "2026-12-03T00:30:00Z"},
        "packages": {"enabled": true, "requests": 57, "bytes": 123_456_789,
                     "byPrefix": {"go": 0, "maven": 0, "npm": 10, "pypi": 40}, "statuses": {"200": 55, "404": 2}},
        "faultHint": null,
        "versions": {"agentd": "0.1.0", "protocol": "1.78.0"}
    })
}

fn round(process: u32, n: u64, ended: bool) -> DirectGoalRound {
    DirectGoalRound {
        process,
        n,
        started_at: Some("2026-12-02T23:47:49Z".into()),
        ended_at: ended.then(|| "2026-12-03T00:15:40Z".into()),
        status: ended.then(|| "completed".into()),
        iterations: ended.then_some(17),
        changed_files: None,
    }
}

// Protocol 1.75.0: a round carries how many files of the work it changed, when the worker measured it; 0 is a round that changed none.
#[test]
fn i1110_a_round_carries_the_files_it_changed_when_they_were_measured() {
    let mut r = round(1, 2, true);
    r.changed_files = Some(3);
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["changedFiles"], 3, "{v}");
    let back: DirectGoalRound = serde_json::from_value(v).unwrap();
    assert_eq!(back, r);
    r.changed_files = Some(0);
    assert_eq!(serde_json::to_value(&r).unwrap()["changedFiles"], 0);
}

// Protocol 1.75.0: a round whose files were not measured leaves the member out, as a round of 1.74.0, and reads back as not measured.
#[test]
fn i1110_a_round_whose_files_were_not_measured_is_a_round_of_1_74_0() {
    let v = serde_json::to_value(round(1, 2, true)).unwrap();
    assert!(v.get("changedFiles").is_none(), "{v}");
    let old = json!({"process": 1, "n": 2, "status": "completed", "iterations": 17});
    let back: DirectGoalRound = serde_json::from_value(old).unwrap();
    assert_eq!(back.changed_files, None);
}

#[test]
fn i1110_a_round_carries_its_process_number_times_word_and_model_calls() {
    let v = serde_json::to_value(round(1, 2, true)).unwrap();
    assert_eq!(
        v,
        json!({"process": 1, "n": 2, "startedAt": "2026-12-02T23:47:49Z", "endedAt": "2026-12-03T00:15:40Z",
               "status": "completed", "iterations": 17})
    );
    let back: DirectGoalRound = serde_json::from_value(v).unwrap();
    assert_eq!(back, round(1, 2, true));
}

#[test]
fn i1110_a_round_with_no_end_line_leaves_the_end_members_out() {
    let v = serde_json::to_value(round(1, 3, false)).unwrap();
    for gone in ["endedAt", "status", "iterations"] {
        assert!(v.get(gone).is_none(), "{v}");
    }
}

#[test]
fn i1110_the_summary_carries_the_rounds_and_the_count_left_out() {
    let mut v = summary_json();
    v["goalRounds"] =
        json!({"rounds": [serde_json::to_value(round(1, 1, true)).unwrap()], "leftOut": 4});
    let s: DirectSummary = serde_json::from_value(v.clone()).unwrap();
    let g = s.goal_rounds.as_ref().unwrap();
    assert_eq!(g.rounds, vec![round(1, 1, true)]);
    assert_eq!(g.left_out, 4);
    assert_eq!(serde_json::to_value(&s).unwrap(), v);
    s.validate().unwrap();
}

#[test]
fn i1110_a_summary_without_rounds_is_the_summary_of_1_72_0() {
    let s: DirectSummary = serde_json::from_value(summary_json()).unwrap();
    assert_eq!(s.goal_rounds, None);
    assert_eq!(serde_json::to_value(&s).unwrap(), summary_json());
    let none_left = DirectGoalRounds {
        rounds: vec![round(1, 1, true)],
        left_out: 0,
    };
    assert!(
        serde_json::to_value(none_left)
            .unwrap()
            .get("leftOut")
            .is_none()
    );
}

#[test]
fn i1110_validate_refuses_more_rounds_than_the_limit_and_a_word_that_is_too_long() {
    let mut s: DirectSummary = serde_json::from_value(summary_json()).unwrap();
    s.goal_rounds = Some(DirectGoalRounds {
        rounds: (1..=MAX_DIRECT_ATTEMPTS as u64)
            .map(|n| round(1, n, true))
            .collect(),
        left_out: 0,
    });
    s.validate().unwrap();
    s.goal_rounds
        .as_mut()
        .unwrap()
        .rounds
        .push(round(1, 999, true));
    assert_eq!(s.validate(), Err(DirectSummaryError::TooManyGoalRounds));
    let mut long = round(1, 1, true);
    long.status = Some("x".repeat(MAX_DIRECT_DETAIL_CHARS + 1));
    s.goal_rounds = Some(DirectGoalRounds {
        rounds: vec![long],
        left_out: 0,
    });
    assert_eq!(s.validate(), Err(DirectSummaryError::DetailTooLong));
}

#[test]
fn i1110_the_protocol_is_1_78_0() {
    assert_eq!(PROTOCOL_VERSION, "1.78.0");
}

#[test]
fn i1110_a_schema_of_the_contract_names_the_member() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let named = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .any(|e| {
            std::fs::read_to_string(e.path())
                .unwrap()
                .contains("\"goalRounds\"")
        });
    assert!(named, "no schema under {} names goalRounds", dir.display());
}
