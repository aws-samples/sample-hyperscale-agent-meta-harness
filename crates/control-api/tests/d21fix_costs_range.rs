//! The review of the cost totals (issues 21 and 845). No record holds the input size of one model request: a direct run writes one Turn item
//! per session, the sum of its requests. A session whose summed prompt passes a model's long-context threshold may be made of many short
//! requests, each billed at the base rate, or of long ones, billed at the tier, so its cost is a range: the base price is the least it can
//! cost and the tier price the most. `GET /v1/runs/{runId}` answers `costUsd` as the low end (every turn at the base rate) and keeps the high
//! end on the `long-context` line; `GET /v1/costs` keeps `usd` as the high end and names the low end of every row that is a range in
//! `ranges`. A session at or below the threshold and a model without a tier have one exact price. The totals say how many sessions reported no
//! usage and how many runs have none yet, and the usage reads stop at the route's time limit with `partial`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, agent_item, get_logged, run_item};
use harness_protocol::store::TurnItem;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const SOL: &str = "us.openai.gpt-6.1-sol";
const R1: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3A";
const R2: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3B";
const R3: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3C";

/// A Turn item; `usage` is `[input, cache read, cache write, output]`, `None` for a session that reported none.
fn turn(run: &str, n: u32, usage: Option<[u64; 4]>) -> TurnItem {
    let mut t = json!({
        "runId": run, "agentId": "direct", "n": n, "taskTokenCiphertext": "", "startedAt": "2026-12-08T18:00:00Z",
        "rulesDigest": "", "version": 1
    });
    if let Some([input, read, write, output]) = usage {
        t["usage"] = json!({"inputTokens": input, "outputTokens": output, "cacheReadInputTokens": read, "cacheWriteInputTokens": write});
    }
    serde_json::from_value(t).unwrap()
}

fn run(w: &World, id: &str, created: &str, model: &str, turns: Vec<TurnItem>) {
    w.add_run(run_item(
        id,
        ME,
        "complete",
        created,
        json!({"mode": "s3-only"}),
    ));
    w.agents
        .lock()
        .unwrap()
        .push(agent_item(id, model, "stopped"));
    w.turns.lock().unwrap().extend(turns);
}

fn close(a: &Value, b: f64) -> bool {
    a.as_f64().is_some_and(|a| (a - b).abs() < 2e-6)
}

fn row<'a>(rows: &'a Value, key: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r["key"] == key)
        .unwrap_or_else(|| panic!("no row {key} in {rows}"))
}

/// One session of GPT-6.1 Sol made of many short requests: each sends the conversation again as cache reads, so the session's prompts add up
/// to 1,500,000 tokens (40,000 input, 1,450,000 cache reads, 10,000 cache writes) though no request came near 272,000.
const SHORT_MANY: [u64; 4] = [40_000, 1_450_000, 10_000, 20_000];

fn base_usd() -> f64 {
    (40_000.0 * 2.2 + 1_450_000.0 * 0.11 + 10_000.0 * 2.75 + 20_000.0 * 11.0) / 1e6
}

fn tier_usd() -> f64 {
    (40_000.0 * 4.4 + 1_450_000.0 * 0.22 + 10_000.0 * 5.5 + 20_000.0 * 16.5) / 1e6
}

#[tokio::test]
async fn d21fix_a_session_of_many_short_requests_past_the_threshold_is_a_range_whose_low_end_is_the_base_price()
 {
    let w = World::new();
    run(
        &w,
        R1,
        "2026-12-08T09:00:00Z",
        SOL,
        vec![turn(R1, 1, Some(SHORT_MANY))],
    );
    // The run's detail: `costUsd` is the least it can cost, the base price; the line keeps the most it can cost and says `long-context`.
    let (status, d, logs) = get_logged(&w, ME, &format!("/v1/runs/{R1}"), &[]).await;
    assert_eq!(status, 200, "{d} {logs:?}");
    assert!(close(&d["costUsd"], base_usd()), "{d}");
    let line = &d["cost"]["lines"][0];
    assert!(close(&line["usd"], tier_usd()), "{d}");
    assert_eq!(line["tier"]["kind"], "long-context", "{d}");
    // The totals: `usd` is the high end and `ranges` names the low end of each row that is a range.
    let (status, v, _) = get_logged(&w, ME, "/v1/costs", &[]).await;
    assert_eq!(status, 200, "{v}");
    assert!(close(&row(&v["byModel"], SOL)["usd"], tier_usd()), "{v}");
    for (group, key) in [("byRun", R1), ("byModel", SOL), ("byDay", "2026-12-08")] {
        assert!(
            close(&v["ranges"][group][key], base_usd()),
            "{group}/{key}: {v}"
        );
    }
}

