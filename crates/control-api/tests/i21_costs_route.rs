//! Issue 21: `GET /v1/costs`, the caller's cost totals by run, by model and by UTC day. Each run is priced as `GET /v1/runs/{runId}`
//! prices it (`cost::run_cost` over the run's Agent and Turn items); a run's day is the UTC day it was created; `since` and `until`
//! (`YYYY-MM-DD`, both inclusive) choose the runs by that day. The runs are the caller's own (the run list's owner partition, read with
//! its own page and cursor); another caller's run is never counted. A run whose usage cannot be read is left out and the answer says
//! `partial`. The route writes nothing.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, OTHER, PAGE, SONNET, World, agent_item, get_logged, run_item, ulid};
use harness_protocol::api::v1::CostsResponse;
use harness_protocol::store::TurnItem;
use serde_json::{Value, json};

const SOL: &str = "us.openai.gpt-6.1-sol";

fn turn(run: &str, n: u32, input: u64, read: u64, write: u64, output: u64) -> TurnItem {
    serde_json::from_value(json!({
        "runId": run, "agentId": "direct", "n": n, "taskTokenCiphertext": "", "startedAt": "2026-12-08T18:00:00Z",
        "rulesDigest": "", "version": 1,
        "usage": {"inputTokens": input, "outputTokens": output, "cacheReadInputTokens": read, "cacheWriteInputTokens": write}
    }))
    .unwrap()
}

/// A run of `owner` created at `created` on `model`, with one turn of `input` uncached input tokens and 1,000 output tokens.
fn seed(w: &World, run: &str, owner: &str, created: &str, model: &str, input: u64) {
    w.add_run(run_item(
        run,
        owner,
        "complete",
        created,
        json!({"mode": "s3-only"}),
    ));
    let mut a = agent_item(run, model, "stopped");
    a.model_id = model.into();
    w.agents.lock().unwrap().push(a);
    w.turns
        .lock()
        .unwrap()
        .push(turn(run, 1, input, 10_000, 2_000, 1_000));
}

async fn costs(w: &World, caller: &str, query: &[(&str, &str)]) -> (u16, Value, Vec<String>) {
    let (status, body, logs) = get_logged(w, caller, "/v1/costs", query).await;
    (status, body, logs)
}

fn row<'a>(rows: &'a Value, key: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r["key"] == key)
        .unwrap_or_else(|| panic!("no row {key} in {rows}"))
}

fn close(a: &Value, b: f64) -> bool {
    (a.as_f64().unwrap() - b).abs() < 2e-6
}

/// The USD of one seeded turn on Claude Sonnet 5.5: `input` x 2.00, 10,000 x 0.20, 2,000 x 2.50 and 1,000 x 10.00 per million.
fn sonnet_usd(input: u64) -> f64 {
    (input as f64 * 2.0 + 10_000.0 * 0.2 + 2_000.0 * 2.5 + 1_000.0 * 10.0) / 1e6
}

const R1: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3A";
const R2: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3B";
const R3: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3C";
const THEIRS: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3D";

fn world() -> World {
    let w = World::new();
    seed(&w, R1, ME, "2026-12-08T09:00:00Z", SONNET, 100_000);
    seed(&w, R2, ME, "2026-12-08T23:59:59Z", SONNET, 50_000);
    seed(&w, R3, ME, "2026-12-09T00:00:00Z", SOL, 300_000);
    seed(&w, THEIRS, OTHER, "2026-12-08T10:00:00Z", SONNET, 9_000_000);
    w
}

#[tokio::test]
async fn i21_the_route_sums_the_callers_runs_by_run_model_and_day() {
    let w = world();
    let (status, v, logs) = costs(&w, ME, &[]).await;
    assert_eq!(status, 200, "{v} {logs:?}");
    let answer: CostsResponse = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(answer.prices_version, control_api::cost::pinned().version);
    assert!(!answer.partial, "{v}");
    // One row per run of the caller, newest first; the other caller's run is in no row and no total.
    let runs: Vec<&str> = answer.by_run.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(runs, [R3, R2, R1], "{v}");
    assert!(!v.to_string().contains(THEIRS), "{v}");
    assert!(
        close(&row(&v["byRun"], R1)["usd"], sonnet_usd(100_000)),
        "{v}"
    );
    assert_eq!(row(&v["byRun"], R1)["usage"]["inputTokens"], 100_000);
    // By model: the two Sonnet runs together; the Sol run is above the threshold (300,000 + 12,000 prompt tokens) and at its tier.
    let sonnet = row(&v["byModel"], SONNET);
    assert!(
        close(&sonnet["usd"], sonnet_usd(100_000) + sonnet_usd(50_000)),
        "{v}"
    );
    assert_eq!(sonnet["usage"]["inputTokens"], 150_000);
    let sol = (300_000.0 * 4.4 + 10_000.0 * 0.22 + 2_000.0 * 5.5 + 1_000.0 * 16.5) / 1e6;
    assert!(close(&row(&v["byModel"], SOL)["usd"], sol), "{v}");
    // By UTC day of the run's creation: a run created at 23:59:59 counts on its day, one at 00:00:00 on the next.
    let days: Vec<&str> = answer.by_day.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(days, ["2026-12-08", "2026-12-09"], "{v}");
    assert!(
        close(
            &row(&v["byDay"], "2026-12-08")["usd"],
            sonnet_usd(100_000) + sonnet_usd(50_000)
        ),
        "{v}"
    );
    assert!(close(&row(&v["byDay"], "2026-12-09")["usd"], sol), "{v}");
    // The cache dollars are split out on every row: 2,000 cache write and 10,000 cache read tokens of each Sonnet run.
    assert!(
        close(&sonnet["cacheWriteUsd"], 2.0 * 2_000.0 * 2.5 / 1e6),
        "{v}"
    );
    assert!(
        close(&sonnet["cacheReadUsd"], 2.0 * 10_000.0 * 0.2 / 1e6),
        "{v}"
    );
    // The other caller sees only their own run.
    let (status, v, _) = costs(&w, OTHER, &[]).await;
    assert_eq!(status, 200);
    let runs: Vec<&str> = v["byRun"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["key"].as_str().unwrap())
        .collect();
    assert_eq!(runs, [THEIRS], "{v}");
    // The route writes nothing.
    assert_eq!(w.count("blob_put"), 0);
    assert_eq!(w.count("put_"), 0);
}

