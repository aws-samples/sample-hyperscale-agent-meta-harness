//! The clean-checkout report and the test extra of a `pyproject.toml` (issue 1250).
//!
//! A run delivered a Python project whose `pyproject.toml` declares `dependencies = []` and, under `[project.optional-dependencies]`,
//! `test = ["pytest==9.1.1", "mpmath==1.4.1"]`. The report ran the two pytest commands of the run log in a clean checkout without mpmath:
//! `python3 -m pytest -q -x` exited 1 and was counted 0 passed, 1 failed, `python3 -m pytest -q` exited 2 with errors during collection.
//! The commands of the log got an install step only for a `requirements.txt`. Now a tree with no `requirements.txt` whose
//! `pyproject.toml` has an extra named `test`, `tests` or `testing` gets the report's virtual environment with the packages of
//! `[project] dependencies` and of that extra, and the logged commands run in it, the written command as the fallback.
//!
//! pytest's stop under `-x` (maxfail 1) on a module that cannot be imported prints no `Interrupted:` line: it prints the module's
//! `ERROR <path>` line, a `stopping after 1 failures` border and a summary of errors only. Such an output gives no pytest counts now,
//! like the stop without `-x`; the `ERROR` line of a test (`<path>::<test>`) keeps its counts.
//!
//! The plan tests start no process. The outputs are those of real runs of pytest 9.1.1 (the folder of the test module in the
//! `ImportError` line is written `/w`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::report::parse::{OutputScan, count_in};
use agentd::direct::report::plan::{Install, Plan, PlannedStep, plan};
use harness_protocol::direct::{TestCommandSource, TestCounts, TestStepRole};
use std::path::{Path, PathBuf};

const VENV: &str =
    "python3 -m venv --system-site-packages .ham-venv && .ham-venv/bin/python -m pip install -q";
const REQUIREMENTS_INSTALL: &str = "python3 -m venv --system-site-packages .ham-venv && .ham-venv/bin/python -m pip install -q -r requirements.txt";

/// The `pyproject.toml` of the issue's project.
const ISSUE_PYPROJECT: &str = "[project]\nname = \"exact\"\nversion = \"0.1.0\"\ndependencies = []\n\n[project.optional-dependencies]\ntest = [\"pytest==9.1.1\", \"mpmath==1.4.1\"]\n";
const TEST_MODULE: &str =
    "import mpmath\n\n\ndef test_enclosure():\n    assert mpmath.mpf(1) == 1\n";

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

/// `role source command` of every step, in order.
fn lines(root: &Path) -> Vec<String> {
    steps(root)
        .iter()
        .map(|s| {
            let role = match s.role {
                TestStepRole::Setup => "setup",
                TestStepRole::Test => "test",
            };
            let source = match s.source {
                TestCommandSource::TestCommandFile => "file",
                TestCommandSource::LifecycleLog => "log",
                TestCommandSource::GoalCard => "card",
                TestCommandSource::Detected => "detected",
            };
            format!("{role} {source} {}", s.command)
        })
        .collect()
}

fn log(commands: &[&str]) -> String {
    commands
        .iter()
        .map(|c| format!("RUN | {c} | exit 0 | pass 3 fail 0 | ok\n"))
        .collect()
}

/// The issue's tree: the run log with the two pytest commands, the project file and two test modules.
fn with_pyproject(label: &str, pyproject: &str) -> PathBuf {
    tree(
        label,
        &[
            (
                ".ham/lifecycle/LOG.md",
                &log(&["python3 -m pytest -q -x", "python3 -m pytest -q"]),
            ),
            ("pyproject.toml", pyproject),
            ("tests/exact/test_enclosure.py", TEST_MODULE),
            ("tests/exact/test_residual.py", TEST_MODULE),
        ],
    )
}

/// The plan of the issue's tree when its commands run as the log wrote them, with no install step.
const AS_WRITTEN: [&str; 2] = [
    "test log python3 -m pytest -q -x",
    "test log python3 -m pytest -q",
];

fn pytest(passed: u32, failed: u32) -> Option<(&'static str, TestCounts)> {
    Some((
        "pytest",
        TestCounts {
            passed,
            failed,
            skipped: 0,
        },
    ))
}

// ---- the install of the test extra ---------------------------------------------------------------------------------------------------

