//! The review of the cost totals (issues 21 and 845) in the table of `ham costs` and on the card. A row whose sessions passed a model's
//! long-context threshold is a range, when the size of a request is not recorded: its USD reads `<low> to <high>`, the base price to
//! the tier price, and only a table with such a row says why. A stage that names its ranges (`ranges`, possibly empty) and has none gets no
//! note; a stage before the member gets a note worded for a model with a tier. The sessions and runs that reported no usage are counted
//! under the table. The answers of several backends merge: every run row, and added totals by model and by day; a backend that was not
//! read makes the answer partial and is named.
#![allow(clippy::unwrap_used)]

use ham_core::costs::{CostRanges, CostsAnswer, CostsBy, UnreadBackend, answer_lines, merge};
use ham_core::render::{CardCost, CardUsage};
use harness_protocol::api::v1::{CostTotal, CostsResponse};
use harness_protocol::common::Usage;
use std::collections::BTreeMap;

const SOL: &str = "us.openai.gpt-6.1-sol";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const R1: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3A";
const R2: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3B";

fn total(key: &str, input: u64, usd: f64) -> CostTotal {
    CostTotal {
        key: key.into(),
        usage: Usage {
            input_tokens: input,
            ..Usage::default()
        },
        usd,
        cache_write_usd: Some(0.0),
        cache_read_usd: Some(0.0),
        active: false,
    }
}

fn map(rows: &[(&str, f64)]) -> BTreeMap<String, f64> {
    rows.iter().map(|(k, v)| ((*k).to_string(), *v)).collect()
}

/// One GPT-6.1 Sol run whose session is a range (0.4625 to 0.88) and nothing else.
fn sol_answer() -> CostsAnswer {
    CostsAnswer {
        totals: CostsResponse {
            prices_version: "v".into(),
            by_run: vec![total(R1, 40_000, 0.88)],
            by_model: vec![total(SOL, 40_000, 0.88)],
            by_day: vec![total("2026-12-08", 40_000, 0.88)],
            partial: false,
        },
        ranges: Some(CostRanges {
            by_run: map(&[(R1, 0.4625)]),
            by_model: map(&[(SOL, 0.4625)]),
            by_day: map(&[("2026-12-08", 0.4625)]),
        }),
        ..CostsAnswer::default()
    }
}

fn sonnet_answer() -> CostsAnswer {
    CostsAnswer {
        totals: CostsResponse {
            prices_version: "v".into(),
            by_run: vec![total(R2, 100_000, 0.2)],
            by_model: vec![total(SONNET, 100_000, 0.2)],
            by_day: vec![total("2026-12-08", 100_000, 0.2)],
            partial: false,
        },
        ranges: Some(CostRanges::default()),
        ..CostsAnswer::default()
    }
}

#[test]
fn d21fix_a_range_row_shows_both_ends_and_only_such_a_table_says_why() {
    let text = answer_lines(&sol_answer(), CostsBy::Model).join("\n");
    let row = text.lines().find(|l| l.starts_with(SOL)).unwrap();
    assert!(row.contains("0.46 to 0.88"), "{text}");
    let total = text.lines().find(|l| l.starts_with("total")).unwrap();
    assert!(total.contains("0.46 to 0.88"), "{text}");
    assert!(text.contains("long-context"), "{text}");
    assert!(text.contains("not recorded"), "{text}");
    // Every row exact: no word about a range.
    let exact = answer_lines(&sonnet_answer(), CostsBy::Model).join("\n");
    assert!(!exact.contains("long-context"), "{exact}");
    assert!(!exact.contains(" to "), "{exact}");
    // A stage that does not name its ranges: the note says what the row of a model with a tier may be.
    let older = CostsAnswer {
        ranges: None,
        ..sonnet_answer()
    };
    let text = answer_lines(&older, CostsBy::Model).join("\n");
    assert!(text.contains("may be the high end of a range"), "{text}");
}

