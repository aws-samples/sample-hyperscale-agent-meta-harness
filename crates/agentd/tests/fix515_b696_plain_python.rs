//! A plain Python layout comes with the install step its tree needs, or its tests are not run.
//! The report finds the test files of a tree with no pytest settings since 5.15. A tree whose `requirements.txt` does not name pytest then got
//! a test step with no install step, so the clean checkout ran the tests without the project's packages, where 5.14 made no report for the same
//! tree. And unittest files at the root and in `tests/` were discovered in the folder only. Now:
//!
//! - a `requirements.txt` is installed into the report's own virtual environment, and the tests run in it;
//! - a tree whose packages are named by a file the report has no install step for is not run, and the reason says so in the card's one sentence;
//! - the test command is one that finds every test file the plan found.
//!
//! Nothing here starts a process; `b825_install_step.rs` runs the steps of such a tree with a stand-in `python3`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::report::plan::{Plan, PlannedStep, plan};
use harness_protocol::direct::{
    TestCommandSource, TestReport, TestReportStatus, TestStepRole, banned_claim_word,
};
use std::path::{Path, PathBuf};

const VENV_INSTALL: &str = "python3 -m venv --system-site-packages .ham-venv && .ham-venv/bin/python -m pip install -q -r requirements.txt";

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

const APP: &str = "from flask import Flask\n\napp = Flask(__name__)\n";
const PYTEST_FILE: &str = "from app import app\n\n\ndef test_index():\n    assert app.test_client().get('/').status_code == 404\n";
const UNITTEST_FILE: &str = "import unittest\n\nfrom app import app\n\n\nclass IndexTest(unittest.TestCase):\n    def test_index(self):\n        self.assertEqual(app.test_client().get('/').status_code, 404)\n";
const PLAIN_UNITTEST: &str = "import unittest\n\n\nclass T(unittest.TestCase):\n    def test_x(self):\n        self.assertTrue(True)\n";

#[test]
fn fix515_b696_a_plain_python_tree_with_requirements_installs_them_before_its_tests() {
    let pytest = tree(
        "fix515-req-pytest",
        &[
            ("requirements.txt", "flask==3.0.3\n"),
            ("app.py", APP),
            ("tests/test_app.py", PYTEST_FILE),
        ],
    );
    assert_eq!(
        lines(&pytest),
        [
            format!("setup detected {VENV_INSTALL}"),
            "test detected .ham-venv/bin/python -m pytest -q".to_string()
        ]
    );
    let unittest = tree(
        "fix515-req-unittest",
        &[
            ("requirements.txt", "flask==3.0.3\n"),
            ("app.py", APP),
            ("tests/test_app.py", UNITTEST_FILE),
        ],
    );
    assert_eq!(
        lines(&unittest),
        [
            format!("setup detected {VENV_INSTALL}"),
            "test detected .ham-venv/bin/python -m unittest discover -s tests -v".to_string()
        ]
    );
}

fn no_command(root: &Path) -> String {
    match plan(root) {
        Plan::NoCommand(why) => why,
        Plan::Steps(s) => panic!("a plan: {s:?}"),
    }
}

#[test]
fn fix515_b696_a_plain_python_tree_whose_packages_the_report_does_not_install_is_not_run_and_says_why()
 {
    for (manifest, text) in [
        (
            "pyproject.toml",
            "[project]\nname = \"app\"\ndependencies = [\n    \"flask>=3\", # the web framework\n]\n",
        ),
        ("pyproject.toml", "project.dependencies = [\"flask\"]\n"),
        (
            "pyproject.toml",
            "[tool.poetry.dependencies]\npython = \"^3.12\"\nflask = \"^3.0\"\n",
        ),
        ("Pipfile", "[packages]\nflask = \"*\"\n"),
        (
            "setup.py",
            "from setuptools import setup\n\nsetup(name=\"app\", install_requires=[\"flask\"])\n",
        ),
        ("setup.cfg", "[options]\ninstall_requires =\n    flask\n"),
    ] {
        let root = tree(
            "fix515-uninstalled",
            &[
                (manifest, text),
                ("app.py", APP),
                ("tests/test_app.py", PYTEST_FILE),
            ],
        );
        let why = no_command(&root);
        assert_eq!(
            why,
            format!(
                "it found Python test files (tests/test_app.py), and {manifest} names packages that the report does not install (it installs only the packages of requirements.txt); a .ham/test-command file in the repository, or a file sent with --test-command, names the install and test commands"
            ),
            "{manifest}: {text}"
        );
        // The card's sentence says it in one sentence.
        let report = TestReport::without_steps(
            "R1",
            &"a".repeat(40),
            TestReportStatus::NoCommand,
            Some(why.clone()),
        );
        report.validate("R1", &"a".repeat(40)).unwrap();
        let sentence = report.summary().sentence();
        assert_eq!(
            sentence,
            format!("The clean-checkout test report did not run the tests: {why}.")
        );
        assert_eq!(banned_claim_word(&sentence), None);
    }
}

