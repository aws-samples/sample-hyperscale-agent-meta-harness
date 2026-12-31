//! Issues 894, 21 and 1290: a run costs what its model calls cost, each at its own model and size. The Turn item holds one sum per model and
//! size (`usageByModel`): `short` and `long` calls have one exact price, and `unsplit` is a total above the threshold whose requests the engine
//! did not tell apart, a range. What `usage` holds beyond the sums, and the whole of a turn of a worker without them, is judged as one total of
//! the run's own model, as before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, agent_item, get_logged, run_item};
use control_api::cost::pinned;
use ham_core::models::builtin_catalog;
use serde_json::{Value, json};

const OPUS: &str = "us.anthropic.claude-opus-5-5";
const SOL: &str = "us.openai.gpt-6.2-sol";
const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3A";

/// The four counts in the order input, cache read, cache write, output.
type Counts = [u64; 4];

fn usage([input, read, write, output]: Counts) -> Value {
    json!({"inputTokens": input, "cacheReadInputTokens": read, "cacheWriteInputTokens": write, "outputTokens": output})
}

/// The USD of `counts` at `rates` (input, cache read, cache write, output, per million).
fn usd(counts: Counts, rates: [f64; 4]) -> f64 {
    counts
        .iter()
        .zip(rates)
        .map(|(n, r)| *n as f64 * r)
        .sum::<f64>()
        / 1e6
}

const OPUS_RATES: [f64; 4] = [4.4, 0.22, 5.5, 22.0];
const SONNET_RATES: [f64; 4] = [2.0, 0.1, 2.5, 10.0];
const SOL_SHORT: [f64; 4] = [2.2, 0.11, 2.75, 11.0];
const SOL_LONG: [f64; 4] = [4.4, 0.22, 5.5, 16.5];

fn close(a: &Value, b: f64) -> bool {
    a.as_f64().is_some_and(|a| (a - b).abs() < 2e-6)
}

/// The detail and the cost totals of a run on `model` with one ended turn: its `usage` and its sums.
async fn answers(model: &str, total: Counts, sums: &[(&str, &str, Counts)]) -> (Value, Value) {
    let w = World::new();
    w.add_run(run_item(
        RUN,
        ME,
        "complete",
        "2026-12-30T09:00:00Z",
        json!({"mode": "s3-only"}),
    ));
    w.agents
        .lock()
        .unwrap()
        .push(agent_item(RUN, model, "stopped"));
    let mut turn = json!({
        "runId": RUN, "agentId": "direct", "n": 1, "taskTokenCiphertext": "", "startedAt": "2026-12-30T09:00:00Z",
        "rulesDigest": "", "version": 1, "usage": usage(total)
    });
    if !sums.is_empty() {
        turn["usageByModel"] = sums
            .iter()
            .map(|(m, size, c)| json!({"modelId": m, "size": size, "usage": usage(*c)}))
            .collect();
    }
    w.turns
        .lock()
        .unwrap()
        .push(serde_json::from_value(turn).unwrap());
    let (status, detail, _) = get_logged(&w, ME, &format!("/v1/runs/{RUN}"), &[]).await;
    assert_eq!(status, 200, "{detail}");
    let (status, costs, _) = get_logged(&w, ME, "/v1/costs", &[]).await;
    assert_eq!(status, 200, "{costs}");
    (detail, costs)
}

fn line<'a>(detail: &'a Value, model: &str) -> &'a Value {
    let lines = detail["cost"]["lines"].as_array().unwrap();
    lines
        .iter()
        .find(|l| l["modelId"] == model)
        .unwrap_or_else(|| panic!("no line of {model}: {detail}"))
}

fn no_range(costs: &Value) {
    assert_eq!(
        costs["ranges"],
        json!({"byRun": {}, "byModel": {}, "byDay": {}}),
        "{costs}"
    );
}

#[tokio::test]
async fn i894_a_run_that_switched_models_costs_each_part_at_its_own_rate() {
    let (on_opus, on_sonnet) = (
        [40_000, 9_000_000, 300_000, 50_000],
        [60_000, 20_000_000, 500_000, 90_000],
    );
    let (d, c) = answers(
        OPUS,
        [100_000, 29_000_000, 800_000, 140_000],
        &[(OPUS, "short", on_opus), (SONNET, "short", on_sonnet)],
    )
    .await;
    let (opus, sonnet) = (usd(on_opus, OPUS_RATES), usd(on_sonnet, SONNET_RATES));
    assert!(
        close(&d["costUsd"], opus + sonnet),
        "want {opus} + {sonnet}: {d}"
    );
    assert!(close(&line(&d, OPUS)["usd"], opus), "{d}");
    assert!(close(&line(&d, SONNET)["usd"], sonnet), "{d}");
    assert_eq!(d["tokensUsed"], 30_040_000, "{d}");
    assert_eq!(c["byModel"].as_array().unwrap().len(), 2, "{c}");
    no_range(&c);
}

#[tokio::test]
async fn i21_a_long_and_a_short_request_of_one_run_have_one_exact_price() {
    // Nine short requests that pass the threshold only in sum, and one of 300,000 prompt tokens.
    let (short, long) = (
        [20_000, 1_400_000, 80_000, 9_000],
        [10_000, 280_000, 10_000, 2_000],
    );
    let (d, c) = answers(
        SOL,
        [30_000, 1_680_000, 90_000, 11_000],
        &[(SOL, "short", short), (SOL, "long", long)],
    )
    .await;
    let want = usd(short, SOL_SHORT) + usd(long, SOL_LONG);
    let l = line(&d, SOL);
    assert!(close(&l["usd"], want), "want {want}: {d}");
    assert!(close(&d["costUsd"], want), "want {want}: {d}");
    assert_eq!(l["tier"]["kind"], "per-call", "{d}");
    assert!(l.get("lowUsd").is_none(), "{d}");
    assert!(
        close(
            &l["cacheReadUsd"],
            (1_400_000.0 * 0.11 + 280_000.0 * 0.22) / 1e6
        ),
        "{d}"
    );
    no_range(&c);
}

