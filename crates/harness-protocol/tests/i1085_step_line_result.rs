//! A step line of the clean-checkout test report keeps its result when its command is long.
//!
//! A run had a first test command of 486 characters. The report kept the whole command and its result in the step, but the line
//! of `summary.details` was cut from its end at 300 characters, inside the command, so `EVIDENCE.md` showed neither the exit code nor the
//! counts of that step. Now the line keeps its tail whole (the result, what the step ran without, the words about the plan) and only the
//! quoted command gives way, cut from its end and marked with `...` inside the backticks.
// Issue 1085.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    MAX_SUMMARY_DETAIL_CHARS, NEEDS_PREFIX, STAND_IN_PREFIX, TestCommandSource, TestCounts,
    TestReport, TestReportStatus, TestStep, TestStepRole, in_place_line,
};

const RUN: &str = "01K6A0000000000000000000S7";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

fn step(
    role: TestStepRole,
    source: TestCommandSource,
    command: &str,
    exit: i32,
    counts: Option<(u32, u32)>,
    tail: &str,
) -> TestStep {
    TestStep {
        role,
        source,
        command: command.to_string(),
        exit_code: Some(exit),
        timed_out: false,
        duration_ms: 900,
        limit_s: Some(300),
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

fn report(steps: Vec<TestStep>) -> TestReport {
    let r = TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: None,
        duration_ms: 2_000,
        steps,
        summary: None,
    };
    r.validate(RUN, HEAD).unwrap();
    r
}

/// A test command of exactly `len` characters: a pytest run with a long `-k` expression, as that run's was.
fn long_command(len: usize) -> String {
    let mut c = String::from("python3 -m pytest tests/unit/test_generation.py -q -k '");
    let mut n = 0;
    while c.chars().count() + 40 < len {
        c.push_str(&format!("test_case_{n:03}_holds_at_guard or "));
        n += 1;
    }
    c.push_str("test_last");
    while c.chars().count() + 1 < len {
        c.push('x');
    }
    c.push('\'');
    assert_eq!(c.chars().count(), len);
    c
}

fn first_line(steps: Vec<TestStep>) -> String {
    let longest = steps
        .iter()
        .map(|s| s.command.chars().count())
        .max()
        .unwrap_or(0);
    let s = report(steps).summary();
    let line = s.details[0].clone();
    println!(
        "I1085 TRIGGER PRESENT: {} ({longest} characters against a line of {MAX_SUMMARY_DETAIL_CHARS}); the line: {line}",
        if longest > MAX_SUMMARY_DETAIL_CHARS {
            "the command is longer than a line"
        } else {
            "the command fits"
        }
    );
    assert!(
        line.chars().count() <= MAX_SUMMARY_DETAIL_CHARS,
        "{} characters: {line}",
        line.chars().count()
    );
    line
}

#[test]
fn i1085_a_long_test_command_gives_way_and_the_line_keeps_its_exit_code_and_counts() {
    let command = long_command(486);
    let line = first_line(vec![step(
        TestStepRole::Test,
        TestCommandSource::TestCommandFile,
        &command,
        0,
        Some((10, 0)),
        "",
    )]);
    assert!(
        line.ends_with("...`: exit 0, 10 passed, 0 failed."),
        "the result stays whole after the cut command: {line}"
    );
    assert!(
        line.starts_with("`python3 -m pytest tests/unit/test_generation.py -q -k '"),
        "the command keeps its start: {line}"
    );
}

#[test]
fn i1085_a_command_that_fits_is_shown_whole_with_no_mark() {
    let line = first_line(vec![step(
        TestStepRole::Test,
        TestCommandSource::TestCommandFile,
        "python3 -m pytest -q",
        0,
        Some((10, 0)),
        "",
    )]);
    assert_eq!(line, "`python3 -m pytest -q`: exit 0, 10 passed, 0 failed.");
}

#[test]
fn i1085_a_long_command_that_ran_without_a_tool_keeps_the_clause() {
    let command = long_command(486);
    let line = first_line(vec![step(
        TestStepRole::Test,
        TestCommandSource::TestCommandFile,
        &command,
        1,
        Some((9, 1)),
        &format!("{NEEDS_PREFIX}python3.12: not installed\n"),
    )]);
    assert!(
        line.ends_with(
            "...`: exit 1, 9 passed, 1 failed; it ran without python3.12 (not installed)."
        ),
        "{line}"
    );
}

#[test]
fn i1085_a_long_command_that_was_not_run_keeps_its_reason() {
    let command = long_command(486);
    let line = first_line(vec![TestStep::not_run(
        TestStepRole::Test,
        TestCommandSource::TestCommandFile,
        &command,
        "skipped: the setup step `npm ci` failed",
        None,
    )]);
    assert!(
        line.ends_with("...`: not run (skipped: the setup step `npm ci` failed)."),
        "{line}"
    );
}

#[test]
fn i1085_a_long_stand_in_command_that_failed_keeps_its_code_and_sentence() {
    let names: Vec<String> = (0..60).map(|n| format!("service{n:02}")).collect();
    let command = format!("ham-services {}", names.join(" "));
    assert!(command.chars().count() > MAX_SUMMARY_DETAIL_CHARS);
    let sentence = "The harness started no service.";
    let line = first_line(vec![step(
        TestStepRole::Setup,
        TestCommandSource::Detected,
        &command,
        1,
        None,
        &format!("{STAND_IN_PREFIX}{sentence}\n"),
    )]);
    assert!(
        line.ends_with(&format!("...` exited 1. {sentence}")),
        "{line}"
    );
    assert!(line.starts_with("`ham-services service00 "), "{line}");
}

#[test]
fn i1085_a_long_stand_in_command_that_was_not_run_keeps_its_reason_and_sentence() {
    let names: Vec<String> = (0..60).map(|n| format!("service{n:02}")).collect();
    let command = format!("ham-services {}", names.join(" "));
    assert!(command.chars().count() > MAX_SUMMARY_DETAIL_CHARS);
    let sentence = "The harness started no service.";
    let mut step = TestStep::not_run(
        TestStepRole::Setup,
        TestCommandSource::Detected,
        &command,
        "the setup step before it failed",
        None,
    );
    step.output_tail = format!("{}\n{STAND_IN_PREFIX}{sentence}\n", step.output_tail);
    let line = first_line(vec![step]);
    assert!(
        line.ends_with(&format!(
            "...` was not run (the setup step before it failed). {sentence}"
        )),
        "{line}"
    );
    assert!(line.starts_with("`ham-services service00 "), "{line}");
}

#[test]
fn i1085_a_long_command_with_the_words_about_the_plan_keeps_the_result_and_the_words() {
    let logged = "python3 -m pytest tests/test_textstats.py -q";
    let command = long_command(486);
    let line = first_line(vec![step(
        TestStepRole::Test,
        TestCommandSource::Detected,
        &command,
        0,
        Some((6, 0)),
        &format!("{}\n", in_place_line(logged, 0)),
    )]);
    assert!(line.contains("...`: exit 0, 6 passed, 0 failed"), "{line}");
    assert!(
        line.contains(logged),
        "the words name the logged command: {line}"
    );
    assert!(line.ends_with('.'), "{line}");
}