#[test]
fn fix515_b696_a_settings_file_that_names_no_package_leaves_the_plain_layout_as_it_was() {
    for (manifest, text) in [
        ("pyproject.toml", "[tool.ruff]\nline-length = 100\n"),
        (
            "pyproject.toml",
            "[project]\nname = \"app\"\ndependencies = []\n",
        ),
        (
            "pyproject.toml",
            "[tool.poetry.dependencies]\npython = \"^3.12\"\n",
        ),
        ("Pipfile", "[dev-packages]\n\n[packages]\n"),
        ("setup.cfg", "[flake8]\nmax-line-length = 100\n"),
    ] {
        let root = tree(
            "fix515-settings-only",
            &[
                (manifest, text),
                ("tests/test_calc.py", "def test_a():\n    pass\n"),
            ],
        );
        assert_eq!(
            lines(&root),
            ["test detected python3 -m pytest -q"],
            "{manifest}: {text}"
        );
    }
    // A setup file that names no package: an empty list, the word in a comment, an empty value.
    for (manifest, text) in [
        (
            "setup.py",
            "from setuptools import setup\n\nsetup(name=\"app\", install_requires=[])\n",
        ),
        (
            "setup.py",
            "from setuptools import setup\n\n# no install_requires: the standard library is enough\nsetup(name=\"app\")\n",
        ),
        (
            "setup.py",
            "\"\"\"The packages would go in install_requires. There are none.\"\"\"\nfrom setuptools import setup\n\nsetup(name=\"app\")\n",
        ),
        (
            "setup.cfg",
            "[options]\ninstall_requires =\n\n[flake8]\nmax-line-length = 100\n",
        ),
        (
            "setup.cfg",
            "[options]\ninstall_requires =\n    # none yet\npackages = find:\n",
        ),
    ] {
        let root = tree(
            "fix515-setup-names-none",
            &[
                (manifest, text),
                ("tests/test_calc.py", "def test_a():\n    pass\n"),
            ],
        );
        assert_eq!(
            lines(&root),
            ["test detected python3 -m pytest -q"],
            "{manifest}: {text}"
        );
    }
    // A setup file whose packages are named where the reading does not follow (a variable), or on the line of the key: not run.
    for (manifest, text) in [
        (
            "setup.py",
            "from setuptools import setup\n\nREQUIRED = open(\"deps.txt\").read().split()\nsetup(name=\"app\", install_requires=REQUIRED)\n",
        ),
        ("setup.cfg", "[options]\ninstall_requires = flask\n"),
    ] {
        let root = tree(
            "fix515-setup-names-some",
            &[
                (manifest, text),
                ("tests/test_calc.py", "def test_a():\n    pass\n"),
            ],
        );
        assert!(
            no_command(&root).contains(&format!("{manifest} names packages")),
            "{manifest}: {text}"
        );
    }
    // An array of arrays before the packages (a line that starts with a bracket is no table header while an array is open).
    let nested = tree(
        "fix515-nested-array",
        &[
            (
                "pyproject.toml",
                "[project]\nmatrix = [\n    [\"a\", \"b\"],\n]\ndependencies = [\"flask\"]\n",
            ),
            ("tests/test_calc.py", "def test_a():\n    pass\n"),
        ],
    );
    assert!(no_command(&nested).contains("pyproject.toml names packages"));
    // An array of another key that never closes swallows the rest of the file: nothing after it is read, and the tests run.
    let open_other = tree(
        "fix515-open-other-array",
        &[
            ("pyproject.toml", "[project]\nkeywords = [\n    \"calc\n"),
            ("tests/test_calc.py", "def test_a():\n    pass\n"),
        ],
    );
    assert_eq!(lines(&open_other), ["test detected python3 -m pytest -q"]);
    // A pyproject.toml whose array never closes is not one the report is sure of: the tests are not run.
    let open = tree(
        "fix515-open-array",
        &[
            (
                "pyproject.toml",
                "[project]\ndependencies = [\n    \"flask\n",
            ),
            ("tests/test_calc.py", "def test_a():\n    pass\n"),
        ],
    );
    assert!(
        no_command(&open)
            .contains("pyproject.toml names packages that the report does not install")
    );
    // Several test files: the reason names the first and counts the others.
    let several = tree(
        "fix515-several",
        &[
            ("Pipfile", "[packages]\nflask = \"*\"\n"),
            ("test_a.py", "def test_a():\n    pass\n"),
            ("tests/test_b.py", "def test_b():\n    pass\n"),
            ("tests/test_c.py", "def test_c():\n    pass\n"),
        ],
    );
    assert!(
        no_command(&several).starts_with(
            "it found Python test files (test_a.py and 2 more), and Pipfile names packages"
        ),
        "{}",
        no_command(&several)
    );
    // No test file: nothing was found, so the reason is the list of what the report looked for.
    let no_tests = tree(
        "fix515-no-tests",
        &[
            ("pyproject.toml", "[project]\ndependencies = [\"flask\"]\n"),
            ("app.py", APP),
        ],
    );
    assert!(
        no_command(&no_tests).starts_with(harness_protocol::direct::NO_COMMAND_LOOKED_FOR),
        "{}",
        no_command(&no_tests)
    );
    // With a requirements.txt beside it the report has its install step, and the tests run.
    let both = tree(
        "fix515-both",
        &[
            ("pyproject.toml", "[project]\ndependencies = [\"flask\"]\n"),
            ("requirements.txt", "flask==3.0.3\n"),
            ("tests/test_calc.py", "def test_a():\n    pass\n"),
        ],
    );
    assert_eq!(lines(&both).len(), 2);
    // Another ecosystem of the tree still gets its steps, and the Python files stay out of the plan.
    let mixed = tree(
        "fix515-mixed",
        &[
            ("pyproject.toml", "[project]\ndependencies = [\"flask\"]\n"),
            ("tests/test_calc.py", "def test_a():\n    pass\n"),
            ("go.mod", "module x\n"),
        ],
    );
    assert_eq!(lines(&mixed), ["test detected go test -v ./..."]);
}

