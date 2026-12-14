//! Issue 1290, part a: GPT-6.2 Sol and GPT-6.2 Astra carry the long-context pricing of GPT-6.1 Sol. Bedrock bills the whole request at a higher
//! rate when its input exceeds 272,000 tokens: 2x for input and the cache, 1.5x for output. Their rows in the pinned price table
//! (`src/cost/prices.json`) had no tier, so a turn above 272,000 prompt tokens on them was priced at the base rate as if exact. Each row now carries
//! the tier of the AWS Price List (AmazonBedrockFoundationModels, the regional `*_long_ctx_standard` usage types, cache write 30m), and a guard keeps
//! every row whose source says it holds the short-context price tiered.
#![allow(clippy::unwrap_used)]

use control_api::cost::{PINNED_PRICES, pinned, round_usd, run_cost, total_low_usd};
use harness_protocol::api::v1::CostLine;
use harness_protocol::common::Usage;
use harness_protocol::store::{AgentItem, TurnItem};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const RUN: &str = "01M3FQCYQKGQNSYW8H5F72X81Y";
const SOL: &str = "us.openai.gpt-6.2-sol";
const ASTRA: &str = "us.openai.gpt-6.2-astra";
const SOL_CARD: &str =
    "https://docs.aws.amazon.com/bedrock/latest/userguide/model-card-openai-gpt-6-2-sol.html";
const ASTRA_CARD: &str =
    "https://docs.aws.amazon.com/bedrock/latest/userguide/model-card-openai-gpt-6-2-astra.html";
const THRESHOLD: u64 = 272_000;

/// Input, cache write, cache read and output, USD per 1M tokens: the base rates the rows hold and the Price List's long_ctx standard rates.
const SOL_BASE: [f64; 4] = [2.20, 2.75, 0.11, 11.00];
const SOL_LONG: [f64; 4] = [4.40, 5.50, 0.22, 16.50];
const ASTRA_BASE: [f64; 4] = [8.80, 11.00, 0.44, 44.00];
const ASTRA_LONG: [f64; 4] = [17.60, 22.00, 0.88, 66.00];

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
        "runId": RUN, "agentId": "direct", "n": n, "taskTokenCiphertext": "", "startedAt": "2026-12-12T18:00:00Z",
        "rulesDigest": "", "version": 1,
        "usage": {"inputTokens": input, "outputTokens": output, "cacheReadInputTokens": read, "cacheWriteInputTokens": write}
    }))
    .unwrap()
}

/// USD of tokens at four rates per 1M tokens (input, cache write, cache read, output).
fn at(rates: [f64; 4], input: u64, read: u64, write: u64, output: u64) -> f64 {
    (input as f64 * rates[0]
        + write as f64 * rates[1]
        + read as f64 * rates[2]
        + output as f64 * rates[3])
        / 1_000_000.0
}

fn rows() -> Vec<Value> {
    let table: Value = serde_json::from_str(PINNED_PRICES).unwrap();
    table["models"].as_array().unwrap().clone()
}

fn row(id: &str) -> Value {
    rows()
        .into_iter()
        .find(|m| m["modelId"] == id)
        .unwrap_or_else(|| panic!("{id} has no row in cost/prices.json"))
}

/// A run of 12 digits in a built binary reads as an account id to the deploy's build check, so no source text holds one.
fn has_twelve_digits(s: &str) -> bool {
    let mut run = 0;
    for c in s.chars() {
        run = if c.is_ascii_digit() { run + 1 } else { 0 };
        if run >= 12 {
            return true;
        }
    }
    false
}

/// A date in the form year-month-day: four digits, a hyphen, two digits, a hyphen, two digits.
fn has_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    let d = |i: usize| b[i].is_ascii_digit();
    b.windows(10).enumerate().any(|(i, _)| {
        (0..4).all(|k| d(i + k))
            && b[i + 4] == b'-'
            && d(i + 5)
            && d(i + 6)
            && b[i + 7] == b'-'
            && d(i + 8)
            && d(i + 9)
    })
}

fn line(model: &str, turns: &[TurnItem]) -> (CostLine, f64) {
    let c = run_cost(&[agent(model)], turns, &BTreeMap::new(), pinned()).unwrap();
    assert_eq!(c.lines.len(), 1, "{c:?}");
    (c.lines[0].clone(), total_low_usd(&c, pinned()))
}

