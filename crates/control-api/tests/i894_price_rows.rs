//! Issue 894: GPT-6.2 Sol, GPT-6.2 Astra and GLM 5.3 had no row in the pinned price table (`src/cost/prices.json`), so the card of a run on one
//! of them read "USD unknown". Each row comes from Bedrock's own price, read on 2026-12-09: the US cross-Region profile, Standard tier, short
//! context (272K input tokens or fewer), cache write for 30 minutes. Every model the catalog offers, of every engine, now has a row, and no list
//! of exceptions remains: a new model gets its row from Bedrock's own price on the day of its smoke record.
#![allow(clippy::unwrap_used)]

use control_api::cost::{pinned, round_usd, run_cost};
use ham_core::models::builtin_catalog;
use harness_protocol::common::Usage;
use harness_protocol::store::{AgentItem, TurnItem};
use serde_json::json;
use std::collections::BTreeMap;

const SOL_CARD: &str =
    "https://docs.aws.amazon.com/bedrock/latest/userguide/model-card-openai-gpt-6-2-sol.html";
const ASTRA_CARD: &str =
    "https://docs.aws.amazon.com/bedrock/latest/userguide/model-card-openai-gpt-6-2-astra.html";
const PRICING_PAGE: &str = "https://aws.amazon.com/bedrock/pricing/";
const GLM_CARD: &str =
    "https://docs.aws.amazon.com/bedrock/latest/userguide/model-card-zai-glm-5-3.html";

/// The three rows: id, input, cache write, cache read, output (USD per 1M tokens), and the sum of the four.
const NEW_ROWS: [(&str, f64, f64, f64, f64, f64); 3] = [
    ("us.openai.gpt-6.2-sol", 2.20, 2.75, 0.11, 11.00, 16.06),
    ("us.openai.gpt-6.2-astra", 8.80, 11.00, 0.44, 44.00, 64.24),
    ("us.zai.glm-5.3", 1.848, 2.31, 0.3432, 5.808, 10.3092),
];

fn million_of_each() -> Usage {
    Usage {
        input_tokens: 1_000_000,
        output_tokens: 1_000_000,
        cache_read_input_tokens: 1_000_000,
        cache_write_input_tokens: 1_000_000,
    }
}

#[test]
fn i894_the_three_new_rows_hold_bedrocks_figures_and_price_a_million_tokens_of_each_kind_to_their_sum()
 {
    let p = pinned();
    for (id, input, write, read, output, sum) in NEW_ROWS {
        let row = p
            .price(id)
            .unwrap_or_else(|| panic!("{id} has no row in cost/prices.json"));
        assert_eq!(
            (row.input, row.cache_write, row.cache_read, row.output),
            (input, write, read, output),
            "{id}"
        );
        assert_eq!(
            round_usd(p.usd(id, &million_of_each()).unwrap()),
            sum,
            "{id}"
        );
        assert_eq!(round_usd(input + write + read + output), sum, "{id}");
    }
}