#[test]
fn fix515_b696_unittest_files_in_more_than_one_place_are_all_run() {
    // The root and a folder that is no package: one unittest discovery starts in one of them, so each gets its own, as a step of its own.
    // The files stay with the runner they were written for: pytest would import two files of one name as one module and stop.
    let split = tree(
        "fix515-split",
        &[
            ("calc.py", "def add(a, b):\n    return a + b\n"),
            ("test_common.py", PLAIN_UNITTEST),
            ("tests/test_common.py", PLAIN_UNITTEST),
        ],
    );
    assert_eq!(
        lines(&split),
        [
            "test detected python3 -m unittest discover -v",
            "test detected python3 -m unittest discover -s tests -v"
        ]
    );
    // Two folders that are no packages.
    let two = tree(
        "fix515-two-folders",
        &[
            ("tests/test_a.py", PLAIN_UNITTEST),
            ("test/test_b.py", PLAIN_UNITTEST),
        ],
    );
    assert_eq!(
        lines(&two),
        [
            "test detected python3 -m unittest discover -s tests -v",
            "test detected python3 -m unittest discover -s test -v"
        ]
    );
    // With a requirements.txt every discovery runs in the environment that holds its packages.
    let split_req = tree(
        "fix515-split-req",
        &[
            ("requirements.txt", "flask==3.0.3\n"),
            ("test_root.py", PLAIN_UNITTEST),
            ("tests/test_more.py", PLAIN_UNITTEST),
        ],
    );
    assert_eq!(
        lines(&split_req),
        [
            format!("setup detected {VENV_INSTALL}"),
            "test detected .ham-venv/bin/python -m unittest discover -v".to_string(),
            "test detected .ham-venv/bin/python -m unittest discover -s tests -v".to_string(),
        ]
    );
    // A file the default pattern of unittest discovery (`test*.py`) does not find.
    let named = tree(
        "fix515-suffix-name",
        &[("tests/calc_test.py", PLAIN_UNITTEST)],
    );
    assert_eq!(lines(&named), ["test detected python3 -m pytest -q"]);
    // The root and a folder that is a package: one discovery from the root finds both.
    let package = tree(
        "fix515-root-and-package",
        &[
            ("test_root.py", PLAIN_UNITTEST),
            ("tests/__init__.py", ""),
            ("tests/test_more.py", PLAIN_UNITTEST),
        ],
    );
    assert_eq!(
        lines(&package),
        ["test detected python3 -m unittest discover -v"]
    );
    // Files at the root only.
    let root_only = tree("fix515-root-only", &[("test_root.py", PLAIN_UNITTEST)]);
    assert_eq!(
        lines(&root_only),
        ["test detected python3 -m unittest discover -v"]
    );
}

// ---- other files that name the packages of a plain Python tree (re-review of the 5.15 integration head, finding N1) --------------------------

/// A plain tree (`app.py` imports flask, `tests/test_app.py`, no pytest settings and no `requirements.txt`) whose packages `file` names: the
/// tests are found and not run, and the reason and the card's one sentence name the file.
fn fix515b_assert_not_run(label: &str, file: &str, text: &str) {
    let root = tree(
        label,
        &[
            (file, text),
            ("app.py", APP),
            ("tests/test_app.py", PYTEST_FILE),
        ],
    );
    let why = no_command(&root);
    assert_eq!(
        why,
        format!(
            "it found Python test files (tests/test_app.py), and {file} names packages that the report does not install (it installs only the packages of requirements.txt); a .ham/test-command file in the repository, or a file sent with --test-command, names the install and test commands"
        ),
        "{file}: {text}"
    );
    let report = TestReport::without_steps(
        "R1",
        &"a".repeat(40),
        TestReportStatus::NoCommand,
        Some(why.clone()),
    );
    report.validate("R1", &"a".repeat(40)).unwrap();
    let sentence = report.summary().sentence();
    assert_eq!(
        sentence,
        format!("The clean-checkout test report did not run the tests: {why}.")
    );
    assert_eq!(banned_claim_word(&sentence), None);
}

#[test]
fn fix515b_requirements_dev_txt_names_packages_the_report_does_not_install() {
    fix515b_assert_not_run("fix515b-req-dev", "requirements-dev.txt", "flask==3.0.3\n");
}

#[test]
fn fix515b_dev_requirements_txt_names_packages_the_report_does_not_install() {
    fix515b_assert_not_run(
        "fix515b-dev-req",
        "dev-requirements.txt",
        "pytest\nflask==3.0.3\n",
    );
}

#[test]
fn fix515b_test_requirements_txt_names_packages_the_report_does_not_install() {
    fix515b_assert_not_run(
        "fix515b-test-req",
        "test-requirements.txt",
        "pytest\nflask==3.0.3\n",
    );
}

#[test]
fn fix515b_requirements_test_txt_names_packages_the_report_does_not_install() {
    fix515b_assert_not_run(
        "fix515b-req-test",
        "requirements-test.txt",
        "# what the tests need\npytest\nflask==3.0.3\n",
    );
}

