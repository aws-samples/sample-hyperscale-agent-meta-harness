//! The delivery card keeps its `Tokens ... USD` line byte for byte for a run priced exactly, adds a `Cache` row with the cache USD the
//! stage split out, and says `at most` for a run with a turn above a long-context threshold (a range whose high end is the USD shown).
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, SUBCOMMANDS, parse};
use ham_core::costs::{CostsAnswer, CostsBy, answer_lines};
use ham_core::registry::{EffectClass, class_of};
use ham_core::render::{CardCost, CardUsage};
use harness_protocol::api::v1::{CostTotal, CostsResponse};
use harness_protocol::common::Usage;

fn lines(a: &CostsResponse, by: CostsBy) -> Vec<String> {
    answer_lines(
        &CostsAnswer {
            totals: a.clone(),
            ..CostsAnswer::default()
        },
        by,
    )
}

fn total(key: &str, input: u64, usd: f64, write: f64, read: f64) -> CostTotal {
    CostTotal {
        key: key.into(),
        usage: Usage {
            input_tokens: input,
            output_tokens: 1_000,
            cache_read_input_tokens: 10_000,
            cache_write_input_tokens: 2_000,
        },
        usd,
        cache_write_usd: Some(write),
        cache_read_usd: Some(read),
        active: false,
    }
}

const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const SOL: &str = "us.openai.gpt-6.1-sol";
const R1: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3A";
const R3: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3C";

fn answer() -> CostsResponse {
    CostsResponse {
        prices_version: "bedrock-us-west-2-2026-10-05".into(),
        by_run: vec![
            total(R3, 300_000, 1.3537, 0.011, 0.0022),
            total(R1, 100_000, 0.217, 0.005, 0.002),
        ],
        by_model: vec![
            total(SONNET, 100_000, 0.217, 0.005, 0.002),
            total(SOL, 300_000, 1.3537, 0.011, 0.0022),
        ],
        by_day: vec![
            total("2026-12-08", 100_000, 0.217, 0.005, 0.002),
            total("2026-12-09", 300_000, 1.3537, 0.011, 0.0022),
        ],
        partial: false,
    }
}

#[test]
fn i21_costs_parses_with_by_a_range_and_json() {
    let inv = parse(&["costs"]).unwrap();
    assert_eq!(
        inv.command,
        Command::Costs {
            by: CostsBy::Model,
            since: None,
            until: None
        }
    );
    assert!(!inv.json);
    let args = [
        "costs",
        "--by",
        "day",
        "--since",
        "2026-12-01",
        "--until",
        "2026-12-09",
        "--json",
    ];
    let inv = parse(&args).unwrap();
    assert_eq!(
        inv.command,
        Command::Costs {
            by: CostsBy::Day,
            since: Some("2026-12-01".into()),
            until: Some("2026-12-09".into())
        }
    );
    assert!(inv.json);
    assert_eq!(parse(&inv.to_argv()).unwrap(), inv);
    for by in ["run", "model", "day"] {
        assert!(parse(&["costs", "--by", by]).is_ok(), "{by}");
    }
    assert!(SUBCOMMANDS.contains(&"costs"));
    assert!(ham_core::registry::subcommand("costs").is_some());
    assert_eq!(
        class_of(&parse(&["costs"]).unwrap().command),
        EffectClass::ReadOnly
    );
    let help = ham_core::help::command_text("costs").unwrap();
    assert!(help.contains("ham costs [--by run|model|day]"), "{help}");
    assert!(help.contains("--json"), "{help}");
}

#[test]
fn i21_a_bad_grouping_or_day_is_refused_with_one_sentence() {
    for args in [
        &["costs", "--by", "week"][..],
        &["costs", "--by"][..],
        &["costs", "--since", "2026-13-01"][..],
        &["costs", "--until", "yesterday"][..],
        &["costs", "--since", "2026-12-09", "--until", "2026-12-08"][..],
        &["costs", R1][..],
        &["costs", "--all"][..],
    ] {
        let e = parse(args).unwrap_err().to_string();
        assert!(e.starts_with("usage: "), "{args:?}: {e}");
        assert!(!e.contains('\n'), "{args:?}: {e}");
    }
}

