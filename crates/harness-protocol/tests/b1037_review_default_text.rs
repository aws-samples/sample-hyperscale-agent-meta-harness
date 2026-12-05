//! The default review prompt's point on revert tests and its closing clause.
//!
//! Point 5 asks that every line the review rewrites has a test that fails when the line is reverted. It bounds WHAT a revert try runs: one
//! change at a time in a scratch worktree and never in the work tree, only the focused test command and never a script that loops over
//! files or reverts, each try under the shell's `timeout` with a limit the engine chooses from the time the command took on its unchanged
//! work. The point names no number: no measurement supports one for every project, so the engine measures and says both figures in its
//! final message. A try that reaches the limit is a NOT RUN line, never a pass, and the review goes on.
//!
//! The closing clause lets the last message of the round end with any closing line that the run's rules ask of every message that ends a
//! prompt. The default names no such line itself: the run's rules decide what it is.
//!
//! The text the default had before this change is kept as a fixture, so that the change shows as two places and no third. A user's own
//! review text replaces the whole default, as before.

#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    DEFAULT_REVIEW_PROMPT, MAX_REQUEST_BYTES, ReviewMode, ReviewOptions, check_review,
    exceeds_request,
};
use serde_json::Value;

/// The default review prompt as it was, byte for byte: a record, never edited.
const BEFORE: &str = include_str!("fixtures/review-default-before-b1037.txt");
/// SHA-256 of [`BEFORE`].
const BEFORE_SHA256: &str = "0d0277be9432dc8e235f179f098488eff0d772d349bce04f612848781d338f4b";

/// Point 5 before the change.
const OLD_POINT_5: &str = "5 Every rewritten line needs a test that fails when it is reverted.";
/// Point 5, word for word.
const POINT_5: &str = "5 Every line this review rewrites needs a test that fails when it is reverted. Never edit the work tree for a try and never write a script that loops over files or reverts: revert one change at a time in a scratch worktree that holds your work and run only the focused test command for it. Time that command once on your unchanged work; then run each try as timeout <limit> <the test command>, with a limit you choose from that time, and say the measured time and the limit in your final message. A try that reaches the limit goes into your final message as a NOT RUN line, never as a pass; go on.";
/// The last words of the default before the change.
const OLD_CLOSING: &str = "and give the final message stating only what you ran and saw.\n";
/// The last words of the default, word for word.
const CLOSING: &str = "and give the final message stating only what you ran and saw; end it with any closing line that the run's rules ask of every message that ends a prompt.\n";

/// The default review prompt as made it, the default of releases 5.45 to 5.50 that a later change replaced (issues 1128, 1098, 1087
/// and 1118, `tests/i1128_review_prompt_points.rs`): the body of its recorded copy in
/// `fixtures/rules/review-defaults.json` (found by the hash of the file), the review file without its frontmatter.
fn made_by_b1037() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/rules/review-defaults.json");
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let entry = doc["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["sha256"] == "a58ac962b02eeccad19f35bc32d66ff492e34fefcf85595cfdaf61ac82b0c197")
        .expect("the recorded copy of the earlier default");
    let text = entry["text"].as_str().unwrap();
    let body = &text[text.find("\n---\n").unwrap() + "\n---\n".len()..];
    assert_eq!(
        ReviewOptions::with_text(body, None).sha256.as_deref(),
        Some("91c4c7f466dc3f21cb08565202925d9f2e64dd0f24708ddf0f710001c386320a"),
        "the review prompt of the earlier default"
    );
    body.to_string()
}

/// The one line of the default that starts point 5.
fn point_5() -> &'static str {
    let lines: Vec<&str> = DEFAULT_REVIEW_PROMPT
        .lines()
        .filter(|l| l.starts_with("5 "))
        .collect();
    assert_eq!(lines.len(), 1, "one line of the default starts point 5");
    lines[0]
}

#[test]
fn b1037_point_5_holds_no_digit_behind_its_number() {
    let behind = point_5().strip_prefix('5').unwrap();
    let digits: String = behind.chars().filter(|c| c.is_numeric()).collect();
    assert!(
        digits.is_empty(),
        "point 5 of the default review prompt names a number ({digits}). No guessed number becomes a product default: a number in this \
         point must come from a measurement or from a hard limit of a tool, the sentence must name that source, and this test then \
         changes with it. Without such a source the point stays as it is: the engine times the focused test command on its unchanged \
         work and chooses the limit itself."
    );
}

#[test]
fn b1037_point_5_holds_each_essential_of_a_revert_try() {
    let point = point_5();
    for (words, why) in [
        (
            "Every line this review rewrites needs a test that fails when it is reverted",
            "which lines: the ones this review rewrites",
        ),
        (
            "Never edit the work tree for a try",
            "a try never runs in the work tree: a copy saved during a try would hold the reverted line",
        ),
        (
            "never write a script that loops over files or reverts",
            "the harm came from what ran: a script of the engine's own over the tree",
        ),
        ("revert one change at a time", "one change at a time"),
        (
            "in a scratch worktree that holds your work",
            "where a try runs",
        ),
        (
            "run only the focused test command for it",
            "only the focused test command, never the whole suite",
        ),
        (
            "Time that command once on your unchanged work",
            "the limit comes from the command's own time on the unchanged work",
        ),
        (
            "run each try as timeout <limit> <the test command>",
            "each try runs under the shell's timeout",
        ),
        (
            "with a limit you choose from that time",
            "the engine chooses the limit from its own measurement",
        ),
        (
            "say the measured time and the limit in your final message",
            "the final message says both figures, so a reader can check the limit",
        ),
        (
            "goes into your final message as a NOT RUN line, never as a pass",
            "a try that reaches the limit proves nothing about the test",
        ),
        (
            "; go on.",
            "one try that reaches the limit does not end the review",
        ),
    ] {
        assert!(
            point.contains(words),
            "point 5 of the default review prompt lacks \"{words}\" ({why}): {point}"
        );
    }
}

