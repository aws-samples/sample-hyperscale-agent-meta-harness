//! Issue 683 on the screens of `ham` (review of 2026-12-13): the `Tests` line of `ham pull`, `ham watch` and the terminal app for a guessed
//! `cargo test` stopped at its limit while still building gives the number of minutes and the exact command, `ham config set
//! run.report_command_minutes <n>`, once. The number is the one a command that timed out at the same limit gets, and a limit already at the
//! largest gets none. A guess cut by a stage's overall time while still building keeps that advice with its number, because the setting
//! lengthens that time too.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{
    MAX_REPORT_STEP_S, NOT_RUN_MARK, NOT_RUN_PREFIX, TestCommandSource, TestReport,
    TestReportStatus, TestReportSummary, TestStep, TestStepRole,
};
use std::io::Write;

const RUN: &str = "01M9HBFJ0KXM46TQTR85VS7PDB";

fn reason(after_s: u32) -> String {
    format!(
        "still building after {after_s} s; name a narrower test command in .ham/test-command or raise run.report_command_minutes"
    )
}

fn step(limit_s: u32) -> TestStep {
    TestStep {
        role: TestStepRole::Test,
        source: TestCommandSource::Detected,
        command: "cargo test".into(),
        exit_code: None,
        timed_out: false,
        duration_ms: u64::from(limit_s) * 1000,
        limit_s: Some(limit_s),
        counts: None,
        counts_from: Some(NOT_RUN_MARK.into()),
        output_tail: format!(
            "{NOT_RUN_PREFIX}{}\n   Compiling a v0.1.0 (/w/a)\n",
            reason(limit_s)
        ),
        output_truncated: false,
        logged: None,
    }
}

fn report(steps: Vec<TestStep>, status: TestReportStatus, why: Option<&str>) -> TestReport {
    TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: "a".repeat(40),
        status,
        reason: why.map(str::to_string),
        started_at: None,
        duration_ms: 61_000,
        steps,
        summary: None,
    }
}

/// The report of a guess stopped at `limit_s` while it still built.
fn guess(limit_s: u32) -> TestReport {
    report(vec![step(limit_s)], TestReportStatus::Ran, None)
}

/// The report of a command the repository named that timed out at `limit_s`.
fn timed_out(limit_s: u32) -> TestReportSummary {
    let s = TestStep {
        source: TestCommandSource::TestCommandFile,
        command: "cargo test --workspace".into(),
        timed_out: true,
        counts_from: None,
        output_tail: "running 3 tests\n".into(),
        ..step(limit_s)
    };
    report(
        vec![s],
        TestReportStatus::TimedOut,
        Some("a command was stopped at the report time limit"),
    )
    .summary()
}

fn advised(text: &str) -> Option<u32> {
    let rest = text
        .split("`ham config set run.report_command_minutes ")
        .nth(1)?;
    rest.split('`').next()?.parse().ok()
}

fn expected(limit_s: u32, minutes: u32) -> String {
    format!(
        "NOT RUN: `cargo test` ({}). Raise the limit with `ham config set run.report_command_minutes {minutes}`.",
        reason(limit_s)
    )
}

#[test]
fn i683b_the_tests_line_of_a_guess_stopped_at_60_s_names_10_minutes_once() {
    let line = ham::report::card_line(&guess(60).summary());
    assert_eq!(line, format!("Tests     {}", expected(60, 10)));
    assert_eq!(line.matches("ham config set").count(), 1, "{line}");
}

#[test]
fn i683b_ham_pull_puts_the_words_on_its_card() {
    let summary = guess(60).summary();
    let card = ham::report::with_summary(ham_core::render::FinalCard::default(), Some(&summary));
    assert_eq!(card.tests.as_deref(), Some(expected(60, 10).as_str()));
}

#[test]
fn i683b_the_zip_of_the_terminal_app_and_ham_watch_gives_the_same_words() {
    let dir = support::scratch("i683b-zip");
    let path = dir.join("calc.zip");
    let mut w = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    w.start_file(
        format!("calc-{RUN}-20f65bb/evidence/test-report.json"),
        opts,
    )
    .unwrap();
    w.write_all(&serde_json::to_vec(&guess(60)).unwrap())
        .unwrap();
    w.finish().unwrap();
    let text = ham::report::tests_text(&ham::report::summary_of_zip(&path).unwrap());
    assert_eq!(text, expected(60, 10));
    assert_eq!(text.matches("ham config set").count(), 1, "{text}");
}

