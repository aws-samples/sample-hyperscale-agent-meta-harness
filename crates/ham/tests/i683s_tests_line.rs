//! Issue 683, done-when 4, on the screens of `ham`: a guessed whole-workspace `cargo test` that the report listed as not run at once (no test
//! command is named, a Cargo workspace of two or more members) gets the summary's sentence alone on the `Tests` line of `ham pull`, `ham
//! watch` and the terminal app. The command was never started, so no limit was reached and the line carries no `ham config set` advice.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{
    NOT_RUN_PREFIX, TestCommandSource, TestReport, TestReportStatus, TestStep, TestStepRole,
};

/// The reason agentd writes on such a step.
const REASON: &str = "no test command is named and this guess builds every member; name one in .ham/test-command or with --test-command";

/// The report of such a run, its one step as agentd writes it: the reason, then the plan note of the workspace.
fn report() -> TestReport {
    let mut step = TestStep::not_run(
        TestStepRole::Test,
        TestCommandSource::Detected,
        "cargo test",
        REASON,
        None,
    );
    step.output_tail = format!("{NOT_RUN_PREFIX}{REASON}\nPLAN NOTE: cargo workspace, 15 members");
    TestReport {
        schema_version: 1,
        run_id: "01M9ZMM4R7PBX8XVCVFWY31GCD".into(),
        head_sha: "a".repeat(40),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: None,
        duration_ms: 1_200,
        steps: vec![step],
        summary: None,
    }
}

#[test]
fn i683s_the_tests_line_of_a_workspace_guess_not_run_is_the_sentence_alone() {
    let r = report();
    r.validate("01M9ZMM4R7PBX8XVCVFWY31GCD", &"a".repeat(40))
        .unwrap();
    let summary = r.summary();
    let expected = format!("NOT RUN: `cargo test` ({REASON}).");
    assert_eq!(summary.sentence(), expected);
    let text = ham::report::tests_text(&summary);
    assert_eq!(text, expected);
    assert!(!text.contains("ham config set"), "{text}");
    assert_eq!(
        ham::report::card_line(&summary),
        format!("Tests     {expected}")
    );
    let card = ham::report::with_summary(ham_core::render::FinalCard::default(), Some(&summary));
    assert_eq!(card.tests.as_deref(), Some(expected.as_str()));
}
