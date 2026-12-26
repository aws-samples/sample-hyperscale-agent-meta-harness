//! Issue 1296 on the screens of `ham`: the `Tests` line of a report that stopped early shows what the finished commands did (a first command that finished with 1 failed
//! of 8,404 beside the stop) and advises only a setting that would have changed the stop. The run's deadline is not changed by
//! `run.report_command_minutes`, so a stop there gets no such advice.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    TestCommandSource, TestCounts, TestReport, TestReportStatus, TestStep, TestStepRole,
};

const AGENTD: &str = "cargo nextest run -p agentd --test all --no-fail-fast";

fn step(command: &str, exit: Option<i32>, counts: Option<(u32, u32)>, limit_s: u32) -> TestStep {
    TestStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: command.into(),
        exit_code: exit,
        timed_out: exit.is_none(),
        duration_ms: u64::from(limit_s) * 1000,
        limit_s: Some(limit_s),
        counts: counts.map(|(passed, failed)| TestCounts {
            passed,
            failed,
            skipped: 0,
        }),
        counts_from: counts.map(|_| "nextest".to_string()),
        output_tail: String::new(),
        output_truncated: false,
        logged: None,
    }
}

fn summary_of(reason: &str, limit_s: u32) -> harness_protocol::direct::TestReportSummary {
    let report = TestReport {
        schema_version: 1,
        run_id: "01M4XTESTRUNDIRECT00000001".into(),
        head_sha: "0123456789abcdef0123456789abcdef01234567".into(),
        status: TestReportStatus::TimedOut,
        reason: Some(reason.into()),
        started_at: None,
        duration_ms: 1,
        steps: vec![
            step(AGENTD, Some(100), Some((8403, 1)), 300),
            step(
                "cargo nextest run -p delivery --test all",
                None,
                None,
                limit_s,
            ),
        ],
        summary: None,
    };
    report.summary()
}

#[test]
fn i1296_the_tests_line_shows_the_finished_commands_result_beside_the_stop() {
    let line = ham::report::card_line(&summary_of(
        "a command was stopped at the report time limit",
        300,
    ));
    assert!(
        line.starts_with(
            "Tests     `cargo nextest run -p agentd --test all --no-fail-fast` failed in a clean checkout. `cargo nextest run -p delivery --test all` timed out after 300 s"
        ),
        "{line}"
    );
    assert!(line.contains("`cargo nextest run -p agentd --test all --no-fail-fast` exited 100 with 8,403 passed, 1 failed of 8,404"), "{line}");
    assert!(
        line.contains("Raise the limit with `ham config set run.report_command_minutes 10`"),
        "{line}"
    );
}

#[test]
fn i1296_a_stop_at_the_run_deadline_gets_no_advice_to_raise_the_command_limit() {
    let line = ham::report::card_line(&summary_of(
        "a command was stopped at the run's deadline",
        70,
    ));
    assert!(
        line.contains("exited 100 with 8,403 passed, 1 failed of 8,404"),
        "{line}"
    );
    assert!(line.contains("when the run's deadline came"), "{line}");
    assert!(!line.contains("run.report_command_minutes"), "{line}");
    assert!(line.contains("run.max_run_hours"), "{line}");
}

#[test]
fn i1296_a_stop_at_the_run_deadline_while_building_does_not_advise_the_command_limit_either() {
    let mut stopped = step("cargo test", None, None, 70);
    stopped.output_tail = "   Compiling a v0.1.0\n".into();
    let report = TestReport {
        schema_version: 1,
        run_id: "01M4XTESTRUNDIRECT00000001".into(),
        head_sha: "0123456789abcdef0123456789abcdef01234567".into(),
        status: TestReportStatus::TimedOut,
        reason: Some("a command was stopped at the run's deadline".into()),
        started_at: None,
        duration_ms: 1,
        steps: vec![stopped],
        summary: None,
    };
    let line = ham::report::card_line(&report.summary());
    assert!(line.contains("still building"), "{line}");
    assert!(!line.contains("run.report_command_minutes"), "{line}");
    assert!(line.contains("run.max_run_hours"), "{line}");
}

// Issue 1296: a report stopped by both a command's own limit and the run's time limit. The first command finished, the second was stopped at its own
// limit of 300 s, and the run's deadline came before the third started. The card's line names both stops and the setting of each, once.
#[test]
fn i1296_the_tests_line_of_a_stop_by_both_a_commands_limit_and_the_runs_time_names_both_settings() {
    let mut steps = vec![
        step(AGENTD, Some(100), Some((8403, 1)), 300),
        step("cargo nextest run -p delivery --test all", None, None, 300),
    ];
    steps.push(TestStep::not_run(
        TestStepRole::Test,
        TestCommandSource::TestCommandFile,
        "cargo nextest run -p ham --test all",
        "the run's deadline came before it started",
        None,
    ));
    let summary = TestReport {
        schema_version: 1,
        run_id: "01M4XTESTRUNDIRECT00000001".into(),
        head_sha: "0123456789abcdef0123456789abcdef01234567".into(),
        status: TestReportStatus::TimedOut,
        reason: Some("the run's deadline ended the report before every command ran".into()),
        started_at: None,
        duration_ms: 1,
        steps,
        summary: None,
    }
    .summary();
    let line = ham::report::card_line(&summary);
    assert_eq!(
        line,
        "Tests     `cargo nextest run -p agentd --test all --no-fail-fast` failed in a clean checkout. \
         `cargo nextest run -p delivery --test all` timed out after 300 s; the commands that finished are listed in the report. \
         The run's deadline came before every command ran: `cargo nextest run -p ham --test all` did not run. A longer run with \
         `ham config set run.max_run_hours <hours>` gives it time to start. 2 of 3 test commands had ended. Commands that finished: \
         `cargo nextest run -p agentd --test all --no-fail-fast` exited 100 with 8,403 passed, 1 failed of 8,404. \
         Raise the limit with `ham config set run.report_command_minutes 10`."
    );
    assert_eq!(line.matches("run.max_run_hours").count(), 1, "{line}");
    assert_eq!(
        line.matches("run.report_command_minutes").count(),
        1,
        "{line}"
    );
}
