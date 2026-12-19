//! Issue 1335: a row of `ham costs` that holds a run still working (`CostTotal.active`, protocol 1.90.0) shows its key as `<key> (active)`,
//! and the table says once, under it, that such a row rises until its session ends. `merge` keeps the mark across backends (an OR), and
//! `--json` carries it as the stage sent it. An answer of 1.89.0 has no mark and renders as it always did.
#![allow(clippy::unwrap_used)]

use ham_core::costs::{CostsAnswer, CostsBy, answer_lines, merge};
use harness_protocol::api::v1::{CostTotal, CostsResponse};
use harness_protocol::common::Usage;

const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const R1: &str = "01M7Q3K9T2B5C8D1E4F6G0H3J5";
const R2: &str = "01M7Q3K9T2B5C8D1E4F6G0H3J6";
/// The sentence under a table with a row marked `(active)`: the text of `ham_core::costs::ACTIVE_NOTE`, pinned here.
const ACTIVE_NOTE: &str = "A row marked (active) holds a run that is still working: its tokens and dollars rise until its session ends.";

fn total(key: &str, input: u64, usd: f64, active: bool) -> CostTotal {
    CostTotal {
        key: key.into(),
        usage: Usage {
            input_tokens: input,
            ..Usage::default()
        },
        usd,
        cache_write_usd: Some(0.0),
        cache_read_usd: Some(0.0),
        active,
    }
}

/// R1 is still working on Sonnet, R2 ended on Opus, both on one day.
fn answer(r1_active: bool) -> CostsAnswer {
    CostsAnswer {
        totals: CostsResponse {
            prices_version: "v".into(),
            by_run: vec![
                total(R1, 1_000, 1.5, r1_active),
                total(R2, 2_000, 2.5, false),
            ],
            by_model: vec![
                total(SONNET, 1_000, 1.5, r1_active),
                total(OPUS, 2_000, 2.5, false),
            ],
            by_day: vec![total("2026-12-12", 3_000, 4.0, r1_active)],
            partial: false,
        },
        ..CostsAnswer::default()
    }
}

#[test]
fn i1335_the_table_marks_an_active_row_and_says_why_once() {
    let lines = answer_lines(&answer(true), CostsBy::Run);
    let r1 = lines.iter().find(|l| l.starts_with(R1)).unwrap();
    assert!(r1.starts_with(&format!("{R1} (active)")), "{lines:#?}");
    let r2 = lines.iter().find(|l| l.starts_with(R2)).unwrap();
    assert!(!r2.contains("(active)"), "{lines:#?}");
    assert_eq!(
        lines.iter().filter(|l| l.as_str() == ACTIVE_NOTE).count(),
        1,
        "{lines:#?}"
    );
    // By model and by day: the row that holds the run says so too.
    let by_model = answer_lines(&answer(true), CostsBy::Model);
    assert!(
        by_model
            .iter()
            .any(|l| l.starts_with(&format!("{SONNET} (active)"))),
        "{by_model:#?}"
    );
    assert!(
        !by_model
            .iter()
            .any(|l| l.starts_with(&format!("{OPUS} (active)"))),
        "{by_model:#?}"
    );
    let by_day = answer_lines(&answer(true), CostsBy::Day);
    assert!(
        by_day.iter().any(|l| l.starts_with("2026-12-12 (active)")),
        "{by_day:#?}"
    );
    assert_eq!(
        by_day.iter().filter(|l| l.as_str() == ACTIVE_NOTE).count(),
        1
    );
}

#[test]
fn i1335_the_sentence_is_the_crates_own() {
    assert_eq!(ham_core::costs::ACTIVE_NOTE, ACTIVE_NOTE);
}

#[test]
fn i1335_an_answer_of_1_89_0_renders_as_before() {
    let lines = answer_lines(&answer(false), CostsBy::Run);
    assert!(!lines.iter().any(|l| l.contains("(active)")), "{lines:#?}");
    assert!(
        !lines.iter().any(|l| l.as_str() == ACTIVE_NOTE),
        "{lines:#?}"
    );
    // The JSON of such an answer names no `active`.
    let json = serde_json::to_string(&answer(false)).unwrap();
    assert!(!json.contains("active"), "{json}");
}

#[test]
fn i1335_merge_keeps_the_mark_of_any_backend() {
    let other = CostsAnswer {
        totals: CostsResponse {
            prices_version: "v".into(),
            by_run: vec![],
            by_model: vec![total(SONNET, 5, 0.1, false)],
            by_day: vec![total("2026-12-12", 5, 0.1, false)],
            partial: false,
        },
        ..CostsAnswer::default()
    };
    let merged = merge(
        vec![("one".into(), answer(true)), ("two".into(), other.clone())],
        vec![],
    );
    let sonnet = merged
        .totals
        .by_model
        .iter()
        .find(|r| r.key == SONNET)
        .unwrap();
    assert!(sonnet.active, "{merged:?}");
    assert_eq!(sonnet.usage.input_tokens, 1_005);
    assert!(merged.totals.by_day[0].active);
    assert!(
        merged
            .totals
            .by_run
            .iter()
            .find(|r| r.key == R1)
            .unwrap()
            .active
    );
    // The other order: the second backend's mark is kept as well.
    let merged = merge(
        vec![("two".into(), other), ("one".into(), answer(true))],
        vec![],
    );
    assert!(
        merged
            .totals
            .by_model
            .iter()
            .find(|r| r.key == SONNET)
            .unwrap()
            .active
    );
    // No backend marks a row: nothing is marked.
    let merged = merge(vec![("one".into(), answer(false))], vec![]);
    assert!(merged.totals.by_model.iter().all(|r| !r.active));
}