#[test]
fn b1037_the_closing_clause_lets_the_rules_of_the_run_add_their_closing_line() {
    let last = DEFAULT_REVIEW_PROMPT.lines().last().unwrap();
    assert!(
        DEFAULT_REVIEW_PROMPT.ends_with(CLOSING),
        "the default review prompt ends with the closing clause word for word; its last line is: {last}"
    );
    assert_eq!(
        DEFAULT_REVIEW_PROMPT
            .matches("stating only what you ran and saw")
            .count(),
        1,
        "the default says once what the final message states"
    );
}

#[test]
fn b1037_the_default_names_no_closing_line_of_its_own() {
    // The default stays generic: the run's rules decide what a closing line is. The words of the one closing line the lifecycle rules ask
    // for stay out of it, so a run with other rules, or with none, is asked for nothing it does not know.
    let words: Vec<String> = DEFAULT_REVIEW_PROMPT
        .split(|c: char| !c.is_alphabetic())
        .map(str::to_lowercase)
        .collect();
    for word in ["estimate", "estimates", "estimated", "cycle", "cycles"] {
        assert!(
            !words.iter().any(|w| w == word),
            "the default review prompt names \"{word}\": a closing line belongs to the run's rules, not to the default"
        );
    }
}

#[test]
fn b1037_the_fixture_is_the_default_as_it_was_before_the_change() {
    assert_eq!(BEFORE.len(), 2117);
    assert_eq!(
        ReviewOptions::with_text(BEFORE, None).sha256.as_deref(),
        Some(BEFORE_SHA256)
    );
    assert_eq!(BEFORE.matches(OLD_POINT_5).count(), 1);
    assert!(BEFORE.ends_with(OLD_CLOSING));
}

#[test]
fn b1037_the_default_differs_from_the_text_before_in_two_places_and_no_third() {
    // The text made: a later change of three other points is pinned by its own test.
    let made = made_by_b1037();
    let before: Vec<&str> = BEFORE.lines().collect();
    let now: Vec<&str> = made.lines().collect();
    assert_eq!(before.len(), now.len(), "the default keeps its lines");
    let changed: Vec<usize> = (0..before.len())
        .filter(|&i| before[i] != now[i])
        .map(|i| i + 1)
        .collect();
    assert_eq!(
        changed,
        [8, 11],
        "the lines of the default that differ from the text before: line 8 is point 5 and line 11 holds the closing clause"
    );
    // The same as one text: the text before with its point 5 and its last words exchanged, and nothing else.
    let with_point = BEFORE.replacen(OLD_POINT_5, POINT_5, 1);
    let expected = format!("{}{CLOSING}", with_point.strip_suffix(OLD_CLOSING).unwrap());
    assert_eq!(made, expected);
    assert_eq!(made.lines().find(|l| l.starts_with("5 ")), Some(POINT_5));
}

#[test]
fn b1037_the_default_stays_under_every_cap_of_a_review_text() {
    // A review text has no size of its own. The member's one check wants a text that is not blank and holds no NUL byte, and the request as
    // a whole is held to what the platform takes.
    assert_eq!(
        check_review(&ReviewOptions::with_text(DEFAULT_REVIEW_PROMPT, None)),
        Ok(())
    );
    let bytes = DEFAULT_REVIEW_PROMPT.len();
    assert!(
        !exceeds_request(bytes as u64) && bytes < MAX_REQUEST_BYTES,
        "the default review prompt is {bytes} bytes; a request carries at most {MAX_REQUEST_BYTES}"
    );
}

#[test]
fn b1037_a_review_text_of_the_user_goes_into_the_request_member_byte_for_byte() {
    // A user whose review file holds another text sends that text and nothing of the default. Here the text is the default as it was
    // before the change: a file that `ham rules init` wrote earlier holds it.
    let member = ReviewOptions::with_text(BEFORE, None);
    assert_eq!(check_review(&member), Ok(()));
    let wire = serde_json::to_string(&member).unwrap();
    let value: Value = serde_json::from_str(&wire).unwrap();
    assert_eq!(
        value["text"].as_str().unwrap().as_bytes(),
        BEFORE.as_bytes()
    );
    assert_eq!(value["sha256"], BEFORE_SHA256);
    let back: ReviewOptions = serde_json::from_str(&wire).unwrap();
    assert_eq!(back, member);
    assert_eq!(back.mode, ReviewMode::Auto);
    let text = back.text.unwrap();
    for new_words in [
        "Never edit the work tree for a try",
        "end it with any closing line",
    ] {
        assert!(
            !text.contains(new_words),
            "the user's text gained \"{new_words}\""
        );
    }
}
