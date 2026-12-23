//! Review of issue 1494: the `Tests` line of a report that `ham cancel` stopped, as `ham pull` draws it.
//!
//! agentd stores such a report with the reason `NOT RUN: ham cancel stopped the report: N of M commands had finished` and lists the command
//! the cancel stopped and those behind it as not run (`crates/agentd/src/direct/report/cancel.rs`, tests in
//! `crates/agentd/tests/i1494fix_cancel_words.rs`). The client recomputes the summary from the steps (`TestReport::summary`) and the card prints
//! its sentence on the `Tests` line (`ham_core::render::final_card`). These tests build the reports as agentd stores them and read the line:
//! it says that the cancel stopped the report and how many commands had finished, and nothing that reads as a pass; a failed command keeps the
//! words of its failure. The protocol's sentence of a failed command reads no reason (`crates/harness-protocol/src/test_report.rs`,
//! `steps_sentence`), so beside a failure the cancel stands in the report's reason and the lines of EVIDENCE.md, not on the `Tests` line.
#![allow(clippy::unwrap_used)]

use ham_core::render::{FinalCard, TESTS_LABEL, final_card};
use ham_core::state::RunState;
use harness_protocol::direct::{
    NOT_RUN_MARK, TestCommandSource, TestCounts, TestReport, TestReportStatus, TestStep,
    TestStepRole,
};

const RUN: &str = "01M4XTESTRUNDIRECT00000001";
const PASS: &str = "echo \"1 passed in 0.01s\"";
const STALL: &str = "./stall.sh";

