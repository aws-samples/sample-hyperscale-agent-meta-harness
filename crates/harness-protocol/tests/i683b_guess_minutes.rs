//! Issue 683, the review of 2026-12-13: a test command the harness guessed (nothing named one) and stopped at its limit while it was still
//! building is listed as not run, and its reason names `run.report_command_minutes`. The live card of a Rust run with a limit of 1 minute
//! read "NOT RUN: `cargo test` (still building after 60 s; name a narrower test command in .ham/test-command or raise
//! run.report_command_minutes)." with no number of minutes and no `ham config set` command. The sentence of the summary, which EVIDENCE.md,
//! the pull request comment and every `Tests` line of `ham` show, keeps that reason whole and adds the command with the number a command
//! stopped at the same limit gets: twice the larger of the limit and the stage's 300 s, in whole minutes; none at the largest limit.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    MAX_REPORT_STEP_S, NOT_RUN_MARK, NOT_RUN_PREFIX, TestCommandSource, TestReport,
    TestReportStatus, TestReportSummary, TestStep, TestStepRole, banned_claim_word,
};

const BUILD: &str = "   Compiling proc-macro2 v1.0.89\n   Compiling a v0.1.0 (/w/a)\n";

/// The words agentd writes for such a guess (`still building after N s; ...`), byte for byte as the live run showed them.
fn reason(after_s: u32) -> String {
    format!(
        "still building after {after_s} s; name a narrower test command in .ham/test-command or raise run.report_command_minutes"
    )
}

/// The step agentd records for a guessed `cargo test` stopped at `limit_s` while it still built: not run, the limit it had, the build lines.
fn guess(limit_s: u32) -> TestStep {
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
        output_tail: format!("{NOT_RUN_PREFIX}{}\n{BUILD}", reason(limit_s)),
        output_truncated: false,
        logged: None,
    }
}

fn summary_of(steps: Vec<TestStep>) -> TestReportSummary {
    TestReport {
        schema_version: 1,
        run_id: "01M9HBFJ0KXM46TQTR85VS7PDB".into(),
        head_sha: "a".repeat(40),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: None,
        duration_ms: 61_000,
        steps,
        summary: None,
    }
    .summary()
}

/// The minutes the sentence advises with `ham config set run.report_command_minutes <n>`, or `None`.
fn advised(sentence: &str) -> Option<u32> {
    let rest = sentence
        .split("`ham config set run.report_command_minutes ")
        .nth(1)?;
    rest.split('`').next()?.parse().ok()
}

#[test]
fn i683b_a_guess_stopped_at_60_s_while_building_names_10_minutes_and_the_command() {
    let s = summary_of(vec![guess(60)]);
    let sentence = s.sentence();
    assert_eq!(
        sentence,
        format!(
            "NOT RUN: `cargo test` ({}). Raise the limit with `ham config set run.report_command_minutes 10`.",
            reason(60)
        ),
    );
    assert!(
        sentence.starts_with("NOT RUN: `cargo test` ("),
        "{sentence}"
    );
    assert_eq!(sentence.matches("ham config set").count(), 1, "{sentence}");
    assert_eq!(banned_claim_word(&sentence), None, "{sentence}");
    // Still no test evidence: nothing passed, nothing failed, nothing timed out.
    assert_eq!(s.status, TestReportStatus::Ran, "{s:?}");
    assert_eq!(s.counts, None, "{s:?}");
    assert_eq!(s.failed_command, None, "{s:?}");
    assert_eq!(s.timed_out, None, "{s:?}");
    assert_eq!(s.claim(), None, "{s:?}");
    assert!(!s.all_exit_zero, "{s:?}");
}

#[test]
fn i683b_the_number_follows_the_rule_of_a_command_stopped_at_the_same_limit() {
    for (limit_s, minutes) in [
        (1, 10),
        (3, 10),
        (60, 10),
        (300, 10),
        (301, 11),
        (600, 20),
        (3_599, 120),
        (27_899, 465),
    ] {
        let sentence = summary_of(vec![guess(limit_s)]).sentence();
        assert_eq!(advised(&sentence), Some(minutes), "{limit_s} s: {sentence}");
        assert_eq!(sentence.matches("ham config set").count(), 1, "{sentence}");
    }
}

#[test]
fn i683b_a_guess_at_the_largest_limit_gets_no_number() {
    let sentence = summary_of(vec![guess(MAX_REPORT_STEP_S)]).sentence();
    assert_eq!(
        sentence,
        format!("NOT RUN: `cargo test` ({}).", reason(MAX_REPORT_STEP_S))
    );
    assert!(!sentence.contains("ham config set"), "{sentence}");
}

#[test]
fn i683b_another_reason_for_not_running_gets_no_advice() {
    let mut step = guess(60);
    step.output_tail = format!("{NOT_RUN_PREFIX}the session has no container runtime\n");
    let sentence = summary_of(vec![step]).sentence();
    assert_eq!(
        sentence,
        "NOT RUN: `cargo test` (the session has no container runtime)."
    );
}
