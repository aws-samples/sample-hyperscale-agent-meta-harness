//! Issue 1289: the token counts of a compaction are the engine's estimates, and the notice says so; a window the engine does not know
//! (`windowTokens: null`) still lets the notice say the trigger, as a share of the context window.
//!
//! Patch 0010 sets `tokensBefore` from the fork's estimate of the request (`requestInputTokens`) and compares that estimate with the
//! trigger, so a count said as a plain count beside the trigger reads as if the compaction fired below it.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use crate::i1289_compaction_run::{answer_with, e1, e2, e3, e4};
use agentd::direct::compaction;
use serde_json::{Value, json};

/// The four compactions of the test run of issue 23, worded as the engine's estimates, each sentence keeping its message counts.
#[test]
fn d1289fix_the_test_run_sentences_say_estimated_tokens() {
    let read = compaction::read(&answer_with(json!([e1(), e2(), e3()])));
    assert_eq!(
        compaction::sentences(&read, "Cline"),
        vec![
            "Cline compacted the conversation at its trigger in the last prompt: an estimated 83,795 to 40,236 tokens, 89 to 34 messages; trigger 0.1 of 920,000 tokens.",
            "Cline compacted the conversation at its trigger in the last prompt: an estimated 86,331 to 42,115 tokens, 113 to 45 messages.",
            "Cline compacted the conversation at its trigger in the last prompt: an estimated 82,997 to 39,941 tokens, 104 to 27 messages.",
        ]
    );
    let read = compaction::read(&answer_with(json!([e4()])));
    assert_eq!(
        compaction::sentences(&read, "the engine"),
        vec![
            "The engine compacted the conversation at its trigger in the last prompt: an estimated 80,746 to 42,887 tokens, 81 to 24 messages; trigger 0.1 of 920,000 tokens."
        ]
    );
}

/// Every sentence that gives token counts calls them the engine's estimate, for each mode and both labels, with both counts or one
/// count alone and counts up to 9,999,999, with a known or an unknown window; each still fits the 160 characters of a notice line.
#[test]
fn d1289fix_every_sentence_with_token_counts_says_they_are_estimates() {
    for mode in ["auto", "overflow_recovery", "manual"] {
        for (entry, tokens) in [
            (
                json!({"mode": mode, "tokensBefore": 9_999_999, "tokensAfter": 9_999_998, "messagesBefore": 99_999, "messagesAfter": 99_998}),
                "an estimated 9,999,999 to 9,999,998 tokens",
            ),
            (
                json!({"mode": mode, "tokensBefore": 9_999_999, "messagesBefore": 99_999}),
                "an estimated 9,999,999 tokens before",
            ),
            (
                json!({"mode": mode, "tokensAfter": 9_999_998, "messagesAfter": 99_998}),
                "an estimated 9,999,998 tokens after",
            ),
        ] {
            for window in [json!(9_999_999), Value::Null] {
                let answer = json!({"_meta": {"harness": {
                    "compactions": [entry.clone(), entry.clone()],
                    "compaction": {"thresholdRatio": 0.855, "windowTokens": window}
                }}});
                for label in ["Cline", "the engine"] {
                    let said = compaction::sentences(&compaction::read(&answer), label);
                    let counted = said.iter().filter(|s| s.contains(tokens)).count();
                    assert_eq!(counted, 2, "{said:?}");
                    for s in &said {
                        assert!(
                            s.chars().count() <= compaction::MAX_CHARS,
                            "{} characters: {s}",
                            s.chars().count()
                        );
                        // No token count without the word that makes it an estimate.
                        let plain = s.replace(tokens, "");
                        assert!(
                            !plain.contains("tokens before") && !plain.contains("tokens after"),
                            "{s}"
                        );
                    }
                }
            }
        }
    }
}

/// The engine writes `windowTokens: null` when it does not know the window; the ratio it ran with is still said, once, as a share of
/// the context window. A window that is left out reads the same.
#[test]
fn d1289fix_a_window_the_engine_does_not_know_still_says_the_ratio() {
    for settings in [
        json!({"enabled": true, "strategy": "agentic", "thresholdRatio": 0.85, "windowTokens": null}),
        json!({"enabled": true, "strategy": "agentic", "thresholdRatio": 0.85}),
    ] {
        let answer =
            json!({"_meta": {"harness": {"compactions": [e1(), e2()], "compaction": settings}}});
        let read = compaction::read(&answer);
        assert_eq!(
            compaction::sentences(&read, "Cline"),
            vec![
                "Cline compacted the conversation at its trigger in the last prompt: an estimated 83,795 to 40,236 tokens, 89 to 34 messages; trigger 0.85 of the context window.",
                "Cline compacted the conversation at its trigger in the last prompt: an estimated 86,331 to 42,115 tokens, 113 to 45 messages.",
            ],
            "{answer}"
        );
        let said = compaction::sentences(&read, "the engine");
        assert_eq!(
            said.iter()
                .filter(|s| s.contains("0.85 of the context window"))
                .count(),
            1,
            "{said:?}"
        );
        assert!(said.iter().all(|s| s.chars().count() <= 160), "{said:?}");
    }
    // A window the engine never writes (a negative, zero or text count) makes the settings unreadable: no trigger is said.
    for window in [json!(-1), json!(0), json!("920000")] {
        let answer = json!({"_meta": {"harness": {"compactions": [e1()], "compaction": {"thresholdRatio": 0.85, "windowTokens": window}}}});
        let said = compaction::sentences(&compaction::read(&answer), "Cline").join(" ");
        assert!(!said.contains("0.85"), "{said}");
    }
}
