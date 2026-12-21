//! A step that runs several unittest commands counts every runner summary of its output in the clean-checkout test report.
//!
//! A real step chained four commands with `&&`: three unittest runs and a script that printed a verdict of its own. The reader kept only
//! the last `Ran N tests` summary (14 passed), so the step's counts left out the 64 tests of the first two runs and the one skipped test.
//! The unittest reader now adds every summary of the stream, as the readers of cargo, Maven and gotestsum already do.
//!
//! The parse tests start no process. The step test runs a stand-in `python3` made here, through the module's own `run_steps`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::report::parse::count_in;
use agentd::direct::report::plan::{Plan, PlannedStep, plan};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::RunEnv;
use agentd::direct::report::{Settings, run_steps};
use agentd::events::EventRecorder;
use harness_protocol::direct::{TestCounts, TestReport, TestReportStatus, TestStepRole};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn counts(p: u32, f: u32, s: u32) -> TestCounts {
    TestCounts {
        passed: p,
        failed: f,
        skipped: s,
    }
}

/// The step's line: three unittest runs and a script with a verdict of its own, in a folder of the repository.
const LINE: &str = "cd tools/routing && python3 -B -m unittest discover -s tests -p test_guard.py && python3 -B tests/test_cmdparse.py && python3 -B -m unittest discover -s tests -p test_devroute.py && python3 -B -m unittest discover -s temp -p 'test_temp_*.py'";

/// What the four commands printed, in order.
const OUTPUT: &str = "....................................................\n----------------------------------------------------------------------\nRan 52 tests in 0.234s\n\nOK\n121/121 verdict cases passed; transport cases failed: 0\n............s\n----------------------------------------------------------------------\nRan 12 tests in 0.108s\n\nOK (skipped=1)\n..............\n----------------------------------------------------------------------\nRan 14 tests in 0.157s\n\nOK\n";

#[test]
fn i1113_every_unittest_summary_of_a_step_is_counted() {
    assert_eq!(count_in(LINE, OUTPUT), Some(("unittest", counts(77, 0, 1))));
}

#[test]
fn i1113_failed_and_passing_unittest_summaries_add_up() {
    let out = "Ran 5 tests in 0.010s\n\nFAILED (failures=1, errors=1)\nRan 3 tests in 0.004s\n\nOK (skipped=1)\n";
    assert_eq!(
        count_in("python3 -m unittest a && python3 -m unittest b", out),
        Some(("unittest", counts(5, 2, 1)))
    );
    // A `Ran` line whose run printed no result line counts nothing; the next run is counted alone.
    let out =
        "Ran 9 tests in 0.010s\nTraceback (most recent call last):\nRan 2 tests in 0.004s\n\nOK\n";
    assert_eq!(
        count_in("python3 -m unittest", out),
        Some(("unittest", counts(2, 0, 0)))
    );
}

/// What did not change: one run gives its own counts.
#[test]
fn i1113_one_unittest_summary_keeps_its_counts() {
    assert_eq!(
        count_in(
            "python3 -m unittest discover",
            "Ran 4 tests in 0.002s\n\nOK (skipped=2)\n"
        ),
        Some(("unittest", counts(2, 0, 2)))
    );
}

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

/// A stand-in `python3` that prints what the command of each test file printed and exits 0.
fn fake_python() -> PathBuf {
    let bin = common::scratch("i1113-python-bin");
    let script = "#!/bin/sh\ncase \"$*\" in\n  *test_guard.py*) printf '%s\\n' '....' '------' 'Ran 52 tests in 0.234s' '' 'OK' ;;\n  *test_cmdparse.py*) echo '121/121 verdict cases passed; transport cases failed: 0' ;;\n  *test_devroute.py*) printf '%s\\n' '...s' '------' 'Ran 12 tests in 0.108s' '' 'OK (skipped=1)' ;;\n  *test_temp_*) printf '%s\\n' '....' '------' 'Ran 14 tests in 0.157s' '' 'OK' ;;\n  *) echo \"unexpected: $*\" >&2; exit 9 ;;\nesac\n";
    let path = bin.join("python3");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

fn env_for(bin: &Path) -> RunEnv {
    RunEnv {
        sandbox: None,
        work: common::scratch("i1113-work"),
        run_as: None,
        path: vec![
            bin.to_path_buf(),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
        ],
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1113_a_step_of_several_unittest_runs_counts_them_all_and_its_skipped_test() {
    let commands = format!("{LINE}\n");
    let root = tree(
        "i1113-run",
        &[
            (".ham/test-command", commands.as_str()),
            ("tools/routing/tests/test_guard.py", "import unittest\n"),
            ("tools/routing/tests/test_cmdparse.py", "print('x')\n"),
            ("tools/routing/tests/test_devroute.py", "import unittest\n"),
            ("tools/routing/temp/test_temp_paths.py", "import unittest\n"),
        ],
    );
    let planned = steps(&root);
    let settings = Settings {
        enabled: true,
        budget: Duration::from_secs(60),
        step: Duration::from_secs(30),
        tail: 4096,
        guess_workspace: true,
        guess_build: None,
    };
    let progress = Progress::new(EventRecorder::new("R1", "direct"));
    let (done, status, reason) = run_steps(
        &env_for(&fake_python()),
        &planned,
        &root,
        &settings,
        Instant::now(),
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
    assert_eq!(report.status, TestReportStatus::Ran, "{report:?}");
    let got: Vec<(i32, Option<TestCounts>)> = report
        .steps
        .iter()
        .filter(|s| s.role == TestStepRole::Test)
        .map(|s| (s.exit_code.unwrap(), s.counts))
        .collect();
    assert_eq!(got, [(0, Some(counts(77, 0, 1)))], "{report:?}");
    let s = report.summary();
    assert_eq!(
        s.claim().as_deref(),
        Some("repository tests pass in a clean checkout: 77 of 77"),
        "{s:?}"
    );
    // The step's line in EVIDENCE.md names the skipped test.
    assert!(
        s.details.contains(&format!(
            "`{LINE}`: exit 0, 77 passed, 0 failed, 1 skipped."
        )),
        "{:?}",
        s.details
    );
}

/// unittest's `expected failures=` is no count of failed tests: an OK run with an expected failure keeps no failed test, and a FAILED run
/// counts only its `failures=` and `errors=`.
#[test]
fn i1113_expected_failures_are_not_counted_as_failed() {
    let out = "Ran 3 tests in 0.010s\n\nOK (expected failures=1)\n";
    assert_eq!(
        count_in("python3 -m unittest", out),
        Some(("unittest", counts(3, 0, 0)))
    );
    let out = "Ran 4 tests in 0.010s\n\nFAILED (failures=1, expected failures=2)\n";
    assert_eq!(
        count_in("python3 -m unittest", out),
        Some(("unittest", counts(3, 1, 0)))
    );
}
