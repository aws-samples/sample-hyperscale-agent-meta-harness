//! A pytest summary that also counts passed subtests keeps the counts of its tests in the clean-checkout test report.
//!
//! pytest 9 and the pytest-subtests plugin add a category of two words to the summary for the subtests that passed, for example
//! `4 passed, 2 subtests passed in 0.15s`. The reader took the second word for an unknown category and dropped the whole line, so the step
//! said "counts not read" and the report's claim was not written although every command exited 0. pytest 9 prints a failed, skipped or
//! xfailed subtest under the ordinary words, which the reader already counts; the plugin prints `subtests xfailed` and
//! `subtests xpassed`, which leave the line unread. Any other word after `subtests` still leaves the line unread.
//!
//! The parse tests start no process. The step test runs a stand-in `uv` made here, through the module's own `run_steps`.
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

const PYTEST: &str = "uv run --frozen --no-sync python -m pytest -q tests/test_policy.py";

#[test]
fn i1096_a_summary_that_counts_passed_subtests_gives_the_counts_of_its_tests() {
    for (line, want) in [
        ("4 passed, 2 subtests passed in 0.15s", counts(4, 0, 0)),
        ("27 passed, 4 subtests passed in 0.57s", counts(27, 0, 0)),
        (
            "======= 1 failed, 3 passed, 2 subtests passed in 0.10s =======",
            counts(3, 1, 0),
        ),
        // The plugin's own example: the failed subtests are counted under `failed`, as pytest prints them.
        (
            "10 failed, 1 passed, 10 subtests passed in 0.10s",
            counts(1, 10, 0),
        ),
        (
            "4 passed, 1 skipped, 2 subtests passed, 1 warning in 0.20s",
            counts(4, 0, 1),
        ),
        (
            "== 5 passed, 1 subtests passed in 1.02s (0:00:01) ==",
            counts(5, 0, 0),
        ),
    ] {
        let out = format!("....  [100%]\n{line}\n");
        assert_eq!(
            count_in(PYTEST, &out),
            Some(("pytest", want)),
            "summary line: {line}"
        );
    }
}

#[test]
fn i1096_any_other_word_after_subtests_still_leaves_the_summary_unread() {
    for line in [
        "3 passed, 1 subtests failed in 0.10s",
        "3 passed, 2 subtests in 0.10s",
        "3 passed, 2 subtests passed twice in 0.10s",
        "3 passed, 2 subtests skipped in 0.10s",
        "3 passed, 1 subtests xfailed in 0.10s",
    ] {
        let out = format!("{line}\n");
        assert_eq!(count_in(PYTEST, &out), None, "summary line: {line}");
    }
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

/// A stand-in `uv` that prints the summary pytest printed for each test file of the run and exits 0.
fn fake_uv() -> PathBuf {
    let bin = common::scratch("i1096-uv-bin");
    let script = "#!/bin/sh\nfor last; do :; done\ncase \"$last\" in\n  tests/test_policy.py) echo '....  [100%]'; echo '4 passed, 2 subtests passed in 0.15s' ;;\n  tests/test_image.py) echo '27 passed, 4 subtests passed in 0.57s' ;;\n  tests/test_workflow.py) echo '102 passed in 1.20s' ;;\n  *) echo \"no summary for $last\" >&2; exit 2 ;;\nesac\n";
    let path = bin.join("uv");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

fn env_for(bin: &Path) -> RunEnv {
    RunEnv {
        sandbox: None,
        work: common::scratch("i1096-work"),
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
async fn i1096_passing_pytest_steps_with_subtests_keep_their_counts_and_the_claim() {
    let commands = "uv run --frozen --no-sync python -m pytest -q tests/test_policy.py\nenv -u AWS_PROFILE uv run --frozen --no-sync python -m pytest -q tests/test_image.py\nuv run --frozen --no-sync python -m pytest -q tests/test_workflow.py\n";
    let root = tree(
        "i1096-run",
        &[
            (".ham/test-command", commands),
            ("tests/test_policy.py", "def test_a():\n    pass\n"),
            ("tests/test_image.py", "def test_b():\n    pass\n"),
            ("tests/test_workflow.py", "def test_c():\n    pass\n"),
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
        &env_for(&fake_uv()),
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
    assert_eq!(
        got,
        [
            (0, Some(counts(4, 0, 0))),
            (0, Some(counts(27, 0, 0))),
            (0, Some(counts(102, 0, 0))),
        ],
        "{report:?}"
    );
    let s = report.summary();
    assert_eq!(
        s.claim().as_deref(),
        Some("repository tests pass in a clean checkout: 133 of 133"),
        "{s:?}"
    );
}
