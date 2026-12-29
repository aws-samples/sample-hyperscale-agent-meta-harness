//! Issue 683 in EVIDENCE.md: a test command that was stopped while it was still building is no test result. The delivery card counts
//! it as neither failed nor passed: the sentence says the report says nothing about the tests, and its step line says that it was
//! stopped while still building, not that it timed out; EVIDENCE.md names no failed command. The summary's members keep the meaning
//! their published descriptions give (protocol 1.69.0): `failedCommand` is the first step that did not exit 0 or was stopped, and
//! `testCommandOutcomes.failed` counts a stopped step. A command stopped after its tests began reads as before.
#![allow(clippy::unwrap_used)]

use delivery::packager::{PackageRequest, render_evidence};
use harness_protocol::direct::{
    DirectEvidence, DirectOutcome, HeadSource, TestCommandSource, TestCounts, TestReport,
    TestReportStatus, TestReportSummary, TestStep, TestStepRole, banned_claim_word,
};

const RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6B7";
const HEAD: &str = "cccccccccccccccccccccccccccccccccccccccc";
const BUILD: &str = "   Compiling proc-macro2 v1.0.89\n   Compiling a v0.1.0 (/w/a)\n";

fn step(command: &str, exit: Option<i32>, counts: Option<(u32, u32)>) -> TestStep {
    TestStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: command.into(),
        exit_code: exit,
        timed_out: false,
        duration_ms: 900,
        limit_s: Some(300),
        counts: counts.map(|(passed, failed)| TestCounts {
            passed,
            failed,
            skipped: 0,
        }),
        counts_from: counts.map(|_| "pytest".to_string()),
        output_tail: String::new(),
        output_truncated: false,
        logged: None,
    }
}

fn stopped(command: &str, tail: &str) -> TestStep {
    let mut s = step(command, None, None);
    s.timed_out = true;
    s.duration_ms = 300_000;
    s.output_tail = tail.into();
    s
}

fn summary(steps: Vec<TestStep>) -> TestReportSummary {
    TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status: TestReportStatus::TimedOut,
        reason: Some("a command was stopped at the report time limit".into()),
        started_at: None,
        duration_ms: 301_000,
        steps,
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
fn i683_a_command_stopped_while_still_building_counts_as_neither_failed_nor_passed() {
    let s = summary(vec![
        step("python3 -m pytest -q", Some(0), Some((4, 0))),
        stopped("cargo test", BUILD),
    ]);
    assert!(s.stopped_while_building(), "{s:?}");
    // The wire members as their frozen descriptions say.
    assert_eq!(s.failed_command.as_deref(), Some("cargo test"), "{s:?}");
    let o = s.test_command_outcomes.unwrap();
    assert_eq!((o.run, o.failed), (2, 1), "{s:?}");
    assert_eq!(s.claim(), None, "{s:?}");
    assert!(!s.all_exit_zero, "{s:?}");
    let text = md(s);
    assert!(
        text.contains("- `cargo test`: stopped after 300 s while still building, no test result."),
        "{text}"
    );
    assert!(!text.contains("`cargo test`: timed out"), "{text}");
    assert!(!text.contains("failed in a clean checkout"), "{text}");
    assert!(
        text.contains("so this report says nothing about the tests"),
        "{text}"
    );
    assert_eq!(banned_claim_word(&text), None, "{text}");
}

#[test]
fn i683_a_command_stopped_after_its_tests_began_still_counts_as_failed() {
    let began = "   Compiling a v0.1.0\n     Running unittests src/lib.rs (target/debug/deps/a-1)\n\nrunning 3 tests\n";
    let s = summary(vec![
        step("python3 -m pytest -q", Some(0), Some((4, 0))),
        stopped("cargo test", began),
    ]);
    assert!(!s.stopped_while_building(), "{s:?}");
    assert_eq!(s.failed_command.as_deref(), Some("cargo test"), "{s:?}");
    let o = s.test_command_outcomes.unwrap();
    assert_eq!((o.run, o.failed), (2, 1), "{s:?}");
    assert!(md(s).contains("- `cargo test`: timed out after 300 s."));
}
