//! Issue 683 in EVIDENCE.md (review of 2026-12-13): a guessed `cargo test` stopped at its 60 s limit while still building is listed as
//! not run, and the report's sentence names the number of minutes and the exact command that raises the limit, once.
#![allow(clippy::unwrap_used)]

use delivery::packager::{PackageRequest, render_evidence};
use harness_protocol::direct::{
    DirectEvidence, DirectOutcome, HeadSource, NOT_RUN_MARK, NOT_RUN_PREFIX, TestCommandSource,
    TestReport, TestReportStatus, TestReportSummary, TestStep, TestStepRole, banned_claim_word,
};

const RUN: &str = "01M9HBFJ0KXM46TQTR85VS7PDB";
const HEAD: &str = "cccccccccccccccccccccccccccccccccccccccc";
const REASON: &str = "still building after 60 s; name a narrower test command in .ham/test-command or raise run.report_command_minutes";

fn summary() -> TestReportSummary {
    TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: None,
        duration_ms: 61_000,
        steps: vec![TestStep {
            role: TestStepRole::Test,
            source: TestCommandSource::Detected,
            command: "cargo test".into(),
            exit_code: None,
            timed_out: false,
            duration_ms: 60_000,
            limit_s: Some(60),
            counts: None,
            counts_from: Some(NOT_RUN_MARK.into()),
            output_tail: format!("{NOT_RUN_PREFIX}{REASON}\n   Compiling a v0.1.0 (/w/a)\n"),
            output_truncated: false,
            logged: None,
        }],
        summary: None,
    }
    .summary()
}

fn md(s: TestReportSummary) -> String {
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
        rules: vec![],
        usage: None,
        wall_s: Some(60),
        head_source: HeadSource::Final,
        final_model_id: None,
        model_switches: 0,
        test_report: Some(s),
        review: None,
        flow: None,
        engine: None,
        delivery_note: None,
        placed_attachments: Vec::new(),
    };
    render_evidence(&PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: "hamh-e2e-rust-ws".into(),
        base_sha: None,
        judged_base_sha: None,
        head_sha: HEAD.into(),
        objective: "Add a member".into(),
        target: Default::default(),
        workflow_files: false,
        pr_url: None,
        direct: d,
    })
}

#[test]
fn i683b_evidence_names_the_minutes_and_the_command_for_a_guess_still_building() {
    let text = md(summary());
    let line = format!(
        "NOT RUN: `cargo test` ({REASON}). Raise the limit with `ham config set run.report_command_minutes 10`."
    );
    assert!(
        text.lines().any(|l| l == line),
        "EVIDENCE.md lacks the line {line}:\n{text}"
    );
    assert_eq!(text.matches("ham config set").count(), 1, "{text}");
    assert!(!text.contains("timed out"), "{text}");
    assert!(!text.contains("failed in a clean checkout"), "{text}");
    assert_eq!(banned_claim_word(&line), None);
}
