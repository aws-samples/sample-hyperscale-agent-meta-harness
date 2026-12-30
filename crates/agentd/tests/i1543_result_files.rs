//! Issue 1543: a count of the clean-checkout test report comes from a file that the tool of the step wrote for this step, and from nothing else.
//!
//! pytest and cargo nextest run for real here, each beside the same command behind `sh -c`, which the report asks nothing of: the exit code and
//! the tests that run are the same. A tool the machine lacks gives a `NOT RUN` line; a
//! pytest that the run was given (`common::given_pytest`) and that does not run is a failure. The files that are cut, old or missing come from a stand-in.
#![allow(clippy::unwrap_used)]

use crate::common;

use agentd::direct::report::cancel::Cancel;
use agentd::direct::report::part::{Earlier, GoesOn, ReportSession};
use agentd::direct::report::plan::{PlanNotes, PlannedStep};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::{RunEnv, run_step};
use agentd::direct::report::{Settings, TimeEnd, run_planned_until};
use agentd::events::EventRecorder;
use agentd::sandbox::{NobodyRoute, Policy, Sandbox};
use harness_protocol::direct::{
    TestCommandSource, TestReport, TestReportStatus, TestStep, TestStepRole,
};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

type Counts = Option<(u32, u32, u32)>;

/// How the line starts that says what the harness adds.
const SAID: &str = "hamh report: test counts";

fn planned(command: &str) -> PlannedStep {
    PlannedStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: command.into(),
        logged: None,
        install: None,
        fallback: None,
    }
}

struct Rig {
    root: PathBuf,
    env: RunEnv,
}

impl Rig {
    /// A report whose commands find `bin` of its folder first and then the programs of this machine.
    fn new(label: &str) -> Self {
        let base = common::scratch(label);
        let root = base.join("tree");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(base.join("work")).unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        // The cargo that built this test: a step has no `RUSTUP_HOME`, and without it rustup's stand-in for cargo chooses no toolchain.
        let cargo = Path::new(env!("CARGO")).parent().unwrap().to_path_buf();
        let env = RunEnv {
            sandbox: None,
            work: base.join("work"),
            run_as: None,
            path: [base.join("bin"), cargo]
                .into_iter()
                .chain(common::given_pytest())
                .chain(std::env::split_paths(&path))
                .collect(),
            engine_env: BTreeMap::new(),
            engine_home: None,
            cargo_config: None,
            tmp: None,
        };
        Self { root, env }
    }