#[test]
fn fix515b_a_file_in_the_requirements_folder_names_packages_the_report_does_not_install() {
    fix515b_assert_not_run(
        "fix515b-folder-dev",
        "requirements/dev.txt",
        "pytest\nflask==3.0.3\n",
    );
    fix515b_assert_not_run(
        "fix515b-folder-test",
        "requirements/test.txt",
        "pytest\nflask==3.0.3\n",
    );
    // Several files in the folder: the reason names the first by name that names a package. A line that points at another file counts.
    let several = tree(
        "fix515b-folder-several",
        &[
            ("requirements/base.txt", "# the packages of the app\n"),
            ("requirements/dev.txt", "-r base.txt\n"),
            ("requirements/prod.txt", "flask==3.0.3\n"),
            ("app.py", APP),
            ("tests/test_app.py", PYTEST_FILE),
        ],
    );
    assert!(
        no_command(&several)
            .contains(", and requirements/dev.txt names packages that the report does not install"),
        "{}",
        no_command(&several)
    );
}

#[test]
fn fix515b_pipfile_dev_packages_name_packages_the_report_does_not_install() {
    fix515b_assert_not_run(
        "fix515b-pipfile-dev",
        "Pipfile",
        "[packages]\n\n[dev-packages]\npytest = \"*\"\nflask = \"*\"\n",
    );
}

// The groups of a `pyproject.toml`. None of these trees names a package under `[project]` `dependencies` or `[tool.poetry.dependencies]`.

#[test]
fn fix515b_pyproject_optional_dependencies_name_packages_the_report_does_not_install() {
    for text in [
        "[project]\nname = \"app\"\n\n[project.optional-dependencies]\ndev = [\n    \"flask>=3\", # the web framework\n]\n",
        "[project]\nname = \"app\"\noptional-dependencies = { dev = [\"flask\"] }\n",
    ] {
        fix515b_assert_not_run("fix515b-pyproject-extras", "pyproject.toml", text);
    }
}

#[test]
fn fix515b_pyproject_dependency_groups_name_packages_the_report_does_not_install() {
    fix515b_assert_not_run(
        "fix515b-pyproject-groups",
        "pyproject.toml",
        "[project]\nname = \"app\"\ndependencies = []\n\n[dependency-groups]\ntest = [\"flask\"]\n",
    );
}

#[test]
fn fix515b_pyproject_poetry_groups_name_packages_the_report_does_not_install() {
    fix515b_assert_not_run(
        "fix515b-pyproject-poetry",
        "pyproject.toml",
        "[tool.poetry.dependencies]\npython = \"^3.12\"\n\n[tool.poetry.group.dev.dependencies]\nflask = \"^3.0\"\n",
    );
}

/// With a `requirements.txt` beside any of these files the report has its install step, and the tests run in its environment.
#[test]
fn fix515b_a_requirements_txt_beside_these_files_is_installed_and_the_tests_run() {
    for (file, text) in [
        ("requirements-dev.txt", "httpx\n"),
        ("dev-requirements.txt", "httpx\n"),
        ("test-requirements.txt", "httpx\n"),
        ("requirements-test.txt", "httpx\n"),
        ("requirements/dev.txt", "httpx\n"),
        ("Pipfile", "[dev-packages]\nhttpx = \"*\"\n"),
        ("pyproject.toml", "[dependency-groups]\ndev = [\"httpx\"]\n"),
    ] {
        let root = tree(
            "fix515b-beside",
            &[
                ("requirements.txt", "flask==3.0.3\n"),
                (file, text),
                ("app.py", APP),
                ("tests/test_app.py", PYTEST_FILE),
            ],
        );
        assert_eq!(
            lines(&root),
            [
                format!("setup detected {VENV_INSTALL}"),
                "test detected .ham-venv/bin/python -m pytest -q".to_string()
            ],
            "{file}: {text}"
        );
    }
}

/// A file of these names that names no package, and a file that is none of them, leave the plain layout as it was.
#[test]
fn fix515b_a_file_that_names_no_package_leaves_the_plain_layout_as_it_was() {
    for (file, text) in [
        ("requirements-dev.txt", "# none yet\n\n"),
        ("requirements/dev.txt", ""),
        (
            "Pipfile",
            "[dev-packages]\n\n[packages]\n\n[requires]\npython_version = \"3.12\"\n",
        ),
        (
            "pyproject.toml",
            "[project]\nname = \"app\"\n\n[project.optional-dependencies]\ndev = []\n",
        ),
        ("pyproject.toml", "[dependency-groups]\ndev = []\n"),
        (
            "pyproject.toml",
            "[tool.poetry.group.dev]\noptional = true\n\n[tool.poetry.group.dev.dependencies]\n",
        ),
        // A table deeper than the dependencies of a Poetry group is none of Poetry's.
        (
            "pyproject.toml",
            "[tool.poetry.group.dev.extra.dependencies]\nflask = \"^3.0\"\n",
        ),
        // A requirements file in another folder, and a file that is no requirements file.
        ("notes/requirements-dev.txt", "flask\n"),
        ("requirements-dev.md", "flask\n"),
        ("requirements/README.md", "flask\n"),
    ] {
        let root = tree(
            "fix515b-names-none",
            &[
                (file, text),
                ("tests/test_calc.py", "def test_a():\n    pass\n"),
            ],
        );
        assert_eq!(
            lines(&root),
            ["test detected python3 -m pytest -q"],
            "{file}: {text}"
        );
    }
}

// ---- a file that names pytest only as a package holds no pytest setting -----------------------------------------
// pytest reads its settings from pytest.toml,.pytest.toml, pytest.ini,.pytest.ini, a [tool.pytest] or [tool.pytest.ini_options] table of
// pyproject.toml, the [pytest] section of tox.ini and the [tool:pytest] section of setup.cfg.

