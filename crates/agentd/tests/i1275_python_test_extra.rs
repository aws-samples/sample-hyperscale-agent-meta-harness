//! Issue 1275: the first prompt names a declared Python test extra that the session's Python does not have.
//!
//! Another project's run declared its test packages in an extra of `pyproject.toml`; the session's Python lacked them, and the agent spent
//! steps on `ModuleNotFoundError` before it installed the pinned version by hand. The clean-checkout report already installs the test extra
//! (issue 1250, `report::plan`). The same rule now tells the engine, in one harness line before the text of the first prompt, which extra is
//! not installed and the command that installs it for the session's Python. A tree without such an extra, or one whose packages the
//! session's Python has, gets the first prompt of today, byte for byte.
//!
//! The harness asks the engine's own `python3` (the first on the engine's search path). The tests name packages that no index has
//! (`i1275-never-installed`) and put a `python3` in front of the search path that starts the real one with a folder of installed metadata
//! (`i1275-present` 1.0), so they depend on no package of the machine and install nothing.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::report::plan::{Plan, plan};
use direct_support::{BUCKET, Direct, Opts, PROMPT, RUN};
use harness_protocol::direct::{DirectSlice, TestStepRole, s3 as keys};
use harness_protocol::runtime::{RepoSource, TurnOutcome};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// A project whose `test` extra names a package the stand-in Python has and one that no index has.
const MISSING_PYPROJECT: &str = "[project]\nname = \"exact\"\nversion = \"0.1.0\"\ndependencies = []\n\n[project.optional-dependencies]\ntest = [\"i1275-present==1.0\", \"i1275-never-installed==1.0\"]\n";

/// The line the first prompt carries for [`MISSING_PYPROJECT`]: the extra, the package the Python lacks and the install command. The
/// command installs `[project] dependencies` too, so the line asks for the test packages (the review of issue 1275).
const MISSING_LINE: &str = "Python test packages (written by the harness): pyproject.toml declares the extra `test` for the tests, and the session's python3 does not have i1275-never-installed. Install the test packages once, before you run the tests: `python3 -m pip install --user -q i1275-present==1.0 i1275-never-installed==1.0`.";

/// The python3 on the test's own `PATH`, which the stand-in starts.
fn real_python3() -> PathBuf {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|d| d.join("python3"))
        .find(|p| p.is_file())
        .expect("a python3 on the PATH of the test")
}

