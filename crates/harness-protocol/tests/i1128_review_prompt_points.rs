//! What the default review prompt asks of a round after a run had findings on four of its points.
//!
//! - Point 1: a round that changes code or tests left the hand-back under `.ham/` naming the work turn's final commit and test counts, because
//!   the point said to leave the records "as they are". It now asks the round to update each such statement or mark it as superseded.
//! - Points 3 and 4: the runs at BASE and with the code at BASE are expected to fail, and nothing said how to log them; the lifecycle contract's
//!   note `(at BASE)` marks such a run, and the worker reads that note.
//! - Point 4: with no non-test code file changed, putting the non-test files back to BASE leaves the code under test as it is, so the new tests
//!   cannot fail there; the point now asks for one mutant of the code they pin.
//! - Point 5: a test the round added pinned the wording of a data file, and an edit that the repository's README documents for that file
//!   then failed the suite; the point now says what a test of such text may pin and asks to try each documented edit.
// Issues 1128, 1098, 1087 and 1118.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{DEFAULT_REVIEW_PROMPT, ReviewOptions};
use serde_json::Value;

/// The text of point `n` of the default prompt: its line, from `"<n> "` to the end of the line.
fn point(n: u32) -> &'static str {
    let start = format!("\n{n} ");
    let at = DEFAULT_REVIEW_PROMPT
        .find(&start)
        .unwrap_or_else(|| panic!("point {n} in: {DEFAULT_REVIEW_PROMPT}"));
    let rest = &DEFAULT_REVIEW_PROMPT[at + 1..];
    rest.split('\n').next().unwrap()
}

#[test]
fn i1128_point_1_keeps_the_records_and_asks_to_update_or_supersede_what_the_round_makes_stale() {
    let p = point(1);
    println!("I1128 TRIGGER PRESENT: point 1 reads: {p}");
    assert!(p.starts_with("1 Scope:"), "{p}");
    assert!(
        p.contains("because the harness reads them"),
        "the records stay in place: {p}"
    );
    assert!(
        p.contains("When this review changes code or tests"),
        "the point names when the records go stale: {p}"
    );
    for what in ["a final commit", "a test count", "a result"] {
        assert!(p.contains(what), "{what} in: {p}");
    }
    assert!(p.contains("superseded"), "{p}");
    assert!(
        p.contains("the run log LOG.md only gets new rows"),
        "the run log is kept as it is and only gets new rows: {p}"
    );
    assert!(
        !p.contains("as they are"),
        "the records are no longer to be left as they are: {p}"
    );
}

#[test]
fn i1098_points_3_and_4_ask_for_the_note_at_base_on_the_runs_they_log() {
    let p4 = point(4);
    println!("I1098 TRIGGER PRESENT: point 4 reads: {p4}");
    assert!(
        p4.contains("(at BASE)"),
        "the note the lifecycle contract defines and the worker reads: {p4}"
    );
    assert!(
        p4.contains("points 3 and 4"),
        "the note covers the runs of both points: {p4}"
    );
    assert!(p4.contains(".ham/lifecycle/LOG.md"), "{p4}");
}

#[test]
fn i1087_point_4_asks_for_one_mutant_when_no_non_test_code_file_changed() {
    let p = point(4);
    println!("I1087 TRIGGER PRESENT: point 4 reads: {p}");
    assert!(p.starts_with("4 Red first:"), "{p}");
    assert!(
        p.contains("no non-test code file"),
        "the case of a change of tests or docs only: {p}"
    );
    assert!(p.contains("mutant"), "{p}");
    assert!(
        p.contains("quote the failing assertion"),
        "the round shows the red it saw: {p}"
    );
    assert!(
        p.contains("already right"),
        "tests of code that was right say so: {p}"
    );
}

#[test]
fn i1118_point_5_says_what_a_test_of_prose_pins_and_tries_each_documented_edit() {
    let p = point(5);
    println!("I1118 TRIGGER PRESENT: point 5 reads: {p}");
    assert!(
        p.starts_with(
            "5 Every line this review rewrites needs a test that fails when it is reverted."
        ),
        "{p}"
    );
    assert!(p.contains("data file or a document"), "{p}");
    assert!(
        p.contains("holds for every valid file"),
        "what such a test may pin: {p}"
    );
    assert!(
        p.contains("README or AGENTS.md documents for that file"),
        "the edits the repository documents: {p}"
    );
}

