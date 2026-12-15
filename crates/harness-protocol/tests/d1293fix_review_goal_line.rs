//! The goal line of the review round states only facts the harness can stand behind (the review of issue 1293's change).
//!
//! `DirectReview::goal_checks_sentence` fires when paths outside `.ham/` differ between the head the round began at and the delivered head.
//! That count holds the files the work turn left uncommitted too, and the round may have been sent a review prompt that never asked for a
//! rerun of the goal checks (an edited `review.md`, or the default of an earlier release), or the run may have no goal card. So the line says
//! what the harness read from git: goal checks that ran before the round ran on an earlier head, and how many paths the delivered head
//! differs in. It names the round's last message only as the place where a VERIFY table of the final commit would be, if the round gave one;
//! it never says that the message holds the goal checks, nor that the checks of the work turn do not cover the delivered head (they may have
//! run on the files it left uncommitted). A round that failed or was cancelled ends the line after the count, and the sentence of the failed or
//! cancelled round says the rest.
//!
//! The default review prompt's goal line also settles its conflict with the line before it ("do not build or test the whole workspace of a
//! large project"): the goal checks are run even when one of them builds or tests the whole workspace.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{DEFAULT_REVIEW_PROMPT, DirectReview, banned_claim_word};
use serde_json::{Value, json};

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

/// The facts of the line: where the goal checks before the round ran, and that the delivered head differs (the delivered sentence counts the paths).
const FACTS_3: &str = "Goal checks that ran before the round ran on an earlier head: the delivered head differs, outside .ham/, from the head the round began at.";
/// Where a VERIFY table of the final commit would be, said as a condition.
const WHERE: &str =
    "A VERIFY table for the final commit, if the round gave one, is in the round's last message.";

/// Words of the earlier line that claimed what the harness cannot know.
const CLAIMS: [&str; 3] = [
    "read the goal checks of the final commit in the round's last message",
    "do not cover the delivered head",
    "no message of the round reports the goal checks",
];

#[test]
fn d1293fix_the_goal_line_says_where_a_verify_table_would_be_and_claims_no_goal_checks() {
    let r = ran(json!({
        "deliveredChangedPathCount": 3,
        "deliveredChangedPaths": ["docs/review.md", "src/calc.py", "tests/test_calc.py"],
    }));
    let line = r
        .goal_checks_sentence()
        .expect("a count above zero has a goal line");
    assert_eq!(line, format!("{FACTS_3} {WHERE}"));
    for s in [r.sentence(), r.sentence_for("OpenCode")] {
        assert_eq!(s.matches(&line).count(), 1, "{s}");
        for claim in CLAIMS {
            assert!(!s.contains(claim), "the sentence claims \"{claim}\": {s}");
        }
        assert_eq!(banned_claim_word(&s), None, "{s}");
        assert!(!s.contains('\n'), "{s}");
    }
    let one = ran(json!({
        "deliveredChangedPathCount": 1,
        "deliveredChangedPaths": ["src/app.py"],
    }))
    .goal_checks_sentence()
    .unwrap();
    assert!(
        one.starts_with("Goal checks that ran before the round ran on an earlier head: the delivered head differs, outside .ham/, from the head the round began at."),
        "{one}"
    );
}

#[test]
fn d1293fix_a_failed_or_cancelled_round_ends_the_goal_line_after_the_count() {
    for (result, next) in [
        (
            "failed",
            // Issue 1378: this record changed files, so the failed round's outcome is its own end.
            " The round did not end with a final message from Cline, so the outcome of the run is the round's own end.",
        ),
        ("cancelled", " You cancelled the run during the round."),
    ] {
        let r = ran(json!({
            "result": result,
            "deliveredChangedPathCount": 3,
            "deliveredChangedPaths": ["docs/review.md", "src/calc.py", "tests/test_calc.py"],
        }));
        assert_eq!(
            r.goal_checks_sentence().as_deref(),
            Some(FACTS_3),
            "{result}"
        );
        let s = r.sentence();
        assert_eq!(
            s.matches(&format!("{FACTS_3}{next}")).count(),
            1,
            "{result}: the round's own sentence follows the count: {s}"
        );
        assert!(!s.contains("round's last message"), "{result}: {s}");
        for claim in CLAIMS {
            assert!(!s.contains(claim), "{result}: \"{claim}\": {s}");
        }
    }
}

#[test]
fn d1293fix_the_default_asks_for_the_goal_checks_even_when_one_tests_the_whole_workspace() {
    let lines: Vec<&str> = DEFAULT_REVIEW_PROMPT
        .lines()
        .filter(|l| l.contains("every check of the run's goal"))
        .collect();
    assert_eq!(lines.len(), 1, "{DEFAULT_REVIEW_PROMPT}");
    assert!(
        lines[0].contains(
            "when the run has one), even when a goal check builds or tests the whole workspace, and write a new VERIFY table"
        ),
        "the goal line settles the conflict with \"do not build or test the whole workspace\": {}",
        lines[0]
    );
    // The line before it keeps its own words: the conflict is settled in the goal line.
    assert_eq!(
        DEFAULT_REVIEW_PROMPT
            .matches("do not build or test the whole workspace of a large project")
            .count(),
        1
    );
}
