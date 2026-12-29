//! Issue 1296 in EVIDENCE.md: a report that stopped early shows the finished command's exit code and counts beside the stop (a first command that finished with 1 failed
//! of 8,404), and its note names the one setting or rule that stopped it. The run's deadline is not changed by the settings of the report.
#![allow(clippy::unwrap_used)]

use delivery::packager::{PackageRequest, render_evidence};
use harness_protocol::direct::{
    DirectEvidence, DirectOutcome, DirectRuleRef, HeadSource, TestCommandSource, TestCounts,
    TestReport, TestReportStatus, TestStep, TestStepRole,
};

const RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6B7";
const HEAD: &str = "cccccccccccccccccccccccccccccccccccccccc";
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
        counts_from: counts.map(|_| "nextest".into()),
        output_tail: String::new(),
        output_truncated: false,
        logged: None,
    }
}

fn evidence_md(reason: &str, limit_s: u32) -> String {
    let summary = TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status: TestReportStatus::TimedOut,
        reason: Some(reason.into()),
        started_at: None,
        duration_ms: 1_000,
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
    }
    .summary();
    let d = DirectEvidence {
        refused_storage_writes: 0,
        message_before_review: None,
        copies: None,
        backend_version: None,
        outcome: DirectOutcome::ReportedDone,
        label: DirectOutcome::ReportedDone.label().into(),
        detail: None,
        stop_reason: Some("end_turn".into()),
        cline_message: Some("Done.".into()),
        model_id: "us.anthropic.claude-opus-5-5".into(),
        engine_version: None,
        rules: vec![DirectRuleRef {
            name: "00-my-rules.md".into(),
            sha256: "ab".repeat(32),
            bytes: Some(22),
        }],
        usage: None,
        wall_s: Some(3731),
        head_source: HeadSource::Final,
        final_model_id: None,
        model_switches: 0,
        test_report: Some(summary),
        review: None,
        flow: None,
        engine: None,
        delivery_note: None,
        placed_attachments: Vec::new(),
    };
    render_evidence(&PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: "hamh-e2e-python-calc-20260925".into(),
        base_sha: None,
        judged_base_sha: None,
        head_sha: HEAD.into(),
        objective: "Run the suites".into(),
        target: Default::default(),
        workflow_files: false,
        pr_url: None,
        direct: d,
    })
}

const FIRST: &str = "`cargo nextest run -p agentd --test all --no-fail-fast` exited 100 with 8,403 passed, 1 failed of 8,404";

#[test]
fn i1296_evidence_shows_the_first_commands_result_next_to_the_stop_at_its_own_limit() {
    let md = evidence_md("a command was stopped at the report time limit", 300);
    assert!(md.contains("timed out after 300 s"), "{md}");
    assert!(md.contains(FIRST), "{md}");
    assert!(
        md.contains("`run.report_command_minutes`") && md.contains("`AGENTD_REPORT_STEP_S`"),
        "{md}"
    );
    assert!(!md.contains("run.max_run_hours"), "{md}");
}

#[test]
fn i1296_evidence_names_the_stage_variable_when_the_overall_time_a_stage_turned_on_ran_out() {
    let md = evidence_md(
        "a command was stopped when the report's overall time ran out",
        60,
    );
    assert!(md.contains(FIRST), "{md}");
    assert!(md.contains("`AGENTD_REPORT_BUDGET_S`"), "{md}");
    assert!(!md.contains("run.max_run_hours"), "{md}");
}

#[test]
fn i1296_evidence_names_the_runs_longest_time_when_the_run_deadline_stopped_the_report() {
    let md = evidence_md("a command was stopped at the run's deadline", 70);
    assert!(md.contains(FIRST), "{md}");
    assert!(md.contains("when the run's deadline came"), "{md}");
    assert!(
        md.contains("`run.max_run_hours`") && md.contains("`--max-run-hours`"),
        "{md}"
    );
    for other in [
        "AGENTD_REPORT_BUDGET_S",
        "AGENTD_REPORT_STEP_S",
        "run.report_command_minutes",
    ] {
        assert!(!md.contains(other), "{other} in {md}");
    }
}
