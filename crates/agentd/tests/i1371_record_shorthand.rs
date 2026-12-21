//! Issue 1371: the clean-checkout test report runs no text of a record file inside `$( )`, backquotes or a `<...>` placeholder.
//!
//! A run with no test command delivered a lifecycle log whose rows wrote the agent's own shorthand where the command's arguments were:
//! `MTP_REQUIRE_LEAN=1 python3 -m pytest -q $(goal check 2 files: 28 files)`. `goal` is no program, the substitution expanded to nothing, and
//! the report ran `pytest -q` at the root of the clean checkout, which stopped at collection errors: a run that tested nothing read as the
//! suite's result. Two later rows wrote the same shorthand as `<goal check 2 files>`. Now a command of the lifecycle log or of the goal card
//! that holds such text is marked not run, `could not read the command`, with a second line that starts `could not run as written`, and the
//! report goes on with the next command.
//!
//! The steps run a stand-in `python3` made here, through the module's own `run_steps`. With the change no process is started for the rows
//! that hold `$(`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::report::plan::{Plan, PlannedStep, plan};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::RunEnv;
use agentd::direct::report::{Settings, run_steps};
use agentd::events::EventRecorder;
use harness_protocol::direct::{TestCommandSource, TestReport, TestReportStatus, TestStep};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Lines 37, 42 and 43 of the delivered log, word for word.
const ROW_37: &str = "RUN | MTP_REQUIRE_LEAN=1 python3 -m pytest -q $(goal check 2 files: 28 files) (commit 924cad3f) | exit 1 | pass 815 fail 1 | 1 failed, 815 passed, 5 skipped in 3229.04s (0:53:49): FAILED tests/data/test_outcome_isolation.py::test_parallel_guarded_workers_still_run_and_log_every_selected_test";
const ROW_42: &str = "RUN | MTP_REQUIRE_LEAN=1 python3 -m pytest -q <goal check 2 files> (VERIFY, a87b6e9b) | exit 1 | pass 815 fail 1 | 1 failed, 815 passed, 5 skipped in 3235.03s (0:53:55) (the TMPDIR-length node, same at BASE)";
const ROW_43: &str = "RUN | TMPDIR=/tmp/s MTP_REQUIRE_LEAN=1 python3 -m pytest -q -rs <goal check 2 files> (VERIFY, fe704314) | exit 0 | pass 816 fail 0 | 816 passed, 5 skipped in 3217.72s (0:53:37)";
/// A later row whose command is plain words: it runs.
const PLAIN_ROW: &str = "RUN | python3 -m pytest -q | exit 0 | pass 3 fail 0 | 3 passed in 0.01s";

/// The shorthand of row 37 as the command of a goal-card check.
const CARD_COMMAND: &str =
    "MTP_REQUIRE_LEAN=1 python3 -m pytest -q $(goal check 2 files: 28 files)";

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

