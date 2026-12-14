//! Issue 1332: the price rows of the two Codex rows of the model list. Codex calls GPT-6.2 Sol and GPT-6.2 Astra on the Mantle Responses route
//! (`bedrock-mantle`, the In-Region endpoint of each model card's Programmatic Access table), so each catalog id `aws-mantle/<bare id>` has its own row
//! with the In-Region figures of the card's Standard table, short context (272K input tokens or fewer), read on 2026-12-13.
#![allow(clippy::unwrap_used)]

use control_api::cost::{pinned, round_usd};
use harness_protocol::common::Usage;

/// id, input, cache write (30 minutes), cache read, output (USD per 1M tokens), and the sum of the four.
const CODEX_ROWS: [(&str, f64, f64, f64, f64, f64); 2] = [
    (
        "aws-mantle/openai.gpt-6.2-sol",
        2.20,
        2.75,
        0.11,
        11.00,
        16.06,
    ),
    (
        "aws-mantle/openai.gpt-6.2-astra",
        8.80,
        11.00,
        0.44,
        44.00,
        64.24,
    ),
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
fn i1332_each_codex_row_has_its_in_region_price_row() {
    let p = pinned();
    for (id, input, write, read, output, sum) in CODEX_ROWS {
        let row = p
            .price(id)
            .unwrap_or_else(|| panic!("{id} has no row in cost/prices.json"));
        assert_eq!(row.model_id, id);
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
        assert!(row.source.contains("In-Region"), "{id}: {}", row.source);
        assert!(
            row.source.contains("bedrock-mantle"),
            "{id}: {}",
            row.source
        );
    }
}

/// id and the In-Region figures of the card's long context table (more than 272K input tokens), which bill the whole request.
const CODEX_LONG: [(&str, [f64; 4]); 2] = [
    ("aws-mantle/openai.gpt-6.2-sol", [4.40, 5.50, 0.22, 16.50]),
    (
        "aws-mantle/openai.gpt-6.2-astra",
        [17.60, 22.00, 0.88, 66.00],
    ),
];

#[test]
fn i1332_each_codex_row_carries_the_in_region_long_context_tier() {
    let p = pinned();
    for (id, long) in CODEX_LONG {
        let row = p
            .price(id)
            .unwrap_or_else(|| panic!("{id} has no row in cost/prices.json"));
        let tier = row
            .tier
            .as_ref()
            .unwrap_or_else(|| panic!("{id}: the row carries no long-context tier"));
        assert_eq!(
            (tier.kind.as_str(), tier.above_input_tokens),
            ("long-context", 272_000),
            "{id}"
        );
        assert_eq!(
            [tier.input, tier.cache_write, tier.cache_read, tier.output],
            long,
            "{id}"
        );
        assert!(tier.source.contains("In-Region"), "{id}: {}", tier.source);
    }
}

/// The table's own `source` names where each group of rows comes from; the Codex rows are one of them (issue 1332).
#[test]
fn i1332_the_table_source_names_the_codex_rows() {
    let source = &pinned().source;
    assert!(source.contains("issue 1332"), "{source}");
    assert!(source.contains("Codex"), "{source}");
}
