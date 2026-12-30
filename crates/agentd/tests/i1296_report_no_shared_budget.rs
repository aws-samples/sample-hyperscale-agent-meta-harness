//! Issue 1296: the clean-checkout report gives every command of its command file its own limit and no time that the commands share.
//! A report with three whole-crate suites ran the first two to their ends and gave the third what was left of 480 s, so it was stopped
//! though it was no hang; a command stopped at its own limit also ended the report, so the commands behind it never started.
//!
//! The steps run real `sleep`s through the module's own `run_steps`. The start of the report is set back in time, so how much of the old
//! shared time (480 s) is used up does not depend on how fast the host is.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks, Limits, report_ceiling};
use agentd::direct::report::plan::{Plan, PlannedStep, plan};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::RunEnv;
use agentd::direct::report::{ReportHook, Settings, ceiling_for, report_budget, run_steps};
use agentd::events::EventRecorder;
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::{TestReport, TestReportStatus, s3 as keys};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A stage that sets only the limit for one command: no variable of an overall time for the report.
pub(crate) fn stage_with_step(step_s: &'static str) -> impl Fn(&str) -> Option<String> {
    move |k: &str| (k == "AGENTD_REPORT_STEP_S").then(|| step_s.to_string())
}

fn tree(label: &str, test_command: &str) -> PathBuf {
    let root = common::scratch(label).join("tree");
    let p = root.join(".ham/test-command");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, test_command).unwrap();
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

/// The report of `test_command` under `settings`, `spent_s` seconds after the report began.
pub(crate) async fn report_of(
    label: &str,
    test_command: &str,
    settings: Settings,
    spent_s: u64,
) -> TestReport {
    let root = tree(label, test_command);
    let planned = steps(&root);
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
    TestReport {
        schema_version: 1,
        run_id: "R1".into(),
        head_sha: "a".repeat(40),
        status,
        reason,
        started_at: None,
        duration_ms: 1,
        steps: done,
        summary: None,
    }
}

/// A report agentd could upload: it holds its own bounds. Checked after the assertions of a test, so that a test fails on its claim first.
fn holds_its_bounds(report: &TestReport) {
    report.validate("R1", &"a".repeat(40)).unwrap();
}

// Three whole-crate suites of 3 s each (scaled down from minutes); 475 s of the old 480 s are spent before the first one starts.
const THREE: &str = "sleep 3; echo \"1 passed in 3s\"\nsleep 3; echo \"2 passed in 3s\"\nsleep 3; echo \"3 passed in 3s\"\n";

