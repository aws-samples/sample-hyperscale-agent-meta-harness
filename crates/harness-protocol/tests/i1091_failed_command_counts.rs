//! The sentence of the clean-checkout test report names a failing command with that command's own counts (issue 1091).
//!
//! A real run had eight pytest commands, each over its own test file, and three of them failed. The sentence named the first that failed
//! and gave counts taken from other steps (the largest passed count of one step and the largest failed count of another). With more than
//! one test command the summary now says how many failed of how many, and gives the counts of the first that failed alone.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    TestCommandOutcomes, TestCommandSource, TestCounts, TestReport, TestReportStatus,
    TestReportSummary, TestStep, TestStepRole,
};

const RUN: &str = "01K6A0000000000000000000S7";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

fn command(file: &str) -> String {
    format!("uv run --frozen --no-sync python -m pytest -q tests/{file}.py")
}

fn step(
    role: TestStepRole,
    command: &str,
    exit: i32,
    counts: Option<(u32, u32)>,
    tail: &str,
) -> TestStep {
    TestStep {
        role,
        source: TestCommandSource::TestCommandFile,
        command: command.to_string(),
        exit_code: Some(exit),
        timed_out: false,
        duration_ms: 1_000,
        limit_s: None,
        counts: counts.map(|(passed, failed)| TestCounts {
            passed,
            failed,
            skipped: 0,
        }),
        counts_from: counts.map(|_| "pytest".to_string()),
        output_tail: tail.to_string(),
        output_truncated: false,
        logged: None,
    }
}

fn test(file: &str, exit: i32, passed: u32, failed: u32) -> TestStep {
    step(
        TestStepRole::Test,
        &command(file),
        exit,
        Some((passed, failed)),
        "",
    )
}

fn summary(steps: Vec<TestStep>) -> TestReportSummary {
    let mut report = TestReport::without_steps(RUN, HEAD, TestReportStatus::Ran, None);
    report.steps = steps;
    report.summary()
}

/// The eight steps of the run, with their own exit codes and counts.
fn the_run() -> Vec<TestStep> {
    vec![
        test("test_a", 0, 88, 0),
        test("test_b", 0, 8, 0),
        test("test_c", 0, 15, 0),
        test("test_d", 0, 66, 0),
        test("test_e", 0, 4, 0),
        test("test_f", 1, 46, 2),
        test("test_g", 1, 31, 4),
        test("test_h", 1, 49, 2),
    ]
}

#[test]
fn i1091_several_failing_commands_are_counted_and_the_first_has_its_own_counts() {
    let s = summary(the_run());
    assert_eq!(
        s.test_command_outcomes,
        Some(TestCommandOutcomes { run: 8, failed: 3 })
    );
    assert_eq!(
        s.failed_command_counts,
        Some(TestCounts {
            passed: 46,
            failed: 2,
            skipped: 0
        })
    );
    assert_eq!(
        s.sentence(),
        format!(
            "3 of 8 test commands failed in a clean checkout. The first, `{}`, exited 1; the runner reported 46 passed, 2 failed for it.",
            command("test_f")
        )
    );
}

#[test]
fn i1091_one_failing_command_of_several_is_named_with_its_own_counts() {
    let s = summary(vec![
        test("test_a", 0, 88, 0),
        test("test_f", 1, 46, 2),
        test("test_b", 0, 8, 0),
    ]);
    assert_eq!(
        s.sentence(),
        format!(
            "1 of 3 test commands failed in a clean checkout. `{}` exited 1; the runner reported 46 passed, 2 failed for it.",
            command("test_f")
        )
    );
}

/// A failing command without counts of its own: the sentence says so for it, also when it stopped while collecting its tests.
#[test]
fn i1091_a_failing_command_without_counts_says_so_for_itself() {
    let mut steps = vec![test("test_a", 0, 88, 0)];
    steps.push(step(
        TestStepRole::Test,
        &command("test_f"),
        1,
        None,
        "no summary line here",
    ));
    let s = summary(steps);
    assert_eq!(s.failed_command_counts, None);
    assert_eq!(
        s.sentence(),
        format!(
            "1 of 2 test commands failed in a clean checkout. `{}` exited 1; its test counts could not be read.",
            command("test_f")
        )
    );

    let mut steps = vec![test("test_a", 0, 88, 0)];
    steps.push(step(
        TestStepRole::Test,
        &command("test_f"),
        2,
        None,
        "E   ModuleNotFoundError: No module named 'pkg'\n!!!!!!!!!!!!!!!!!!!! Interrupted: 3 errors during collection !!!!!!!!!!!!!!!!!!!!\n",
    ));
    let s = summary(steps);
    assert_eq!(s.collection_errors, Some(3));
    assert_eq!(
        s.sentence(),
        format!(
            "1 of 2 test commands failed in a clean checkout. `{}` exited 2; pytest stopped while collecting its tests, with 3 errors during collection, so none of its tests ran.",
            command("test_f")
        )
    );
}