#[test]
fn i1250_the_test_extra_of_the_issue_is_installed_before_the_logged_pytest_commands() {
    let root = with_pyproject("i1250-issue", ISSUE_PYPROJECT);
    assert_eq!(
        lines(&root),
        [
            format!("setup detected {VENV} pytest==9.1.1 mpmath==1.4.1"),
            "test log .ham-venv/bin/python -m pytest -q -x".to_string(),
            "test log .ham-venv/bin/python -m pytest -q".to_string(),
        ]
    );
    let s = steps(&root);
    assert_eq!(s[0].install, Some(Install::Venv));
    assert_eq!(s[0].fallback, None);
    for (step, written) in s[1..]
        .iter()
        .zip(["python3 -m pytest -q -x", "python3 -m pytest -q"])
    {
        assert_eq!(step.install, Some(Install::Venv), "{step:?}");
        assert_eq!(step.fallback.as_deref(), Some(written), "{step:?}");
        assert!(step.logged.is_some(), "{step:?}");
    }
}

#[test]
fn i1250_the_commands_of_the_goal_card_get_the_install_of_the_test_extra_too() {
    let root = tree(
        "i1250-card",
        &[
            (
                ".ham/lifecycle/GOAL.md",
                "MEASURABLE: the goal is met when every check passes.\n1. `python3 -m pytest -q` -> exit 0\n",
            ),
            ("pyproject.toml", ISSUE_PYPROJECT),
            ("tests/test_enclosure.py", TEST_MODULE),
        ],
    );
    assert_eq!(
        lines(&root),
        [
            format!("setup detected {VENV} pytest==9.1.1 mpmath==1.4.1"),
            "test card .ham-venv/bin/python -m pytest -q".to_string(),
        ]
    );
}

#[test]
fn i1250_the_inline_form_an_extra_named_tests_and_the_dependencies_of_the_project_are_installed() {
    // The extra written as an inline table of `[project]`.
    let inline = with_pyproject(
        "i1250-inline",
        "[project]\nname = \"exact\"\ndependencies = []\noptional-dependencies = {test = [\"mpmath==1.4.1\"], docs = [\"sphinx\"]}\n",
    );
    assert_eq!(
        lines(&inline)[0],
        format!("setup detected {VENV} mpmath==1.4.1")
    );
    // An extra named `tests` over several lines, with the packages of `[project] dependencies` first; a requirement with a character the
    // shell reads is quoted.
    let tests = with_pyproject(
        "i1250-tests",
        "[project]\nname = \"exact\"\ndependencies = [\"numpy>=2\"]\n\n[project.optional-dependencies]\ndev = [\"ruff\"]\ntests = [\n    \"pytest\",\n    \"mpmath==1.4.1\",  # exact arithmetic\n]\n",
    );
    assert_eq!(
        lines(&tests)[0],
        format!("setup detected {VENV} 'numpy>=2' pytest mpmath==1.4.1")
    );
    // An extra named `testing`, written with a dotted key.
    let dotted = with_pyproject(
        "i1250-dotted",
        "[project]\nname = \"exact\"\noptional-dependencies.testing = [\"mpmath\"]\n",
    );
    assert_eq!(lines(&dotted)[0], format!("setup detected {VENV} mpmath"));
    // The project itself with one of its extras is left out of the list: the project is not built.
    let own = with_pyproject(
        "i1250-own",
        "[project]\nname = \"exact\"\n\n[project.optional-dependencies]\ntest = [\"exact[fast]\", \"mpmath==1.4.1\"]\nfast = [\"gmpy2\"]\n",
    );
    assert_eq!(
        lines(&own)[0],
        format!("setup detected {VENV} mpmath==1.4.1")
    );
}