#[tokio::test]
async fn i894_an_older_workers_turn_is_one_total_with_both_ends_on_its_line() {
    let total = [40_000, 1_450_000, 10_000, 20_000];
    let (d, c) = answers(SOL, total, &[]).await;
    let (low, high) = (usd(total, SOL_SHORT), usd(total, SOL_LONG));
    let l = line(&d, SOL);
    assert_eq!(l["tier"]["kind"], "long-context", "{d}");
    assert!(close(&l["usd"], high) && close(&d["costUsd"], low), "{d}");
    assert!(
        close(&l["lowUsd"], low),
        "the line names its low end {low}: {d}"
    );
    assert!(close(&c["ranges"]["byModel"][SOL], low), "{c}");
}

#[tokio::test]
async fn i21_only_the_unsplit_part_of_a_run_is_a_range() {
    let (long, unsplit) = (
        [10_000, 280_000, 10_000, 2_000],
        [5_000, 600_000, 5_000, 3_000],
    );
    let (d, _) = answers(
        SOL,
        [15_000, 880_000, 15_000, 5_000],
        &[(SOL, "long", long), (SOL, "unsplit", unsplit)],
    )
    .await;
    let exact = usd(long, SOL_LONG);
    let l = line(&d, SOL);
    assert_eq!(l["tier"]["kind"], "long-context", "{d}");
    assert!(close(&l["usd"], exact + usd(unsplit, SOL_LONG)), "{d}");
    assert!(close(&l["lowUsd"], exact + usd(unsplit, SOL_SHORT)), "{d}");
    assert_eq!(d["costUsd"], l["lowUsd"], "{d}");
}

#[tokio::test]
async fn i894_tokens_beyond_the_sums_are_counted_on_the_runs_own_model() {
    let (d, _) = answers(OPUS, [100, 0, 0, 10], &[(SONNET, "short", [60, 0, 0, 10])]).await;
    assert!(
        close(&line(&d, OPUS)["usd"], usd([40, 0, 0, 0], OPUS_RATES)),
        "{d}"
    );
    assert!(
        close(&line(&d, SONNET)["usd"], usd([60, 0, 0, 10], SONNET_RATES)),
        "{d}"
    );
    assert_eq!(d["tokensUsed"], 110, "{d}");
}

/// The worker sorts requests by one threshold, so every tier of the table must have it.
#[test]
fn i894_every_tier_of_the_table_has_the_threshold_the_worker_sorts_by() {
    let tiers: Vec<_> = pinned()
        .models
        .iter()
        .filter_map(|m| m.tier.as_ref())
        .collect();
    assert!(tiers.len() >= 8);
    for t in tiers {
        assert_eq!(
            t.above_input_tokens,
            harness_protocol::common::LONG_CONTEXT_TOKENS
        );
    }
}

/// The second routes: id, then input, cache write, cache read and output, short and above the threshold.
#[test]
fn i894_every_second_route_of_the_catalog_has_its_published_price() {
    let want = [
        (
            "global.openai.gpt-6.2-sol",
            [2.0, 2.5, 0.1, 10.0],
            Some([4.0, 5.0, 0.2, 15.0]),
        ),
        (
            "global.openai.gpt-6.2-astra",
            [8.0, 10.0, 0.4, 40.0],
            Some([16.0, 20.0, 0.8, 60.0]),
        ),
        (
            "global.openai.gpt-6.1-sol",
            [2.0, 2.5, 0.1, 10.0],
            Some([4.0, 5.0, 0.2, 15.0]),
        ),
        (
            "global.openai.gpt-6-astra",
            [10.0, 12.5, 1.0, 50.0],
            Some([20.0, 25.0, 2.0, 75.0]),
        ),
        (
            "global.anthropic.claude-opus-5-5",
            [4.0, 5.0, 0.2, 20.0],
            None,
        ),
        (
            "global.anthropic.claude-opus-5-6",
            [4.0, 5.0, 0.2, 20.0],
            None,
        ),
        (
            "us.anthropic.claude-sonnet-5-5",
            [2.2, 2.75, 0.11, 11.0],
            None,
        ),
        (
            "us.anthropic.claude-fable-5-2",
            [8.8, 11.0, 0.22, 44.0],
            None,
        ),
    ];
    let catalog = builtin_catalog();
    let mut routes: Vec<String> = Vec::new();
    for engine in catalog.engines() {
        for m in catalog.for_engine(engine).unwrap().models() {
            routes.extend(m.alternate_routes.iter().map(|r| r.id.clone()));
        }
    }
    routes.sort();
    let mut ids: Vec<&str> = want.iter().map(|w| w.0).collect();
    ids.sort_unstable();
    assert_eq!(routes, ids, "the second routes of the catalog");
    for (id, short, long) in want {
        let row = pinned()
            .price(id)
            .unwrap_or_else(|| panic!("{id} has no row in cost/prices.json"));
        assert_eq!(
            [row.input, row.cache_write, row.cache_read, row.output],
            short,
            "{id}"
        );
        let tier = row.tier.as_ref();
        assert_eq!(
            tier.map(|t| [t.input, t.cache_write, t.cache_read, t.output]),
            long,
            "{id}"
        );
        assert!(
            row.source.ends_with("read on 30 December 2026"),
            "{id}: {}",
            row.source
        );
    }
}