/// The pilot's layout: `pyproject.toml` names the project's packages, and pytest only in an extra, in a dependency group and in comments; there is
/// no pytest table and no `requirements.txt`.
const PILOT_PYPROJECT: &str = "[project]\nname = \"x\"\ndependencies = [\n    # the base packages\n    \"flask>=3.0\",\n]\n\n[project.optional-dependencies]\ndev = [\n    \"pytest>=8.3\",\n    \"pytest-asyncio>=0.24\",\n]\n\n# The pytest configuration moved to another repository.\n# [tool.pytest.ini_options]\n\n[dependency-groups]\ndev = [\"pytest-timeout>=2.4.0\"]\n";

#[test]
fn i1076_a_pyproject_that_names_pytest_only_as_a_package_holds_no_pytest_setting() {
    fix515b_assert_not_run("i1076-pyproject", "pyproject.toml", PILOT_PYPROJECT);
}

#[test]
fn i1076_a_requirements_dev_txt_that_names_pytest_is_a_package_list_and_no_setting() {
    fix515b_assert_not_run(
        "i1076-req-dev",
        "requirements-dev.txt",
        "pytest>=8.3\nflask==3.0.3\n",
    );
}

#[test]
fn i1076_a_tox_ini_without_a_pytest_section_holds_no_setting() {
    let root = tree(
        "i1076-tox",
        &[
            ("tox.ini", "[testenv]\ndeps = pytest\ncommands = pytest\n"),
            (
                "pyproject.toml",
                "[project]\nname = \"x\"\ndependencies = [\"flask>=3.0\"]\n",
            ),
            ("app.py", APP),
            ("tests/test_app.py", PYTEST_FILE),
        ],
    );
    let why = no_command(&root);
    assert!(
        why.contains("pyproject.toml names packages that the report does not install"),
        "{why}"
    );
}

/// Each place pytest reads its settings from still plans pytest for a tree whose `pyproject.toml` names packages, as before: the settings say
/// how the suite runs.
#[test]
fn i1076_each_place_pytest_reads_its_settings_from_still_plans_pytest() {
    let deps = "[project]\nname = \"x\"\ndependencies = [\"flask>=3.0\"]\n";
    for (label, file, text) in [
        (
            "i1076-ini-options",
            "pyproject.toml",
            "[project]\nname = \"x\"\ndependencies = [\"flask>=3.0\"]\n\n[tool.pytest.ini_options]\naddopts = \"-q\"\n",
        ),
        (
            "i1076-native",
            "pyproject.toml",
            "[project]\nname = \"x\"\ndependencies = [\"flask>=3.0\"]\n\n[tool.pytest]\naddopts = [\"-q\"]\n",
        ),
        (
            "i1076-spaced",
            "pyproject.toml",
            "[project]\nname = \"x\"\ndependencies = [\"flask>=3.0\"]\n\n[ tool.pytest.ini_options ]  # the settings\n",
        ),
        ("i1076-pytest-toml", "pytest.toml", "[pytest]\n"),
        ("i1076-hidden-toml", ".pytest.toml", "[pytest]\n"),
        ("i1076-pytest-ini", "pytest.ini", "[pytest]\n"),
        ("i1076-hidden-ini", ".pytest.ini", "[pytest]\n"),
        (
            "i1076-tox-section",
            "tox.ini",
            "[tox]\nenvlist = py312\n\n[pytest]\ntestpaths = tests\n",
        ),
        (
            "i1076-setup-cfg",
            "setup.cfg",
            "[metadata]\nname = x\n\n[tool:pytest]\ntestpaths = tests\n",
        ),
        // The project's own conftest.py at the root.
        ("i1076-conftest", "conftest.py", ""),
    ] {
        let mut files = vec![
            (file, text),
            ("tests/test_a.py", "def test_a():\n    pass\n"),
        ];
        if file != "pyproject.toml" {
            files.push(("pyproject.toml", deps));
        }
        let root = tree(label, &files);
        assert_eq!(
            lines(&root),
            ["test detected python3 -m pytest -q"],
            "{label}"
        );
    }
}

// ---- a tree that names no package but those the image carries runs pytest (re-review of the fix of the pilot's tree) -----------------------
// The worker image's python3 carries pytest and the packages pytest needs (images/worker-python/Dockerfile), so a file that names only these
// needs no install step.