#[tokio::test(flavor = "multi_thread")]
async fn i1296_three_commands_that_together_pass_the_old_shared_budget_all_run_to_their_ends() {
    let settings = Settings::from_vars(&stage_with_step("5"));
    let report = report_of("i1296-three", THREE, settings, 475).await;
    assert_eq!(report.status, TestReportStatus::Ran, "{report:?}");
    assert_eq!(report.steps.len(), 3, "{report:?}");
    for (i, step) in report.steps.iter().enumerate() {
        assert!(!step.timed_out, "command {} was stopped: {step:?}", i + 1);
        assert_eq!(step.exit_code, Some(0), "{step:?}");
        assert!(
            step.output_tail
                .contains(&format!("{} passed", i as u32 + 1)),
            "{step:?}"
        );
    }
    holds_its_bounds(&report);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1296_a_later_command_still_runs_after_an_earlier_one_used_up_the_old_budget() {
    // 481 s are spent: the old report time of 480 s is over before the first command starts.
    let settings = Settings::from_vars(&stage_with_step("5"));
    let command = "echo \"7 passed in 1s\"\necho \"8 passed in 1s\"\n";
    let report = report_of("i1296-used-up", command, settings, 481).await;
    assert_eq!(report.status, TestReportStatus::Ran, "{report:?}");
    assert_eq!(report.steps.len(), 2, "{report:?}");
    assert!(
        report
            .steps
            .iter()
            .all(|st| st.exit_code == Some(0) && !st.timed_out),
        "{report:?}"
    );
    holds_its_bounds(&report);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1296_a_command_stopped_at_its_own_limit_does_not_stop_the_commands_behind_it() {
    // The second command is stopped at its own limit of 2 s and the third still runs to its end. The first ended with a failed test, as
    // the whole-crate suite of the issue did.
    let command =
        "echo \"8403 passed, 1 failed in 3s\"; exit 100\nsleep 30\necho \"5 passed in 1s\"\n";
    let settings = Settings::from_vars(&stage_with_step("2"));
    let report = report_of("i1296-own-limit", command, settings, 0).await;
    assert_eq!(report.status, TestReportStatus::TimedOut, "{report:?}");
    assert_eq!(report.steps.len(), 3, "{report:?}");
    assert!(report.steps[1].timed_out, "{report:?}");
    assert_eq!(report.steps[2].exit_code, Some(0), "{report:?}");
    assert!(
        report.steps[2]
            .output_tail
            .contains(&format!("{} passed", 5)),
        "{report:?}"
    );
    // The cause is the command's own limit: the reason says so and the note names both settings that change it.
    assert_eq!(
        report.reason.as_deref(),
        Some("a command was stopped at the report time limit"),
        "{report:?}"
    );
    let note = report.summary().limit_note().unwrap();
    assert!(note.contains("run.report_command_minutes"), "{note}");
    assert!(note.contains("AGENTD_REPORT_STEP_S"), "{note}");
    holds_its_bounds(&report);
}

fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

#[test]
fn i1296_a_stage_that_sets_no_overall_time_gives_the_report_the_whole_time_the_run_has_left() {
    let settings = Settings::from_vars(&stage_with_step("300"));
    // The report is bounded by the run's deadline less the margin, never by 480 s.
    assert_eq!(report_budget(&settings, s(27_900)), Some(s(27_900 - 180)));
    assert_eq!(report_budget(&settings, s(1_000)), Some(s(820)));
    assert_eq!(report_budget(&settings, s(239)), None);
    // The module asks the driver for a ceiling that matches, so the driver never cuts the report at 480 s.
    let asked = Some(ceiling_for(&settings));
    assert_eq!(
        report_ceiling(&Limits::default(), asked, s(20_000)),
        s(20_000)
    );
}

#[test]
fn i1296_a_stage_that_turns_an_overall_time_on_keeps_it() {
    let vars = |k: &str| (k == "AGENTD_REPORT_BUDGET_S").then(|| "900".to_string());
    let settings = Settings::from_vars(&vars);
    assert_eq!(report_budget(&settings, s(27_900)), Some(s(900)));
    assert_eq!(report_budget(&settings, s(1_000)), Some(s(820)));
}

fn report_of_run(d: &Direct) -> Option<TestReport> {
    let bytes = d.aws.get(&keys::test_report_key(RUN))?;
    Some(serde_json::from_slice(&bytes).unwrap())
}

async fn run_report(d: &Direct, settings: Settings, limits: Limits) {
    let hooks = Hooks::new(vec![
        Arc::new(ReportHook::new(settings)) as Arc<dyn DirectHook>
    ])
    .with_limits(limits);
    let deps = Deps {
        hooks: Some(hooks),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i1296_the_driver_does_not_cut_a_report_at_its_own_ceiling_when_the_stage_sets_no_overall_time()
 {
    // The driver's ceiling for the report step is 2 s here and the command runs to its own limit of 3 s: with no overall time of its own
    // the module asks for the time the run has left, so the report is made.
    let limits = Limits {
        report: s(2),
        ..Limits::default()
    };
    let d = Direct::start(Opts {
        scenario: "report_slow",
        timeout_s: 3600,
        ..Opts::default()
    })
    .await;
    run_report(&d, Settings::from_vars(&stage_with_step("3")), limits).await;
    let r = report_of_run(&d).expect("the driver gave the report the time the run has left");
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    assert_eq!(r.steps[0].limit_s, Some(3), "{r:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1296_a_stop_at_the_run_deadline_names_the_deadline_and_the_runs_longest_time() {
    // The run's deadline is 255 s after its start: the report may use what is left less 180 s, about 70 s, and its command (`sleep 120`) is
    // stopped there. The cause is the run's deadline: not a time of the report's own, and not the limit of one command (300 s).
    let d = Direct::start(Opts {
        scenario: "report_slow",
        timeout_s: 255,
        ..Opts::default()
    })
    .await;
    run_report(&d, Settings::from_vars(&|_: &str| None), Limits::default()).await;
    let r = report_of_run(&d).expect("a report was uploaded");
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    assert!(r.steps[0].timed_out, "{r:?}");
    let summary = r.summary();
    let note = summary.limit_note().unwrap();
    assert!(
        note.contains("run.max_run_hours") && note.contains("--max-run-hours"),
        "{note}"
    );
    assert!(!note.contains("AGENTD_REPORT"), "{note}");
    assert!(
        summary.sentence().contains("when the run's deadline came"),
        "{}",
        summary.sentence()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1296_a_stop_at_the_overall_time_a_stage_turned_on_names_that_variable() {
    let d = Direct::start(Opts {
        scenario: "report_slow",
        timeout_s: 3600,
        ..Opts::default()
    })
    .await;
    let vars = |k: &str| (k == "AGENTD_REPORT_BUDGET_S").then(|| "6".to_string());
    run_report(&d, Settings::from_vars(&vars), Limits::default()).await;
    let r = report_of_run(&d).expect("a report was uploaded");
    let summary = r.summary();
    assert!(
        summary
            .limit_note()
            .unwrap()
            .contains("AGENTD_REPORT_BUDGET_S")
    );
}

// Review of issue 1296, finding 5: the first command is stopped at its own limit of 2 s and something it started keeps its output open, so the
// report reads it for the half second of its drain; the stage's overall time of 2.4 s has ended by then, before the next two commands start. The
// stop keeps its own reason, and the two commands are listed as not run with the time that kept them from starting.
#[tokio::test(flavor = "multi_thread")]
async fn d1296fix_the_commands_the_stage_time_kept_from_starting_after_an_own_limit_stop_are_listed()
 {
    let command = "setsid sleep 3 & sleep 30\necho \"5 passed in 1s\"\necho \"6 passed in 1s\"\n";
    let settings = Settings {
        budget: Duration::from_millis(2_400),
        ..Settings::from_vars(&stage_with_step("2"))
    };
    let report = report_of("d1296fix-between", command, settings, 0).await;
    assert_eq!(report.status, TestReportStatus::TimedOut, "{report:?}");
    assert!(report.steps[0].timed_out, "{report:?}");
    assert_eq!(
        report.reason.as_deref(),
        Some("the report time limit ended before every command ran"),
        "{report:?}"
    );
    assert_eq!(report.steps.len(), 3, "{report:?}");
    for later in &report.steps[1..] {
        assert_eq!(
            later.not_run_reason(),
            Some("the report's overall time ran out before it started"),
            "{later:?}"
        );
    }
    let s = report.summary();
    assert!(
        s.limit_note()
            .unwrap()
            .starts_with("`setsid sleep 3 & sleep 30` was stopped at the limit of 2 s."),
        "{:?}",
        s.limit_note()
    );
    assert!(s.sentence().contains("did not run"), "{}", s.sentence());
    holds_its_bounds(&report);
}
