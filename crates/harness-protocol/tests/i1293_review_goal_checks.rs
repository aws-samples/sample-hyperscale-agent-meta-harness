//! The default review prompt asks for every goal check again on the final commit after the review changed a file outside `.ham/`, and the
//! round's sentence says when the delivered head differs from the head the round began at (issue 1293).
//!
//! In delivered runs the review round committed tests, docs and scripts after the run's final VERIFY, and nobody ran the goal checks on the
//! delivered head: the run said its goal was met for an earlier commit. The default now holds one more line, after the line of the checks
//! (issue 1291): when the review changes a file outside `.ham/`, run every check of the run's goal again on the final commit, as its VERIFY
//! does, and write a new VERIFY table for that commit; a check is NOT RUN there only when the session cannot run it. The six points, the
//! tokens and the closing clause stay; the default of releases 5.64 to 5.65
//! differs from the new one by that line alone.
//!
//! `DirectReview::sentence_for`, which EVIDENCE.md carries, adds one sentence when paths outside `.ham/` differ between the head the round
//! began at and the delivered head: that goal checks before the round ran on an earlier head, that the heads differ (the sentence before it
//! counts the paths), and that a VERIFY table
//! of the final commit, if the round gave one, is in the round's last message (its wording since the review of this change:
//! `tests/d1293fix_review_goal_line.rs`).
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    DEFAULT_REVIEW_PROMPT, DirectReview, ReviewOptions, banned_claim_word,
};
use serde_json::{Value, json};

/// The line number (from 1) of the line of the checks (issue 1291) in the default: the new line follows it.
const CHECKS_LINE: usize = 10;

/// The default of releases 5.64 to 5.65 (issue 1291 and its review): the body of its recorded copy in
/// `fixtures/rules/review-defaults.json` (found by the hash of the file, the hash of its prompt checked), the review file without its
/// frontmatter.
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
        "the review prompt of the earlier default"
    );
    body.to_string()
}

/// The lines of the default that hold `words`.
fn lines_with(words: &str) -> Vec<&'static str> {
    DEFAULT_REVIEW_PROMPT
        .lines()
        .filter(|l| l.contains(words))
        .collect()
}

#[test]
fn i1293_the_default_asks_for_every_goal_check_on_the_final_commit_after_a_review_change_outside_ham()
 {
    let found = lines_with("every check of the run's goal");
    assert_eq!(
        found.len(),
        1,
        "one line of the default review prompt asks for every check of the run's goal again: {DEFAULT_REVIEW_PROMPT}"
    );
    let line = found[0];
    for (words, why) in [
        (
            "When this review changes a file outside .ham/",
            "the rerun is for a review that changed the product, not for one that only wrote records",
        ),
        (
            "run every check of the run's goal again on your final commit",
            "every goal check, on the commit that is delivered",
        ),
        (
            "the numbered MEASURABLE checks of its goal card, as its VERIFY does",
            "the checks are the goal card's own, run the way its VERIFY runs them",
        ),
        (
            "write a new VERIFY table for that commit in your final message",
            "the report names the result for the final commit",
        ),
        (
            "only when this session cannot run it",
            "NOT RUN only for a check the session cannot run",
        ),
        (
            "even when a goal check builds or tests the whole workspace",
            "the line before it limits whole-workspace builds; the goal checks run all the same (the review of this change)",
        ),
    ] {
        assert!(
            line.contains(words),
            "the default review prompt lacks \"{words}\" ({why}): {line}"
        );
    }
}

#[test]
fn i1293_the_default_is_the_copy_of_0fd10c1ce_with_one_line_added_after_the_checks() {
    let before_text = made_by_i1291();
    let before: Vec<&str> = before_text.lines().collect();
    let now: Vec<&str> = DEFAULT_REVIEW_PROMPT.lines().collect();
    assert_eq!(
        now.len(),
        before.len() + 1,
        "the default gains one line after the copy of 0fd10c1ce: {DEFAULT_REVIEW_PROMPT}"
    );
    assert!(
        now[CHECKS_LINE - 1].starts_with("Checks: "),
        "the line of the checks stays line {CHECKS_LINE}"
    );
    let added = now[CHECKS_LINE];
    assert!(
        added.contains("every check of the run's goal"),
        "the added line follows the line of the checks: {added}"
    );
    let mut rebuilt: Vec<&str> = now.clone();
    rebuilt.remove(CHECKS_LINE);
    assert_eq!(
        rebuilt, before,
        "without the added line the default is the copy of 0fd10c1ce, line for line"
    );
    let checks = format!("{}\n", before[CHECKS_LINE - 1]);
    assert_eq!(before_text.matches(&checks).count(), 1);
    let expected = before_text.replacen(&checks, &format!("{checks}{added}\n"), 1);
    assert_eq!(DEFAULT_REVIEW_PROMPT, expected);
}