#[test]
fn i1250_no_install_step_for_image_packages_only_or_a_requirement_the_report_does_not_take() {
    for (label, pyproject) in [
        // Every package is one the image carries.
        (
            "i1250-image",
            "[project]\nname = \"exact\"\ndependencies = []\n\n[project.optional-dependencies]\ntest = [\"pytest==9.1.1\", \"pluggy\"]\n",
        ),
        // A requirement that starts with `-` is an option of pip.
        (
            "i1250-option",
            "[project]\nname = \"exact\"\n\n[project.optional-dependencies]\ntest = [\"-e .\", \"mpmath==1.4.1\"]\n",
        ),
        // A requirement from a URL.
        (
            "i1250-url",
            "[project]\nname = \"exact\"\n\n[project.optional-dependencies]\ntest = [\"mpmath @ https://example.invalid/mpmath.whl\"]\n",
        ),
        // A control character in a requirement.
        (
            "i1250-control",
            "[project]\nname = \"exact\"\n\n[project.optional-dependencies]\ntest = [\"mpmath==1.4.1\t\"]\n",
        ),
        // An array the reading cannot follow: it never closes.
        (
            "i1250-open",
            "[project]\nname = \"exact\"\n\n[project.optional-dependencies]\ntest = [\"mpmath==1.4.1\",\n",
        ),
        // No extra of those names: only the extra of the tests is installed.
        (
            "i1250-dev",
            "[project]\nname = \"exact\"\ndependencies = [\"mpmath\"]\n\n[project.optional-dependencies]\ndev = [\"ruff\"]\n",
        ),
    ] {
        assert_eq!(
            lines(&with_pyproject(label, pyproject)),
            AS_WRITTEN,
            "{label}"
        );
    }
    // A step longer than a command of the report may be.
    let many: Vec<String> = (0..200)
        .map(|n| format!("\"package-number-{n}\""))
        .collect();
    let long = with_pyproject(
        "i1250-long",
        &format!(
            "[project]\nname = \"exact\"\n\n[project.optional-dependencies]\ntest = [{}]\n",
            many.join(", ")
        ),
    );
    assert_eq!(lines(&long), AS_WRITTEN);
}

#[test]
fn i1250_a_tree_with_a_requirements_txt_keeps_the_install_of_that_file() {
    let root = tree(
        "i1250-requirements",
        &[
            (
                ".ham/lifecycle/LOG.md",
                &log(&["python3 -m pytest -q -x", "python3 -m pytest -q"]),
            ),
            ("pyproject.toml", ISSUE_PYPROJECT),
            ("requirements.txt", "mpmath==1.4.1\n"),
        ],
    );
    assert_eq!(
        lines(&root),
        [
            format!("setup detected {REQUIREMENTS_INSTALL}"),
            "test log .ham-venv/bin/python -m pytest -q -x".to_string(),
            "test log .ham-venv/bin/python -m pytest -q".to_string(),
        ]
    );
}

// ---- a pytest stop during collection under -x ------------------------------------------------------------------------------------------

/// The output of `python3 -m pytest -q -x` (pytest 9.1.1, exit 1) for two test modules that import a module the checkout does not have,
/// as printed (the folder of the module in the `ImportError` line is written `/w`).
const MAXFAIL_COLLECTION_STOP: &str = r#"
==================================== ERRORS ====================================
________________ ERROR collecting tests/exact/test_enclosure.py ________________
ImportError while importing test module '/w/tests/exact/test_enclosure.py'.
Hint: make sure your test modules/packages have valid Python names.
Traceback:
/usr/lib64/python3.12/importlib/__init__.py:90: in import_module
    return _bootstrap._gcd_import(name[level:], package, level)
           ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
tests/exact/test_enclosure.py:1: in <module>
    import mpmath
E   ModuleNotFoundError: No module named 'mpmath'
=========================== short test summary info ============================
ERROR tests/exact/test_enclosure.py
!!!!!!!!!!!!!!!!!!!!!!!!!! stopping after 1 failures !!!!!!!!!!!!!!!!!!!!!!!!!!!
1 error in 0.02s
"#;

/// The output of `python3 -m pytest -q -x` (pytest 9.1.1, exit 1) for a test whose fixture failed: an error of a test that ran.
const MAXFAIL_SETUP_ERROR: &str = r#"E
==================================== ERRORS ====================================
___________________________ ERROR at setup of test_a ___________________________

    @pytest.fixture
    def db():
>       raise RuntimeError("no database")
E       RuntimeError: no database

tests/test_setup.py:5: RuntimeError
=========================== short test summary info ============================
ERROR tests/test_setup.py::test_a - RuntimeError: no database
!!!!!!!!!!!!!!!!!!!!!!!!!! stopping after 1 failures !!!!!!!!!!!!!!!!!!!!!!!!!!!
1 error in 0.01s
"#;

