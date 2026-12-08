//! Issue 883: a session that was stopped from outside reports no token usage (its worker cannot complete the turn: worker-api refuses a
//! fenced generation), so the run's total leaves that session out. The service counts such sessions in `cost.turnsWithoutUsage` (one
//! Turn item per session of a direct run); the `Tokens` row of the card says so, and a run whose every session reported keeps the row it
//! had.
#![allow(clippy::unwrap_used)]

use ham::pull::card;
use harness_protocol::api::v1::RunDetail;
use serde_json::json;

fn detail(without: u32) -> RunDetail {
    serde_json::from_value(json!({
        "summary": {"runId": "01M7NR6YRER7CQGR5ZV0D6D49J", "status": "complete", "phase": "delivering", "target": {"mode": "s3-only"},
                    "createdAt": "2026-11-17T07:00:00Z", "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/Admin/x", "session": 2},
        "tokensUsed": 161_336, "costUsd": 0.5,
        "cost": {"pricesVersion": "2026-10-01", "turnsWithoutUsage": without, "lines": [
            {"modelId": "us.anthropic.claude-sonnet-5", "engine": "cline", "usd": 0.5,
             "usage": {"inputTokens": 1_336, "outputTokens": 10_000, "cacheReadInputTokens": 150_000, "cacheWriteInputTokens": 0}}
        ]}
    }))
    .unwrap()
}

#[test]
fn i883_the_tokens_row_says_that_a_session_reported_no_usage() {
    let one = card(Some(&detail(1)), None).usage.unwrap();
    assert_eq!(
        one.line(),
        "Tokens    161336  USD 0.50; 1 session reported no usage and is not in this total"
    );
    let two = card(Some(&detail(2)), None).usage.unwrap();
    assert!(
        two.line()
            .ends_with("; 2 sessions reported no usage and are not in this total"),
        "{}",
        two.line()
    );
}

#[test]
fn i883_a_run_whose_sessions_all_reported_keeps_the_tokens_row() {
    assert_eq!(
        card(Some(&detail(0)), None).usage.unwrap().line(),
        "Tokens    161336  USD 0.50"
    );
}
