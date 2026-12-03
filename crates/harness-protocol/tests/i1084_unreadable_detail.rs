//! The line of the clean-checkout test report for a command that could not be read says why (issue 1084).
//!
//! agentd marks such a step `NOT RUN: could not read the command` and writes what the reader or the shell found on the second line of its
//! output. The pull request comment of a real run showed only ``NOT RUN: `<setup>` (could not read the command), and 1 more.``, so the
//! author could not tell what to rewrite. The summary now carries the second line in the shown reason; the step's own reason, the first
//! line, is unchanged, and so is how steps are grouped by it.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    NOT_RUN_PREFIX, TestCommandSource, TestReport, TestReportStatus, TestStep, TestStepRole,
};

const RUN: &str = "01K6A0000000000000000000S7";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const READ: &str = "could not read the command";
const SETUP: &str = "pip install -r requirements.txt && printf 'x' > f.txt";

fn not_run(role: TestStepRole, command: &str, tail: &str) -> TestStep {
    let mut s = TestStep::not_run(
        role,
        TestCommandSource::TestCommandFile,
        command,
        READ,
        None,
    );
    s.output_tail = tail.to_string();
    s
}

fn skipped_test() -> TestStep {
    let mut s = TestStep::not_run(
        TestStepRole::Test,
        TestCommandSource::TestCommandFile,
        "python3 -m pytest -q",
        &format!("skipped: the setup step `{SETUP}` could not be read"),
        None,
    );
    s.output_tail = format!("{NOT_RUN_PREFIX}skipped: the setup step `{SETUP}` could not be read");
    s
}

fn sentence(steps: Vec<TestStep>) -> String {
    let mut report = TestReport::without_steps(RUN, HEAD, TestReportStatus::Ran, None);
    report.steps = steps;
    report.summary().sentence()
}

#[test]
fn i1084_the_not_run_line_says_what_the_reader_found() {
    let setup = not_run(
        TestStepRole::Setup,
        SETUP,
        &format!("{NOT_RUN_PREFIX}{READ}\na single quote is never closed"),
    );
    assert_eq!(
        sentence(vec![setup, skipped_test()]),
        format!(
            "NOT RUN: `{SETUP}` (could not read the command: a single quote is never closed), and 1 more."
        )
    );
}

/// The shell's own words may hold backquotes and the words of the count: the backquotes become apostrophes, so the command in backquotes
/// stays the only quoted text, and the count at the end is still read as the count.
#[test]
fn i1084_the_shells_words_cannot_pose_as_the_command_or_the_count() {
    let shell = "sh: -c: line 1: syntax error near unexpected token `('), and 9 more";
    let setup = not_run(
        TestStepRole::Setup,
        SETUP,
        &format!("{NOT_RUN_PREFIX}{READ}\n{shell}"),
    );
    let got = sentence(vec![setup, skipped_test()]);
    assert!(
        got.starts_with(&format!("NOT RUN: `{SETUP}` (could not read the command: sh: -c: line 1: syntax error near unexpected token '(')")),
        "{got}"
    );
    assert!(got.ends_with("), and 1 more."), "{got}");
    assert_eq!(got.matches('`').count(), 2, "{got}");
}

/// The reader's detail comes after the plan note lines agentd may put behind the `NOT RUN:` line, and a step with no detail keeps the words
/// of before.
#[test]
fn i1084_a_plan_note_is_no_detail_and_no_detail_keeps_the_old_words() {
    let with_note = not_run(
        TestStepRole::Test,
        "python3 -m pytest -q 'tests",
        &format!(
            "{NOT_RUN_PREFIX}{READ}\nPLAN NOTE: cargo workspace, 3 members\na single quote is never closed"
        ),
    );
    assert_eq!(
        sentence(vec![with_note]),
        "NOT RUN: `python3 -m pytest -q 'tests` (could not read the command: a single quote is never closed)."
    );
    let bare = not_run(
        TestStepRole::Test,
        "python3 -m pytest -q 'tests",
        &format!("{NOT_RUN_PREFIX}{READ}"),
    );
    assert_eq!(
        sentence(vec![bare]),
        "NOT RUN: `python3 -m pytest -q 'tests` (could not read the command)."
    );
    let blank = not_run(
        TestStepRole::Test,
        "python3 -m pytest -q 'tests",
        &format!("{NOT_RUN_PREFIX}{READ}\n   \n"),
    );
    assert_eq!(
        sentence(vec![blank]),
        "NOT RUN: `python3 -m pytest -q 'tests` (could not read the command)."
    );
}

/// Only a command that could not be read gets the second line: for another reason it is what the command printed.
#[test]
fn i1084_another_reason_takes_no_line_of_the_output() {
    let mut s = TestStep::not_run(
        TestStepRole::Test,
        TestCommandSource::TestCommandFile,
        "docker compose up",
        "the session has no container runtime",
        None,
    );
    s.output_tail = format!(
        "{NOT_RUN_PREFIX}the session has no container runtime\nCannot connect to the Docker daemon"
    );
    assert_eq!(
        sentence(vec![s]),
        "NOT RUN: `docker compose up` (the session has no container runtime)."
    );
}

/// The shown reason is cut as before, at 120 characters, so a long message of the shell keeps the line short.
#[test]
fn i1084_a_long_detail_is_cut_with_the_reason() {
    let long = "x".repeat(300);
    let setup = not_run(
        TestStepRole::Test,
        "python3 -m pytest -q 'tests",
        &format!("{NOT_RUN_PREFIX}{READ}\n{long}"),
    );
    let got = sentence(vec![setup]);
    let inside = got
        .split_once("` (")
        .and_then(|(_, rest)| rest.strip_suffix(")."))
        .unwrap();
    assert_eq!(inside.chars().count(), 120, "{got}");
    assert!(
        inside.starts_with("could not read the command: xxx"),
        "{got}"
    );
}