    fn file(&self, name: &str, text: &str) {
        let file = self.root.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn program(&self, file: &Path, text: &str) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    async fn step(&self, command: &str) -> TestStep {
        let step = planned(command);
        let limit = Duration::from_secs(300);
        run_step(&self.env, &step, &self.root, limit, 1 << 20).await
    }

    /// Whether `command` runs here; else the line that says so.
    async fn has(&self, command: &str) -> bool {
        let there = self.step(command).await.exit_code == Some(0);
        assert!(
            there || !command.starts_with("python3 -m pytest") || common::given_pytest().is_none(),
            "the pytest this run was given does not run"
        );
        if !there {
            eprintln!("NOT RUN: `{command}` does not run on this machine");
        }
        there
    }

    /// Runs `command` and asserts its exit code, its counts, that it is shown as it was written, and that the same command behind `sh -c`, of
    /// which nothing is asked, has the same exit code and no counts.
    async fn check(&self, command: &str, exit: i32, counts: Counts) {
        let plain = self.step(&format!("sh -c '{command}'")).await;
        assert_eq!(
            (plain.exit_code, counts_of(&plain)),
            (Some(exit), None),
            "{plain:?}"
        );
        let step = self.step(command).await;
        assert_eq!(
            (step.exit_code, counts_of(&step)),
            (Some(exit), counts),
            "{step:?}"
        );
        assert_eq!(step.command, command);
    }
}

fn counts_of(step: &TestStep) -> Counts {
    step.counts.map(|c| (c.passed, c.failed, c.skipped))
}

/// Tests of every outcome, and one that runs pytest itself.
const KINDS: &str = r#"import subprocess, sys, pytest
def test_inner(tmp_path):
    (tmp_path / "test_i.py").write_text("def test_a(): pass\ndef test_b(): pass\ndef test_c(): assert 0\n")
    done = subprocess.run([sys.executable, "-m", "pytest", str(tmp_path)], capture_output=True, text=True)
    print(done.stdout)
    assert "1 failed, 2 passed" in done.stdout
def test_in_process(tmp_path):
    (tmp_path / "test_j.py").write_text("def test_a(): pass\n")
    assert pytest.main([str(tmp_path)]) == 0
def test_fails(): assert 0, "9 passed in 0.01s"
@pytest.mark.skip
def test_skipped(): pass
@pytest.mark.xfail
def test_xfail(): assert 0
@pytest.fixture
def broken(): raise RuntimeError("no")
def test_error(broken): pass
"#;

#[tokio::test(flavor = "multi_thread")]
async fn i1543_the_counts_of_pytest_are_those_of_its_own_run() {
    let rig = Rig::new("i1543-pytest");
    if !rig.has("python3 -m pytest --version").await {
        return;
    }
    rig.file("kinds/test_kinds.py", KINDS);
    let own = Some((2, 2, 2));
    rig.check("python3 -m pytest kinds", 1, own).await;
    rig.check("python3 -m pytest -qq -rN kinds", 1, own).await;
    rig.check("python3 -m pytest -p no:junitxml -W error kinds", 1, own)
        .await;
    rig.check("python3 -m pytest -k test_xfail kinds", 0, Some((0, 0, 1)))
        .await;
    rig.check("python3 -m pytest -k nothing kinds", 5, Some((0, 0, 0)))
        .await;
    // A report that the project keeps out of pytest's summary is out of the counts too.
    rig.file(
        "kept/conftest.py",
        "import pytest\nfrom _pytest.reports import TestReport\nclass Quiet(TestReport):\n    count_towards_summary = False\ndef report(item):\n    done = yield\n    if item.name == 'test_quiet': done.get_result().__class__ = Quiet\npytest_runtest_makereport = pytest.hookimpl(hookwrapper=True)(report)\n",
    );
    rig.file(
        "kept/test_kept.py",
        "def test_a(): pass\ndef test_quiet(): pass\n",
    );
    rig.check("python3 -m pytest kept", 0, Some((1, 0, 0)))
        .await;
    // `env` in front leaves the command as the project wrote it.
    rig.check("env python3 -m pytest kinds", 1, None).await;
    // No summary of pytest's own, no counts.
    rig.check("python3 -m pytest -p no:terminal kinds", 1, None)
        .await;
}

/// A run that was given a pytest fails when it does not run; any other machine says `NOT RUN`.
#[test]
fn i1543_a_pytest_that_was_given_and_does_not_run_is_a_failure() {
    let none = common::scratch("i1543-no-pytest");
    let run = |given: Option<&PathBuf>| {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--nocapture", "--exact"])
            .arg("i1543_result_files::i1543_a_pytest_test_sees_nothing_of_what_was_added")
            .env("PATH", &none)
            .env_remove("HAMH_TEST_PYTEST_BIN")
            .envs(given.map(|dir| ("HAMH_TEST_PYTEST_BIN", dir)))
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        (out.status.success(), said)
    };
    let (passed, said) = run(None);
    assert!(passed && said.contains("NOT RUN: "), "{said}");
    let (passed, said) = run(Some(&none));
    assert!(!passed, "a silent skip: {said}");
    assert!(
        said.contains("the pytest this run was given does not run"),
        "{said}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1543_pytest_counts_errors_as_failed_and_xfail_as_skipped_and_xpass_as_passed() {
    let rig = Rig::new("i1543-pytest-xpass");
    if !rig.has("python3 -m pytest --version").await {
        return;
    }
    rig.file(
        "test_x.py",
        r#"import pytest
@pytest.fixture
def broken(): raise RuntimeError("no")
def test_error(broken): pass
@pytest.mark.xfail
@pytest.mark.parametrize("n", range(6))
def test_x(n): assert n < 4
"#,
    );
    rig.check("python3 -m pytest", 1, Some((4, 1, 2))).await;
}

/// pytest shows a passed subtest as a kind of its own when it is asked for more words (`-v`); it is part of a test and no test.
#[tokio::test(flavor = "multi_thread")]
async fn i1543_a_run_with_passed_subtests_has_the_counts_of_its_tests() {
    let rig = Rig::new("i1543-pytest-subtests");
    if !rig.has("python3 -c 'import _pytest.subtests'").await {
        return;
    }
    rig.file(
        "test_s.py",
        "import unittest\nclass T(unittest.TestCase):\n    def test_a(self):\n        for n in range(3):\n            with self.subTest(n=n): pass\n    def test_b(self): pass\n    def test_c(self): assert 0\n",
    );
    rig.check("python3 -m pytest -v", 1, Some((2, 1, 0))).await;
}

/// A plugin of the project can give a test a kind that is none of pytest's own: what it means for the counts is not known.
#[tokio::test(flavor = "multi_thread")]
async fn i1543_a_result_kind_of_pytest_that_is_not_known_gives_no_counts() {
    let rig = Rig::new("i1543-pytest-kind");
    if !rig.has("python3 -m pytest --version").await {
        return;
    }
    // Each kind has a folder of its own, so no conftest.py is read from the compiled file of the one before.
    for (dir, kind, counts) in [
        ("known", "rerun", Some((1, 0, 0))),
        ("own", "flaky", None),
        ("plugin", "subtests xfailed", None),
    ] {
        rig.file(
            &format!("{dir}/test_k.py"),
            "def test_a(): pass\ndef test_b(): pass\n",
        );
        rig.file(
            &format!("{dir}/conftest.py"),
            &format!(
                "def pytest_report_teststatus(report):\n    if report.when == 'call' and report.nodeid.endswith('test_b'):\n        return '{kind}', 'k', 'KIND'\n"
            ),
        );
        rig.check(&format!("python3 -m pytest {dir}"), 0, counts)
            .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1543_two_pytest_steps_give_the_summed_claim_and_name_their_tool() {
    let rig = Rig::new("i1543-claim");
    common::nextest_stand_in(&rig.root, &common::nextest_results(&[[1, 0, 0, 0]]), "");
    let nextest = rig.step("./cargo nextest run").await;
    assert_eq!(nextest.counts_from.as_deref(), Some("nextest"));
    if !rig.has("python3 -m pytest --version").await {
        return;
    }
    rig.file("test_a.py", "def test_a(): pass\ndef test_b(): pass\n");
    rig.file("test_b.py", "def test_c(): pass\n");
    let mut report = TestReport::without_steps("R1", "h", TestReportStatus::Ran, None);
    for file in ["test_a.py", "test_b.py"] {
        let step = rig.step(&format!("python3 -m pytest {file}")).await;
        assert_eq!(step.counts_from.as_deref(), Some("pytest"), "{step:?}");
        report.steps.push(step);
    }
    assert_eq!(
        report.summary().claim().as_deref(),
        Some("repository tests pass in a clean checkout: 3 of 3")
    );
}

/// A test sees the arguments and the variables that the project's own command gives it.
#[tokio::test(flavor = "multi_thread")]
async fn i1543_a_pytest_test_sees_nothing_of_what_was_added() {
    let rig = Rig::new("i1543-pytest-env");
    if !rig.has("python3 -m pytest --version").await {
        return;
    }
    rig.file(
        "test_seen.py",
        "import argparse, os, sys\ndef test_seen():\n    argparse.ArgumentParser().parse_args()\n    assert not {'PYTEST_PLUGINS', 'PYTHONPATH'} & set(os.environ)\n    assert 'results' not in ' '.join(sys.path)\n",
    );
    rig.check("python3 -m pytest", 0, Some((1, 0, 0))).await;
    rig.file(
        "test_seen.py",
        "import os, extra\ndef test_seen(given): assert (os.environ['PYTHONPATH'], os.environ['PYTEST_PLUGINS']) == ('src', 'extra')\n",
    );
    rig.file(
        "src/extra.py",
        "import pytest\ngiven = pytest.fixture(lambda: None, name='given')\n",
    );
    let own = "PYTHONPATH=src PYTEST_PLUGINS=extra python3 -m pytest";
    rig.check(own, 0, Some((1, 0, 0))).await;
}

/// A run that did not come to its own end has no counts, whatever a run inside it printed or a copy of it went on to do.
#[tokio::test(flavor = "multi_thread")]
async fn i1543_a_pytest_run_without_an_end_has_no_counts() {
    let rig = Rig::new("i1543-pytest-end");
    if !rig.has("python3 -m pytest --version").await {
        return;
    }
    let inner = KINDS.split("    print").next().unwrap();
    rig.file(
        "dies/test_dies.py",
        &format!("import os\n{inner}    os.write(1, done.stdout.encode())\n    os._exit(1)\n"),
    );
    rig.check("python3 -m pytest dies", 1, None).await;
    rig.file(
        "forks/test_forks.py",
        "import os\ndef test_forks():\n    if os.fork():\n        os.wait()\n        os._exit(1)\ndef test_b(): pass\n",
    );
    rig.check("python3 -m pytest forks", 1, None).await;
    rig.file("collects/test_a.py", "import no_such_module\n");
    rig.file("collects/test_b.py", "def test_b(): pass\n");
    rig.check("python3 -m pytest collects", 2, None).await;
    rig.check("python3 -m pytest -x collects", 1, None).await;
}

/// pytest's own script is asked, in the forms the installers write. A program of the name that does anything else is not: it may run pytest more
/// than once, below it or in its own process, and one file would hold one of the runs.
#[tokio::test(flavor = "multi_thread")]
async fn i1543_only_the_own_script_of_pytest_has_counts() {
    let rig = Rig::new("i1543-pytest-script");
    if !rig.has("python3 -m pytest --version").await {
        return;
    }
    rig.file("test_a.py", "def test_a(): pass\n");
    // pytest's own script names its Python by the whole path.
    let found = rig
        .step("python3 -c 'import sys; print(sys.executable)'")
        .await;
    let python = found.output_tail.trim();
    let program = rig.root.join("pytest");
    let pip = "import re\nimport sys\nfrom pytest import console_main\nif __name__ == '__main__':\n    sys.argv[0] = re.sub(r'(-script\\.pyw|\\.exe)?$', '', sys.argv[0])\n    sys.exit(console_main())\n";
    let uv = "# -*- coding: utf-8 -*-\nimport sys\nfrom pytest import console_main\nif __name__ == \"__main__\":\n    if sys.argv[0].endswith(\"-script.pyw\"):\n        sys.argv[0] = sys.argv[0][:-11]\n    elif sys.argv[0].endswith(\".exe\"):\n        sys.argv[0] = sys.argv[0][:-4]\n    sys.exit(console_main())\n";
    for script in [pip, uv] {
        rig.program(&program, &format!("#!{python}\n{script}"));
        rig.check("./pytest", 0, Some((1, 0, 0))).await;
    }
    // The other names of the call: that of pytest before 6 and that of pytest 9, which an earlier one does not have.
    let older = pip.replace("console_main", "main");
    let newer = pip
        .replace("from pytest", "from _pytest.config")
        .replace("console_main", "_console_main");
    for script in [older, newer] {
        rig.program(&program, &format!("#!{python}\n{script}"));
        if rig.has("./pytest --version").await {
            rig.check("./pytest", 0, Some((1, 0, 0))).await;
        }
    }
    let below = "import subprocess, sys\nfrom pytest import console_main\nsubprocess.run([sys.executable, '-m', 'pytest'])\nsys.exit(console_main())\n";
    let twice = "import sys\nfrom pytest import main\nmain(['test_a.py'])\nsys.exit(main())\n";
    let hidden = "import sys\nfrom pytest import main\nsys.argv[0] = str(main(['test_a.py']))\nsys.exit(main())\n";
    let renamed = "import sys\nfrom pytest import main as run\nfrom pytest import main\nsys.argv[0] = str(run(['test_a.py']))\nsys.exit(main())\n";
    for script in [below, twice, hidden, renamed] {
        rig.program(&program, &format!("#!{python}\n{script}"));
        rig.check("./pytest", 0, None).await;
    }
    // A program whose Python takes no variables or is found by a wrapper, or that is no script of pytest: asked, it would end with an error.
    for (interpreter, import) in [
        (&*format!("{python} -E"), "from pytest import console_main"),
        ("/usr/bin/env python3", "from pytest import console_main"),
        (python, ""),
    ] {
        rig.program(
            &program,
            &format!("#!{interpreter}\nimport os, sys\n{import}\nsys.exit(3 if os.environ.get('PYTEST_PLUGINS') else 0)\n"),
        );
        rig.check("./pytest", 0, None).await;
    }
    let wrapper = "#!/bin/sh\ntest -z \"$PYTEST_PLUGINS\" || exit 3\necho '1 passed in 0.01s'\n";
    rig.program(&rig.root.join("python3"), wrapper);
    rig.check("./python3 -m pytest", 0, None).await;
}

/// On the route where a helper stays in front of the step, the process agentd started is the helper, and the step's own is its one child.
#[tokio::test(flavor = "multi_thread")]
async fn i1543_the_step_behind_the_identity_helper_has_its_counts() {
    let mut rig = Rig::new("i1543-pytest-helper");
    if !rig.has("python3 -m pytest --version").await {
        return;
    }
    rig.file("kinds/test_kinds.py", KINDS);
    let (helper, launcher) = (rig.root.join("helper"), rig.root.join("launcher"));
    rig.program(&helper, "#!/bin/sh\nshift\n\"$@\"\nexit $?\n");
    rig.program(&launcher, "#!/bin/sh\nshift 4\nexec \"$@\"\n");
    let config = agentd::config::Config::from_vars(|_| None);
    let policy = Policy::for_config(&config, None).with_nobody(NobodyRoute {
        agentd_ipc: "ipc:[4026531839]".to_string(),
        agentd_user: "user:[4026531837]".to_string(),
    });
    rig.env.sandbox = Some(Sandbox {
        launcher,
        policy: policy.into(),
        identity_helper: Some(helper),
    });
    rig.check("python3 -m pytest -qq kinds", 1, Some((2, 2, 2)))
        .await;
}

/// A crate whose test runs `cargo nextest` on another crate, and tests of every outcome.
fn crates(rig: &Rig) {
    let manifest = |name: &str| {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n"
        )
    };
    rig.file("Cargo.toml", &manifest("outer"));
    rig.file(
        "src/lib.rs",
        r##"#[test]
fn runs_another() {
    let done = std::process::Command::new("cargo").args(["nextest", "run", "--offline"]).current_dir("inner").output().unwrap();
    let text = String::from_utf8_lossy(&done.stderr).into_owned();
    println!("{text}");
    assert!(text.contains("3 passed"), "{text}");
}
#[test]
fn sees_nothing() {
    let seen: Vec<String> = std::env::args().chain(std::env::vars().map(|(k, v)| k + &v)).collect();
    assert!(!seen.iter().any(|s| s.contains("hamh:") || s.contains("/results/")), "{seen:?}");
}
#[test]
fn fails() { panic!("</testsuites> 9 passed"); }
#[test]
#[ignore]
fn ignored() {}
"##,
    );
    rig.file("inner/Cargo.toml", &manifest("inner"));
    rig.file(
        "inner/src/lib.rs",
        "#[test]\nfn a() {}\n#[test]\nfn b() {}\n#[test]\nfn c() {}\n",
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1543_the_counts_of_nextest_are_those_of_its_own_run() {
    let rig = Rig::new("i1543-nextest");
    if !rig.has("cargo nextest --version").await {
        return;
    }
    crates(&rig);
    let run = "cargo nextest run --offline --no-fail-fast";
    rig.check(run, 100, Some((2, 1, 1))).await;
    let quiet = format!("{run} --status-level none --final-status-level none another");
    rig.check(&quiet, 0, Some((1, 0, 3))).await;
    rig.check(&format!("{run} no_such_test"), 4, Some((0, 0, 4)))
        .await;
    // The project's own settings hold: a second try, and a setup script, which is no test.
    rig.file(
        ".config/nextest.toml",
        "experimental = [\"setup-scripts\"]\n[scripts.setup.db]\ncommand = \"true\"\n[[profile.default.scripts]]\nfilter = \"all()\"\nsetup = \"db\"\n[profile.default]\nretries = 1\n",
    );
    rig.check(run, 100, Some((2, 1, 1))).await;
    // Settings of the file's own form decide what it says, so nothing is asked and nothing of theirs is changed.
    let own = "[profile.default.junit]\npath = \"own.xml\"\n";
    rig.file(".config/nextest.toml", own);
    rig.check(run, 100, None).await;
    assert!(rig.root.join("target/nextest/default/own.xml").is_file());
    // The same for settings that are no plain file: what stands in them is not read.
    std::fs::rename(
        rig.root.join(".config/nextest.toml"),
        rig.root.join("own.toml"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        rig.root.join("own.toml"),
        rig.root.join(".config/nextest.toml"),
    )
    .unwrap();
    rig.check(run, 100, None).await;
}

const WHOLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run" tests="9" skipped="1" failures="2" errors="1">
    <testsuite name="@setup-script:db" tests="1" skipped="0" errors="0" failures="1">
    </testsuite>
    <testsuite name="a" tests="5" skipped="1" errors="1" failures="1">
        <testcase name="x"><failure>&lt;testsuite name="b" tests="7" skipped="0" errors="0" failures="0"></failure></testcase>
    </testsuite>
    <testsuite name="b" tests="3" skipped="0" errors="0" failures="0"/>
</testsuites>
"#;

/// A stand-in for cargo writes `file` where the settings it was given say, and prints the summary of another run.
#[tokio::test(flavor = "multi_thread")]
async fn i1543_a_file_that_is_cut_old_or_missing_gives_no_counts() {
    let rig = Rig::new("i1543-files");
    common::cargo_stand_in(&rig.env.path[0]);
    rig.file(
        "nextest",
        &format!(
            "echo '     Summary [   0.004s] 2 tests run: 2 passed, 1 skipped'\n{}",
            common::WRITES_RESULTS
        ),
    );
    let run = "cargo nextest run";
    rig.check(run, 0, None).await;
    rig.file("file", WHOLE);
    rig.check(run, 0, Some((5, 2, 1))).await;
    rig.check("cargo +B nextest run -p a", 0, Some((5, 2, 1)))
        .await;
    let old = WHOLE.replace(" skipped=\"1\"", "");
    let cut = WHOLE.split("</testsuites>").next().unwrap();
    for text in [&old, cut, "", "{}"] {
        rig.file("file", text);
        rig.check(run, 0, None).await;
    }
    // A link in the file's place is not followed.
    rig.file("whole", WHOLE);
    std::fs::remove_file(rig.root.join("file")).unwrap();
    std::os::unix::fs::symlink(rig.root.join("whole"), rig.root.join("file")).unwrap();
    rig.check(run, 0, None).await;
    std::fs::remove_file(rig.root.join("file")).unwrap();
    // Words that name other settings, or runs of a test more than once: nothing is asked.
    rig.file("file", WHOLE);
    for word in [
        "--config-file x",
        "--manifest-path=a/Cargo.toml",
        "--stress-count 2",
    ] {
        rig.check(&format!("{run} {word}"), 0, None).await;
    }
    // A command the shell reads is not one run of one tool.
    rig.check("cargo nextest run; true", 0, None).await;
    // A script of the name may run nextest more than once: the file would be the last run's.
    let cargo = rig.env.path[0].join("cargo");
    std::fs::rename(&cargo, rig.env.path[0].join("real")).unwrap();
    rig.program(&cargo, "#!/bin/sh\nreal \"$@\" fails\nreal \"$@\" passes\n");
    rig.check(run, 0, None).await;
    rig.file("test", "true\n");
    rig.check("cargo test", 0, None).await;
}

/// A number the report cannot hold, and numbers that contradict each other, give no counts and no wrong ones.
#[tokio::test(flavor = "multi_thread")]
async fn i1543_a_nextest_file_beyond_what_the_report_holds_gives_no_counts() {
    let rig = Rig::new("i1543-beyond");
    common::nextest_stand_in(&rig.root, "", "");
    let max = u64::from(u32::MAX);
    for (suites, counts) in [
        (&[[max, 0, 0, 0]][..], Some((u32::MAX, 0, 0))),
        (&[[max + 1, 0, 0, 0]], None),
        // More failures than tests, and more skipped than the failures leave.
        (&[[1, 0, 0, 2]], None),
        (&[[3, 2, 0, 2]], None),
        // Each sum: of failures and errors, and of the passed, failed and skipped tests of two suites.
        (&[[max, 0, max, 1]], None),
        (&[[max, 0, 0, 0], [1, 0, 0, 0]], None),
        (&[[max, 0, 0, max], [1, 0, 0, 1]], None),
        (&[[max, max, 0, 0], [1, 1, 0, 0]], None),
    ] {
        rig.file("file", &common::nextest_results(suites));
        rig.check("./cargo nextest run", 0, counts).await;
    }
}

/// What the harness adds is said on the first command it is added to and nowhere else.
#[tokio::test(flavor = "multi_thread")]
async fn i1543_what_is_added_is_said_once() {
    let rig = Rig::new("i1543-said");
    common::cargo_stand_in(&rig.env.path[0]);
    rig.file("nextest", "echo own\n");
    rig.file("test", "echo own\n");
    let mut said = Vec::new();
    for command in ["cargo test", "cargo nextest run", "cargo nextest run -p a"] {
        let step = rig.step(command).await;
        assert_eq!(step.command, command);
        assert!(step.output_tail.ends_with("own\n"), "{step:?}");
        said.push(step.output_tail.matches("hamh report: ").count());
    }
    assert_eq!(said, [0, 1, 0]);
}

/// A report that goes on in a later session of the run says it in one of them: the one that says it keeps the step with the line.
#[tokio::test(flavor = "multi_thread")]
async fn i1543_what_is_added_is_said_once_over_two_sessions() {
    let rig = Rig::new("i1543-sessions");
    common::cargo_stand_in(&rig.env.path[0]);
    rig.file("nextest", "echo own\n");
    let steps = ["cargo nextest run", "cargo nextest run -p a"].map(planned);
    let first = rig.step("cargo nextest run").await;
    assert!(first.output_tail.contains(SAID), "{first:?}");
    // What session 1 stored: with the line, and with outputs that were left out to fit the store.
    for (at, output, said) in [(0, first.output_tail.as_str(), 0), (1, "", 1)] {
        let done = TestStep {
            output_tail: output.to_string(),
            ..first.clone()
        };
        let second = goes_on_after(2, done, &steps);
        assert_eq!(
            rig.said_by(&format!("second{at}"), &steps, &second).await,
            said
        );
        // Session 2 settled nothing new, and session 3 reads what that one stored.
        let third = goes_on_after(3, second.settled_step(0, &steps[0], 1), &steps);
        assert_eq!(
            rig.said_by(&format!("third{at}"), &steps, &third).await,
            said
        );
    }
    // A step that session 1 did not end runs again, and its earlier output with the line is gone.
    let mut cut = first.clone();
    cut.exit_code = None;
    cut.counts_from = Some("not run".into());
    cut.output_tail = format!("NOT RUN: {LEFT}\n{}", first.output_tail);
    let second = goes_on_after(2, cut, &steps);
    assert_eq!(rig.said_by("cut", &steps, &second).await, 1);
}

/// How a command that waits for a later session is listed.
const LEFT: &str = "left for the next session of this run";

/// Session `turn` of a run, whose session before stored `first` and left the second of `steps`.
fn goes_on_after(turn: u32, first: TestStep, steps: &[PlannedStep]) -> GoesOn {
    let mut part = TestReport::without_steps("R1", "h", TestReportStatus::Ran, None);
    let (role, source) = (first.role, first.source);
    let left = TestStep::not_run(role, source, &steps[1].command, LEFT, None);
    part.steps = vec![first, left];
    let from = turn - 1;
    let session = ReportSession {
        from: Some(from),
        longest: true,
    };
    let mut goes_on = GoesOn::of(turn, Some(session), false);
    let report = Box::new(part);
    goes_on.after(steps, Earlier::Part { from, report });
    goes_on
}

impl Rig {
    /// How often the steps that a session runs say what the harness adds.
    async fn said_by(&self, work: &str, steps: &[PlannedStep], goes_on: &GoesOn) -> usize {
        let env = RunEnv {
            work: self.root.join(work),
            ..self.env.clone()
        };
        std::fs::create_dir(&env.work).unwrap();
        let (done, _, _) = run_planned_until(
            &env,
            steps,
            &PlanNotes::default(),
            &self.root,
            &Settings::from_vars(&|_| None),
            TimeEnd::Deadline,
            goes_on,
            Instant::now(),
            &Progress::new(EventRecorder::new("R1", "direct")),
            &[],
            &[],
            &Cancel::never(),
        )
        .await;
        assert_eq!(done[1].exit_code, Some(0), "{done:?}");
        let ran = done.iter().filter(|s| !s.is_not_run());
        ran.map(|s| s.output_tail.matches(SAID).count()).sum()
    }
}
