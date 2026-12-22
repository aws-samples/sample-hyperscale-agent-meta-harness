//! Issue 1489: the sentence of a failed review round that changed no file, or whose change the harness could not tell. The round did not end
//! with a final message (no text after its last tool call, no message, an error), so the run keeps the turn before it and the run's last message
//! is the engine's message from before the round; the round's own words stay in the run's conversation. The sentences of a completed, a
//! cancelled and a failed round that changed files do not change. No wire change: `sentence_for` is code, not schema text.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    DirectReview, REVIEW_CANCELLED, REVIEW_COMPLETED, REVIEW_FAILED, REVIEW_RAN, banned_claim_word,
};

fn ran(result: &str, changed: Option<bool>) -> DirectReview {
    DirectReview {
        status: REVIEW_RAN.into(),
        reason: None,
        commit_before: Some("a".repeat(40)),
        commit_after: Some("b".repeat(40)),
        changed_files: changed,
        seconds: Some(96),
        input_tokens: Some(4321),
        output_tokens: Some(8792),
        cache_read_input_tokens: None,
        cache_write_input_tokens: None,
        result: Some(result.into()),
        delivered_changed_path_count: None,
        delivered_changed_paths: None,
    }
}

const HEAD: &str = "The harness asked {name} once to review its own delivery as the maintainer who must merge it. It took 96 s, it used 4321 input (not cached) and 8792 output tokens.";

fn head(name: &str) -> String {
    HEAD.replace("{name}", name)
}

#[test]
fn i1489_a_failed_round_that_changed_no_file_says_it_did_not_end_with_a_final_message() {
    for name in ["Cline", "OpenCode"] {
        for (changed, middle) in [(Some(false), " The round changed no file."), (None, "")] {
            let s = ran(REVIEW_FAILED, changed).sentence_for(name);
            assert_eq!(
                s,
                format!(
                    "{}{middle} The head commit went from aaaaaaaaaaaa to bbbbbbbbbbbb. The round did not end with a final message from {name}, so the outcome of the run is the one the turn before it had, and the run's last message is {name}'s message from before the round; {name}'s words in the round are kept in the run's conversation. The harness made no judgment of the result.",
                    head(name)
                ),
                "{name} {changed:?}"
            );
            assert_eq!(banned_claim_word(&s), None, "{s}");
            assert!(!s.contains('\n'), "{s}");
            if name == "OpenCode" {
                assert!(!s.contains("Cline"), "{s}");
            }
        }
    }
    assert_eq!(
        ran(REVIEW_FAILED, Some(false)).sentence(),
        ran(REVIEW_FAILED, Some(false)).sentence_for("Cline")
    );
}

/// Pins today's behaviour (passes at the base): the completed, cancelled and failed-with-changed-files sentences, byte for byte.
#[test]
fn i1489_the_other_sentences_are_byte_for_byte_as_before() {
    for name in ["Cline", "OpenCode"] {
        let common = format!(
            "{} The round changed files. The head commit went from aaaaaaaaaaaa to bbbbbbbbbbbb.",
            head(name)
        );
        assert_eq!(
            ran(REVIEW_COMPLETED, Some(true)).sentence_for(name),
            format!("{common} The harness made no judgment of the result.")
        );
        assert_eq!(
            ran(REVIEW_CANCELLED, Some(true)).sentence_for(name),
            format!(
                "{common} You cancelled the run during the round. The harness made no judgment of the result."
            )
        );
        assert_eq!(
            ran(REVIEW_FAILED, Some(true)).sentence_for(name),
            format!(
                "{common} The round did not end with a final message from {name}, so the outcome of the run is the round's own end. {name}'s message before the round does not describe the delivered head. The harness made no judgment of the result."
            )
        );
    }
}
