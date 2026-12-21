//! Issue 683: a test command the harness only guessed from the manifests of the tree (plan source 4, `Detected`: nothing named a command) is
//! no test evidence while it still builds. A 15-member Rust workspace with no test command got the guessed `cargo test`, which compiled for
//! the whole 300 s limit and ended the report as timed out: five minutes added to the run for a report that said nothing about the code.
//!
//! A guess stopped while it still builds, at its own limit or at the report's build allowance (`AGENTD_REPORT_GUESS_BUILD_S`, off unless the
//! stage sets it), is listed as not run with a reason that names both ways out: the report stays `ran`, and the summary counts the command
//! as neither passed nor failed. The whole output stream decides, so a kept tail that was cut still counts. A command the repository named keeps its limit and the timed-out report it
//! had, and so does a guess whose tests began.
//!
//! The steps run a stand-in `cargo` made here (it prints build lines and sleeps) through the module's own `run_planned`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::report::plan::{Plan, plan_with_notes};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::RunEnv;
use agentd::direct::report::{ReportHook, Settings, run_planned};
use agentd::events::EventRecorder;
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::{TestCommandSource, TestReport, TestReportStatus, s3 as keys};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const BUILDING: &str = "#!/bin/sh\nprintf '   Compiling proc-macro2 v1.0.89\\n   Compiling a v0.1.0 (/w/a)\\n'\nexec sleep 60\n";
const TESTING: &str = "#!/bin/sh\nprintf '   Compiling a v0.1.0 (/w/a)\\n    Finished `test` profile [unoptimized] target(s) in 1.2s\\n     Running unittests src/lib.rs (target/debug/deps/a-1)\\n\\nrunning 1 test\\n'\nexec sleep 60\n";

/// A folder with a stand-in `cargo` that runs `script`.
fn bin(label: &str, script: &str) -> PathBuf {
    let dir = common::scratch(&format!("{label}-bin"));
    let cargo = dir.join("cargo");
    std::fs::write(&cargo, script).unwrap();
    std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
    dir
}

