//! Issue 1289: the reader of the compactions an answered `session/prompt` reports (`agentd::direct::compaction`), on the four
//! compactions of the long test run of issue 23, with and without the settings of the turn, and on what it must skip.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use crate::i1289_compaction_run::{S1, S2, S3, S4, answer_with, e1, e2, e3, e4, settings};
use agentd::direct::compaction::{self, Compaction, Mode};
use serde_json::{Value, json};

fn entry(tb: u64, ta: u64, mb: u64, ma: u64) -> Compaction {
    Compaction {
        mode: Mode::Auto,
        tokens_before: Some(tb),
        tokens_after: Some(ta),
        messages_before: Some(mb),
        messages_after: Some(ma),
    }
}

/// The four entries are read as the engine wrote them, in order, with every count, and the trigger with its window.
#[test]
fn i1289_the_reader_reads_the_four_compactions_of_the_test_run() {
    let read = compaction::read(&answer_with(json!([e1(), e2(), e3(), e4()])));
    assert_eq!(
        read.entries,
        vec![
            entry(83_795, 40_236, 89, 34),
            entry(86_331, 42_115, 113, 45),
            entry(82_997, 39_941, 104, 27),
            entry(80_746, 42_887, 81, 24),
        ]
    );
    assert_eq!(read.trigger, Some((0.1, 920_000)));
}

/// The sentences of an answer: the first says the trigger, the others do not, and a run of another engine names "the engine".
#[test]
fn i1289_the_sentences_name_the_engine_the_counts_and_the_trigger_once() {
    let read = compaction::read(&answer_with(json!([e1(), e2(), e3()])));
    assert_eq!(compaction::sentences(&read, "Cline"), vec![S1, S2, S3]);
    let read = compaction::read(&answer_with(json!([e4()])));
    assert_eq!(compaction::sentences(&read, "Cline"), vec![S4]);
    assert_eq!(
        compaction::sentences(&read, "the engine"),
        vec![
            "The engine compacted the conversation at its trigger in the last prompt: an estimated 80,746 to 42,887 tokens, 81 to 24 messages; trigger 0.1 of 920,000 tokens."
        ]
    );
    // Each of the four fits the line of a notice (160 characters).
    for s in [S1, S2, S3, S4] {
        assert!(
            s.chars().count() <= 160,
            "{} characters: {s}",
            s.chars().count()
        );
    }
}

/// The two other modes in plain words; counts that are left out are not said; settings without a known window (`windowTokens: null`,
/// as the engine writes it) say the trigger as a share of the context window (issue 1289: the ratio is known, so a user can still
/// check `context.compaction_trigger`).
#[test]
fn i1289_the_other_modes_and_the_missing_counts() {
    let answer = json!({"stopReason": "end_turn", "_meta": {"harness": {
        "compactions": [
            {"mode": "overflow_recovery", "tokensBefore": 1_234_567, "tokensAfter": 98_765},
            {"mode": "manual", "tokensBefore": 50_000, "tokensAfter": 20_000, "messagesBefore": 1_200, "messagesAfter": 3},
            {"mode": "auto"}
        ],
        "compaction": {"enabled": true, "strategy": "basic", "thresholdRatio": 0.85, "windowTokens": null}
    }}});
    let read = compaction::read(&answer);
    assert_eq!(read.trigger, None);
    // The ratio is still said when the window is unknown, for any label (a check of the sentences, so the test also builds on code that
    // said no ratio without a window, where it fails).
    assert_eq!(
        compaction::sentences(&read, "the engine")
            .iter()
            .filter(|s| s.contains("0.85 of the context window"))
            .count(),
        1
    );
    assert_eq!(read.entries[0].mode, Mode::OverflowRecovery);
    assert_eq!(read.entries[1].mode, Mode::Manual);
    assert_eq!(
        compaction::sentences(&read, "Cline"),
        vec![
            "Cline compacted the conversation after a request was refused as too long, in the last prompt: an estimated 1,234,567 to 98,765 tokens.",
            "Cline's compaction trigger in that prompt was 0.85 of the context window.",
            "Cline compacted the conversation on request in the last prompt: an estimated 50,000 to 20,000 tokens, 1,200 to 3 messages.",
            "Cline compacted the conversation at its trigger in the last prompt.",
        ]
    );
}

/// What the reader skips: entries that are not objects, have no known mode or carry a count that is not a whole number of zero or
/// more; and what gives nothing: no `_meta`, no `harness`, no list, an empty list.
#[test]
fn i1289_the_reader_skips_what_the_engine_does_not_write() {
    let bad = json!([
        "compacted",
        7,
        null,
        {"tokensBefore": 1, "tokensAfter": 1},
        {"mode": "sideways"},
        {"mode": 3},
        {"mode": "auto", "tokensBefore": -5},
        {"mode": "auto", "tokensAfter": "40236"},
        {"mode": "auto", "messagesBefore": 2.5},
        {"mode": "auto", "messagesAfter": true},
        e2()
    ]);
    let read = compaction::read(&answer_with(bad));
    assert_eq!(read.entries, vec![entry(86_331, 42_115, 113, 45)]);
    for answer in [
        json!({"stopReason": "end_turn"}),
        json!({"stopReason": "end_turn", "_meta": {}}),
        json!({"stopReason": "end_turn", "_meta": {"harness": {"compaction": settings()}}}),
        json!({"stopReason": "end_turn", "_meta": {"harness": []}}),
        answer_with(json!([])),
        answer_with(json!({"mode": "auto"})),
        Value::Null,
        json!("end_turn"),
    ] {
        let read = compaction::read(&answer);
        assert!(read.entries.is_empty(), "{answer}");
        assert!(compaction::sentences(&read, "Cline").is_empty(), "{answer}");
    }
    // A trigger outside the engine's own range (0.1 to 0.99), or a window that is no whole number above zero, is not said.
    for bad_settings in [
        json!({"thresholdRatio": 7, "windowTokens": 920_000}),
        json!({"thresholdRatio": 0.05, "windowTokens": 920_000}),
        json!({"thresholdRatio": 0.1, "windowTokens": -1}),
        json!({"thresholdRatio": 0.1, "windowTokens": 0}),
        json!({"thresholdRatio": "0.1", "windowTokens": 920_000}),
        json!({"windowTokens": 920_000}),
    ] {
        let answer =
            json!({"_meta": {"harness": {"compactions": [e1()], "compaction": bad_settings}}});
        assert_eq!(compaction::read(&answer).trigger, None, "{answer}");
    }
}