/// Trees whose files name pytest and no package outside the image: the layout `uv add --dev pytest` writes (`dependencies = []` and a `dev`
/// group), an extra with packages pytest needs, a `requirements-dev.txt` with pytest alone, a Poetry group, a Pipfile and the deps of `tox.ini`. Each runs
/// `python3 -m pytest -q` from the root, with its tests in `tests/` and in a folder below it, which no plain layout finds.
#[test]
fn i1076_a_tree_that_names_only_the_packages_of_the_image_runs_pytest() {
    for (label, file, text) in [
        (
            "i1076-uv-dev",
            "pyproject.toml",
            "[project]\nname = \"x\"\nversion = \"0.1.0\"\nrequires-python = \">=3.12\"\ndependencies = []\n\n[dependency-groups]\ndev = [\n    \"pytest>=8.3.5\",\n]\n",
        ),
        (
            "i1076-extra",
            "pyproject.toml",
            "[project]\nname = \"x\"\n\n[project.optional-dependencies]\ndev = [\"pytest>=8\", \"pluggy>=1.5\", \"Pygments\"]\n",
        ),
        (
            "i1076-req-dev-alone",
            "requirements-dev.txt",
            "# the test tools\npytest\n",
        ),
        (
            "i1076-poetry-dev",
            "pyproject.toml",
            "[tool.poetry.dependencies]\npython = \"^3.12\"\n\n[tool.poetry.group.dev.dependencies]\nPyTest = \"^8.0\"\niniconfig = \"*\"\n",
        ),
        (
            "i1076-pipfile",
            "Pipfile",
            "[packages]\n\n[dev-packages]\npytest = \"*\"\n",
        ),
        (
            "i1076-tox-deps",
            "tox.ini",
            "[tox]\nenvlist = py312\n\n[testenv]\ndeps =\n    pytest>=8\n    packaging\ncommands = pytest\n",
        ),
        (
            "i1076-setup-py",
            "setup.py",
            "from setuptools import setup\n\nsetup(name=\"x\", install_requires=[\"pytest>=8\"])\n",
        ),
        (
            "i1076-setup-cfg",
            "setup.cfg",
            "[options]\ninstall_requires =\n    pytest\n",
        ),
        (
            "i1076-setup-cfg-line",
            "setup.cfg",
            "[options]\ninstall_requires = pytest\n",
        ),
    ] {
        for (n, test) in ["tests/test_a.py", "tests/unit/test_a.py"]
            .iter()
            .enumerate()
        {
            let root = tree(
                &format!("{label}-{n}"),
                &[(file, text), (test, "def test_a():\n    pass\n")],
            );
            assert_eq!(
                lines(&root),
                ["test detected python3 -m pytest -q"],
                "{label} {test}"
            );
        }
    }
}

/// A package outside the image beside pytest still keeps the tests from running, a line that points at another file counts as one, and a
/// `tox.ini` whose deps name another package does not run pytest: tests below `tests/` then give no command, as before.
#[test]
fn i1076_a_package_outside_the_image_beside_pytest_still_keeps_the_tests_from_running() {
    fix515b_assert_not_run(
        "i1076-uv-dev-more",
        "pyproject.toml",
        "[project]\nname = \"x\"\ndependencies = []\n\n[dependency-groups]\ndev = [\"pytest>=8.3.5\", \"hypothesis>=6\"]\n",
    );
    fix515b_assert_not_run(
        "i1076-req-dev-more",
        "requirements-dev.txt",
        "pytest\n-r requirements-base.txt\n",
    );
    // An array that never closes is read as naming a package, as before: the reading is not sure.
    fix515b_assert_not_run(
        "i1076-unclosed",
        "pyproject.toml",
        "[project]\nname = \"x\"\ndependencies = [\n    \"pytest>=8\",\n",
    );
    // A string of a setup.py list that never closes is read as naming a package too.
    fix515b_assert_not_run(
        "i1076-setup-py-unclosed",
        "setup.py",
        "from setuptools import setup\n\nsetup(name=\"x\", install_requires=[\"pytest\", 'flask])\n",
    );
    // A tox.ini whose deps hold no pytest does not run pytest either.
    let root = tree(
        "i1076-tox-no-pytest",
        &[
            (
                "tox.ini",
                "[testenv]\ndeps = coverage\ncommands = coverage run -m unittest\n",
            ),
            ("tests/unit/test_a.py", "def test_a():\n    pass\n"),
        ],
    );
    match plan(&root) {
        Plan::NoCommand(_) => {}
        Plan::Steps(s) => panic!("a plan: {s:?}"),
    }
    let root = tree(
        "i1076-tox-more",
        &[
            (
                "tox.ini",
                "[testenv]\ndeps =\n    pytest\n    flask\ncommands = pytest\n",
            ),
            ("tests/unit/test_a.py", "def test_a():\n    pass\n"),
        ],
    );
    match plan(&root) {
        Plan::NoCommand(_) => {}
        Plan::Steps(s) => panic!("a plan: {s:?}"),
    }
}

/// The packages the readings leave out are the packages the worker image's python3 carries: the image installs pytest from the tool set's
/// wheels (`images/worker-python/Dockerfile`), which brings the packages pytest needs, as `images/tools/runtime.txt` records them (`# via`),
/// less those of another platform (`sys_platform == 'win32'`). pytest-cov and coverage are wheels of the tool set that python3 does not get.
#[test]
fn i1076_the_packages_left_out_are_the_packages_the_image_installs() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let docker = std::fs::read_to_string(repo.join("images/worker-python/Dockerfile")).unwrap();
    let installs: Vec<&str> = docker
        .lines()
        .filter(|l| l.contains("python3.12 -m pip install") && l.contains("--find-links"))
        .collect();
    assert_eq!(installs.len(), 1, "{installs:?}");
    let wanted: Vec<&str> = installs[0]
        .split("--find-links")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .skip(1)
        .take_while(|w| *w != "\\" && *w != "&&")
        .collect();
    assert_eq!(wanted, ["pytest"], "{}", installs[0]);
    // runtime.txt: a record `name==version [; marker] \`, its hash lines, then its `# via` lines.
    let text = std::fs::read_to_string(repo.join("images/tools/runtime.txt")).unwrap();
    let mut records: Vec<(String, bool, Vec<String>)> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with("--hash") {
            continue;
        }
        if !line.starts_with([' ', '#']) {
            let name = t.split(['=', ' ', ';']).next().unwrap().to_lowercase();
            records.push((name, t.contains("sys_platform == 'win32'"), Vec::new()));
        } else if line.starts_with("    #") {
            let c = t.trim_start_matches('#').trim();
            let via = c.strip_prefix("via").map(str::trim).unwrap_or(c);
            if !via.is_empty() {
                records.last_mut().unwrap().2.push(via.to_string());
            }
        }
    }
    let mut closure: Vec<String> = wanted.iter().map(|w| w.to_string()).collect();
    loop {
        let more: Vec<String> = records
            .iter()
            .filter(|(n, other, via)| {
                !other && !closure.contains(n) && via.iter().any(|v| closure.contains(v))
            })
            .map(|r| r.0.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        closure.extend(more);
    }
    closure.sort();
    let mut ours: Vec<String> = agentd::direct::report::plan::IMAGE_PYTHON_PACKAGES
        .iter()
        .map(|n| n.to_string())
        .collect();
    ours.sort();
    assert_eq!(ours, closure);
    assert!(!ours.contains(&"pytest-cov".to_string()) && !ours.contains(&"coverage".to_string()));
}

