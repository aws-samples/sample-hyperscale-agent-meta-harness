//! Issue 1500 on the screens of `ham`: the `Tests` line of a report that `ham cancel` stopped after a command had reached its own limit names
//! that command first, then the cancel with the count of every test command, and ends with the advice for the limit.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    TestCommandSource, TestReport, TestReportStatus, TestStep, TestStepRole,
};

#[test]
fn i1500_the_tests_line_names_the_limit_then_the_cancel_and_keeps_the_advice() {
    let not_run = |command: &str, why: &str| {
        TestStep::not_run(
            TestStepRole::Test,
            TestCommandSource::TestCommandFile,
            command,
            why,
            None,
        )
    };
    let mut slow = not_run("make slow", "");
    slow.timed_out = true;
    slow.limit_s = Some(300);
    slow.duration_ms = 300_000;
    slow.counts_from = None;
    slow.output_tail = String::new();
    let report = TestReport {
        schema_version: 1,
        run_id: "01M4XTESTRUNDIRECT00000001".into(),
        head_sha: "0123456789abcdef0123456789abcdef01234567".into(),
        status: TestReportStatus::TimedOut,
        reason: Some("NOT RUN: ham cancel stopped the report: 1 of 3 commands had finished".into()),
        started_at: None,
        duration_ms: 1,
        steps: vec![
            slow,
            not_run("make b", "stopped by ham cancel"),
            not_run("make c", "not started: the run was cancelled"),
        ],
        summary: None,
    };
    assert_eq!(
        ham::report::card_line(&report.summary()),
        "Tests     `make slow` timed out after 300 s; the commands that finished are listed in the report. \
         ham cancel stopped the report after 1 of 3 test commands had ended. \
         Raise the limit with `ham config set run.report_command_minutes 10`."
    );
}