#[test]
fn i1250_a_stop_during_collection_under_maxfail_gives_no_pytest_counts() {
    let command = "python3 -m pytest -q -x";
    assert_eq!(count_in(command, MAXFAIL_COLLECTION_STOP), None);
    let mut scan = OutputScan::new(4096);
    for chunk in MAXFAIL_COLLECTION_STOP.as_bytes().chunks(7) {
        scan.feed(chunk);
    }
    let out = scan.finish(command);
    assert_eq!(out.counts, None);
    assert!(
        out.tail.contains("ERROR tests/exact/test_enclosure.py\n"),
        "{}",
        out.tail
    );
    // The ERROR line with the module's error after it, as pytest writes it on a wider terminal.
    let with_message = MAXFAIL_COLLECTION_STOP.replace(
        "ERROR tests/exact/test_enclosure.py\n",
        "ERROR tests/exact/test_enclosure.py - ModuleNotFoundError: No module named 'mpmath'\n",
    );
    assert_eq!(count_in(command, &with_message), None);
    // The same with the colours a terminal gets.
    let coloured = MAXFAIL_COLLECTION_STOP.replace("1 error in", "\u{1b}[31m1 error\u{1b}[0m in");
    assert_eq!(count_in(command, &coloured), None);
}

#[test]
fn i1250_an_error_of_a_test_and_other_outputs_keep_their_counts() {
    let command = "python3 -m pytest -q -x";
    // The error of a test that ran: its ERROR line names the test (`::`).
    assert_eq!(count_in(command, MAXFAIL_SETUP_ERROR), pytest(0, 1));
    // The same output with the ERROR line of a test in place of the module's.
    let test_error = MAXFAIL_COLLECTION_STOP.replace(
        "ERROR tests/exact/test_enclosure.py\n",
        "ERROR tests/exact/test_enclosure.py::test_enclosure - ModuleNotFoundError: No module named 'mpmath'\n",
    );
    assert_eq!(count_in(command, &test_error), pytest(0, 1));
    // A summary of errors with no ERROR line, or fewer ERROR lines than errors, counts as before.
    assert_eq!(
        count_in(
            command,
            "E   ModuleNotFoundError: No module named 'fastapi'\n1 error in 0.05s\n"
        ),
        pytest(0, 1)
    );
    let fewer = MAXFAIL_COLLECTION_STOP.replace("1 error in 0.02s", "2 errors in 0.02s");
    assert_eq!(count_in(command, &fewer), pytest(0, 2));
    // Tests that ran beside the error are counted.
    let ran = MAXFAIL_COLLECTION_STOP.replace("1 error in 0.02s", "3 passed, 1 error in 0.02s");
    assert_eq!(count_in(command, &ran), pytest(3, 1));
    // A later run in the same output that collected its tests gives its counts.
    let twice = format!("{MAXFAIL_COLLECTION_STOP}===== 3 passed in 0.50s =====\n");
    assert_eq!(count_in("sh run.sh", &twice), pytest(3, 0));
}

/// The output of `python3 -m pytest -q -x -rN` (pytest 9.1.1, exit 1): a test whose fixture printed `ERROR db` and failed, with no short
/// test summary. The printed line is no line of the short summary, so it names no module (review of issue 1250).
const CAPTURED_ERROR_LINE: &str = r#"E
==================================== ERRORS ====================================
___________________________ ERROR at setup of test_a ___________________________

    @pytest.fixture
    def db():
        print("ERROR db")
>       raise RuntimeError("no database")
E       RuntimeError: no database

tests/test_setup.py:6: RuntimeError
---------------------------- Captured stdout setup -----------------------------
ERROR db
!!!!!!!!!!!!!!!!!!!!!!!!!! stopping after 1 failures !!!!!!!!!!!!!!!!!!!!!!!!!!!
1 error in 0.01s
"#;

#[test]
fn i1250_an_error_line_outside_the_short_test_summary_names_no_module() {
    let command = "python3 -m pytest -q -x -rN";
    assert_eq!(count_in(command, CAPTURED_ERROR_LINE), pytest(0, 1));
    let mut scan = OutputScan::new(4096);
    scan.feed(CAPTURED_ERROR_LINE.as_bytes());
    assert_eq!(scan.finish(command).counts, pytest(0, 1));
    // The short test summary of an earlier run in the same output ends at its summary line: it does not reach the printed line of a later run.
    let twice = format!(
        "=========================== short test summary info ============================\nFAILED tests/test_a.py::test_a - assert 1 == 2\n1 failed, 2 passed in 0.03s\n{CAPTURED_ERROR_LINE}"
    );
    assert_eq!(count_in("sh run.sh", &twice), pytest(0, 1));
    // A line that starts with `ERROR` above the short test summary of a stop during collection is no line of that summary.
    let printed = MAXFAIL_COLLECTION_STOP.replace(
        "E   ModuleNotFoundError: No module named 'mpmath'\n",
        "E   ModuleNotFoundError: No module named 'mpmath'\nERROR db\n",
    );
    assert_eq!(count_in("python3 -m pytest -q -x", &printed), None);
}
