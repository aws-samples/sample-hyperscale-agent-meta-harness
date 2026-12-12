//! The default review prompt sets no time limit of its own and asks for the full tests of every package the review changed (issue 1291).
//!
//! A review round cited the prompt's time box of about 15 minutes when it left out the 6-minute test run of the crates it had changed, and
//! the maintainers reran those tests themselves. The harness has no run limits of its own on the round, so the prompt names no time: it keeps
//! the advice to focus the checks on what the review changed, asks for the full test suite of every package the review changed (a crate,
//! module or library; the default serves any language) before the final message, and allows a NOT RUN line only for a check the session
//! cannot run, such as a program or an access it lacks. Point 5's own `timeout <limit>` for each revert try is not a time box and stays
//! (`tests/b1037_review_default_text.rs`).
//!
//! The change exchanges one line of the text that issue 1128 made
//! and no other. Issue 1293 later added a line after it
//! (`tests/i1293_review_goal_checks.rs`), so the one-line test reads the text this change made from its recorded copy,
//! as `i1128_review_prompt_points.rs` moved to the copy of 7e114a04b when this change replaced its text.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{DEFAULT_REVIEW_PROMPT, ReviewOptions};
use serde_json::Value;

/// The line of the text before that held the time box, word for word.
const OLD_LINE: &str = "Time box: about 15 minutes. Run the checks only for the modules you touched and for the scripts, tests and callers that use them; do not build or test the whole workspace of a large project. What you could not run in that time goes into your final message as a NOT RUN line.";
/// The line that stands in its place, word for word.
const NEW_LINE: &str = "Checks: run the checks for the modules you touched and for the scripts, tests and callers that use them; do not build or test the whole workspace of a large project. Before your final message, run the full test suite of every package this review changed (a crate, module or library). A check goes into your final message as a NOT RUN line only when this session cannot run it, such as a program or an access it lacks; outside a point 5 try, a lack of time is never a reason.";
/// The line number (from 1) of that line in the default.
const LINE: usize = 10;

/// The default review prompt that issue 1128 made, the default of releases 5.51 to 5.63: the body of its recorded copy in
/// `fixtures/rules/review-defaults.json` (found by the hash of the file, the hash of its prompt checked), the review file without its
/// frontmatter.
fn made_by_i1128() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/rules/review-defaults.json");
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let entry = doc["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["sha256"] == "8956d5ed8fef5ff0424a3963ee4c1b7d0e37a9d00247ba972c874d6979411257")
        .expect("the recorded copy of the default of releases 5.51 to 5.63");
    assert_eq!(entry["commit"], "7e114a04b", "the copy of commit 7e114a04b");
    let text = entry["text"].as_str().unwrap();
    let body = &text[text.find("\n---\n").unwrap() + "\n---\n".len()..];
    assert_eq!(
        ReviewOptions::with_text(body, None).sha256.as_deref(),
        Some("08968f7131c218559a9243bedaf302fc1936df03e6f2c2dc6c239032705ba0d1"),
        "the review prompt of the earlier default"
    );
    body.to_string()
}

/// The one line of the default that holds `words`.
fn the_line_with(words: &str) -> &'static str {
    let lines: Vec<&str> = DEFAULT_REVIEW_PROMPT
        .lines()
        .filter(|l| l.contains(words))
        .collect();
    assert_eq!(
        lines.len(),
        1,
        "one line of the default review prompt holds \"{words}\": {DEFAULT_REVIEW_PROMPT}"
    );
    lines[0]
}

#[test]
fn i1291_the_default_holds_no_time_limit_sentence() {
    for line in DEFAULT_REVIEW_PROMPT.lines() {
        assert!(
            !line.trim_start().to_lowercase().starts_with("time box"),
            "the default review prompt sets a time box: {line}"
        );
    }
    let words: Vec<String> = DEFAULT_REVIEW_PROMPT
        .split(|c: char| !c.is_alphabetic())
        .map(str::to_lowercase)
        .collect();
    for word in ["minute", "minutes", "hour", "hours"] {
        assert!(
            !words.iter().any(|w| w == word),
            "the default review prompt names a time (\"{word}\"): the harness sets no limit of its own on the round, so the prompt names none"
        );
    }
    assert!(
        !DEFAULT_REVIEW_PROMPT
            .to_lowercase()
            .contains("in that time"),
        "the default review prompt bounds what the round runs by a time: {DEFAULT_REVIEW_PROMPT}"
    );
}