#[tokio::test]
async fn i21_since_and_until_choose_the_runs_by_their_utc_day() {
    let w = world();
    let (status, v, _) = costs(&w, ME, &[("since", "2026-12-09")]).await;
    assert_eq!(status, 200, "{v}");
    let runs: Vec<&str> = v["byRun"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["key"].as_str().unwrap())
        .collect();
    assert_eq!(runs, [R3], "{v}");
    let (_, v, _) = costs(&w, ME, &[("until", "2026-12-08")]).await;
    let runs: Vec<&str> = v["byRun"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["key"].as_str().unwrap())
        .collect();
    assert_eq!(runs, [R2, R1], "{v}");
    let (_, v, _) = costs(&w, ME, &[("since", "2026-12-08"), ("until", "2026-12-08")]).await;
    assert_eq!(v["byDay"].as_array().unwrap().len(), 1, "{v}");
    // A day the route cannot read, or a range that ends before it starts, is a 400 that reads nothing.
    for query in [
        vec![("since", "2026-13-01")],
        vec![("until", "yesterday")],
        vec![("since", "2026-12-09T00:00:00Z")],
        vec![("since", "2026-12-09"), ("until", "2026-12-08")],
    ] {
        let before = w.count("list_runs");
        let (status, v, _) = costs(&w, ME, &query).await;
        assert_eq!(
            (status, v["code"].as_str()),
            (400, Some("bad-request")),
            "{query:?}: {v}"
        );
        assert_eq!(w.count("list_runs"), before, "{query:?}");
    }
    // A run without usage has no row; the route answers an empty list, not an error.
    let empty = World::new();
    empty.add_run(run_item(
        R1,
        ME,
        "active",
        "2026-12-08T09:00:00Z",
        json!({"mode": "s3-only"}),
    ));
    let (status, v, _) = costs(&empty, ME, &[]).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["byRun"], json!([]), "{v}");
    assert!(v.get("partial").is_none(), "{v}");
}

#[tokio::test]
async fn i21_a_run_whose_usage_cannot_be_read_is_left_out_and_the_answer_is_partial() {
    let w = world();
    *w.usage_down_for.lock().unwrap() = Some(R2.into());
    let (status, v, logs) = costs(&w, ME, &[]).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["partial"], true, "{v}");
    let runs: Vec<&str> = v["byRun"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["key"].as_str().unwrap())
        .collect();
    assert_eq!(runs, [R3, R1], "{v}");
    assert!(
        close(&row(&v["byModel"], SONNET)["usd"], sonnet_usd(100_000)),
        "{v}"
    );
    assert!(
        logs.iter().any(|l| l.contains(R2)),
        "the reason goes to the log: {logs:?}"
    );
    assert!(
        !v.to_string().contains("usage read"),
        "the store's text stays out of the answer: {v}"
    );
}

#[tokio::test]
async fn i21_a_model_without_a_price_makes_the_totals_partial() {
    // A model id with no row of the price table.
    let w = world();
    seed(
        &w,
        "01K5ZQ4T8M3N6P7R9S0V1W2X3E",
        ME,
        "2026-12-09T08:00:00Z",
        "us.example.unpriced",
        1_000,
    );
    let (status, v, _) = costs(&w, ME, &[]).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        v["partial"], true,
        "its tokens count and its USD is not known: {v}"
    );
    assert_eq!(
        row(&v["byModel"], "us.example.unpriced")["usage"]["inputTokens"],
        1_000
    );
}

#[tokio::test]
async fn i21_the_route_reads_the_run_list_with_its_own_pages_and_cursor() {
    let w = World::new();
    // More runs than one page of the run list: every run of the caller is counted, page after page.
    let n = PAGE as u64 + 5;
    for i in 0..n {
        let id = ulid(i);
        seed(
            &w,
            &id,
            ME,
            &format!("2026-12-08T{:02}:{:02}:00Z", i / 60, i % 60),
            SONNET,
            1_000,
        );
    }
    let (status, v, _) = costs(&w, ME, &[]).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["byRun"].as_array().unwrap().len() as u64, n);
    assert!(v.get("partial").is_none(), "{v}");
    assert_eq!(w.count("list_runs"), 2, "two pages of the run list");
    assert!(
        close(
            &row(&v["byDay"], "2026-12-08")["usd"],
            n as f64 * sonnet_usd(1_000)
        ),
        "{v}"
    );
}
