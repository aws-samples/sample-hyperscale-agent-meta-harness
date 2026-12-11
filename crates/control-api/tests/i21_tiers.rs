//! A row of the price table may carry a `tier`: the input tokens of one request above which the whole request is billed at the tier's
//! four rates. A Turn item holds the sum of its requests' usage and no record holds the size of one request, so a turn whose prompt
//! (input plus cache reads plus cache writes) is at or below the threshold is priced at the base rate, exactly, and a turn above it at
//! the tier, the most it can cost: its cost line then says `long-context`, the mark of a range whose low end is the base rate. A row
//! without a tier prices as it always did. Every priced line carries the part of its USD that the cache writes and the cache reads cost.
#![allow(clippy::unwrap_used)]

use control_api::cost::{PINNED_PRICES, PriceTable, pinned, round_usd, run_cost};
use harness_protocol::api::v1::CostLine;
use harness_protocol::store::{AgentItem, TurnItem};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const RUN: &str = "01M3FQCYQKGQNSYW8H5F72X81Y";
const SOL: &str = "us.openai.gpt-6.1-sol";
const ASTRA: &str = "us.openai.gpt-6-astra";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const THRESHOLD: u64 = 272_000;

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 2e-6
}

fn agent(model: &str) -> AgentItem {
    serde_json::from_value(json!({
        "runId": RUN, "agentId": "direct", "taskId": "root", "attempt": 1,
        "runtimeArn": "arn:aws:bedrock-agentcore:us-east-1:111122223333:runtime/hamh_direct_harness_worker_python-x",
        "runtimeSessionId": format!("{RUN}-direct-g1"), "generation": 1, "engine": "cline",
        "engineVersion": "3.0.71", "transport": "acp", "modelId": model,
        "pool": "direct", "status": "stopped", "version": 1
    }))
    .unwrap()
}

/// A turn with `input` uncached input tokens, `read` and `write` cache tokens and `output` output tokens.
fn turn(n: u32, input: u64, read: u64, write: u64, output: u64) -> TurnItem {
    serde_json::from_value(json!({
        "runId": RUN, "agentId": "direct", "n": n, "taskTokenCiphertext": "", "startedAt": "2026-12-09T18:00:00Z",
        "rulesDigest": "", "version": 1,
        "usage": {"inputTokens": input, "outputTokens": output, "cacheReadInputTokens": read, "cacheWriteInputTokens": write}
    }))
    .unwrap()
}

fn line(model: &str, turns: &[TurnItem], prices: &PriceTable) -> CostLine {
    let c = run_cost(&[agent(model)], turns, &BTreeMap::new(), prices).unwrap();
    assert_eq!(c.lines.len(), 1, "{c:?}");
    c.lines[0].clone()
}

/// USD of tokens at four rates per 1M tokens (input, cache write, cache read, output).
fn at(rates: [f64; 4], input: u64, read: u64, write: u64, output: u64) -> f64 {
    (input as f64 * rates[0]
        + write as f64 * rates[1]
        + read as f64 * rates[2]
        + output as f64 * rates[3])
        / 1_000_000.0
}

const SOL_BASE: [f64; 4] = [2.2, 2.75, 0.11, 11.0];
const SOL_LONG: [f64; 4] = [4.4, 5.5, 0.22, 16.5];

/// A table of one model with a tier, in the form of `prices.json`.
fn tiered_table(tier: Value) -> String {
    json!({
        "version": "v", "currency": "USD", "unit": "1M tokens", "source": "s",
        "models": [{"modelId": "m", "input": 1.0, "cacheWrite": 1.25, "cacheRead": 0.1, "output": 5.0, "source": "s", "tier": tier}]
    })
    .to_string()
}

fn good_tier() -> Value {
    json!({"kind": "long-context", "aboveInputTokens": 1000, "input": 2.0, "cacheWrite": 2.5, "cacheRead": 0.2, "output": 7.5, "source": "s"})
}