#[test]
fn i1291_the_default_asks_for_the_full_tests_of_every_package_the_review_changed() {
    let line = the_line_with("full test suite");
    for (words, why) in [
        (
            "Before your final message, run the full test suite of every package this review changed",
            "the full tests of each changed package run before the final message",
        ),
        (
            "(a crate, module or library)",
            "the default serves any language: a package is a crate, a module or a library",
        ),
        (
            "run the checks for the modules you touched and for the scripts, tests and callers that use them",
            "the checks still focus on what the review changed",
        ),
        (
            "do not build or test the whole workspace of a large project",
            "the advice against the whole workspace of a large project stays",
        ),
    ] {
        assert!(
            line.contains(words),
            "the default review prompt lacks \"{words}\" ({why}): {line}"
        );
    }
}

#[test]
fn i1291_the_default_allows_not_run_only_for_a_check_the_session_cannot_run() {
    let line = the_line_with("NOT RUN line only when");
    for (words, why) in [
        (
            "A check goes into your final message as a NOT RUN line only when this session cannot run it",
            "NOT RUN is for a check the session cannot run",
        ),
        (
            "such as a program or an access it lacks",
            "the examples: a missing program or a missing access",
        ),
        (
            "; outside a point 5 try, a lack of time is never a reason",
            "no lack of time makes a check NOT RUN, except a revert try of point 5 that reaches its limit (the review of issue 1291)",
        ),
    ] {
        assert!(
            line.contains(words),
            "the default review prompt lacks \"{words}\" ({why}): {line}"
        );
    }
}

/// The default review prompt as this change made it, the default of releases 5.64 to 5.65 that issue 1293 replaced: the body of its recorded
/// copy in `fixtures/rules/review-defaults.json` (found by the hash of the file, the hash of its prompt checked).
fn made_by_i1291() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/rules/review-defaults.json");
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let entry = doc["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["sha256"] == "ce8c7221f5bdc48aac1e14f88b2eb76232c35632d5fbe895dec9cd4429c97991")
        .expect("the recorded copy of the default of releases 5.64 to 5.65");
    assert_eq!(entry["commit"], "0fd10c1ce", "the copy of commit 0fd10c1ce");
    let text = entry["text"].as_str().unwrap();
    let body = &text[text.find("\n---\n").unwrap() + "\n---\n".len()..];
    assert_eq!(
        ReviewOptions::with_text(body, None).sha256.as_deref(),
        Some("8ce13e83ff6ccc0f7b52f7c7575b99de51e7c136f61c599122ed4745fd277bf9"),
        "the review prompt this change made"
    );
    body.to_string()
}

/// The text this change made differs from the copy of 7e114a04b in one line and no other. Its subject is the recorded copy of commit
/// 0fd10c1ce, not `DEFAULT_REVIEW_PROMPT`: issue 1293 later added a line, pinned by its own test.
#[test]
fn i1291_the_default_is_the_copy_of_7e114a04b_with_one_line_exchanged() {
    let before_text = made_by_i1128();
    let before: Vec<&str> = before_text.lines().collect();
    let made = made_by_i1291();
    let now: Vec<&str> = made.lines().collect();
    assert_eq!(before.len(), now.len(), "the default keeps its lines");
    let changed: Vec<usize> = (0..before.len())
        .filter(|&i| before[i] != now[i])
        .map(|i| i + 1)
        .collect();
    assert_eq!(
        changed,
        [LINE],
        "the lines that differ from the default of releases 5.51 to 5.63: the line of the time box and no other"
    );
    assert_eq!(
        before[LINE - 1],
        OLD_LINE,
        "the line of the time box before"
    );
    assert_eq!(before_text.matches(OLD_LINE).count(), 1);
    let expected = before_text.replacen(OLD_LINE, NEW_LINE, 1);
    assert_eq!(made, expected);
    // The line issue 1291 made is still the default's line of the checks, word for word.
    assert_eq!(DEFAULT_REVIEW_PROMPT.lines().nth(LINE - 1), Some(NEW_LINE));
}