/// A stand-in `python3` that acts as `python3 -m pytest` does in a tree whose three tests pass.
fn stand_in_python() -> PathBuf {
    let bin = common::scratch("i1371-bin");
    let program = bin.join("python3");
    std::fs::write(
        &program,
        "#!/bin/sh\nif [ \"$1\" = -m ] && [ \"$2\" = pytest ]; then echo '...'; echo '3 passed in 0.01s'; exit 0; fi\nexit 9\n",
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

fn env_for(bin: &Path) -> RunEnv {
    RunEnv {
        sandbox: None,
        work: common::scratch("i1371-work"),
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

async fn run_all(root: &Path, planned: &[PlannedStep]) -> Vec<TestStep> {
    let settings = Settings {
        enabled: true,
        budget: Duration::from_secs(60),
        step: Duration::from_secs(30),
        tail: 4096,
        guess_workspace: true,
        guess_build: None,
    };
    let progress = Progress::new(EventRecorder::new("R1", "direct"));
    let (done, _, _) = run_steps(
        &env_for(&stand_in_python()),
        planned,
        root,
        &settings,
        Instant::now(),
        &progress,
        &[],
        &[],
    )
    .await;
    done
}

/// The step is marked not run as the issue asks: the reason, a second line that starts `could not run as written`, no exit code.
fn assert_marked(s: &TestStep) {
    assert!(s.is_not_run(), "the step ran: {s:?}");
    assert_eq!(
        s.not_run_reason(),
        Some("could not read the command"),
        "{s:?}"
    );
    let second = s.output_tail.lines().nth(1).unwrap_or_default();
    assert!(
        second.starts_with("could not run as written"),
        "second line {second:?} of {s:?}"
    );
    assert_eq!(s.exit_code, None, "{s:?}");
    assert_eq!(s.counts, None, "{s:?}");
}

fn sources(planned: &[PlannedStep]) -> Vec<(&str, TestCommandSource)> {
    planned
        .iter()
        .map(|s| (s.command.as_str(), s.source))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn i1371_the_three_rows_of_the_issue_are_not_run_and_the_later_plain_row_runs() {
    let log = [ROW_37, ROW_42, ROW_43, PLAIN_ROW].join("\n") + "\n";
    let root = tree("i1371-log", &[(".ham/lifecycle/LOG.md", &log)]);
    let planned = steps(&root);
    // The plan rules stay as they are: each row is a step of the plan, in the order of the log. A note in parentheses after a placeholder
    // stays on the command, as the notes rule of the log leaves it after shell syntax.
    assert_eq!(
        sources(&planned),
        [
            (
                "MTP_REQUIRE_LEAN=1 python3 -m pytest -q $(goal check 2 files: 28 files)",
                TestCommandSource::LifecycleLog
            ),
            (
                "MTP_REQUIRE_LEAN=1 python3 -m pytest -q <goal check 2 files> (VERIFY, a87b6e9b)",
                TestCommandSource::LifecycleLog
            ),
            (
                "TMPDIR=/tmp/s MTP_REQUIRE_LEAN=1 python3 -m pytest -q -rs <goal check 2 files> (VERIFY, fe704314)",
                TestCommandSource::LifecycleLog
            ),
            ("python3 -m pytest -q", TestCommandSource::LifecycleLog),
        ]
    );
    let done = run_all(&root, &planned).await;
    assert_eq!(done.len(), 4, "{done:?}");
    for s in &done[..3] {
        assert_marked(s);
    }
    // The report goes on: the later row ran with its exit code.
    assert!(!done[3].is_not_run(), "{:?}", done[3]);
    assert_eq!(done[3].exit_code, Some(0), "{:?}", done[3]);
    assert_eq!(done[3].command, "python3 -m pytest -q");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1371_a_goal_card_check_with_a_command_substitution_is_marked_the_same() {
    let card = format!("# Goal\n\nMEASURABLE:\n1. `{CARD_COMMAND}` -> exit 0\n");
    let root = tree("i1371-card", &[(".ham/lifecycle/GOAL.md", &card)]);
    let planned = steps(&root);
    assert_eq!(
        sources(&planned),
        [(CARD_COMMAND, TestCommandSource::GoalCard)]
    );
    let done = run_all(&root, &planned).await;
    assert_eq!(done.len(), 1, "{done:?}");
    assert_marked(&done[0]);
}

/// A backquote and a `$(` inside single quotes in a row of the log are the engine's note as well: `bash -c '...'` would run the text
/// inside the quotes. Both are marked; the plain row after them runs.
#[tokio::test(flavor = "multi_thread")]
async fn i1371_a_backquote_and_a_substitution_inside_single_quotes_in_a_log_row_are_marked() {
    let log = [
        "RUN | python3 -m pytest -q `goal check files` | exit 0 | pass 3 fail 0 | 3 passed",
        "RUN | python3 -m pytest -q --deselect '$(goal check 2 files)' | exit 0 | pass 3 fail 0 | 3 passed",
        PLAIN_ROW,
    ]
    .join("\n")
        + "\n";
    let root = tree("i1371-quotes", &[(".ham/lifecycle/LOG.md", &log)]);
    let planned = steps(&root);
    assert_eq!(
        sources(&planned),
        [
            (
                "python3 -m pytest -q `goal check files`",
                TestCommandSource::LifecycleLog
            ),
            (
                "python3 -m pytest -q --deselect '$(goal check 2 files)'",
                TestCommandSource::LifecycleLog
            ),
            ("python3 -m pytest -q", TestCommandSource::LifecycleLog),
        ]
    );
    let done = run_all(&root, &planned).await;
    assert_eq!(done.len(), 3, "{done:?}");
    assert_marked(&done[0]);
    assert_marked(&done[1]);
    assert_eq!(done[2].exit_code, Some(0), "{:?}", done[2]);
}

/// The Tests line names the step with the whole detail: the summary cuts the reason and the detail to 120 characters, and the kind and the
/// file must fit.
#[tokio::test(flavor = "multi_thread")]
async fn i1371_the_tests_line_names_the_kind_and_the_file_in_full() {
    let log = [ROW_37, PLAIN_ROW].join("\n") + "\n";
    let root = tree("i1371-sentence", &[(".ham/lifecycle/LOG.md", &log)]);
    let done = run_all(&root, &steps(&root)).await;
    let detail = done[0].output_tail.lines().nth(1).unwrap().to_string();
    let report = TestReport {
        schema_version: 1,
        run_id: "R1".into(),
        head_sha: "a".repeat(40),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: None,
        duration_ms: 1,
        steps: done,
        summary: None,
    };
    report.validate("R1", &"a".repeat(40)).unwrap();
    let sentence = report.summary().sentence();
    assert!(
        sentence.contains(&format!("(could not read the command: {detail})")),
        "{sentence}"
    );
    assert!(detail.contains("run log"), "{detail}");
}

/// The placeholders of the issue as rows of the log are marked, and the same runner with a redirect is no placeholder: each such row runs
/// with its exit code. The rows are planned in the order of the log.
#[tokio::test(flavor = "multi_thread")]
async fn i1371_placeholder_rows_are_marked_and_redirect_rows_run() {
    let placeholders = [
        "python3 -m pytest -q <goal check 2 files>",
        "python3 -m pytest -q <cone, gate_m1b f8, lean_library nodes>",
        "python3 -m pytest -q <test_file>",
    ];
    let redirects = [
        "python3 -m pytest -q < /dev/null",
        "python3 -m pytest -q <in.txt >out.txt",
        "python3 -m pytest -q 2>err.txt",
        "python3 -m pytest -q <in.txt 2>err.txt",
    ];
    let log: String = placeholders
        .iter()
        .chain(redirects.iter())
        .map(|c| format!("RUN | {c} | exit 0 | pass 3 fail 0 | 3 passed\n"))
        .collect();
    let root = tree(
        "i1371-placeholders",
        &[(".ham/lifecycle/LOG.md", &log), ("in.txt", "\n")],
    );
    let planned = steps(&root);
    let commands: Vec<&str> = planned.iter().map(|s| s.command.as_str()).collect();
    let expected: Vec<&str> = placeholders
        .iter()
        .chain(redirects.iter())
        .copied()
        .collect();
    assert_eq!(commands, expected);
    let done = run_all(&root, &planned).await;
    assert_eq!(done.len(), 7, "{done:?}");
    for s in &done[..3] {
        assert_marked(s);
    }
    for s in &done[3..] {
        assert!(!s.is_not_run(), "{s:?}");
        assert_eq!(s.exit_code, Some(0), "{s:?}");
    }
}

/// Nothing is started for a marked row, not even the shell's syntax check: a stand-in `sh` ahead on the search path writes one line to a file
/// each time it starts, and after the three rows of the issue and a plain row (which runs as an argument vector, with no shell) the file is
/// not there.
#[tokio::test(flavor = "multi_thread")]
async fn i1371_no_shell_starts_for_the_marked_rows() {
    let log = [ROW_37, ROW_42, ROW_43, PLAIN_ROW].join("\n") + "\n";
    let root = tree("i1371-no-shell", &[(".ham/lifecycle/LOG.md", &log)]);
    let watch = common::scratch("i1371-sh-bin");
    let calls = watch.join("sh.calls");
    let sh = watch.join("sh");
    std::fs::write(
        &sh,
        format!("#!/bin/sh\necho started >> '{}'\nexit 0\n", calls.display()),
    )
    .unwrap();
    std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut env = env_for(&stand_in_python());
    env.path.insert(0, watch.clone());
    let settings = Settings {
        enabled: true,
        budget: Duration::from_secs(60),
        step: Duration::from_secs(30),
        tail: 4096,
        guess_workspace: true,
        guess_build: None,
    };
    let progress = Progress::new(EventRecorder::new("R1", "direct"));
    let (done, _, _) = run_steps(
        &env,
        &steps(&root),
        &root,
        &settings,
        Instant::now(),
        &progress,
        &[],
        &[],
    )
    .await;
    assert_eq!(done.len(), 4, "{done:?}");
    assert_eq!(done[3].exit_code, Some(0), "{:?}", done[3]);
    assert!(
        !calls.exists(),
        "a shell started: {:?}",
        std::fs::read_to_string(&calls)
    );
}

/// Issue 1371: a row the report cannot run as written (`run::as_written_detail`) gets no install placement of its own: the Node install
/// goes right before the first row that runs and needs it, not before the marked one.
#[test]
fn i1371_a_marked_row_gets_no_node_install_before_it() {
    use agentd::direct::report::plan::Install;
    let log = [
        "RUN | npm test -- $(goal check 2 files) | exit 0 | pass 3 fail 0 | 3 passed",
        "RUN | npm test | exit 0 | pass 3 fail 0 | 3 passed",
    ]
    .join("\n")
        + "\n";
    let root = tree(
        "i1371-node",
        &[
            (".ham/lifecycle/LOG.md", &log),
            (
                "package.json",
                r#"{"name": "t", "scripts": {"test": "node test.js"}}"#,
            ),
            (
                "package-lock.json",
                r#"{"lockfileVersion": 3, "packages": {}}"#,
            ),
        ],
    );
    let planned = steps(&root);
    let at = |c: &str| {
        planned
            .iter()
            .position(|s| s.command == c)
            .unwrap_or_else(|| panic!("{c}: {planned:?}"))
    };
    let marked = at("npm test -- $(goal check 2 files)");
    let plain = at("npm test");
    let install = at("npm ci");
    assert!(
        agentd::direct::report::run::as_written_detail(&planned[marked]).is_some(),
        "{planned:?}"
    );
    assert!(
        install > marked && install < plain,
        "TRIGGER PRESENT: the Node install is placed before the marked row: {:?}",
        planned
            .iter()
            .map(|s| s.command.as_str())
            .collect::<Vec<_>>()
    );
    assert_ne!(planned[marked].install, Some(Install::Node), "{planned:?}");
    assert_eq!(planned[plain].install, Some(Install::Node), "{planned:?}");
}