/// The reason of a plan with no command names both places a run's test commands can come from: the repository's `.ham/test-command` and a
/// file sent with the run.
#[test]
fn i1069_a_plan_with_no_command_names_the_file_sent_with_the_run() {
    let root = tree("i1069-no-command", &[("README.md", "# notes\n")]);
    let why = no_command(&root);
    assert!(
        why.ends_with(
            "a .ham/test-command file in the repository, or a file sent with --test-command, names the command"
        ),
        "{why}"
    );
}

/// A value the readings cannot follow is no pytest: beside a `requirements.txt`, which the report installs, a `setup.py` whose
/// `install_requires` is a variable leaves unittest files to their own runner.
#[test]
fn i1076_a_value_the_reading_cannot_follow_is_no_pytest() {
    let root = tree(
        "i1076-variable",
        &[
            ("requirements.txt", "flask\n"),
            (
                "setup.py",
                "from setuptools import setup\n\nREQUIRES = open(\"requirements.txt\").read().split()\nsetup(name=\"x\", install_requires=REQUIRES)\n",
            ),
            ("tests/test_a.py", PLAIN_UNITTEST),
        ],
    );
    assert_eq!(
        lines(&root),
        [
            format!("setup detected {VENV_INSTALL}"),
            "test detected .ham-venv/bin/python -m unittest discover -s tests -v".to_string(),
        ]
    );
}

// ---- more layouts that name only the packages of the image run pytest (second re-review of the fix of the pilot's tree) ----------------
// Release 5.45 ran pytest for each of these trees, and each names pytest and no package outside the image.

/// The layouts: `uv`'s older `[tool.uv] dev-dependencies`, a group that includes another group, Poetry's older
/// `[tool.poetry.dev-dependencies]`, PDM's `[tool.pdm.dev-dependencies]`, a Hatch environment, an extra that names the project itself with
/// another extra, a requirement with its hash on the next line, a constraints line, and a requirements file that pins pytest with the packages
/// pytest needs, and a constraints option whose value stands on the next line, after a backslash.
const IMAGE_ONLY_LAYOUTS: [(&str, &str, &str); 10] = [
    (
        "i1076-uv-legacy-dev",
        "pyproject.toml",
        "[project]\nname = \"x\"\nversion = \"0.1.0\"\ndependencies = []\n\n[tool.uv]\ndev-dependencies = [\n    \"pytest>=8.3.3\",\n]\n",
    ),
    (
        "i1076-include-group",
        "pyproject.toml",
        "[project]\nname = \"x\"\ndependencies = []\n\n[dependency-groups]\ntest = [\"pytest>=8\"]\ndev = [{include-group = \"test\"}]\n",
    ),
    (
        "i1076-poetry-legacy-dev",
        "pyproject.toml",
        "[tool.poetry]\nname = \"x\"\n\n[tool.poetry.dependencies]\npython = \"^3.12\"\n\n[tool.poetry.dev-dependencies]\npytest = \"^8.0\"\n",
    ),
    (
        "i1076-pdm-dev",
        "pyproject.toml",
        "[project]\nname = \"x\"\ndependencies = []\n\n[tool.pdm.dev-dependencies]\ntest = [\"pytest>=8\"]\n",
    ),
    (
        "i1076-hatch-env",
        "pyproject.toml",
        "[project]\nname = \"x\"\ndependencies = []\n\n[tool.hatch.envs.default]\ndependencies = [\"pytest\"]\n",
    ),
    (
        "i1076-self-extra",
        "pyproject.toml",
        "[project]\nname = \"x\"\ndependencies = []\n\n[project.optional-dependencies]\ntest = [\"pytest\"]\nall = [\"x[test]\"]\n",
    ),
    (
        "i1076-req-hash",
        "requirements-dev.txt",
        "pytest==9.1.1 \\\n    --hash=sha256:0000\n",
    ),
    (
        "i1076-req-constraint",
        "requirements-dev.txt",
        "-c constraints.txt\npytest\n",
    ),
    (
        "i1076-req-closure",
        "requirements-dev.txt",
        "iniconfig==2.1.0\npackaging==25.0\npluggy==1.6.0\npygments==2.19.2\npytest==9.1.1\n",
    ),
    (
        "i1076-req-constraint-next-line",
        "requirements-dev.txt",
        "-c \\\n    constraints.txt\npytest\n",
    ),
];

/// Each runs `python3 -m pytest -q` from the root, with its tests in `tests/` and in a folder below it.
#[test]
fn i1076_more_layouts_that_name_only_the_packages_of_the_image_run_pytest() {
    for (label, file, text) in IMAGE_ONLY_LAYOUTS {
        for (n, test) in ["tests/test_a.py", "tests/unit/test_a.py"]
            .iter()
            .enumerate()
        {
            let root = tree(
                &format!("{label}-{n}"),
                &[(file, text), (test, "def test_a():\n    pass\n")],
            );
            assert_eq!(
                lines(&root),
                ["test detected python3 -m pytest -q"],
                "{label} {test}"
            );
        }
    }
}

