//! The sentence of the clean-checkout test report shows the counts that were read when one of several test commands has none.
//!
//! A real run had two test commands that both exited 0. The runner's summary of the first gave 54 passed; the second printed a verdict of
//! its own and no summary the reader knows. The summary had counts only when every test command had counts, so the sentence named the first
//! command alone and said that the counts could not be read. The summary now carries the counts of the commands that have them, how many
//! those are, and the first command whose counts could not be read (`partialCounts`, protocol 1.69.0). `counts` and the claim keep their
//! meaning: the claim needs the counts of every command.
//!
//! The line of a step in EVIDENCE.md also names its skipped tests now, when it has any.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    PartialCounts, TestCommandOutcomes, TestCommandSource, TestCounts, TestReport,
    TestReportStatus, TestReportSummary, TestStep, TestStepRole,
};

const RUN: &str = "01K6A0000000000000000000S7";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

const UNIT: &str = "python3 -m unittest discover -s tools/time-account/scripts/tests -v";
const MUTANTS: &str = "python3 tools/time-account/scripts/tests/run_mutants.py";

fn counts(passed: u32, failed: u32, skipped: u32) -> TestCounts {
    TestCounts {
        passed,
        failed,
        skipped,
    }
}

fn step(command: &str, exit: i32, c: Option<(&str, TestCounts)>, tail: &str) -> TestStep {
    TestStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: command.to_string(),
        exit_code: Some(exit),
        timed_out: false,
        duration_ms: 1_000,
        limit_s: None,
        counts: c.map(|(_, c)| c),
        counts_from: c.map(|(r, _)| r.to_string()),
        output_tail: tail.to_string(),
        output_truncated: false,
        logged: None,
    }
}

fn report(steps: Vec<TestStep>) -> TestReport {
    let mut r = TestReport::without_steps(RUN, HEAD, TestReportStatus::Ran, None);
    r.steps = steps;
    r
}

fn summary(steps: Vec<TestStep>) -> TestReportSummary {
    let r = report(steps);
    r.validate(RUN, HEAD).unwrap();
    r.summary()
}

/// The issue's run: the first command has 54 passes, the second printed its own verdict.
fn the_run() -> Vec<TestStep> {
    vec![
        step(
            UNIT,
            0,
            Some(("unittest", counts(54, 0, 0))),
            "Ran 54 tests in 0.312s\n\nOK\n",
        ),
        step(MUTANTS, 0, None, "MUTANTS PASS caught=11 of 11\n"),
    ]
}

#[test]
fn i1103_two_passing_commands_show_the_counts_that_were_read_and_name_the_other() {
    let s = summary(the_run());
    assert_eq!(s.counts, None, "{s:?}");
    assert_eq!(s.claim(), None, "{s:?}");
    assert_eq!(
        s.partial_counts,
        Some(PartialCounts {
            counted: 1,
            counts: counts(54, 0, 0),
            uncounted_command: MUTANTS.to_string(),
        })
    );
    assert_eq!(
        s.sentence(),
        format!(
            "Both test commands exited 0 in a clean checkout; the runner reported 54 passed, 0 failed for 1 of them; the test counts of `{MUTANTS}` could not be read."
        )
    );
}

/// The issue's second run: 50 passes read, the second command a shell script that printed its own verdict line.
#[test]
fn i1103_a_script_with_its_own_verdict_leaves_the_counts_of_the_suite_visible() {
    let script = "TMPDIR=/work/scratch bash tools/e2e/scripts/tests/test_window.sh";
    let s = summary(vec![
        step(
            "python3 -m unittest discover -s tools/e2e/scripts/tests -v",
            0,
            Some(("unittest", counts(50, 0, 0))),
            "OK\n",
        ),
        step(script, 0, None, "WINDOW-TEST pass=191 fail=0\n"),
    ]);
    assert_eq!(
        s.sentence(),
        format!(
            "Both test commands exited 0 in a clean checkout; the runner reported 50 passed, 0 failed for 1 of them; the test counts of `{script}` could not be read."
        )
    );
    assert!(
        s.details
            .contains(&format!("`{script}`: exit 0, counts not read.")),
        "{:?}",
        s.details
    );
}

/// Several counted and several uncounted commands: the counts of the counted ones combine as `counts` does, and the first command without
/// counts is named with how many more there are.
#[test]
fn i1103_more_commands_are_counted_and_the_first_without_counts_is_named_with_the_rest() {
    let s = summary(vec![
        step("make check-a", 0, None, "all good\n"),
        step(
            "python3 -m unittest discover -s a",
            0,
            Some(("unittest", counts(10, 0, 1))),
            "",
        ),
        step("make check-b", 0, None, "all good\n"),
        step(
            "cargo test --workspace",
            0,
            Some(("cargo", counts(7, 0, 0))),
            "",
        ),
    ]);
    assert_eq!(
        s.partial_counts,
        Some(PartialCounts {
            counted: 2,
            counts: counts(17, 0, 1),
            uncounted_command: "make check-a".to_string(),
        })
    );
    assert_eq!(
        s.sentence(),
        "All 4 test commands exited 0 in a clean checkout; the runner reported 17 passed, 0 failed for 2 of them; the test counts of `make check-a` and 1 more could not be read."
    );
}

/// Several commands and no counts at all: the sentence speaks of all of them, never of the first alone.
#[test]
fn i1103_several_passing_commands_without_any_counts_are_spoken_of_together() {
    let s = summary(vec![
        step("make check-a", 0, None, "all good\n"),
        step("make check-b", 0, None, "all good\n"),
    ]);
    assert_eq!(s.partial_counts, None, "{s:?}");
    assert_eq!(
        s.sentence(),
        "Both test commands exited 0 in a clean checkout; the runner's test counts could not be read."
    );
}