#[test]
fn i21_the_gpt_rows_carry_their_long_context_tier_from_the_model_cards() {
    let table: Value = serde_json::from_str(PINNED_PRICES).unwrap();
    let row = |id: &str| -> Value {
        table["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["modelId"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("{id} has no row"))
    };
    for (id, rates) in [(SOL, SOL_LONG), (ASTRA, [22.0, 27.5, 2.2, 82.5])] {
        let tier = &row(id)["tier"];
        assert_eq!(tier["kind"], "long-context", "{id}: {tier}");
        assert_eq!(tier["aboveInputTokens"], THRESHOLD, "{id}: {tier}");
        let got = [
            tier["input"].as_f64(),
            tier["cacheWrite"].as_f64(),
            tier["cacheRead"].as_f64(),
            tier["output"].as_f64(),
        ];
        assert_eq!(got, rates.map(Some), "{id}: {tier}");
        let source = tier["source"].as_str().unwrap_or_default();
        assert!(
            source.starts_with("https://docs.aws.amazon.com/bedrock/") && source.contains("272K"),
            "{id}: {source}"
        );
    }
    // The base rates of the two rows stay as the table held them.
    for (id, base) in [(SOL, SOL_BASE), (ASTRA, [11.0, 13.75, 1.1, 55.0])] {
        let m = pinned().price(id).unwrap();
        assert_eq!(
            [m.input, m.cache_write, m.cache_read, m.output],
            base,
            "{id}"
        );
    }
    // Rows whose sources name no long-context price get no tier.
    for id in [
        SONNET,
        "us.anthropic.claude-opus-5-5",
        "global.anthropic.claude-fable-5-2",
    ] {
        assert!(row(id).get("tier").is_none(), "{id}");
    }
}

#[test]
fn i21_a_request_at_or_below_the_threshold_is_the_base_rate_and_one_above_it_the_tier() {
    let p = pinned();
    // At the threshold exactly: 200,000 input, 70,000 cache read and 2,000 cache write tokens are 272,000 prompt tokens.
    let at_limit = line(SOL, &[turn(1, 200_000, 70_000, 2_000, 9_000)], p);
    let want = round_usd(at(SOL_BASE, 200_000, 70_000, 2_000, 9_000));
    assert!(close(at_limit.usd, want), "{at_limit:?}");
    let tier = at_limit
        .tier
        .as_ref()
        .expect("a line of a model with a tier names it");
    assert_eq!(
        (tier.kind.as_str(), tier.threshold_tokens),
        ("standard", Some(THRESHOLD))
    );
    // Below it.
    let below = line(SOL, &[turn(1, 100_000, 0, 0, 1_000)], p);
    assert!(
        close(below.usd, round_usd(at(SOL_BASE, 100_000, 0, 0, 1_000))),
        "{below:?}"
    );
    assert_eq!(below.tier.unwrap().kind, "standard");
    // One token above it: the whole turn is priced at the tier.
    let above = line(SOL, &[turn(1, 200_001, 70_000, 2_000, 9_000)], p);
    let want = round_usd(at(SOL_LONG, 200_001, 70_000, 2_000, 9_000));
    assert!(close(above.usd, want), "{above:?}");
    let tier = above.tier.unwrap();
    assert_eq!(
        (tier.kind.as_str(), tier.threshold_tokens),
        ("long-context", Some(THRESHOLD))
    );
    // GPT-6 Astra has its own rates above the same threshold.
    let astra = line(ASTRA, &[turn(1, 500_000, 0, 0, 10_000)], p);
    let want = round_usd(at([22.0, 27.5, 2.2, 82.5], 500_000, 0, 0, 10_000));
    assert!(close(astra.usd, want), "{astra:?}");
}

#[test]
fn i21_without_a_per_request_size_each_turn_is_judged_by_its_own_prompt_sum() {
    let p = pinned();
    // Two short turns whose sum passes the threshold: each is at or below it, so the line is exact at the base rate.
    let short = [turn(1, 200_000, 0, 0, 1_000), turn(2, 200_000, 0, 0, 1_000)];
    let l = line(SOL, &short, p);
    assert!(
        close(l.usd, round_usd(at(SOL_BASE, 400_000, 0, 0, 2_000))),
        "{l:?}"
    );
    assert_eq!(l.tier.unwrap().kind, "standard");
    // A short turn and a long one: the short one at the base rate, the long one at the tier, and the line is a range.
    let mixed = [turn(1, 100_000, 0, 0, 1_000), turn(2, 300_000, 0, 0, 1_000)];
    let l = line(SOL, &mixed, p);
    let want = at(SOL_BASE, 100_000, 0, 0, 1_000) + at(SOL_LONG, 300_000, 0, 0, 1_000);
    assert!(close(l.usd, round_usd(want)), "{} vs {want}", l.usd);
    assert_eq!(l.tier.unwrap().kind, "long-context");
    // The usage of the line is still the sum of its turns.
    assert_eq!(l.usage.input_tokens, 400_000);
}

#[test]
fn i21_a_run_without_a_long_request_costs_what_it_cost() {
    let p = pinned();
    // The usage of `tests/cost.rs`: the line is 0.19093 USD as before, and a row without a tier names none.
    let sonnet = line(SONNET, &[turn(1, 52, 200_632, 41_828, 4_613)], p);
    assert!(close(sonnet.usd, 0.19093), "{sonnet:?}");
    assert_eq!(sonnet.tier, None);
    // A tiered model below the threshold costs what the base rate gives for the sum of its usage.
    let turns = [
        turn(1, 1_000, 120_000, 30_000, 4_000),
        turn(2, 2_000, 150_000, 1_000, 5_000),
    ];
    let sol = line(SOL, &turns, p);
    assert!(
        close(sol.usd, round_usd(p.usd(SOL, &sol.usage).unwrap())),
        "{sol:?}"
    );
}

#[test]
fn i21_a_priced_line_carries_what_the_cache_writes_and_reads_cost() {
    let p = pinned();
    let sonnet = line(SONNET, &[turn(1, 52, 200_632, 41_828, 4_613)], p);
    // 41,828 x 2.50 and 200,632 x 0.20 per million tokens.
    assert!(
        close(sonnet.cache_write_usd.unwrap(), 0.10457),
        "{sonnet:?}"
    );
    assert!(
        close(sonnet.cache_read_usd.unwrap(), 0.040126),
        "{sonnet:?}"
    );
    assert!(sonnet.cache_write_usd.unwrap() + sonnet.cache_read_usd.unwrap() <= sonnet.usd);
    // A long turn's cache is priced at the tier's cache rates.
    let long = line(SOL, &[turn(1, 10_000, 250_000, 20_000, 1_000)], p);
    assert!(
        close(long.cache_write_usd.unwrap(), 20_000.0 * 5.5 / 1e6),
        "{long:?}"
    );
    assert!(
        close(long.cache_read_usd.unwrap(), 250_000.0 * 0.22 / 1e6),
        "{long:?}"
    );
    // A model without a price row has no price for its cache either: both are left out, and the model is named.
    let c = run_cost(
        &[agent("us.example.unpriced")],
        &[turn(1, 1, 1, 1, 1)],
        &BTreeMap::new(),
        p,
    )
    .unwrap();
    assert_eq!(c.unpriced_models, ["us.example.unpriced"]);
    assert_eq!(
        (c.lines[0].cache_write_usd, c.lines[0].cache_read_usd),
        (None, None)
    );
    assert_eq!(c.lines[0].tier, None);
    // The members are on the wire.
    let v = serde_json::to_value(&sonnet).unwrap();
    assert!(
        v.get("cacheWriteUsd").is_some() && v.get("cacheReadUsd").is_some(),
        "{v}"
    );
}

#[test]
fn i21_a_tier_in_a_price_table_is_read_and_checked() {
    let t = PriceTable::parse(&tiered_table(good_tier())).unwrap();
    let l = line("m", &[turn(1, 1_001, 0, 0, 0)], &t);
    assert!(close(l.usd, 1_001.0 * 2.0 / 1e6), "{l:?}");
    let l = line("m", &[turn(1, 1_000, 0, 0, 0)], &t);
    assert!(close(l.usd, 1_000.0 * 1.0 / 1e6), "{l:?}");
    for (change, why) in [
        (json!({"input": -1.0}), "negative"),
        (json!({"aboveInputTokens": 0}), "threshold"),
        (json!({"kind": "standard"}), "long-context"),
        (json!({"extra": 1}), "unknown field"),
    ] {
        let mut tier = good_tier();
        for (k, v) in change.as_object().unwrap() {
            tier[k] = v.clone();
        }
        let e = PriceTable::parse(&tiered_table(tier)).unwrap_err();
        assert!(e.contains(why), "{why}: {e}");
    }
}