#[test]
fn i683b_a_timed_out_command_and_a_guess_with_the_same_limit_get_the_same_number() {
    for limit_s in [1, 60, 299, 301, 600, 2_000, 27_899] {
        let stopped = ham::report::tests_text(&timed_out(limit_s));
        let guessed = ham::report::tests_text(&guess(limit_s).summary());
        let n = advised(&stopped).unwrap_or_else(|| panic!("{limit_s} s: {stopped}"));
        assert_eq!(advised(&guessed), Some(n), "{limit_s} s: {guessed}");
        assert_eq!(guessed.matches("ham config set").count(), 1, "{guessed}");
    }
}

/// The maintainers' ruling on finding 1 of the second review, option (a): a guessed `cargo test` cut by a stage's overall time
/// (`AGENTD_REPORT_BUDGET_S`) while still building keeps the advice of a longer limit for one command, since that lengthens the stage's
/// overall time too (`Settings::with_step_s` in agentd). The `Tests` line fills in the number, names the setting once and never
/// names the run's longest time.
#[test]
fn d683bfix_a_guess_cut_by_the_stage_time_names_the_command_limit_with_its_number() {
    let s = TestStep {
        timed_out: true,
        counts_from: None,
        output_tail: "   Compiling proc-macro2 v1.0.89\n   Compiling a v0.1.0 (/w/a)\n".into(),
        ..step(3)
    };
    let summary = report(
        vec![s],
        TestReportStatus::TimedOut,
        Some(harness_protocol::direct::REST_OF_TIME_REASON),
    )
    .summary();
    assert!(summary.stopped_at_rest_of_time(), "{summary:?}");
    let text = ham::report::tests_text(&summary);
    assert_eq!(
        text,
        "`cargo test` was stopped after 3 s, when the report's overall time ran out, while it was still building: its output shows build work and no test that began, so this report says nothing about the tests. A narrower command in `.ham/test-command`, or a longer limit with `ham config set run.report_command_minutes 10`, lets the tests run."
    );
    assert_eq!(advised(&text), Some(10), "{text}");
    assert_eq!(text.matches("ham config set").count(), 1, "{text}");
    assert!(!text.contains("run.max_run_hours"), "{text}");
}

#[test]
fn i683b_a_guess_at_the_largest_limit_gets_no_number() {
    let text = ham::report::tests_text(&guess(MAX_REPORT_STEP_S).summary());
    assert!(!text.contains("ham config set"), "{text}");
    assert_eq!(
        text,
        format!("NOT RUN: `cargo test` ({}).", reason(MAX_REPORT_STEP_S))
    );
    assert!(
        !ham::report::tests_text(&timed_out(MAX_REPORT_STEP_S)).contains("ham config set"),
        "a timed-out command at the largest limit gets none either"
    );
}

/// Issue 683, the maintainers' pick: a command stopped when a stage's overall time ran out had only what was left of that time, so a
/// number based on that rest, or on the default step of 300 s, can leave the time unchanged: with a stage step of 1,200 s and an overall
/// time of 1,500 s, a stop 100 s in read 10 minutes, and `Settings::with_step_s` keeps a budget of 1,500 s for any step up to 1,200 s.
/// The advice is based on the report's own overall time (its duration), which is at least that budget and at least the stage's step: a
/// step above it lengthens the budget whatever the stage's step is.
#[test]
fn i683b_a_stop_at_the_stages_overall_time_advises_a_number_that_lengthens_it() {
    let s = TestStep {
        source: TestCommandSource::TestCommandFile,
        command: "cargo test --workspace".into(),
        timed_out: true,
        counts_from: None,
        output_tail: "running 3 tests\n".into(),
        duration_ms: 100_000,
        ..step(100)
    };
    let mut r = report(
        vec![s],
        TestReportStatus::TimedOut,
        Some(harness_protocol::direct::REST_OF_TIME_REASON),
    );
    r.duration_ms = 1_500_000;
    let summary = r.summary();
    assert!(summary.stopped_at_rest_of_time(), "{summary:?}");
    let text = ham::report::tests_text(&summary);
    let minutes = advised(&text).unwrap_or_else(|| panic!("no number: {text}"));
    assert!(
        minutes * 60 > 1_500,
        "TRIGGER PRESENT: the advice of {minutes} minutes leaves the stage's overall time of 1,500 s unchanged: {text}"
    );
    assert_eq!(
        minutes, 50,
        "twice the report's overall time, in whole minutes: {text}"
    );
    assert_eq!(text.matches("ham config set").count(), 1, "{text}");
}