#[test]
fn i1290_the_gpt_6_2_rows_carry_the_long_context_tier_of_the_price_list() {
    for (id, card, base, long) in [
        (SOL, SOL_CARD, SOL_BASE, SOL_LONG),
        (ASTRA, ASTRA_CARD, ASTRA_BASE, ASTRA_LONG),
    ] {
        let tier = &row(id)["tier"];
        assert_eq!(tier["kind"], "long-context", "{id}: {tier}");
        assert_eq!(tier["aboveInputTokens"], THRESHOLD, "{id}: {tier}");
        let got = [
            tier["input"].as_f64(),
            tier["cacheWrite"].as_f64(),
            tier["cacheRead"].as_f64(),
            tier["output"].as_f64(),
        ];
        assert_eq!(got, long.map(Some), "{id}: {tier}");
        // The Price List's long-context rates are 2x for input and the cache and 1.5x for output.
        for (k, factor) in [(0, 2.0), (1, 2.0), (2, 2.0), (3, 1.5)] {
            assert!(close(long[k], base[k] * factor), "{id}: rate {k}");
        }
        let source = tier["source"].as_str().unwrap_or_default();
        for word in [
            "Price List",
            "AmazonBedrockFoundationModels",
            "long_ctx",
            card,
            "272K",
        ] {
            assert!(source.contains(word), "{id}: {word} not in {source}");
        }
        // Shipped text holds no date in the form year-month-day and no run of 12 digits.
        assert!(!has_iso_date(source), "{id}: {source}");
        assert!(!has_twelve_digits(source), "{id}: {source}");
        // The parsed table holds the same tier, and the base rates stay as they were.
        let m = pinned().price(id).unwrap();
        let t = m.tier.as_ref().expect("the parsed row carries its tier");
        assert_eq!(t.above_input_tokens, THRESHOLD, "{id}");
        assert_eq!(
            [t.input, t.cache_write, t.cache_read, t.output],
            long,
            "{id}"
        );
        assert_eq!(
            [m.input, m.cache_write, m.cache_read, m.output],
            base,
            "{id}"
        );
    }
}

#[test]
fn i1290_a_turn_of_272000_prompt_tokens_is_the_base_rate_and_one_of_272001_the_tier() {
    // 200,000 input, 70,000 cache read and 2,000 cache write tokens are 272,000 prompt tokens; one more input token passes the threshold.
    for (id, base, long, at_limit_usd, above_usd) in [
        (SOL, SOL_BASE, SOL_LONG, 0.5522, 1.054904),
        (ASTRA, ASTRA_BASE, ASTRA_LONG, 2.2088, 4.219618),
    ] {
        let (l, low) = line(id, &[turn(1, 200_000, 70_000, 2_000, 9_000)]);
        let want = round_usd(at(base, 200_000, 70_000, 2_000, 9_000));
        assert!(close(want, at_limit_usd), "{id}: {want}");
        assert!(close(l.usd, at_limit_usd), "{id}: {l:?}");
        assert!(close(low, at_limit_usd), "{id}: {low}");
        let tier = l
            .tier
            .as_ref()
            .expect("a line of a model with a tier names it");
        assert_eq!(
            (tier.kind.as_str(), tier.threshold_tokens),
            ("standard", Some(THRESHOLD)),
            "{id}"
        );

        let (l, low) = line(id, &[turn(1, 200_001, 70_000, 2_000, 9_000)]);
        let want = round_usd(at(long, 200_001, 70_000, 2_000, 9_000));
        assert!(close(want, above_usd), "{id}: {want}");
        assert!(close(l.usd, above_usd), "{id}: {l:?}");
        let tier = l
            .tier
            .as_ref()
            .expect("a line of a model with a tier names it");
        assert_eq!(
            (tier.kind.as_str(), tier.threshold_tokens),
            ("long-context", Some(THRESHOLD)),
            "{id}"
        );
        // The low end of the range is the base price of that usage.
        let usage = Usage {
            input_tokens: 200_001,
            output_tokens: 9_000,
            cache_read_input_tokens: 70_000,
            cache_write_input_tokens: 2_000,
        };
        let base_usd = round_usd(pinned().usd(id, &usage).unwrap());
        assert!(
            close(base_usd, round_usd(at(base, 200_001, 70_000, 2_000, 9_000))),
            "{id}: {base_usd}"
        );
        assert!(close(low, base_usd), "{id}: {low} vs {base_usd}");
        assert!(low < l.usd, "{id}: {low} vs {}", l.usd);
    }
}

#[test]
fn i1290_every_row_whose_source_says_short_context_carries_a_tier() {
    // The parsed table, as the pricing reads it: a row whose `tier` is absent or `null` has none.
    let untiered: Vec<String> = pinned()
        .models
        .iter()
        .filter(|m| m.source.contains("short context") && m.tier.is_none())
        .map(|m| m.model_id.clone())
        .collect();
    if untiered.is_empty() {
        println!("UNTIERED none");
    } else {
        println!("UNTIERED {}", untiered.join(" "));
    }
    assert!(
        untiered.is_empty(),
        "rows whose source names the short-context price but that carry no long-context tier: {untiered:?}"
    );
}
