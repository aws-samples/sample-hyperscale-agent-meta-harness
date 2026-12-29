//! Issue 1373 in EVIDENCE.md: the section "Clean-checkout test report" of a report that was not made (`not_run`, `no_command`) holds the
//! report's sentence and no line about what the repository's own test commands did, because none ran. A report that ran (`ran`,
//! `timed_out`) keeps that line. The list of the zip's contents still names `evidence/test-report.json`, which the zip holds.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use delivery::packager::{PackageRequest, render_evidence};
use harness_protocol::direct::{
    DirectEvidence, DirectOutcome, DirectRuleRef, HeadSource, REPORT_SKIPPED_NO_TIME,
    TestCommandSource, TestCounts, TestReport, TestReportStatus, TestReportSummary, TestStep,
    TestStepRole, banned_claim_word,
};

const RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6B7";
const HEAD: &str = "cccccccccccccccccccccccccccccccccccccccc";
const RECORDS: &str = "own test commands did";
const RECORDS_LINE: &str = "It records what the repository's own test commands did in a clean checkout of this head, step by step, in `evidence/test-report.json`. It does not say the tests are meaningful.";

fn evidence(s: TestReportSummary) -> DirectEvidence {
    DirectEvidence {
        refused_storage_writes: 0,
        message_before_review: None,
        copies: None,
        backend_version: None,
        outcome: DirectOutcome::ReportedDone,
        label: DirectOutcome::ReportedDone.label().into(),
        detail: None,
        stop_reason: Some("end_turn".into()),
        cline_message: Some("Added pct(a, b).".into()),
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
        test_report: Some(s),
        review: None,
        flow: None,
        engine: None,
        delivery_note: None,
        placed_attachments: Vec::new(),
    }
}

fn md(s: TestReportSummary) -> String {
    render_evidence(&PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: "hamh-e2e-python-calc-20260925".into(),
        base_sha: None,
        judged_base_sha: None,
        head_sha: HEAD.into(),
        objective: "Add percent_change(a, b)".into(),
        target: Default::default(),
        workflow_files: false,
        pr_url: None,
        direct: evidence(s),
    })
}

fn step(timed_out: bool) -> TestStep {
    TestStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: "python3 -m pytest -q".into(),
        exit_code: (!timed_out).then_some(0),
        timed_out,
        duration_ms: 900,
        limit_s: timed_out.then_some(300),
        counts: (!timed_out).then_some(TestCounts {
            passed: 12,
            failed: 0,
            skipped: 0,
        }),
        counts_from: Some("pytest".into()),
        output_tail: String::new(),
        output_truncated: false,
        logged: None,
    }
}

fn summary_of(
    status: TestReportStatus,
    steps: Vec<TestStep>,
    reason: Option<&str>,
) -> TestReportSummary {
    TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status,
        reason: reason.map(str::to_string),
        started_at: None,
        duration_ms: 1_000,
        steps,
        summary: None,
    }
    .summary()
}

#[test]
fn i1373_evidence_of_a_report_not_made_holds_its_sentence_and_no_line_about_the_commands() {
    for (s, sentence) in [
        (
            summary_of(
                TestReportStatus::NotRun,
                vec![],
                Some(REPORT_SKIPPED_NO_TIME),
            ),
            "The clean-checkout test report was not made: test report skipped: not enough time before the run deadline.",
        ),
        (
            summary_of(
                TestReportStatus::NotRun,
                vec![],
                Some("the clean checkout failed"),
            ),
            "The clean-checkout test report was not made: the clean checkout failed.",
        ),
        (
            summary_of(TestReportStatus::NoCommand, vec![], None),
            "No test command was found, so no clean-checkout test report was made.",
        ),
    ] {
        let status = s.status;
        let md = md(s);
        assert!(
            md.contains("## Clean-checkout test report"),
            "{status:?}: {md}"
        );
        assert!(md.contains(sentence), "{status:?}: {md}");
        assert!(
            !md.contains(RECORDS),
            "TRIGGER PRESENT: {status:?}: EVIDENCE.md says what the test commands did when none ran: {md}"
        );
        assert!(
            !md.contains("does not say the tests are meaningful"),
            "{status:?}: {md}"
        );
        // The file is in the zip, so the list of contents still names it, as the record of a report that ran no command.
        assert!(
            md.contains(
                "- `evidence/test-report.json`: the record of the clean-checkout test report: no command ran"
            ),
            "{status:?}: {md}"
        );
        assert!(
            !md.contains("the clean-checkout test report, step by step"),
            "TRIGGER PRESENT: {status:?}: the list of contents calls a report that was not made step by step: {md}"
        );
        assert_eq!(banned_claim_word(&md), None, "{status:?}: {md}");
    }
}

#[test]
fn i1373_evidence_of_a_report_that_ran_or_timed_out_keeps_the_line_about_the_commands() {
    for s in [
        summary_of(TestReportStatus::Ran, vec![step(false)], None),
        summary_of(
            TestReportStatus::TimedOut,
            vec![step(false), step(true)],
            Some("a command was stopped at the report time limit"),
        ),
    ] {
        let status = s.status;
        let md = md(s);
        assert!(md.contains(RECORDS_LINE), "{status:?}: {md}");
        assert!(
            md.contains(
                "- `evidence/test-report.json`: the clean-checkout test report, step by step\n"
            ),
            "{status:?}: {md}"
        );
        assert_eq!(banned_claim_word(&md), None, "{status:?}: {md}");
    }
}

#[test]
fn i1373_evidence_of_a_report_switched_off_has_no_line_about_the_commands() {
    let md = md(TestReportSummary::off());
    assert!(
        md.contains("The clean-checkout test report was switched off for this run."),
        "{md}"
    );
    assert!(!md.contains(RECORDS), "{md}");
}