#[test]
fn i1128_the_prompt_keeps_its_six_points_and_its_tokens() {
    for n in 1..=6 {
        assert!(!point(n).is_empty());
    }
    assert!(DEFAULT_REVIEW_PROMPT.contains("{{base}}"));
    assert!(DEFAULT_REVIEW_PROMPT.contains("{{facts}}"));
    assert!(!DEFAULT_REVIEW_PROMPT.contains("\n7 "), "six points");
}

/// The default review prompt before this change, the default of releases 5.45 to 5.50: the body of its recorded copy in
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

/// The pieces of the text before that this change exchanged, and what stands in their place: point 1, point 4 and point 5.
const EXCHANGED: [(&str, &str); 3] = [
    (
        "Leave the lifecycle records under .ham/ as they are, because the harness reads them; remove them only when the repository's own checks reject them.",
        "Leave the lifecycle records under .ham/ in place, because the harness reads them; remove them only when the repository's own checks reject them. When this review changes code or tests, update each statement in those records that names a final commit, a test count or a result, or mark it as superseded and give the new commit and counts; the run log LOG.md only gets new rows.",
    ),
    (
        "try the relevant variables set and unset.",
        "try the relevant variables set and unset. When your diff changes no non-test code file (only tests, docs or records), make the new tests fail on one mutant instead: change one line of the code they pin in that worktree, run them and quote the failing assertion; if they pin code that was already right, say so. When you log the runs of points 3 and 4 that ran outside your work tree in .ham/lifecycle/LOG.md, write the note (at BASE) after each command.",
    ),
    (
        "5 Every line this review rewrites needs a test that fails when it is reverted. Never edit",
        "5 Every line this review rewrites needs a test that fails when it is reverted. A test of text in a data file or a document pins only what holds for every valid file (a key, a path that exists), never its wording, and each new assertion must pass after every edit the repository's README or AGENTS.md documents for that file: try each such edit once in a scratch worktree. Never edit",
    ),
];

/// The default review prompt as this change made it, the default of releases 5.51 to 5.63 that issue 1291 replaced
/// (`tests/i1291_review_prompt_no_time_box.rs`): the body of its recorded copy in `fixtures/rules/review-defaults.json` (found by the hash
/// of the file, the hash of its prompt checked), the review file without its frontmatter.
fn made_by_i1128() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/rules/review-defaults.json");
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let entry = doc["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["sha256"] == "8956d5ed8fef5ff0424a3963ee4c1b7d0e37a9d00247ba972c874d6979411257")
        .expect("the recorded copy of the text this change made");
    let text = entry["text"].as_str().unwrap();
    let body = &text[text.find("\n---\n").unwrap() + "\n---\n".len()..];
    assert_eq!(
        ReviewOptions::with_text(body, None).sha256.as_deref(),
        Some("08968f7131c218559a9243bedaf302fc1936df03e6f2c2dc6c239032705ba0d1"),
        "the review prompt of the text this change made"
    );
    body.to_string()
}

/// The text this change made differs from the text before in three places and no fourth.
#[test]
fn i1128_the_default_differs_from_the_text_before_in_three_places_and_no_fourth() {
    let before_text = made_by_b1037();
    let before: Vec<&str> = before_text.lines().collect();
    let made = made_by_i1128();
    let now: Vec<&str> = made.lines().collect();
    assert_eq!(before.len(), now.len(), "the default keeps its lines");
    let changed: Vec<usize> = (0..before.len())
        .filter(|&i| before[i] != now[i])
        .map(|i| i + 1)
        .collect();
    assert_eq!(
        changed,
        [4, 7, 8],
        "the lines that differ from the text before: points 1, 4 and 5"
    );
    let mut expected = before_text.clone();
    for (old, new) in EXCHANGED {
        assert_eq!(expected.matches(old).count(), 1, "{old}");
        expected = expected.replacen(old, new, 1);
    }
    assert_eq!(made, expected);
}