/// A Rust tree with no test command of its own, and `extra` files.
fn tree(label: &str, extra: &[(&str, &str)]) -> PathBuf {
    let root = common::scratch(label).join("tree");
    let mut files = vec![
        (
            "Cargo.toml",
            "[package]\nname = \"a\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", "pub fn one() -> u32 { 1 }\n"),
    ];
    files.extend_from_slice(extra);
    for (rel, text) in files {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    root
}

fn env(label: &str, bin: PathBuf) -> RunEnv {
    RunEnv {
        sandbox: None,
        work: common::scratch(&format!("{label}-work")),
        run_as: None,
        path: vec![bin, PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    }
}

/// The stage's settings with `vars` set, as the module reads them.
fn settings(vars: &[(&str, &str)]) -> Settings {
    let vars: Vec<(String, String)> = vars
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    Settings::from_vars(&|k| vars.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()))
}

/// The report of the plan of `root` with the stand-in `cargo` running `script`, and how long its steps took.
async fn report_of(label: &str, root: &Path, script: &str, s: &Settings) -> (TestReport, Duration) {
    let (Plan::Steps(steps), notes) = plan_with_notes(root) else {
        panic!("no steps");
    };
    let progress = Progress::new(EventRecorder::new("R1", "direct"));
    let started = Instant::now();
    let (done, status, reason) = run_planned(
        &env(label, bin(label, script)),
        &steps,
        &notes,
        root,
        s,
        started,
        &progress,
        &[],
        &[],
    )
    .await;
    let took = started.elapsed();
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
    (report, took)
}

/// The guess is listed as not run because it was still building, and nothing of it counts as a test result.
fn assert_not_test_evidence(r: &TestReport) {
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    let step = &r.steps[0];
    assert_eq!(step.source, TestCommandSource::Detected, "{r:?}");
    assert_eq!(step.command, "cargo test", "{r:?}");
    assert!(step.is_not_run(), "{r:?}");
    assert!(!step.timed_out, "{r:?}");
    let reason = step.not_run_reason().unwrap();
    assert!(reason.starts_with("still building after "), "{reason}");
    // Both ways out: a narrower command the repository names, or a longer limit for one command.
    assert!(
        reason.ends_with(
            " s; name a narrower test command in .ham/test-command or raise run.report_command_minutes"
        ),
        "{reason}"
    );
    // The summary cuts a reason at 120 characters: the reason fits whole also with the largest limit a step can have.
    assert!(reason.chars().count() <= 120, "{reason}");
    let s = r.summary();
    assert_eq!(s.status, TestReportStatus::Ran, "{s:?}");
    assert_eq!(s.claim(), None, "{s:?}");
    assert_eq!(s.counts, None, "{s:?}");
    assert_eq!(s.failed_command, None, "{s:?}");
    assert_eq!(s.timed_out, None, "{s:?}");
    assert_eq!(s.test_command_outcomes, None, "{s:?}");
    assert!(!s.all_exit_zero, "{s:?}");
    let sentence = s.sentence();
    assert!(
        sentence.starts_with("NOT RUN: `cargo test` ("),
        "{sentence}"
    );
    assert!(sentence.contains("still building"), "{sentence}");
    assert!(sentence.contains(".ham/test-command"), "{sentence}");
    assert!(
        sentence.contains("run.report_command_minutes)"),
        "the whole reason is in the sentence: {sentence}"
    );
    assert!(!sentence.contains("timed out"), "{sentence}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i683_a_guess_stopped_at_its_limit_while_it_still_builds_is_listed_as_not_run() {
    let root = tree("i683-limit", &[]);
    let s = settings(&[
        ("AGENTD_REPORT_BUDGET_S", "60"),
        ("AGENTD_REPORT_STEP_S", "3"),
    ]);
    let (r, _) = report_of("i683-limit", &root, BUILDING, &s).await;
    assert_not_test_evidence(&r);
    assert!(
        r.steps[0].not_run_reason().unwrap().contains("after 3 s"),
        "{r:?}"
    );
}

/// The review of 2026-12-13: the reason agentd writes on the real path reads back in the summary's sentence, which then names the minutes
/// and the exact command once: a limit of 3 s gives twice the stage's 300 s, 10 minutes.
#[tokio::test(flavor = "multi_thread")]
async fn i683b_the_reason_agentd_writes_gives_the_sentence_its_minutes() {
    let root = tree("i683b-minutes", &[]);
    let s = settings(&[
        ("AGENTD_REPORT_BUDGET_S", "60"),
        ("AGENTD_REPORT_STEP_S", "3"),
    ]);
    let (r, _) = report_of("i683b-minutes", &root, BUILDING, &s).await;
    assert_not_test_evidence(&r);
    let sentence = r.summary().sentence();
    assert!(
        sentence.ends_with(
            "run.report_command_minutes). Raise the limit with `ham config set run.report_command_minutes 10`."
        ),
        "{sentence}"
    );
    assert_eq!(sentence.matches("ham config set").count(), 1, "{sentence}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i683_a_command_the_repository_named_keeps_its_limit_and_its_timed_out_report() {
    let root = tree("i683-named", &[(".ham/test-command", "cargo test\n")]);
    let s = settings(&[
        ("AGENTD_REPORT_BUDGET_S", "60"),
        ("AGENTD_REPORT_STEP_S", "3"),
    ]);
    let (r, took) = report_of("i683-named", &root, BUILDING, &s).await;
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    assert!(r.steps[0].timed_out, "{r:?}");
    assert_eq!(r.steps[0].limit_s, Some(3), "{r:?}");
    assert!(took >= Duration::from_secs(3), "{took:?}");
    assert!(r.summary().stopped_while_building(), "{:?}", r.summary());
}

#[tokio::test(flavor = "multi_thread")]
async fn i683_a_guess_whose_tests_began_keeps_its_timed_out_report() {
    let root = tree("i683-began", &[]);
    let s = settings(&[
        ("AGENTD_REPORT_BUDGET_S", "60"),
        ("AGENTD_REPORT_STEP_S", "3"),
    ]);
    let (r, took) = report_of("i683-began", &root, TESTING, &s).await;
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    assert!(r.steps[0].timed_out, "{r:?}");
    assert_eq!(r.steps[0].limit_s, Some(3), "{r:?}");
    assert!(took >= Duration::from_secs(3), "{took:?}");
    assert!(!r.summary().stopped_while_building(), "{:?}", r.summary());
}

#[tokio::test(flavor = "multi_thread")]
async fn i683_a_guess_that_only_builds_is_stopped_at_the_build_allowance_and_not_at_its_limit() {
    let root = tree("i683-allowance", &[]);
    let s = settings(&[
        ("AGENTD_REPORT_BUDGET_S", "120"),
        ("AGENTD_REPORT_STEP_S", "30"),
        ("AGENTD_REPORT_GUESS_BUILD_S", "2"),
    ]);
    let (r, took) = report_of("i683-allowance", &root, BUILDING, &s).await;
    assert_not_test_evidence(&r);
    // The report does not wait for the limit of 30 s: the allowance of 2 s, a look every second, the pipes' drain and the reap.
    assert!(took < Duration::from_secs(15), "{took:?}");
    let reason = r.steps[0].not_run_reason().unwrap();
    assert!(reason.contains("after 2 s"), "{reason}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i683_the_build_allowance_leaves_a_named_command_and_a_guess_whose_tests_began_alone() {
    let vars = [
        ("AGENTD_REPORT_BUDGET_S", "60"),
        ("AGENTD_REPORT_STEP_S", "4"),
        ("AGENTD_REPORT_GUESS_BUILD_S", "1"),
    ];
    let named = tree("i683-allow-named", &[(".ham/test-command", "cargo test\n")]);
    let (r, took) = report_of("i683-allow-named", &named, BUILDING, &settings(&vars)).await;
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    assert!(took >= Duration::from_secs(4), "{took:?}");
    let began = tree("i683-allow-began", &[]);
    let (r, took) = report_of("i683-allow-began", &began, TESTING, &settings(&vars)).await;
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    assert!(took >= Duration::from_secs(4), "{took:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i683_the_build_allowance_switched_off_leaves_the_guess_its_limit() {
    let root = tree("i683-off", &[]);
    let s = settings(&[
        ("AGENTD_REPORT_BUDGET_S", "60"),
        ("AGENTD_REPORT_STEP_S", "4"),
        ("AGENTD_REPORT_GUESS_BUILD_S", "off"),
    ]);
    let (r, took) = report_of("i683-off", &root, BUILDING, &s).await;
    assert_not_test_evidence(&r);
    assert!(took >= Duration::from_secs(4), "{took:?}");
    assert!(
        r.steps[0].not_run_reason().unwrap().contains("after 4 s"),
        "{r:?}"
    );
}

/// The review of 2026-12-13, for the maintainers: `run.report_command_minutes` (the request's `reportStepS`) sets the step limit only; the
/// build allowance stays the stage's, so the advice in the sentence moves a stop at the limit and not one at the allowance.
#[test]
fn i683b_the_limit_for_one_command_leaves_the_build_allowance_as_the_stage_set_it() {
    let s = settings(&[("AGENTD_REPORT_GUESS_BUILD_S", "2")]).with_step_s(Some(600));
    assert_eq!(s.step, Duration::from_secs(600), "{s:?}");
    assert_eq!(s.guess_build, Some(Duration::from_secs(2)), "{s:?}");
}

/// So the allowance is off unless the stage sets a number.
#[test]
fn i683_the_build_allowance_is_off_unless_the_stage_sets_it() {
    // Read through the settings' `Debug` form, so the test builds against a worker without the setting and fails on its assertion there.
    let allowance = |vars: &[(&str, &str)]| {
        let text = format!("{:?}", settings(vars));
        text.split("guess_build: ")
            .nth(1)
            .map(|rest| rest.trim_end_matches(" }").to_string())
    };
    assert_eq!(allowance(&[]).as_deref(), Some("None"), "unset is off");
    for off in ["", "  ", "0", "off", "OFF", "false", "no"] {
        assert_eq!(
            allowance(&[("AGENTD_REPORT_GUESS_BUILD_S", off)]).as_deref(),
            Some("None"),
            "{off:?} is off"
        );
    }
    assert_eq!(
        allowance(&[("AGENTD_REPORT_GUESS_BUILD_S", "120")]).as_deref(),
        Some("Some(120s)")
    );
    assert_eq!(
        allowance(&[("AGENTD_REPORT_GUESS_BUILD_S", "1")]).as_deref(),
        Some("Some(1s)")
    );
    assert_eq!(
        allowance(&[("AGENTD_REPORT_GUESS_BUILD_S", "27900")]).as_deref(),
        Some("Some(27900s)")
    );
    for bad in ["abc", "-5", "27901", "99999"] {
        assert_eq!(
            allowance(&[("AGENTD_REPORT_GUESS_BUILD_S", bad)]).as_deref(),
            Some("None"),
            "{bad:?} turns nothing on"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i683_a_guess_that_only_builds_runs_to_its_limit_when_the_allowance_is_unset() {
    let root = tree("i683-unset", &[]);
    let s = settings(&[
        ("AGENTD_REPORT_BUDGET_S", "60"),
        ("AGENTD_REPORT_STEP_S", "4"),
    ]);
    assert_eq!(s.guess_build, None, "{s:?}");
    let (r, took) = report_of("i683-unset", &root, BUILDING, &s).await;
    assert_not_test_evidence(&r);
    assert!(took >= Duration::from_secs(4), "{took:?}");
    assert!(
        r.steps[0].not_run_reason().unwrap().contains("after 4 s"),
        "{r:?}"
    );
}

/// A stand-in `cargo` that prints more build lines than the report keeps (4 KiB with the tail set below) and goes on building.
const BUILDING_LONG: &str = "#!/bin/sh\ni=0\nwhile [ $i -lt 400 ]; do printf '   Compiling crate-%03d v0.1.0 (/w/crates/crate)\\n' $i; i=$((i+1)); done\nexec sleep 60\n";

#[tokio::test(flavor = "multi_thread")]
async fn i683_a_guess_stopped_at_the_allowance_whose_output_was_cut_is_still_not_run() {
    let root = tree("i683-cut", &[]);
    let s = settings(&[
        ("AGENTD_REPORT_BUDGET_S", "120"),
        ("AGENTD_REPORT_STEP_S", "30"),
        ("AGENTD_REPORT_GUESS_BUILD_S", "2"),
        ("AGENTD_REPORT_TAIL_KIB", "4"),
    ]);
    let (r, took) = report_of("i683-cut", &root, BUILDING_LONG, &s).await;
    assert!(r.steps[0].output_truncated, "{r:?}");
    assert_not_test_evidence(&r);
    assert!(took < Duration::from_secs(15), "{took:?}");
}

/// Its kept tail is cut, so a reading of the tail alone cannot tell that no test began; the scan of the whole stream can, and the guess is
/// listed as not run as at the allowance.
#[tokio::test(flavor = "multi_thread")]
async fn i683_a_guess_stopped_at_its_limit_whose_output_was_cut_is_still_not_run() {
    let root = tree("i683-limit-cut", &[]);
    let s = settings(&[
        ("AGENTD_REPORT_BUDGET_S", "60"),
        ("AGENTD_REPORT_STEP_S", "3"),
        ("AGENTD_REPORT_TAIL_KIB", "4"),
    ]);
    assert_eq!(s.guess_build, None, "{s:?}");
    let (r, took) = report_of("i683-limit-cut", &root, BUILDING_LONG, &s).await;
    assert!(r.steps[0].output_truncated, "{r:?}");
    assert_not_test_evidence(&r);
    assert!(took >= Duration::from_secs(3), "{took:?}");
    assert!(
        r.steps[0].not_run_reason().unwrap().contains("after 3 s"),
        "{r:?}"
    );
}

/// It is reported the way a command stopped there is: the report is timed out with the reason of that time, and the line names that time, not a guess
/// at its limit.
#[tokio::test(flavor = "multi_thread")]
async fn d683bfix_a_guess_cut_by_the_stage_time_reads_as_a_stop_at_that_time() {
    let root = tree("d683bfix-stage", &[]);
    let s = settings(&[
        ("AGENTD_REPORT_BUDGET_S", "3"),
        ("AGENTD_REPORT_STEP_S", "30"),
    ]);
    let (r, _) = report_of("d683bfix-stage", &root, BUILDING, &s).await;
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    assert_eq!(
        r.reason.as_deref(),
        Some(harness_protocol::direct::REST_OF_TIME_REASON),
        "{r:?}"
    );
    assert!(r.steps[0].timed_out, "{r:?}");
    assert!(!r.steps[0].is_not_run(), "{r:?}");
    let summary = r.summary();
    assert!(summary.stopped_at_rest_of_time(), "{summary:?}");
    assert_eq!(summary.claim(), None, "{summary:?}");
    let sentence = summary.sentence();
    assert!(
        sentence.contains("when the report's overall time ran out"),
        "{sentence}"
    );
    assert!(!sentence.contains("NOT RUN"), "{sentence}");
    // The maintainers' ruling on finding 1, option (a): a longer limit for one command lengthens a stage's overall time
    // (`Settings::with_step_s`), so the line keeps that advice, once.
    assert_eq!(
        sentence
            .matches("ham config set run.report_command_minutes")
            .count(),
        1,
        "{sentence}"
    );
    assert!(
        summary
            .limit_note()
            .unwrap()
            .contains("AGENTD_REPORT_BUDGET_S"),
        "{:?}",
        summary.limit_note()
    );
}

/// A stand-in `cargo` that prints two build lines and builds on past any deadline of the test.
const BUILDING_ON: &str = "#!/bin/sh\nprintf '   Compiling proc-macro2 v1.0.89\\n   Compiling a v0.1.0 (/w/a)\\n'\nexec sleep 600\n";

/// The whole run goes through the rig: its deadline is 300 s after its start, so the report has what is left less 180 s, and the guess the report makes from the
/// two-member workspace is stopped there. The window (the maintainers' ruling on finding 2 of the review): the report gets about 105 s, well above the 60 s
/// under which it is skipped.
#[tokio::test(flavor = "multi_thread")]
async fn d683bfix_a_guess_cut_by_the_run_deadline_advises_the_runs_longest_time() {
    let cargo = bin("d683bfix-deadline", BUILDING_ON);
    let d = Direct::start(Opts {
        scenario: "report_cargo_workspace",
        timeout_s: 300,
        repo_moved: vec![("tests/test_calc.py", "tests/calc_check.py")],
        edit_cfg: Some(Box::new(move |c| c.engine_path.insert(0, cargo))),
        ..Opts::default()
    })
    .await;
    let hooks = Hooks::new(vec![Arc::new(ReportHook::new(settings(&[(
        // Issue 683: a guess of a workspace runs only where the stage turns it on; this test pins how one that runs is cut by the deadline.
        "AGENTD_REPORT_GUESS_WORKSPACE",
        "on",
    )]))) as Arc<dyn DirectHook>]);
    let deps = Deps {
        hooks: Some(hooks),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let bytes = d
        .aws
        .get(&keys::test_report_key(RUN))
        .expect("a report was uploaded");
    let r: TestReport = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(r.steps.len(), 1, "{r:?}");
    assert_eq!(r.steps[0].source, TestCommandSource::Detected, "{r:?}");
    assert_eq!(r.steps[0].command, "cargo test", "{r:?}");
    // The window of the ruling: the guess got what was left of the deadline, 105 s when this was written (under the earlier 255 s it got at
    // most 75 s less the start of the run). The maintainers dropped the assertion on it: a slow start and checkout of the test's run take
    // from that window while the behaviour below holds.
    assert!(r.steps[0].limit_s.is_some(), "{r:?}");
    let summary = r.summary();
    let sentence = summary.sentence();
    assert!(sentence.contains("run.max_run_hours"), "{sentence}");
    assert!(
        !sentence.contains("run.report_command_minutes"),
        "a longer limit for one command would not have moved a stop at the run's deadline: {sentence}"
    );
    assert!(
        sentence.contains("when the run's deadline came"),
        "{sentence}"
    );
    assert!(sentence.contains("still building"), "{sentence}");
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    assert!(summary.stopped_at_deadline(), "{summary:?}");
    assert_eq!(summary.claim(), None, "{summary:?}");
    let note = summary.limit_note().unwrap();
    assert!(note.contains("run.max_run_hours"), "{note}");
}

#[tokio::test(flavor = "multi_thread")]
async fn d683bfix_a_guess_the_allowance_stopped_inside_the_stage_time_stays_not_run() {
    let root = tree("d683bfix-allow-stage", &[]);
    let s = settings(&[
        ("AGENTD_REPORT_BUDGET_S", "20"),
        ("AGENTD_REPORT_STEP_S", "30"),
        ("AGENTD_REPORT_GUESS_BUILD_S", "2"),
    ]);
    let (r, took) = report_of("d683bfix-allow-stage", &root, BUILDING, &s).await;
    assert_not_test_evidence(&r);
    assert!(took < Duration::from_secs(15), "{took:?}");
    let reason = r.steps[0].not_run_reason().unwrap();
    assert!(reason.contains("after 2 s"), "{reason}");
}