#[test]
fn d21fix_the_table_counts_the_sessions_and_runs_without_usage() {
    let a = CostsAnswer {
        sessions_without_usage: 2,
        runs_without_usage: 1,
        ..sonnet_answer()
    };
    let text = answer_lines(&a, CostsBy::Run).join("\n");
    assert!(
        text.contains("2 sessions reported no usage and are not in these totals"),
        "{text}"
    );
    assert!(
        text.contains("1 run has no reported usage yet and is in no row"),
        "{text}"
    );
    let text = answer_lines(&sonnet_answer(), CostsBy::Run).join("\n");
    assert!(
        !text.contains("no reported usage") && !text.contains("reported no usage"),
        "{text}"
    );
}

#[test]
fn d21fix_the_answers_of_several_backends_merge_and_an_unread_one_is_named() {
    let m = merge(
        vec![
            ("default".into(), sol_answer()),
            ("spare".into(), sonnet_answer()),
        ],
        vec![UnreadBackend {
            alias: "lab".into(),
            reason: "not reachable".into(),
        }],
    );
    let runs: Vec<&str> = m.totals.by_run.iter().map(|r| r.key.as_str()).collect();
    // Newest first, as one stage orders them: a run id is a ULID, so R2 (created after R1) comes first.
    assert_eq!(runs, [R2, R1]);
    assert_eq!(m.totals.by_model.len(), 2);
    // The day both runs share adds up; its low end is the range's low end plus the exact price of the other run.
    let day = &m.totals.by_day[0];
    assert!((day.usd - 1.08).abs() < 1e-9, "{day:?}");
    assert_eq!(day.usage.input_tokens, 140_000);
    let low = m.ranges.as_ref().unwrap().by_day["2026-12-08"];
    assert!((low - 0.6625).abs() < 1e-9, "{low}");
    assert!(m.totals.partial);
    assert_eq!(m.backends, ["default", "spare"]);
    let text = answer_lines(&m, CostsBy::Day).join("\n");
    assert!(text.contains("lab was not read: not reachable"), "{text}");
    assert!(text.contains("default, spare"), "{text}");
    // A backend before the ranges member: the merged answer cannot say which rows are ranges.
    let m = merge(
        vec![
            ("default".into(), sol_answer()),
            (
                "spare".into(),
                CostsAnswer {
                    ranges: None,
                    ..sonnet_answer()
                },
            ),
        ],
        vec![],
    );
    assert_eq!(m.ranges, None);
    assert!(!m.totals.partial);
}

#[test]
fn d21fix_the_card_names_both_ends_of_a_range() {
    let card = CardUsage {
        tokens: 1_520_000,
        usd: Some(0.88),
        unreported_sessions: 0,
        cost: CardCost {
            range: true,
            low_usd: Some(0.4625),
            ..CardCost::default()
        },
    };
    assert!(
        card.line()
            .starts_with("Tokens    1520000  USD at most 0.88, at least 0.46"),
        "{}",
        card.line()
    );
}

#[test]
fn d21fix_the_help_counts_a_run_on_the_utc_day_it_was_created() {
    // The stage counts a run on the day of its `createdAt`, written when the start was submitted: a held run (--start-at, --after) counts
    // on the day it was submitted, not the day it started.
    let help = ham_core::help::command_text("costs").unwrap();
    assert!(help.contains("created"), "{help}");
    assert!(!help.contains("started on this UTC day"), "{help}");
    assert!(!help.contains("day of a run's start"), "{help}");
}

/// Issues 894 and 21: a range is left only for requests known as one total, and both texts say so.
#[test]
fn i894_a_range_says_that_only_the_total_is_known() {
    let note = answer_lines(&sol_answer(), CostsBy::Model).join("\n");
    let card = CardUsage {
        tokens: 1_520_000,
        usd: Some(0.88),
        unreported_sessions: 0,
        cost: CardCost {
            range: true,
            low_usd: Some(0.4625),
            ..CardCost::default()
        },
    };
    for text in [note, card.line()] {
        assert!(text.contains("only as one total"), "{text}");
        assert!(!text.contains("yet"), "{text}");
    }
}