/// Whether the tree with the file `file` and tests below `tests/` gets no plan.
fn nested_not_run(label: &str, file: &str, text: &str) {
    let root = tree(
        label,
        &[
            (file, text),
            ("tests/unit/test_a.py", "def test_a():\n    pass\n"),
        ],
    );
    match plan(&root) {
        Plan::NoCommand(_) => {}
        Plan::Steps(s) => panic!("{label}: a plan: {s:?}"),
    }
}

/// The same layouts with a package outside the image are not run and say why, and so are a group, extra, requirement or file the reading
/// cannot follow: a group the file does not have, the project itself without an extra or from a URL, a comment line that ends in a backslash, a file a record
/// points at, and the inline table of an extra. pytest-cov and coverage, which the image's python3 does not carry, are such packages too.
#[test]
fn i1076_those_layouts_with_a_package_outside_the_image_are_not_run() {
    for (label, file, text) in [
        (
            "i1076-uv-legacy-dev-torch",
            "pyproject.toml",
            "[project]\nname = \"x\"\nversion = \"0.1.0\"\ndependencies = []\n\n[tool.uv]\ndev-dependencies = [\n    \"pytest>=8.3.3\",\n    \"torch\",\n]\n",
        ),
        (
            "i1076-include-group-torch",
            "pyproject.toml",
            "[project]\nname = \"x\"\ndependencies = []\n\n[dependency-groups]\ntest = [\"pytest>=8\", \"torch\"]\ndev = [{include-group = \"test\"}]\n",
        ),
        (
            "i1076-poetry-legacy-dev-torch",
            "pyproject.toml",
            "[tool.poetry]\nname = \"x\"\n\n[tool.poetry.dependencies]\npython = \"^3.12\"\n\n[tool.poetry.dev-dependencies]\npytest = \"^8.0\"\ntorch = \"*\"\n",
        ),
        (
            "i1076-pdm-dev-torch",
            "pyproject.toml",
            "[project]\nname = \"x\"\ndependencies = []\n\n[tool.pdm.dev-dependencies]\ntest = [\"pytest>=8\", \"torch\"]\n",
        ),
        (
            "i1076-hatch-env-torch",
            "pyproject.toml",
            "[project]\nname = \"x\"\ndependencies = []\n\n[tool.hatch.envs.default]\ndependencies = [\"pytest\"]\nextra-dependencies = [\"torch\"]\n",
        ),
        (
            "i1076-self-extra-torch",
            "pyproject.toml",
            "[project]\nname = \"x\"\ndependencies = []\n\n[project.optional-dependencies]\ntest = [\"pytest\"]\nall = [\"x[test]\", \"torch\"]\n",
        ),
        (
            "i1076-req-hash-torch",
            "requirements-dev.txt",
            "pytest==9.1.1 \\\n    --hash=sha256:0000\ntorch==2.5.1 \\\n    --hash=sha256:1111\n",
        ),
        (
            "i1076-req-constraint-torch",
            "requirements-dev.txt",
            "-c constraints.txt\npytest\ntorch\n",
        ),
        (
            "i1076-req-closure-torch",
            "requirements-dev.txt",
            "iniconfig==2.1.0\npackaging==25.0\npluggy==1.6.0\npygments==2.19.2\npytest==9.1.1\ntorch==2.5.1\n",
        ),
        (
            "i1076-pytest-cov-only",
            "pyproject.toml",
            "[project]\nname = \"x\"\ndependencies = []\n\n[dependency-groups]\ndev = [\"pytest-cov\"]\n",
        ),
        (
            "i1076-coverage-beside-pytest",
            "pyproject.toml",
            "[project]\nname = \"x\"\ndependencies = []\n\n[dependency-groups]\ndev = [\"pytest\", \"coverage\"]\n",
        ),
        (
            "i1076-missing-group",
            "pyproject.toml",
            "[project]\nname = \"x\"\ndependencies = []\n\n[dependency-groups]\ndev = [\"pytest\", {include-group = \"lint\"}]\n",
        ),
        (
            "i1076-self-without-extra",
            "pyproject.toml",
            "[project]\nname = \"x\"\ndependencies = []\n\n[project.optional-dependencies]\ntest = [\"pytest\"]\nall = [\"x\"]\n",
        ),
        (
            "i1076-self-from-url",
            "pyproject.toml",
            "[project]\nname = \"x\"\ndependencies = []\n\n[project.optional-dependencies]\ntest = [\"pytest\"]\nall = [\"x[test] @ https://example.org/x-1.0.tar.gz\"]\n",
        ),
        (
            "i1076-req-comment-backslash",
            "requirements-dev.txt",
            "pytest\n# the mocks \\\npytest-mock\n",
        ),
        (
            "i1076-req-attached-include",
            "requirements-dev.txt",
            "pytest\n-rdev.in\n",
        ),
        (
            "i1076-req-long-include",
            "requirements-dev.txt",
            "pytest\n--requirement=dev.in\n",
        ),
        (
            "i1076-inline-extra",
            "pyproject.toml",
            "[project]\nname = \"x\"\ndependencies = []\noptional-dependencies = {test = [\"pytest\", \"pytest-mock\"]}\n",
        ),
    ] {
        fix515b_assert_not_run(label, file, text);
        nested_not_run(&format!("{label}-nested"), file, text);
    }
}