#[tokio::test]
async fn d21fix_a_session_at_the_threshold_and_a_model_without_a_tier_have_one_exact_price() {
    let w = World::new();
    // 200,000 + 70,000 + 2,000 = 272,000 prompt tokens: at the threshold, so every request was at or below it.
    run(
        &w,
        R1,
        "2026-12-08T09:00:00Z",
        SOL,
        vec![turn(R1, 1, Some([200_000, 70_000, 2_000, 9_000]))],
    );
    run(
        &w,
        R2,
        "2026-12-08T10:00:00Z",
        SONNET,
        vec![turn(R2, 1, Some([1_000_000, 0, 0, 0]))],
    );
    let (_, d, _) = get_logged(&w, ME, &format!("/v1/runs/{R1}"), &[]).await;
    assert_eq!(d["costUsd"], d["cost"]["lines"][0]["usd"], "{d}");
    let (_, d, _) = get_logged(&w, ME, &format!("/v1/runs/{R2}"), &[]).await;
    assert!(close(&d["costUsd"], 2.0), "{d}");
    // The stage says it knows the ranges, and that there are none.
    let (_, v, _) = get_logged(&w, ME, "/v1/costs", &[]).await;
    assert_eq!(
        v["ranges"],
        json!({"byRun": {}, "byModel": {}, "byDay": {}}),
        "{v}"
    );
}

#[tokio::test]
async fn d21fix_the_totals_count_the_sessions_and_runs_that_reported_no_usage() {
    let w = World::new();
    // R1: two sessions, one stopped from outside without usage. R2: one session, no usage. R3: still working, no Turn item yet.
    run(
        &w,
        R1,
        "2026-12-08T09:00:00Z",
        SONNET,
        vec![turn(R1, 1, Some([100_000, 0, 0, 1_000])), turn(R1, 2, None)],
    );
    run(
        &w,
        R2,
        "2026-12-08T10:00:00Z",
        SONNET,
        vec![turn(R2, 1, None)],
    );
    w.add_run(run_item(
        R3,
        ME,
        "active",
        "2026-12-08T11:00:00Z",
        json!({"mode": "s3-only"}),
    ));
    let (status, v, _) = get_logged(&w, ME, "/v1/costs", &[]).await;
    assert_eq!(status, 200, "{v}");
    let runs: Vec<&str> = v["byRun"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["key"].as_str().unwrap())
        .collect();
    assert_eq!(runs, [R1], "{v}");
    // Two sessions reported no usage (R1's second, R2's one); two runs are in no row (R2 and R3).
    assert_eq!(v["sessionsWithoutUsage"], 2, "{v}");
    assert_eq!(v["runsWithoutUsage"], 2, "{v}");
}

#[tokio::test]
async fn d21fix_the_usage_reads_stop_at_the_time_limit_and_the_answer_is_partial() {
    let w = World::new();
    run(
        &w,
        R1,
        "2026-12-08T09:00:00Z",
        SONNET,
        vec![turn(R1, 1, Some([100_000, 0, 0, 1_000]))],
    );
    *w.usage_sleep.lock().unwrap() = Duration::from_secs(40);
    let started = Instant::now();
    let (status, v, logs) = get_logged(&w, ME, "/v1/costs", &[]).await;
    let took = started.elapsed();
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["partial"], true, "{v}");
    assert!(
        took < Duration::from_secs(20),
        "the route answered after {took:?}"
    );
    assert!(logs.iter().any(|l| l.contains("time limit")), "{logs:?}");
}

#[tokio::test]
async fn d21fix_a_slow_usage_read_keeps_the_runs_read_before_the_time_limit() {
    let w = World::new();
    // Nine runs: the usage reads go eight at a time, so the oldest run is read alone after the first eight, and only its read is slow.
    let ids: Vec<String> = (0..9u64).map(chat_support::ulid).collect();
    for (i, id) in ids.iter().enumerate() {
        run(
            &w,
            id,
            &format!("2026-12-08T{:02}:00:00Z", 9 + i),
            SONNET,
            vec![turn(id, 1, Some([100_000, 0, 0, 1_000]))],
        );
    }
    *w.usage_slow_for.lock().unwrap() = Some(ids[0].clone());
    let (status, v, _) = get_logged(&w, ME, "/v1/costs", &[]).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["partial"], true, "{v}");
    let runs = v["byRun"].as_array().unwrap();
    assert_eq!(
        runs.len(),
        8,
        "the eight runs read in time keep their rows: {v}"
    );
    assert!(!v.to_string().contains(ids[0].as_str()), "{v}");
}