/// A guard that holds on the base too: the default sets the round no time limit (issue 1291).
#[test]
fn i1293_the_default_holds_no_time_limit_sentence() {
    let words: Vec<String> = DEFAULT_REVIEW_PROMPT
        .split(|c: char| !c.is_alphabetic())
        .map(str::to_lowercase)
        .collect();
    // "second" alone is the ordinal of point 4 ("a second scratch worktree"), not a time.
    for word in ["minute", "minutes", "hour", "hours", "seconds"] {
        assert!(
            !words.iter().any(|w| w == word),
            "the default review prompt names a time (\"{word}\"): {DEFAULT_REVIEW_PROMPT}"
        );
    }
    let lower = DEFAULT_REVIEW_PROMPT.to_lowercase();
    for words in ["time box", "in that time", "time limit"] {
        assert!(
            !lower.contains(words),
            "the default review prompt bounds the round by a time (\"{words}\"): {DEFAULT_REVIEW_PROMPT}"
        );
    }
}

fn ran(extra: Value) -> DirectReview {
    let mut v = json!({
        "status": "ran",
        "commitBefore": "a1b2c3d4e5f6a7b8c9d0a1b2c3d4e5f6a7b8c9d0",
        "commitAfter": "b2c3d4e5f6a7b8c9d0a1b2c3d4e5f6a7b8c9d0a1",
        "changedFiles": true,
        "seconds": 61,
        "result": "completed",
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

/// The sentence the round's record gains for a delivered head that differs in three paths outside `.ham/`.
const GOAL_LINE_3: &str = "Goal checks that ran before the round ran on an earlier head: the delivered head differs, outside .ham/, from the head the round began at. A VERIFY table for the final commit, if the round gave one, is in the round's last message.";

#[test]
fn i1293_the_round_says_in_one_line_that_the_goal_checks_must_be_read_for_the_final_commit() {
    let r = ran(json!({
        "deliveredChangedPathCount": 3,
        "deliveredChangedPaths": ["docs/review.md", "src/calc.py", "tests/test_calc.py"],
    }));
    let s = r.sentence();
    assert_eq!(s.matches(GOAL_LINE_3).count(), 1, "{s}");
    // It follows the sentence about the delivered head, which stays as it was, and stands before the closing sentence.
    let delivered = s
        .find("The delivered head differs from a1b2c3d4e5f6, the head when the round began, in 3 paths outside .ham/: docs/review.md, src/calc.py, tests/test_calc.py.")
        .unwrap();
    let goal = s.find(GOAL_LINE_3).unwrap();
    assert!(delivered < goal, "{s}");
    // Issue 1293: the delivered sentence before it gives the count; the goal line does not repeat it.
    assert_eq!(
        s.matches("3 paths").count(),
        1,
        "the count stands once: {s}"
    );
    assert!(
        s.ends_with("The harness made no judgment of the result."),
        "{s}"
    );
    for s in [r.sentence(), r.sentence_for("OpenCode")] {
        assert_eq!(banned_claim_word(&s), None, "{s}");
        assert!(!s.contains('\n'), "{s}");
    }
    let one = ran(json!({
        "deliveredChangedPathCount": 1,
        "deliveredChangedPaths": ["src/app.py"],
    }))
    .sentence();
    assert!(
        one.contains("the delivered head differs, outside .ham/, from the head the round began at. A VERIFY table"),
        "{one}"
    );
}

#[test]
fn i1293_no_goal_line_without_a_path_outside_ham() {
    for (what, extra) in [
        (
            "no path outside .ham/ differs",
            json!({"deliveredChangedPathCount": 0, "deliveredChangedPaths": []}),
        ),
        ("the record holds no count", json!({})),
        ("the round changed no file", json!({"changedFiles": false})),
    ] {
        let s = ran(extra).sentence();
        assert!(!s.contains("Goal checks"), "{what}: {s}");
    }
    assert!(
        !DirectReview::skipped("off")
            .sentence()
            .contains("Goal checks")
    );
}

/// A round that failed or was cancelled left no last message of its own that reports checks (a failed round puts the turn before it back,
/// so the run's last message is the work turn's): the line still says that the heads differ, ends after that, and never points to a message that
/// does not exist.
#[test]
fn i1293_a_round_without_its_own_last_message_points_to_no_message() {
    for result in ["failed", "cancelled"] {
        let s = ran(json!({
            "result": result,
            "deliveredChangedPathCount": 2,
            "deliveredChangedPaths": ["docs/review.md", "src/calc.py"],
        }))
        .sentence();
        assert!(
            s.contains("Goal checks that ran before the round ran on an earlier head: the delivered head differs, outside .ham/, from the head the round began at."),
            "{result}: {s}"
        );
        assert!(!s.contains("in the round's last message"), "{result}: {s}");
        assert_eq!(banned_claim_word(&s), None, "{s}");
    }
}
