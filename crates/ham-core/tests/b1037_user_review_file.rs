//! A user's own review file beside a changed default.
//!
//! The default review prompt changed in two places. A user's `review.md` is theirs: its body replaces the whole default and goes into the
//! request member as typed, and nothing of the default is added to it. `ham rules init` writes the default only where no review file is,
//! so a file that an earlier version wrote keeps that version's text until its owner changes it.

#![allow(clippy::unwrap_used)]

use ham_core::rules::{default_review_file, parse_review};
use harness_protocol::direct::{DEFAULT_REVIEW_PROMPT, ReviewMode, check_review, exceeds_request};
use serde_json::Value;

/// A body a user typed: the two sentences the default had before the change, blanks in front and behind, a tab and a letter outside ASCII.
const USER_BODY: &str = "Look again as the maintainer. BASE is {{base}}.\n{{facts}}\n5 Every rewritten line needs a test that fails when it is reverted.\n  Two blanks in front, a tab\tand an é stay as typed.  \nFix what you find and give the final message stating only what you ran and saw.\n";

#[test]
fn b1037_a_review_file_of_the_user_is_sent_as_typed_and_gains_nothing_of_the_default() {
    for (file, guard) in [
        (USER_BODY.to_string(), None),
        (
            format!("---\nguard_minutes: 30\n---\n{USER_BODY}"),
            Some(1800),
        ),
    ] {
        let member = parse_review(&file).unwrap();
        assert_eq!(member.mode, ReviewMode::Auto);
        assert_eq!(member.guard_s, guard);
        assert_eq!(check_review(&member), Ok(()));
        let wire: Value = serde_json::to_value(&member).unwrap();
        assert_eq!(
            wire["text"].as_str().unwrap().as_bytes(),
            USER_BODY.as_bytes(),
            "the request member carries the body as typed"
        );
        let text = member.text.unwrap();
        assert_eq!(text.as_bytes(), USER_BODY.as_bytes());
        assert_ne!(text, DEFAULT_REVIEW_PROMPT);
        for new_words in [
            "Never edit the work tree for a try",
            "end it with any closing line",
        ] {
            assert!(
                !text.contains(new_words),
                "the user's text gained \"{new_words}\" of the default"
            );
        }
    }
}

#[test]
fn b1037_the_default_file_holds_the_default_and_fits_a_request() {
    let file = default_review_file();
    assert!(file.ends_with(DEFAULT_REVIEW_PROMPT));
    assert_eq!(
        parse_review(&file).unwrap().text.as_deref(),
        Some(DEFAULT_REVIEW_PROMPT)
    );
    assert!(
        !exceeds_request(file.len() as u64),
        "the default review file is {} bytes",
        file.len()
    );
}