/// The sentences that speak of the commands that ran use the counts that were read too: here beside a command that could not run as written.
#[test]
fn i1103_the_commands_that_ran_beside_a_command_left_out_show_the_counts_that_were_read() {
    let mut left_out = step(
        "pytest -q tests/integration",
        4,
        None,
        "NOT RUN: could not run as written: the clean checkout has no file or directory `tests/integration`\nERROR: file or directory not found: tests/integration\n\nno tests ran in 0.00s\n",
    );
    left_out.counts_from = Some(harness_protocol::direct::NOT_RUN_MARK.into());
    let mut steps = the_run();
    steps.push(left_out);
    let s = summary(steps);
    assert_eq!(
        s.sentence(),
        format!(
            "The test commands that ran exited 0 in a clean checkout; the runner reported 54 passed, 0 failed for 1 of them; the test counts of `{MUTANTS}` could not be read. `pytest -q tests/integration` could not run as written: the clean checkout has no file or directory `tests/integration`."
        )
    );
}

/// A summary written before the member (an older worker) has neither it nor the outcomes of several commands: it keeps the words of before.
#[test]
fn i1103_a_summary_without_the_member_keeps_the_words_of_before() {
    let mut s = summary(the_run());
    let json = serde_json::to_value(&s).unwrap();
    assert_eq!(
        json["partialCounts"],
        serde_json::json!({
            "counted": 1,
            "counts": {"passed": 54, "failed": 0, "skipped": 0},
            "uncountedCommand": MUTANTS,
        })
    );
    s.partial_counts = None;
    s.test_command_outcomes = None;
    let old: TestReportSummary = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
    assert_eq!(
        old.sentence(),
        format!(
            "`{UNIT}` exited 0 in a clean checkout; the runner's test counts could not be read."
        )
    );
}

/// A summary whose outcomes do not fit the sentence (a record made by hand or by another build) keeps the words of before: one command
/// counted as run, or a failed command that the summary does not name.
#[test]
fn i1103_a_summary_whose_outcomes_do_not_fit_keeps_the_words_of_before() {
    for outcomes in [
        TestCommandOutcomes { run: 1, failed: 0 },
        TestCommandOutcomes { run: 2, failed: 1 },
    ] {
        let mut s = summary(the_run());
        s.test_command_outcomes = Some(outcomes);
        assert_eq!(
            s.sentence(),
            format!(
                "`{UNIT}` exited 0 in a clean checkout; the runner's test counts could not be read."
            ),
            "{outcomes:?}"
        );
    }
}

/// What did not change: one command without counts, and several commands that all have counts.
#[test]
fn i1103_one_command_without_counts_and_commands_that_all_have_counts_keep_their_words() {
    let s = summary(vec![step(MUTANTS, 0, None, "MUTANTS PASS\n")]);
    assert_eq!(s.partial_counts, None);
    assert_eq!(
        s.sentence(),
        format!(
            "`{MUTANTS}` exited 0 in a clean checkout; the runner's test counts could not be read."
        )
    );
    let s = summary(vec![
        step(UNIT, 0, Some(("unittest", counts(54, 0, 0))), ""),
        step(
            "cargo test --workspace",
            0,
            Some(("cargo", counts(7, 0, 0))),
            "",
        ),
    ]);
    assert_eq!(s.partial_counts, None);
    assert_eq!(
        s.sentence(),
        "repository tests pass in a clean checkout: 61 of 61."
    );
}

/// Several commands whose runners counted no test keep their sentence: their counts were read, so the member is not there.
#[test]
fn i1103_several_commands_that_ran_no_test_keep_their_words() {
    let s = summary(vec![
        step(UNIT, 0, Some(("unittest", counts(0, 0, 0))), ""),
        step(
            "cargo test --workspace",
            0,
            Some(("cargo", counts(0, 0, 0))),
            "",
        ),
    ]);
    assert_eq!(s.partial_counts, None);
    assert_eq!(
        s.sentence(),
        format!("`{UNIT}` exited 0 in a clean checkout and the runner reported 0 tests.")
    );
}

/// A failing command of several keeps the sentence of its own counts (the member does not change it).
#[test]
fn i1103_a_failing_command_of_several_keeps_its_own_sentence() {
    let s = summary(vec![
        step(UNIT, 1, Some(("unittest", counts(50, 4, 0))), ""),
        step(MUTANTS, 0, None, "MUTANTS PASS\n"),
    ]);
    assert_eq!(
        s.sentence(),
        format!(
            "1 of 2 test commands failed in a clean checkout. `{UNIT}` exited 1; the runner reported 50 passed, 4 failed for it."
        )
    );
}

/// The line of a step in EVIDENCE.md names the skipped tests when there are any (a step of several unittest runs kept one skipped test
/// out of sight, issue 1113).
#[test]
fn i1113_the_line_of_a_step_names_its_skipped_tests() {
    let s = summary(vec![
        step(UNIT, 0, Some(("unittest", counts(77, 0, 1))), ""),
        step(MUTANTS, 0, None, "MUTANTS PASS\n"),
    ]);
    assert!(
        s.details.contains(&format!(
            "`{UNIT}`: exit 0, 77 passed, 0 failed, 1 skipped."
        )),
        "{:?}",
        s.details
    );
    let s = summary(the_run());
    assert!(
        s.details
            .contains(&format!("`{UNIT}`: exit 0, 54 passed, 0 failed.")),
        "{:?}",
        s.details
    );
}