/// A folder with a `python3` that starts the real one with a site folder holding the metadata of `i1275-present` 1.0, as pip leaves it.
fn python_with_present_package(label: &str) -> PathBuf {
    let dir = common::scratch(label);
    let info = dir.join("site").join("i1275_present-1.0.dist-info");
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(
        info.join("METADATA"),
        "Metadata-Version: 2.1\nName: i1275-present\nVersion: 1.0\n",
    )
    .unwrap();
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let python = bin.join("python3");
    std::fs::write(
        &python,
        format!(
            "#!/bin/sh\nPYTHONPATH='{}' exec '{}' \"$@\"\n",
            dir.join("site").display(),
            real_python3().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

/// A run of the rig on a repository that holds `pyproject`, with the stand-in Python in front of the engine's search path. The report is
/// off: it would plan the tree, and these tests look at the first prompt only.
fn opts_with(pyproject: &'static str, label: &str) -> Opts {
    let bin = python_with_present_package(label);
    Opts {
        repo_files: vec![("pyproject.toml", pyproject)],
        report_tests: Some(false),
        edit_cfg: Some(Box::new(move |c| c.engine_path.insert(0, bin))),
        ..Opts::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1275_a_declared_test_extra_whose_package_is_missing_gets_the_line_with_the_install_command()
 {
    let d = Direct::start(opts_with(MISSING_PYPROJECT, "i1275-missing")).await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        d.prompts_received(),
        [format!("{MISSING_LINE}\n\n{PROMPT}")],
        "the line names the missing package and the command, before the user's text as typed"
    );
}

/// A guard, green at the base too: a tree with no test extra, one whose extra the session's Python has, and one the report's rule takes no
/// extra from get the first prompt of today.
#[tokio::test(flavor = "multi_thread")]
async fn i1275_no_extra_or_its_packages_present_gives_the_first_prompt_of_today() {
    for (label, pyproject) in [
        // Only an extra of another name.
        (
            "i1275-dev-only",
            "[project]\nname = \"exact\"\ndependencies = [\"i1275-never-installed\"]\n\n[project.optional-dependencies]\ndev = [\"i1275-never-installed\"]\n",
        ),
        // The packages of the extra are installed.
        (
            "i1275-present",
            "[project]\nname = \"exact\"\ndependencies = []\n\n[project.optional-dependencies]\ntest = [\"i1275-present==1.0\"]\n",
        ),
        // Only packages the image carries: the report's rule takes no extra.
        (
            "i1275-image",
            "[project]\nname = \"exact\"\n\n[project.optional-dependencies]\ntest = [\"pytest\", \"pluggy\"]\n",
        ),
        // A requirement the report's rule does not take (a URL).
        (
            "i1275-url",
            "[project]\nname = \"exact\"\n\n[project.optional-dependencies]\ntest = [\"i1275-never-installed @ https://example.invalid/x.whl\"]\n",
        ),
    ] {
        let d = Direct::start(opts_with(pyproject, label)).await;
        let (_, resp) = d.invoke().await;
        assert_eq!(resp.outcome, TurnOutcome::Completed, "{label}: {resp:?}");
        assert_eq!(d.prompts_received(), [PROMPT.to_string()], "{label}");
    }
    // The rig's own repository has no pyproject.toml at all.
    let plain = Direct::start(Opts::default()).await;
    plain.invoke().await;
    assert_eq!(plain.prompts_received(), [PROMPT.to_string()]);
}

/// The stage switch (`AGENTD_DIRECT_TEST_EXTRA_LINE`) of a real `agentd serve`: `off` gives the first prompt of today for a tree whose
/// extra lacks a package, and the same tree with the switch unset gets the line.
#[tokio::test(flavor = "multi_thread")]
async fn i1275_the_stage_switch_off_gives_the_first_prompt_of_today() {
    let off = Direct::start_process(Opts {
        agentd_env: vec![("AGENTD_DIRECT_TEST_EXTRA_LINE", "off".to_string())],
        ..opts_with(MISSING_PYPROJECT, "i1275-switch-off")
    })
    .await;
    off.invoke().await;
    assert_eq!(off.prompts_received(), [PROMPT.to_string()]);
    let on = Direct::start_process(opts_with(MISSING_PYPROJECT, "i1275-switch-on")).await;
    on.invoke().await;
    assert_eq!(
        on.prompts_received(),
        [format!("{MISSING_LINE}\n\n{PROMPT}")],
        "unset, the switch is on"
    );
}

/// A requirement with an environment marker may not apply to the session's Python (pip skips it then): it is not asked about, so an
/// extra whose other packages are present gets no line.
#[tokio::test(flavor = "multi_thread")]
async fn i1275_a_requirement_with_an_environment_marker_is_not_asked_about() {
    let d = Direct::start(opts_with(
        "[project]\nname = \"exact\"\n\n[project.optional-dependencies]\ntest = [\"i1275-present==1.0\", \"i1275-never-installed==1.0; python_version < '3'\"]\n",
        "i1275-marker",
    ))
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
}

/// A later session runs in a new machine, whose Python has none of what the earlier session installed: its first prompt (the harness's
/// prompt of a later session) carries the line too, before the rest.
#[tokio::test(flavor = "multi_thread")]
async fn i1275_a_later_session_gets_the_line_too() {
    let d1 = Direct::start(opts_with(MISSING_PYPROJECT, "i1275-slice-1")).await;
    let (_, resp) = d1.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d1.summary();
    let (base, head) = (s.git.base_sha.unwrap(), s.git.head_sha.unwrap());
    let bundle = d1.aws.get(&keys::bundle_key(RUN)).unwrap();
    let mut d2 = Direct::start(opts_with(MISSING_PYPROJECT, "i1275-slice-2")).await;
    d2.aws.put(&keys::bundle_key_t(RUN, 1), bundle);
    d2.req.turn = 2;
    d2.req.runtime_session_id = format!("{RUN}-direct-g00000002");
    d2.req.repo = RepoSource::S3Bundle {
        uri: keys::uri(BUCKET, &keys::bundle_key_t(RUN, 1)),
    };
    d2.req.slice = Some(DirectSlice {
        last: true,
        base_sha: Some(base),
        restore_head: Some(head),
        sessions_before: Some(1),
        brief: Some("The first slice wrote work.txt.".to_string()),
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok: false,
    });
    d2.invoke().await;
    let prompts = d2.prompts_received();
    assert!(!prompts.is_empty());
    assert!(
        prompts[0].starts_with(&format!("{MISSING_LINE}\n\n")),
        "{}",
        prompts[0]
    );
    assert!(prompts[0].contains(PROMPT.trim_end()), "{}", prompts[0]);
}

// ---- the review of issue 1275: the check cannot be shadowed, the wording, a check that cannot say ---------------------------------

/// The line after the review, the same text as [`MISSING_LINE`]: "the test packages" (the command installs `[project] dependencies`
/// too).
const FIXED_LINE: &str = MISSING_LINE;

/// The review's wording: the install command also installs the project's dependencies, so the line asks for the test packages.
#[tokio::test(flavor = "multi_thread")]
async fn d1275hfix_the_line_asks_to_install_the_test_packages() {
    let d = Direct::start(opts_with(MISSING_PYPROJECT, "d1275hfix-wording")).await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(d.prompts_received(), [format!("{FIXED_LINE}\n\n{PROMPT}")]);
}

/// A module at the root of the repository with the name of a standard module the check imports (`email`, which `importlib.metadata`
/// imports) is not imported by the check: the check's first statement takes the folder it runs in off its import path, and the line
/// comes as for any tree whose extra lacks a package.
#[tokio::test(flavor = "multi_thread")]
async fn d1275hfix_a_module_at_the_repository_root_does_not_shadow_the_check() {
    let d = Direct::start(Opts {
        repo_files: vec![
            ("pyproject.toml", MISSING_PYPROJECT),
            (
                "email.py",
                "raise ImportError(\"the email module of the repository\")\n",
            ),
        ],
        ..opts_with(MISSING_PYPROJECT, "d1275hfix-shadow")
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        d.prompts_received(),
        [format!("{FIXED_LINE}\n\n{PROMPT}")],
        "the check imported the standard email module, not the repository's"
    );
}

/// A guard, green at the base too: a check that cannot say gives no line, and the first prompt is the one of today. The stand-in python3
/// prints the name of the missing package, as a real check would, and then exits 1: only the exit code keeps the line out.
#[tokio::test(flavor = "multi_thread")]
async fn d1275hfix_a_check_that_exits_non_zero_gives_the_first_prompt_of_today() {
    let bin = common::scratch("d1275hfix-exit-1").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let python = bin.join("python3");
    std::fs::write(&python, "#!/bin/sh\necho i1275-never-installed\nexit 1\n").unwrap();
    std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
    let d = Direct::start(Opts {
        repo_files: vec![("pyproject.toml", MISSING_PYPROJECT)],
        report_tests: Some(false),
        edit_cfg: Some(Box::new(move |c| c.engine_path.insert(0, bin))),
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
}

// ---- the second review of issue 1275: the check works on a Python older than 3.11 -----------------------------------------------

/// A folder with a `python3` that behaves as Python 3.10 and older do: it refuses `-P` (`Unknown option: -P`, exit 2) and does not know
/// `PYTHONSAFEPATH`; otherwise it starts the real one with the site folder of [`python_with_present_package`].
fn python_older_than_3_11(label: &str) -> PathBuf {
    let bin = python_with_present_package(label);
    let python = bin.join("python3");
    let newer = bin.join("python3-newer");
    std::fs::rename(&python, &newer).unwrap();
    std::fs::write(
        &python,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do\n  case \"$a\" in\n    -c) break ;;\n    -P) echo 'Unknown option: -P' >&2; exit 2 ;;\n  esac\ndone\nunset PYTHONSAFEPATH\nexec '{}' \"$@\"\n",
            newer.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

/// The second review of issue 1275: a session whose first `python3` is older than 3.11 gets the line too (the check uses no option those
/// interpreters refuse).
#[tokio::test(flavor = "multi_thread")]
async fn d1275hfixfix_a_python_older_than_3_11_gets_the_line() {
    let bin = python_older_than_3_11("d1275hfixfix-old");
    let d = Direct::start(Opts {
        repo_files: vec![("pyproject.toml", MISSING_PYPROJECT)],
        report_tests: Some(false),
        edit_cfg: Some(Box::new(move |c| c.engine_path.insert(0, bin))),
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        d.prompts_received(),
        [format!("{MISSING_LINE}\n\n{PROMPT}")],
        "a python3 older than 3.11 refused the check's options"
    );
}

/// The second review of issue 1275: on a Python older than 3.11 a module at the root of the repository (`email.py`, which
/// `importlib.metadata` imports) does not shadow the check either: the program itself takes the folder it runs in off the import path
/// before it imports a standard module.
#[tokio::test(flavor = "multi_thread")]
async fn d1275hfixfix_a_root_module_does_not_shadow_the_check_on_a_python_older_than_3_11() {
    let bin = python_older_than_3_11("d1275hfixfix-old-shadow");
    let d = Direct::start(Opts {
        repo_files: vec![
            ("pyproject.toml", MISSING_PYPROJECT),
            (
                "email.py",
                "raise ImportError(\"the email module of the repository\")\n",
            ),
        ],
        report_tests: Some(false),
        edit_cfg: Some(Box::new(move |c| c.engine_path.insert(0, bin))),
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        d.prompts_received(),
        [format!("{MISSING_LINE}\n\n{PROMPT}")],
        "the check imported the repository's email module, or refused its options"
    );
}

// ---- the report's rule is unchanged (a guard, green at the base too) ---------------------------------------------------------------

const VENV: &str =
    "python3 -m venv --system-site-packages .ham-venv && .ham-venv/bin/python -m pip install -q";

/// The setup step the report plans for a tree with a logged pytest run and `pyproject`, if any.
fn setup_of(label: &str, pyproject: &str) -> Option<String> {
    let root = common::scratch(label).join("tree");
    for (rel, text) in [
        (
            ".ham/lifecycle/LOG.md",
            "RUN | python3 -m pytest -q | exit 0 | pass 3 fail 0 | ok\n",
        ),
        ("pyproject.toml", pyproject),
        ("tests/test_a.py", "def test_a():\n    pass\n"),
    ] {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    setup_in(&root)
}

fn setup_in(root: &Path) -> Option<String> {
    match plan(root) {
        Plan::Steps(s) => s
            .iter()
            .find(|s| s.role == TestStepRole::Setup)
            .map(|s| s.command.clone()),
        Plan::NoCommand(why) => panic!("no steps: {why}"),
    }
}

#[test]
fn i1275_the_reports_install_rule_gives_the_same_extra_as_before() {
    // `test` is looked for before `tests` and `testing`, whatever the order of the file; the dependencies of the project come first.
    assert_eq!(
        setup_of(
            "i1275-order",
            "[project]\nname = \"exact\"\ndependencies = [\"numpy>=2\"]\n\n[project.optional-dependencies]\ntesting = [\"hypothesis\"]\ntest = [\"mpmath==1.4.1\"]\n",
        ),
        Some(format!("{VENV} 'numpy>=2' mpmath==1.4.1"))
    );
    assert_eq!(
        setup_of(
            "i1275-testing",
            "[project]\nname = \"exact\"\noptional-dependencies = {testing = [\"hypothesis\"], docs = [\"sphinx\"]}\n",
        ),
        Some(format!("{VENV} hypothesis"))
    );
    // The project with one of its own extras is left out.
    assert_eq!(
        setup_of(
            "i1275-own",
            "[project]\nname = \"exact\"\n\n[project.optional-dependencies]\ntests = [\"exact[fast]\", \"mpmath\"]\n",
        ),
        Some(format!("{VENV} mpmath"))
    );
    // No step: image packages only, an option of pip, a URL, an extra of another name.
    for (label, pyproject) in [
        (
            "i1275-r-image",
            "[project]\nname = \"exact\"\n\n[project.optional-dependencies]\ntest = [\"pytest\"]\n",
        ),
        (
            "i1275-r-option",
            "[project]\nname = \"exact\"\n\n[project.optional-dependencies]\ntest = [\"-e .\", \"mpmath\"]\n",
        ),
        (
            "i1275-r-url",
            "[project]\nname = \"exact\"\n\n[project.optional-dependencies]\ntest = [\"mpmath @ https://example.invalid/m.whl\"]\n",
        ),
        (
            "i1275-r-dev",
            "[project]\nname = \"exact\"\n\n[project.optional-dependencies]\ndev = [\"mpmath\"]\n",
        ),
    ] {
        assert_eq!(setup_of(label, pyproject), None, "{label}");
    }
}