#[test]
fn i894_every_model_of_every_engine_in_the_catalog_has_a_price_row() {
    let p = pinned();
    let catalog = builtin_catalog();
    let engines = catalog.engines();
    assert!(engines.len() >= 2, "{engines:?}");
    let mut missing = Vec::new();
    for engine in engines {
        for m in catalog.for_engine(engine).unwrap().models() {
            if p.price(&m.id).is_none() {
                missing.push(format!("{} ({engine})", m.id));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "models of the catalog with no row in cost/prices.json: {missing:?}"
    );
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

#[test]
fn i894_each_new_row_names_its_aws_page_and_the_day_it_was_read_and_no_source_holds_twelve_digits()
{
    let p = pinned();
    for (id, page) in [
        ("us.openai.gpt-6.2-sol", SOL_CARD),
        ("us.openai.gpt-6.2-astra", ASTRA_CARD),
        ("us.zai.glm-5.3", PRICING_PAGE),
    ] {
        let source = &p
            .price(id)
            .unwrap_or_else(|| panic!("{id} has no row in cost/prices.json"))
            .source;
        assert!(source.starts_with("https://"), "{id}: {source}");
        assert!(source.starts_with(page), "{id}: {source}");
        // The day it was read, in words: shipped text holds no date in the form year-month-day,
        // and the row's source ships in control-api.
        assert!(
            source.ends_with("read on 9 December 2026"),
            "{id}: {source}"
        );
        assert!(source.contains("Standard"), "{id}: {source}");
        assert!(source.contains("30-minute"), "{id}: {source}");
    }
    // The GLM 5.3 card points to the pricing page for its prices, and the Price List held no GLM 5.3 product: the row says both.
    let glm = &p.price("us.zai.glm-5.3").unwrap().source;
    assert!(glm.contains(GLM_CARD), "{glm}");
    assert!(glm.contains("Price List"), "{glm}");
    assert!(!p.source.contains("has none"), "{}", p.source);
    assert!(!has_twelve_digits(&p.source), "{}", p.source);
    for m in &p.models {
        assert!(
            !has_twelve_digits(&m.source),
            "{}: {}",
            m.model_id,
            m.source
        );
    }
    let twelve = format!("a {} b", "7".repeat(12));
    assert!(has_twelve_digits(&twelve) && !has_twelve_digits(&format!("{} 2", "7".repeat(11))));
}

/// One figure was corrected since: the cache read of Claude Sonnet 5.5 on the global route, from the AWS Price List read on 30 December 2026.
#[test]
fn i894_guard_the_five_standing_rows_and_the_version_are_unchanged() {
    let p = pinned();
    assert_eq!(p.version, "bedrock-us-west-2-2026-10-05");
    let standing = [
        ("us.anthropic.claude-opus-5-5", 4.40, 5.50, 0.22, 22.00),
        ("us.openai.gpt-6.1-sol", 2.20, 2.75, 0.11, 11.00),
        ("us.openai.gpt-6-astra", 11.00, 13.75, 1.10, 55.00),
        (
            "global.anthropic.claude-sonnet-5-5",
            2.00,
            2.50,
            0.10,
            10.00,
        ),
        (
            "global.anthropic.claude-fable-5-2",
            8.00,
            10.00,
            0.20,
            40.00,
        ),
    ];
    for (row, (id, input, write, read, output)) in p.models.iter().zip(standing) {
        assert_eq!(row.model_id, id);
        assert_eq!(
            (row.input, row.cache_write, row.cache_read, row.output),
            (input, write, read, output),
            "{id}"
        );
    }
    assert!(p.models.len() >= standing.len());
}

/// Green on the base too: a model id with no row counts its tokens at zero USD and is named in `unpricedModels`.
#[test]
fn i894_guard_a_model_with_no_row_counts_at_zero_and_is_named() {
    const RUN: &str = "01M3FQCYQKGQNSYW8H5F72X81Y";
    const NO_ROW: &str = "us.example.model-without-a-row";
    assert!(pinned().price(NO_ROW).is_none());
    // The account part of the ARN is built at run time, so this file holds no run of 12 digits.
    let runtime = format!(
        "arn:aws:bedrock-agentcore:us-east-1:{}:runtime/hamh_direct_harness_worker_python-x",
        "0".repeat(12)
    );
    let agent: AgentItem = serde_json::from_value(json!({
        "runId": RUN, "agentId": "direct", "taskId": "root", "attempt": 1, "runtimeArn": runtime,
        "runtimeSessionId": format!("{RUN}-direct-g1"), "generation": 1, "engine": "cline",
        "engineVersion": "3.0.71", "transport": "acp", "modelId": NO_ROW,
        "pool": "direct", "status": "stopped", "version": 1
    }))
    .unwrap();
    let turn: TurnItem = serde_json::from_value(json!({
        "runId": RUN, "agentId": "direct", "n": 1, "taskTokenCiphertext": "",
        "startedAt": "2026-12-09T18:00:00Z", "rulesDigest": "", "version": 1,
        "usage": {"inputTokens": 10, "outputTokens": 20, "cacheReadInputTokens": 30, "cacheWriteInputTokens": 40}
    }))
    .unwrap();
    let c = run_cost(&[agent], &[turn], &BTreeMap::new(), pinned()).unwrap();
    assert_eq!(c.unpriced_models, [NO_ROW]);
    assert_eq!(c.lines.len(), 1);
    assert_eq!(c.lines[0].usd, 0.0);
    assert_eq!(c.lines[0].usage.input_tokens, 10);
}