/// A failing command that ran without a service it needs keeps that clause, with its own counts.
#[test]
fn i1091_a_missing_service_keeps_its_clause_with_the_commands_own_counts() {
    let s = summary(vec![
        test("test_a", 0, 88, 0),
        step(
            TestStepRole::Test,
            &command("test_f"),
            1,
            Some((5, 1)),
            "NEEDS: postgres: connection refused on 127.0.0.1:5432\n1 failed, 5 passed",
        ),
    ]);
    assert_eq!(s.needs, vec!["postgres".to_string()]);
    assert_eq!(
        s.sentence(),
        format!(
            "1 of 2 test commands failed in a clean checkout. `{}` exited 1 while postgres was not available; the runner reported 5 passed, 1 failed for it.",
            command("test_f")
        )
    );
}

/// One test command keeps the words of before, and its summary has neither member, so it is byte for byte what it was.
#[test]
fn i1091_one_test_command_keeps_its_words_and_has_no_new_member() {
    let s = summary(vec![test("test_f", 1, 46, 2)]);
    assert_eq!(s.test_command_outcomes, None);
    assert_eq!(s.failed_command_counts, None);
    assert_eq!(
        s.sentence(),
        format!(
            "`{}` exited 1 in a clean checkout; the runner reported 46 passed, 2 failed.",
            command("test_f")
        )
    );
    let json = serde_json::to_string(&s).unwrap();
    assert!(!json.contains("testCommandOutcomes"), "{json}");
    assert!(!json.contains("failedCommandCounts"), "{json}");
}

/// A setup that failed first keeps the sentence of a failed setup; the members still count the test commands.
#[test]
fn i1091_a_failed_setup_keeps_its_sentence() {
    let s = summary(vec![
        step(TestStepRole::Setup, "npm ci", 1, Some((1, 0)), ""),
        test("test_a", 0, 88, 0),
        test("test_f", 1, 46, 2),
    ]);
    assert!(
        s.sentence()
            .starts_with("Setup `npm ci` exited 1 in a clean checkout"),
        "{}",
        s.sentence()
    );
    assert_eq!(s.failed_command_counts, None);
}

/// Members that say no test command failed, that one ran, or a summary with no failing command keep the words of before: the sentence
/// never says "0 of 8" or names a command that did not fail.
#[test]
fn i1091_members_that_do_not_fit_keep_the_old_words() {
    let s = summary(the_run());
    let old = |s: &TestReportSummary| {
        let c = s.counts.unwrap();
        format!(
            "`{}` exited 1 in a clean checkout; the runner reported {} passed, {} failed.",
            command("test_f"),
            c.passed,
            c.failed
        )
    };
    for outcomes in [
        TestCommandOutcomes { run: 8, failed: 0 },
        TestCommandOutcomes { run: 1, failed: 1 },
    ] {
        let mut t = s.clone();
        t.test_command_outcomes = Some(outcomes);
        assert_eq!(t.sentence(), old(&t), "{outcomes:?}");
    }
    let mut t = s.clone();
    t.failed_command = None;
    assert!(
        !t.sentence().contains("test commands failed"),
        "{}",
        t.sentence()
    );
}

/// The members are camelCase on the wire and round-trip; a summary written without them (an older build) keeps the words of before.
#[test]
fn i1091_the_members_round_trip_and_a_summary_without_them_keeps_the_old_words() {
    let s = summary(the_run());
    let json = serde_json::to_value(&s).unwrap();
    assert_eq!(
        json["testCommandOutcomes"],
        serde_json::json!({"run": 8, "failed": 3})
    );
    assert_eq!(
        json["failedCommandCounts"],
        serde_json::json!({"passed": 46, "failed": 2, "skipped": 0})
    );
    let back: TestReportSummary = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(back, s);

    let mut older = json;
    let map = older.as_object_mut().unwrap();
    map.remove("testCommandOutcomes");
    map.remove("failedCommandCounts");
    let older: TestReportSummary = serde_json::from_value(older).unwrap();
    let counts = older.counts.unwrap();
    assert_eq!(
        older.sentence(),
        format!(
            "`{}` exited 1 in a clean checkout; the runner reported {} passed, {} failed.",
            command("test_f"),
            counts.passed,
            counts.failed
        )
    );
}