/// The cap: at most `compaction::MAX_SAID` sentences one by one, then one sentence with the number left out.
#[test]
fn i1289_the_cap_and_the_line_of_the_rest() {
    assert_eq!(compaction::MAX_SAID, 8);
    let many = |n: usize| answer_with(Value::Array((0..n).map(|_| e2()).collect()));
    let said = compaction::sentences(&compaction::read(&many(20)), "Cline");
    assert_eq!(said.len(), 9);
    assert_eq!(
        said[8],
        "Cline compacted the conversation 12 more times in the last prompt; the run names the first 8."
    );
    let said = compaction::sentences(&compaction::read(&many(9)), "the engine");
    assert_eq!(said.len(), 9);
    assert_eq!(
        said[8],
        "The engine compacted the conversation 1 more time in the last prompt; the run names the first 8."
    );
    assert_eq!(
        compaction::sentences(&compaction::read(&many(8)), "Cline").len(),
        8
    );
}

/// The reason word is one constant, the one the client reads.
#[test]
fn i1289_the_reason_word_is_compaction() {
    assert_eq!(compaction::NOTE_REASON, "compaction");
}

/// Issue 1289: every sentence fits the 160 characters of the client's notice line (`ham_core::notice::NOTICE_MAX_CHARS`,
/// which cuts a longer one with an ellipsis), for each mode, both labels and counts up to 9,999,999 tokens and 99,999 messages.
/// Both token counts of each compaction are said, and the trigger once, before the second compaction.
#[test]
fn i1289_every_sentence_fits_the_notice_line_and_keeps_the_token_counts() {
    for mode in ["auto", "overflow_recovery", "manual"] {
        let answer = json!({"_meta": {"harness": {
            "compactions": [
                {"mode": mode, "tokensBefore": 9_999_999, "tokensAfter": 9_999_998, "messagesBefore": 99_999, "messagesAfter": 99_998},
                {"mode": mode, "tokensBefore": 9_999_999, "tokensAfter": 9_999_998, "messagesBefore": 99_999, "messagesAfter": 99_998}
            ],
            "compaction": {"thresholdRatio": 0.855, "windowTokens": 9_999_999}
        }}});
        for label in ["Cline", "the engine"] {
            let said = compaction::sentences(&compaction::read(&answer), label);
            for s in &said {
                assert!(
                    s.chars().count() <= 160,
                    "{} characters: {s}",
                    s.chars().count()
                );
            }
            let counted: Vec<usize> = (0..said.len())
                .filter(|i| said[*i].contains("9,999,999 to 9,999,998 tokens"))
                .collect();
            assert_eq!(counted.len(), 2, "{said:?}");
            let trigger: Vec<usize> = (0..said.len())
                .filter(|i| said[*i].contains("0.855 of 9,999,999 tokens"))
                .collect();
            assert_eq!(trigger.len(), 1, "{said:?}");
            assert!(trigger[0] < counted[1], "{said:?}");
        }
    }
    // At the sizes of the test run of issue 23 every sentence of every mode keeps its message counts too.
    for mode in ["auto", "overflow_recovery", "manual"] {
        let answer = json!({"_meta": {"harness": {
            "compactions": [{"mode": mode, "tokensBefore": 83_795, "tokensAfter": 40_236, "messagesBefore": 89, "messagesAfter": 34}],
            "compaction": settings()
        }}});
        for label in ["Cline", "the engine"] {
            let said = compaction::sentences(&compaction::read(&answer), label);
            assert!(said.iter().all(|s| s.chars().count() <= 160), "{said:?}");
            assert!(
                said[0].contains("83,795 to 40,236 tokens, 89 to 34 messages"),
                "{said:?}"
            );
            assert_eq!(
                said.iter()
                    .filter(|s| s.contains("0.1 of 920,000 tokens"))
                    .count(),
                1,
                "{said:?}"
            );
        }
    }
}

/// Issue 1289: the trigger is said as the engine set it, up to three decimals, not rounded to two.
#[test]
fn i1289_the_trigger_keeps_its_decimals() {
    for (ratio, said) in [
        (0.855, "0.855"),
        (0.865, "0.865"),
        (0.9, "0.9"),
        (0.1234, "0.123"),
    ] {
        let answer = json!({"_meta": {"harness": {"compactions": [e2()], "compaction": {"thresholdRatio": ratio, "windowTokens": 920_000}}}});
        let s = &compaction::sentences(&compaction::read(&answer), "Cline")[0];
        assert!(
            s.contains(&format!(" {said} of 920,000 tokens")),
            "{ratio}: {s}"
        );
    }
}