/// A step that ran to its end with `exit` and, when given, counts.
fn ran(role: TestStepRole, command: &str, exit: i32, counts: Option<(u32, u32)>) -> TestStep {
    TestStep {
        role,
        source: TestCommandSource::TestCommandFile,
        command: command.to_string(),
        exit_code: Some(exit),
        timed_out: false,
        duration_ms: 10,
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

/// A step the cancel stopped or kept from starting, as agentd lists it.
fn not_run(role: TestStepRole, command: &str, why: &str) -> TestStep {
    let step = TestStep::not_run(role, TestCommandSource::TestCommandFile, command, why, None);
    assert_eq!(step.counts_from.as_deref(), Some(NOT_RUN_MARK));
    step
}

/// The cancelled report of the `finished` steps, the stopped command and `behind` commands that never started, with agentd's reason.
fn cancelled(finished: Vec<TestStep>, behind: usize) -> TestReport {
    let n = finished.iter().filter(|s| !s.is_not_run()).count();
    let mut steps = finished;
    steps.push(not_run(TestStepRole::Test, STALL, "stopped by ham cancel"));
    for _ in 0..behind {
        steps.push(not_run(
            TestStepRole::Test,
            PASS,
            "not started: the run was cancelled",
        ));
    }
    let m = steps.len();
    let r = TestReport {
        schema_version: harness_protocol::direct::TEST_REPORT_SCHEMA_VERSION,
        run_id: RUN.to_string(),
        head_sha: "a".repeat(40),
        status: TestReportStatus::Ran,
        reason: Some(format!(
            "NOT RUN: ham cancel stopped the report: {n} of {m} commands had finished"
        )),
        started_at: None,
        duration_ms: 100,
        steps,
        summary: None,
    };
    r.validate(RUN, &"a".repeat(40)).unwrap();
    r
}

/// The `Tests` line of the card of `r`, as `ham pull` draws it: the label and the summary's sentence.
fn tests_line(r: &TestReport) -> String {
    let card = FinalCard {
        tests: Some(r.summary().sentence()),
        ..FinalCard::default()
    };
    let v = RunState::new(RUN).view();
    let text = final_card(&v, &card);
    text.lines()
        .find(|l| l.starts_with(TESTS_LABEL))
        .map(str::to_string)
        .unwrap_or_else(|| panic!("no Tests line in {text}"))
}

/// The line names no pass: no claim, no exit code 0 and no passed tests.
fn no_pass(r: &TestReport, line: &str) {
    assert_eq!(r.summary().claim(), None);
    for pass in ["exited 0", "passed", "pass in a clean checkout"] {
        assert!(!line.contains(pass), "{pass:?} in {line:?}");
    }
}

#[test]
fn i1494fix_four_of_eight_finished_one_without_counts_reads_as_the_cancel_on_the_card() {
    let mut finished: Vec<TestStep> = (0..3)
        .map(|_| ran(TestStepRole::Test, PASS, 0, Some((1, 0))))
        .collect();
    finished.push(ran(TestStepRole::Test, "true", 0, None));
    let r = cancelled(finished, 3);
    let line = tests_line(&r);
    no_pass(&r, &line);
    assert_eq!(
        line,
        format!(
            "{TESTS_LABEL}NOT RUN: ham cancel stopped the report: 4 of 8 commands had finished."
        )
    );
}

#[test]
fn i1494fix_two_of_eight_finished_without_counts_reads_as_the_cancel_on_the_card() {
    let finished = vec![
        ran(TestStepRole::Test, "true", 0, None),
        ran(TestStepRole::Test, "true", 0, None),
    ];
    let r = cancelled(finished, 5);
    let line = tests_line(&r);
    no_pass(&r, &line);
    assert_eq!(
        line,
        format!(
            "{TESTS_LABEL}NOT RUN: ham cancel stopped the report: 2 of 8 commands had finished."
        )
    );
}

#[test]
fn i1494fix_npm_ci_finished_and_npm_test_stopped_names_no_exit_code_on_the_card() {
    let r = cancelled(vec![ran(TestStepRole::Setup, "npm ci", 0, None)], 0);
    let line = tests_line(&r);
    assert!(!line.contains("no code"), "{line}");
    no_pass(&r, &line);
    assert_eq!(
        line,
        format!(
            "{TESTS_LABEL}NOT RUN: ham cancel stopped the report: 1 of 2 commands had finished."
        )
    );
}

/// The chosen reason beside a failure: the `Tests` line names the failure as before, and the reason the summary carries (EVIDENCE.md prints
/// the details under it) says that the cancel stopped the report.
#[test]
fn i1494fix_one_of_three_finished_failed_names_the_failure_on_the_card_and_keeps_the_cancel() {
    let failing = "sh -c 'exit 1'";
    let finished = vec![
        ran(TestStepRole::Test, failing, 1, Some((0, 1))),
        ran(TestStepRole::Test, PASS, 0, Some((1, 0))),
        ran(TestStepRole::Test, PASS, 0, Some((1, 0))),
    ];
    let r = cancelled(finished, 1);
    let line = tests_line(&r);
    assert_eq!(
        line,
        format!(
            "{TESTS_LABEL}1 of 3 test commands failed in a clean checkout. `{failing}` exited 1; the runner reported 0 passed, 1 failed for it."
        )
    );
    let s = r.summary();
    assert_eq!(s.claim(), None);
    assert_eq!(
        s.reason.as_deref(),
        Some("NOT RUN: ham cancel stopped the report: 3 of 5 commands had finished")
    );
    let stopped = format!("`{STALL}`: not run (stopped by ham cancel).");
    assert!(s.details.contains(&stopped), "{:?}", s.details);
}

/// A cancel before any command finished: agentd stores a `not_run` report without steps, and the line is the one `docs/user-guide.md` quotes.
#[test]
fn i1494fix_a_cancel_before_any_command_finished_reads_as_no_report_on_the_card() {
    let r = TestReport::without_steps(
        RUN,
        &"a".repeat(40),
        TestReportStatus::NotRun,
        Some("ham cancel stopped the report before a command finished".to_string()),
    );
    let line = tests_line(&r);
    no_pass(&r, &line);
    assert_eq!(
        line,
        format!(
            "{TESTS_LABEL}The clean-checkout test report was not made: ham cancel stopped the report before a command finished."
        )
    );
}