#[test]
fn i21_the_table_has_one_row_per_key_with_tokens_usd_and_cache_usd_then_the_total() {
    let a = answer();
    let model = lines(&a, CostsBy::Model);
    let text = model.join("\n");
    assert!(model[0].starts_with("MODEL"), "{text}");
    for head in ["TOKENS", "USD", "CACHE WRITE", "CACHE READ"] {
        assert!(model[0].contains(head), "{text}");
    }
    let sonnet = model.iter().find(|l| l.starts_with(SONNET)).unwrap();
    // 100,000 input, 1,000 output, 10,000 cache read and 2,000 cache write tokens: 113,000.
    assert!(sonnet.contains("113,000"), "{sonnet}");
    assert!(sonnet.contains("0.22"), "{sonnet}");
    assert!(
        sonnet.contains("0.01") && sonnet.contains("0.00"),
        "{sonnet}"
    );
    let last = model.iter().find(|l| l.starts_with("total")).unwrap();
    assert!(last.contains("426,000") && last.contains("1.57"), "{last}");
    // The price table's version, and that the bill is the authority.
    assert!(text.contains("bedrock-us-west-2-2026-10-05"), "{text}");
    assert!(text.contains("bill"), "{text}");
    // A total carries no tier, so the rule of a long-context range is said under every table.
    assert!(
        text.contains("long-context") && text.contains("range"),
        "{text}"
    );
    // By run and by day: the same totals, other keys.
    let run = lines(&a, CostsBy::Run);
    assert!(run[0].starts_with("RUN"), "{run:?}");
    assert!(run.iter().any(|l| l.starts_with(R3)), "{run:?}");
    let day = lines(&a, CostsBy::Day);
    assert!(day[0].starts_with("DAY"), "{day:?}");
    assert!(day.iter().any(|l| l.starts_with("2026-12-09")), "{day:?}");
    assert!(
        day.iter()
            .any(|l| l.starts_with("total") && l.contains("1.57")),
        "{day:?}"
    );
    // Not partial: no lower-bound line.
    assert!(!text.contains("lower bound"), "{text}");
}

#[test]
fn i21_a_partial_answer_says_the_totals_are_lower_bounds_and_an_empty_one_says_so() {
    let mut a = answer();
    a.partial = true;
    let text = lines(&a, CostsBy::Model).join("\n");
    assert!(text.contains("lower bound"), "{text}");
    let empty = CostsResponse {
        prices_version: "v".into(),
        ..CostsResponse::default()
    };
    let text = lines(&empty, CostsBy::Run).join("\n");
    assert!(text.contains("no cost"), "{text}");
    // A key that holds a terminal escape is printed made safe.
    let mut a = answer();
    a.by_run[0].key = "run\u{1b}[31m".into();
    assert!(!lines(&a, CostsBy::Run).join("\n").contains('\u{1b}'));
}

#[test]
fn i21_the_card_keeps_its_tokens_line_and_adds_the_cache_row_and_the_range() {
    let plain = CardUsage {
        tokens: 123_456,
        usd: Some(1.25),
        unreported_sessions: 0,
        cost: CardCost::default(),
    };
    // A run priced exactly with no cache cost keeps the line as it was, and has no cache row.
    assert_eq!(plain.line(), "Tokens    123456  USD 1.25");
    assert_eq!(plain.cache_line(), None);
    let cached = CardUsage {
        cost: CardCost {
            cache_write_usd: Some(0.10457),
            cache_read_usd: Some(0.040126),
            range: false,
            low_usd: None,
        },
        ..plain
    };
    assert_eq!(cached.line(), "Tokens    123456  USD 1.25");
    assert_eq!(
        cached.cache_line().as_deref(),
        Some("Cache     write USD 0.10  read USD 0.04 (part of the USD above)")
    );
    // A run with a turn above a long-context threshold: the USD is the most it can cost.
    let long = CardUsage {
        cost: CardCost {
            range: true,
            ..cached.cost
        },
        ..cached
    };
    assert!(
        long.line()
            .starts_with("Tokens    123456  USD at most 1.25"),
        "{}",
        long.line()
    );
    assert!(long.line().contains("long-context"), "{}", long.line());
    // An unpriced run has no cache row either.
    let unknown = CardUsage {
        usd: None,
        ..cached
    };
    assert_eq!(unknown.line(), "Tokens    123456  USD unknown");
    assert_eq!(unknown.cache_line(), None);
    // Zero cache dollars are no row.
    let zero = CardUsage {
        cost: CardCost {
            cache_write_usd: Some(0.0),
            cache_read_usd: Some(0.0),
            range: false,
            low_usd: None,
        },
        ..plain
    };
    assert_eq!(zero.cache_line(), None);
}
