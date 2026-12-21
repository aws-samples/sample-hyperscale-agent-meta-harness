//! Issue 1132: a command of the clean-checkout test report is given the limit for one command or what is left of the report's overall time,
//! whichever is less. When it was the rest of the overall time and the command is stopped there, the report's reason says so, and the note
//! that EVIDENCE.md prints does not send the reader to the limit for one command.
//!
//! The steps run a real `sleep` through the module's own `run_steps`. The start of the report is set back in time, so which of the two bounds
//! applies does not depend on how fast the host is.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::report::plan::{Plan, PlannedStep, plan};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::RunEnv;
use agentd::direct::report::{Settings, run_steps};
use agentd::events::EventRecorder;
use harness_protocol::direct::{TestReport, TestReportStatus};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The worker's reason when the stopped command was given the rest of the report's overall time.
const REST_REASON: &str = "a command was stopped when the report's overall time ran out";
/// The worker's reason when the stopped command was given the limit for one command.
const OWN_LIMIT_REASON: &str = "a command was stopped at the report time limit";

fn tree(label: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = common::scratch(label).join("tree");
    for (rel, text) in files {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    root
}

fn steps(root: &Path) -> Vec<PlannedStep> {
    match plan(root) {
        Plan::Steps(s) => s,
        Plan::NoCommand(why) => panic!("no steps: {why}"),
    }
}

fn env(label: &str) -> RunEnv {
    RunEnv {
        sandbox: None,
        work: common::scratch(&format!("{label}-work")),
        run_as: None,
        path: vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    }
}

/// The report of one `sleep 30` with a budget of `budget_s` seconds, a limit for one command of `step_s` seconds, and `spent_s` seconds of
/// the budget spent before the command starts.
async fn report_of(label: &str, budget_s: u64, step_s: u64, spent_s: u64) -> TestReport {
    let root = tree(label, &[(".ham/test-command", "sleep 30\n")]);
    let planned = steps(&root);
    let settings = Settings {
        enabled: true,
        budget: Duration::from_secs(budget_s),
        step: Duration::from_secs(step_s),
        tail: 4096,
        guess_workspace: true,
        guess_build: None,
    };
    let progress = Progress::new(EventRecorder::new("R1", "direct"));
    let started = Instant::now()
        .checked_sub(Duration::from_secs(spent_s))
        .unwrap();
    let (done, status, reason) = run_steps(
        &env(label),
        &planned,
        &root,
        &settings,
        started,
        &progress,
        &[],
        &[],
    )
    .await;
    let report = TestReport {
        schema_version: 1,
        run_id: "R1".into(),
        head_sha: "a".repeat(40),
        status,
        reason,
        started_at: None,
        duration_ms: 1,
        steps: done,
        summary: None,
    };
    report.validate("R1", &"a".repeat(40)).unwrap();
    report
}

#[tokio::test(flavor = "multi_thread")]
async fn i1132_a_command_given_the_rest_of_the_report_time_is_stopped_with_its_own_reason() {
    // 40 s of a 44 s report are spent: the command gets the 4 s that are left, less than its own limit of 30 s.
    let report = report_of("i1132-rest", 44, 30, 40).await;
    assert_eq!(report.status, TestReportStatus::TimedOut, "{report:?}");
    let step = &report.steps[0];
    assert!(step.timed_out, "{report:?}");
    // TRIGGER PRESENT: the limit the command had is the rest of the report's time, under the limit for one command.
    let limit = step.limit_s.unwrap();
    assert!((1..=4).contains(&limit), "{report:?}");
    assert_eq!(report.reason.as_deref(), Some(REST_REASON), "{report:?}");
    let note = report.summary().limit_note().unwrap();
    assert!(
        note.contains(&format!(
            "`sleep 30` was stopped after {limit} s, when the report's overall time ran out"
        )),
        "{note}"
    );
    assert!(!note.contains("was stopped at the limit of"), "{note}");
    // The sentence that the pull request's comment and the card carry says the same.
    assert_eq!(
        report.summary().sentence(),
        format!(
            "`sleep 30` was stopped after {limit} s, when the report's overall time ran out; the commands that finished are listed in the report."
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1132_a_command_stopped_at_its_own_limit_keeps_its_reason_and_note() {
    // Nothing of a 44 s report is spent: the command's own limit of 2 s is the shorter bound.
    let report = report_of("i1132-own", 44, 2, 0).await;
    assert_eq!(report.status, TestReportStatus::TimedOut, "{report:?}");
    assert_eq!(report.steps[0].limit_s, Some(2), "{report:?}");
    assert_eq!(
        report.reason.as_deref(),
        Some(OWN_LIMIT_REASON),
        "{report:?}"
    );
    let note = report.summary().limit_note().unwrap();
    assert!(
        note.starts_with("`sleep 30` was stopped at the limit of 2 s. The limit for one command is the client setting"),
        "{note}"
    );
    assert_eq!(
        report.summary().sentence(),
        "`sleep 30` timed out after 2 s; the commands that finished are listed in the report."
    );
}

// Issue 1132, the branch's check: EVIDENCE.md prints the default of the report's overall time from the protocol's constant. The worker's own
// default is that constant, and so is the driver's ceiling for the report step, so the note cannot name another number.
#[test]
fn i1132_the_worker_default_of_the_report_time_is_the_constant_the_note_prints() {
    // Issue 1296: the report has no overall time of its own unless a stage turns it on; 480 s is the driver's own ceiling for a module that
    // asks for no more, and the worker's default of the limit for one command stays the constant the note prints.
    let default = Duration::from_secs(u64::from(harness_protocol::direct::DEFAULT_REPORT_BUDGET_S));
    assert_eq!(Settings::from_vars(&|_| None).budget, Duration::ZERO);
    assert_eq!(agentd::direct::hooks::Limits::default().report, default);
}
