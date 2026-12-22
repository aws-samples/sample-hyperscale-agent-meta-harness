//! The clean-checkout test report reads a command before it runs it. The report takes the commands of the run's lifecycle log
//! (`RUN | <command> | exit N | pass P fail F | <summary>`), and a model writes notes into that column: `python3 -m unittest pkg.test_mod
//! (3 tests)`. Handed to `sh -c` as written, that line ends in `syntax error near unexpected token '('` and exit 2, and the card said "exited 2; the
//! runner's test counts could not be read" for a suite that passes (seen in a live run).
//!
//! These cases go through the public planner and the public step runner. The program the steps start is a stand-in called `python3` that prints the
//! arguments it was given, so the cases show what reached it. Plain commands run with a search path that holds no `sh` at all: nothing may
//! start a shell for them.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::report::command::{Parsed, classify, strip_notes};
use agentd::direct::report::plan::{Install, Plan, PlanNotes, PlannedStep, plan};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::{
    COULD_NOT_START, RunEnv, run_step, setup_stops_the_run, shell_check, skipped_for_setup,
    start_failure_cause,
};
use agentd::direct::report::{Settings, run_planned};
use agentd::events::EventRecorder;
use harness_protocol::direct::{
    LoggedRun, TestCommandSource, TestCounts, TestReport, TestReportStatus, TestStep, TestStepRole,
};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Prints every argument, the value of `MODE`, the directory it runs in and a passing `unittest` summary. It uses shell builtins only.
const STAND_IN: &str = "#!/bin/sh\nfor a in \"$@\"; do echo \"ARG[$a]\"; done\necho \"MODE=${MODE-unset}\"\npwd\necho \"Ran 3 tests in 0.002s\"\necho\necho OK\n";

fn stand_in_dir(work: &Path) -> PathBuf {
    let bin = work.join("stand-in");
    std::fs::create_dir_all(&bin).unwrap();
    for (name, body) in [
        ("python3", STAND_IN),
        ("echo", "#!/bin/sh\nprintf STUB-ECHO\n"),
    ] {
        let program = bin.join(name);
        std::fs::write(&program, body).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    bin
}

/// The stand-in first; with `system` the usual directories after it (`sh`, `tail`, `cd` lines need them), without it nothing else: no shell.
fn env_with(work: &Path, system: bool) -> RunEnv {
    let mut path = vec![stand_in_dir(work)];
    if system {
        path.extend([PathBuf::from("/usr/bin"), PathBuf::from("/bin")]);
    }
    RunEnv {
        sandbox: None,
        work: work.to_path_buf(),
        run_as: None,
        path,
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    }
}

fn step_of(command: &str) -> PlannedStep {
    PlannedStep {
        role: TestStepRole::Test,
        source: TestCommandSource::LifecycleLog,
        command: command.to_string(),
        logged: None,
        install: None,
        fallback: None,
    }
}

async fn run_in(env: &RunEnv, cwd: &Path, step: &PlannedStep) -> TestStep {
    run_step(env, step, cwd, Duration::from_secs(30), 4096).await
}

/// Runs `command` in a fresh checkout directory with the stand-in; `system` as in [`env_with`].
async fn run(label: &str, command: &str, system: bool) -> TestStep {
    let work = common::scratch(label);
    let cwd = work.join("checkout");
    std::fs::create_dir_all(cwd.join("sub")).unwrap();
    run_in(&env_with(&work, system), &cwd, &step_of(command)).await
}

fn args_of(step: &TestStep) -> Vec<String> {
    step.output_tail
        .lines()
        .filter_map(|l| l.strip_prefix("ARG["))
        .filter_map(|l| l.strip_suffix(']'))
        .map(str::to_string)
        .collect()
}

fn log_tree(label: &str, log: &str) -> PathBuf {
    let dir = common::scratch(label);
    let file = dir.join(".ham/lifecycle/LOG.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, log).unwrap();
    dir
}

fn planned(dir: &Path) -> Vec<PlannedStep> {
    match plan(dir) {
        Plan::Steps(s) => s,
        Plan::NoCommand(why) => panic!("no steps: {why}"),
    }
}

fn unreadable(s: &TestStep, command: &str) {
    assert!(s.is_not_run(), "{s:?}");
    assert_eq!(
        s.exit_code, None,
        "an unreadable command has no exit code: {s:?}"
    );
    assert_eq!(s.counts, None, "{s:?}");
    assert_eq!(
        s.not_run_reason(),
        Some("could not read the command"),
        "{s:?}"
    );
    assert!(
        s.output_tail
            .starts_with("NOT RUN: could not read the command\n"),
        "{:?}",
        s.output_tail
    );
    assert_eq!(s.command, command, "the step keeps the command text");
}

// ---- the line from the judged run ------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_line_from_the_judged_run_is_planned_without_its_note_and_runs_with_the_real_counts() {
    let dir = log_tree(
        "cmd-evidence",
        "RUN | python3 -m unittest pkg.test_mod (3 tests) | exit 0 | pass 3 fail 0 | OK\n",
    );
    let steps = planned(&dir);
    assert_eq!(steps.len(), 1, "{steps:?}");
    assert_eq!(steps[0].command, "python3 -m unittest pkg.test_mod");
    assert_eq!(
        steps[0].logged,
        Some(LoggedRun {
            exit_code: Some(0),
            passed: Some(3),
            failed: Some(0)
        })
    );
    let work = common::scratch("cmd-evidence-run");
    let s = run_in(&env_with(&work, true), &dir, &steps[0]).await;
    assert_eq!(s.exit_code, Some(0), "{s:?}");
    assert_eq!(
        args_of(&s),
        ["-m", "unittest", "pkg.test_mod"],
        "the note never reaches the program"
    );
    assert_eq!(
        s.counts,
        Some(TestCounts {
            passed: 3,
            failed: 0,
            skipped: 0
        })
    );
    assert_eq!(s.counts_from.as_deref(), Some("unittest"));
}

#[test]
fn notes_in_other_wordings_are_dropped_and_one_command_stays_one_step() {
    let dir = log_tree(
        "cmd-notes",
        "\
RUN | python3 -m unittest pkg.test_mod (3 tests) | exit 0 | pass 3 fail 0 | OK
RUN | python3 -m unittest pkg.test_mod (final run after the last edit) | exit 0 | pass 3 fail 0 | OK
RUN | npm test # all green | exit 0 | pass 3 fail 0 | ok
RUN | cargo test --workspace -> exit 0 | exit 0 | pass 9 fail 0 | ok
RUN | python3 -m pytest -q | 12 tests | exit 0 | pass 12 fail 0 | 12 passed
",
    );
    let commands: Vec<String> = planned(&dir).into_iter().map(|s| s.command).collect();
    assert_eq!(
        commands,
        [
            "python3 -m unittest pkg.test_mod",
            "npm test",
            "cargo test --workspace",
            "python3 -m pytest -q"
        ]
    );
}

#[test]
fn shell_syntax_in_the_command_column_is_kept_as_written() {
    let dir = log_tree(
        "cmd-syntax",
        "\
RUN | cd api && python3 -m pytest -q 2>&1 | tail -5 | exit 0 | pass 4 fail 0 | ok
RUN | python3 -m pytest -q | tee out.txt | exit 0 | pass 3 fail 0 | 3 passed
",
    );
    let commands: Vec<String> = planned(&dir).into_iter().map(|s| s.command).collect();
    assert_eq!(
        commands,
        [
            "cd api && python3 -m pytest -q 2>&1 | tail -5",
            "python3 -m pytest -q | tee out.txt"
        ]
    );
}

// ---- a plain command is an argument vector, not a shell line --------------------------------------------------------------------

#[tokio::test]
async fn a_plain_command_runs_without_a_shell_and_keeps_its_quoted_words() {
    // The search path holds the stand-in and nothing else: there is no `sh` to start.
    let s = run(
        "cmd-plain",
        "python3 -m unittest 'dir with space/test x' plain\\ word",
        false,
    )
    .await;
    assert_eq!(s.exit_code, Some(0), "{s:?}");
    assert_eq!(
        args_of(&s),
        ["-m", "unittest", "dir with space/test x", "plain word"]
    );
}

#[tokio::test]
async fn an_environment_prefix_reaches_the_program_without_a_shell() {
    let s = run("cmd-env", "MODE=\"fast one\" python3 -m unittest x", false).await;
    assert_eq!(s.exit_code, Some(0), "{s:?}");
    assert!(
        s.output_tail.contains("MODE=fast one\n"),
        "{:?}",
        s.output_tail
    );
    assert_eq!(args_of(&s), ["-m", "unittest", "x"]);
}

#[tokio::test]
async fn a_comment_at_the_end_is_not_an_argument() {
    let s = run(
        "cmd-comment",
        "python3 -m unittest x # the whole suite",
        false,
    )
    .await;
    assert_eq!(s.exit_code, Some(0), "{s:?}");
    assert_eq!(args_of(&s), ["-m", "unittest", "x"]);
}

#[tokio::test]
async fn a_word_with_a_hash_inside_is_one_word() {
    let s = run("cmd-hash", "python3 -m unittest suite#1", false).await;
    assert_eq!(args_of(&s), ["-m", "unittest", "suite#1"]);
}

// ---- shell syntax the line clearly intends still goes to the shell --------------------------------------------------------------

#[tokio::test]
async fn a_cd_and_an_and_still_go_through_the_shell() {
    let s = run("cmd-cd", "cd sub && python3 -m unittest x", true).await;
    assert_eq!(s.exit_code, Some(0), "{s:?}");
    assert!(
        s.output_tail.lines().any(|l| l.ends_with("/checkout/sub")),
        "{:?}",
        s.output_tail
    );
    assert_eq!(args_of(&s), ["-m", "unittest", "x"]);
}

#[tokio::test]
async fn a_pipe_to_tail_still_goes_through_the_shell() {
    let s = run("cmd-pipe", "python3 -m unittest x 2>&1 | tail -3", true).await;
    assert_eq!(s.exit_code, Some(0), "{s:?}");
    assert_eq!(
        s.counts,
        Some(TestCounts {
            passed: 3,
            failed: 0,
            skipped: 0
        })
    );
    assert!(
        args_of(&s).is_empty(),
        "tail -3 keeps the end: {:?}",
        s.output_tail
    );
}

#[tokio::test]
async fn a_quoted_operator_is_a_word_and_a_variable_in_double_quotes_goes_to_the_shell() {
    let quoted = run("cmd-quoted", "python3 -m unittest 'a && b; c | d'", false).await;
    assert_eq!(args_of(&quoted), ["-m", "unittest", "a && b; c | d"]);
    // A variable is the shell's to expand, so a word that holds one is shell syntax and the line goes to the shell.
    let var = run("cmd-var", "cd sub && python3 -m unittest \"$PWD\"", true).await;
    let got = args_of(&var);
    assert_eq!(got.len(), 3, "{got:?}");
    assert!(got[2].ends_with("/checkout/sub"), "{got:?}");
}

// ---- a command that cannot be read is not run ------------------------------------------------------------------------------------

#[tokio::test]
async fn an_empty_command_is_not_run() {
    for command in ["", "   ", "# only a note"] {
        let s = run("cmd-empty", command, true).await;
        unreadable(&s, command);
    }
}

#[tokio::test]
async fn a_command_with_an_unbalanced_quote_is_not_run() {
    for command in [
        "python3 -m unittest \"scripts.tests.test_a",
        "python3 -m unittest 'scripts.tests.test_a",
    ] {
        let s = run("cmd-quote", command, true).await;
        unreadable(&s, command);
        assert!(
            args_of(&s).is_empty(),
            "nothing was started: {:?}",
            s.output_tail
        );
    }
}

#[tokio::test]
async fn text_the_shell_cannot_read_is_not_run_and_is_no_exit_code_of_the_suite() {
    // Not from the log column, so no note is cut: the line is run as written, and the shell would say "syntax error" and exit 2.
    let command = "python3 -m unittest pkg.test_mod (3 tests)";
    let s = run("cmd-syntax-err", command, true).await;
    unreadable(&s, command);
    assert!(
        s.output_tail.lines().count() >= 2,
        "the second line says what the reader found: {:?}",
        s.output_tail
    );
}

#[tokio::test]
async fn an_unreadable_command_is_not_a_failure_in_the_summary_of_the_report() {
    let command = "python3 -m unittest pkg.test_mod (3 tests)";
    let s = run("cmd-summary", command, true).await;
    let mut report =
        TestReport::without_steps("01TESTRUN", &"0".repeat(40), TestReportStatus::Ran, None);
    report.steps.push(s);
    let summary = report.summary();
    assert_eq!(summary.claim(), None);
    assert_eq!(summary.failed_command, None);
    assert_eq!(summary.exit_code, None);
    assert!(!summary.all_exit_zero);
    let sentence = summary.sentence();
    assert!(sentence.starts_with("NOT RUN: "), "{sentence}");
    assert!(
        sentence.contains("could not read the command"),
        "{sentence}"
    );
    assert!(sentence.contains("(3 tests)"), "{sentence}");
    assert!(!sentence.contains("exited"), "{sentence}");
}

#[tokio::test]
async fn a_program_that_is_not_installed_keeps_its_own_wording() {
    let s = run(
        "cmd-missing",
        "no-such-tool-for-the-report test --workspace",
        true,
    )
    .await;
    assert!(s.is_not_run(), "{s:?}");
    assert_eq!(
        s.exit_code,
        Some(127),
        "the attempt's own code stays: {s:?}"
    );
    assert_eq!(
        s.not_run_reason(),
        Some("no-such-tool-for-the-report is not installed here")
    );
}

// ---- review of 2026-10-25: what the shell does that a direct start does not -------------------------------------------------------

#[tokio::test]
async fn a_shell_builtin_is_the_builtin_even_when_a_file_of_that_name_is_on_the_path() {
    // The stand-in directory holds an `echo` that prints STUB-ECHO; the shell's own `echo` is what the command always ran.
    let s = run("cmd-builtin", "echo hi", true).await;
    assert_eq!(s.exit_code, Some(0), "{s:?}");
    assert!(s.output_tail.contains("hi"), "{:?}", s.output_tail);
    assert!(!s.output_tail.contains("STUB-ECHO"), "{:?}", s.output_tail);
}

#[tokio::test]
async fn an_executable_script_with_no_interpreter_line_still_runs_through_the_shell() {
    let work = common::scratch("cmd-no-shebang");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let script = cwd.join("run-tests.sh");
    std::fs::write(&script, "echo script-ran-by-the-shell\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let s = run_in(&env_with(&work, true), &cwd, &step_of("./run-tests.sh")).await;
    assert_eq!(s.exit_code, Some(0), "{s:?}");
    assert!(
        s.output_tail.contains("script-ran-by-the-shell"),
        "{:?}",
        s.output_tail
    );
}

#[tokio::test]
async fn a_script_with_an_interpreter_line_runs_directly_by_its_path_in_the_checkout() {
    let work = common::scratch("cmd-shebang");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let script = cwd.join("run-tests.sh");
    std::fs::write(&script, "#!/bin/sh\necho script-with-shebang \"$1\"\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    // No shell on the search path: only a direct start can run it.
    let s = run_in(
        &env_with(&work, false),
        &cwd,
        &step_of("./run-tests.sh 'two words'"),
    )
    .await;
    assert_eq!(s.exit_code, Some(0), "{s:?}");
    assert!(
        s.output_tail.contains("script-with-shebang two words"),
        "{:?}",
        s.output_tail
    );
}

#[tokio::test]
async fn a_failure_of_the_privilege_change_is_not_a_syntax_error() {
    // With a user to run as, the start goes through `setpriv`, which fails (exit 1, a message on standard error) for a user who may not drop
    // groups. The syntax check holds no such change: that failure must not read as "could not read the command". As root nothing fails.
    use std::os::unix::fs::MetadataExt;
    let work = common::scratch("cmd-setpriv");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(cwd.join("sub")).unwrap();
    let me = std::fs::metadata(&cwd).unwrap();
    let mut env = env_with(&work, true);
    env.run_as = Some((me.uid(), me.gid()));
    let s = run_in(&env, &cwd, &step_of("cd sub && python3 -m unittest x")).await;
    assert_ne!(
        s.not_run_reason(),
        Some("could not read the command"),
        "{s:?}"
    );
}

// ---- a setup that cannot be read ------------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_setup_that_cannot_be_read_ends_the_run_of_steps_like_a_failed_setup() {
    // The tests after an install that did not happen would fail for want of what the install brings: a red result the repository did not earn.
    let work = common::scratch("cmd-setup");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let env = env_with(&work, true);
    let setup = |command: &str| PlannedStep {
        role: TestStepRole::Setup,
        ..step_of(command)
    };
    let unread = run_in(
        &env,
        &cwd,
        &setup("pip install -q -r requirements.txt (see the notes)"),
    )
    .await;
    assert!(unread.is_not_run(), "{unread:?}");
    assert!(setup_stops_the_run(&unread), "{unread:?}");
    let failed = run_in(&env, &cwd, &setup("exit 3")).await;
    assert!(setup_stops_the_run(&failed), "{failed:?}");
    let passed = run_in(&env, &cwd, &setup("python3 -m unittest x")).await;
    assert!(!setup_stops_the_run(&passed), "{passed:?}");
    // A setup whose program the session lacks was not run for want of a service: it did not fail, and the tests go on.
    let missing = run_in(&env, &cwd, &setup("no-such-tool-for-the-report fetch")).await;
    assert!(missing.is_not_run(), "{missing:?}");
    assert!(!setup_stops_the_run(&missing), "{missing:?}");
    // A test step that cannot be read is no setup.
    let test = run_in(&env, &cwd, &step_of("python3 -m unittest \"unclosed")).await;
    assert!(test.is_not_run(), "{test:?}");
    assert!(!setup_stops_the_run(&test), "{test:?}");
}

// ---- a command that cannot be started (issue 1484) ------------------------------------------------------------------------------
// The stand-in has an interpreter line that names a file which is not there: the step runner starts it directly and the kernel refuses it
// ("No such file or directory"). No shell reads it, and nothing reaches the network.

/// Adds `name` to the stand-in folder of `work` as a program the kernel cannot start, and returns the folder.
fn unstartable_in(work: &Path, name: &str) -> PathBuf {
    let bin = work.join("stand-in");
    std::fs::create_dir_all(&bin).unwrap();
    let missing = bin.join("no-such-interpreter");
    assert!(!missing.exists());
    let program = bin.join(name);
    std::fs::write(&program, format!("#!{}\n", missing.display())).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

/// The reason of a step whose start the kernel refused with "No such file or directory".
fn not_started_reason() -> String {
    format!(
        "the command could not be started: {}",
        std::io::Error::from_raw_os_error(2)
    )
}

/// The steps of `steps` run through the report's own loop, as a report runs them.
async fn planned_run(
    env: &RunEnv,
    cwd: &Path,
    steps: &[PlannedStep],
) -> (Vec<TestStep>, TestReportStatus) {
    let settings = Settings::from_vars(&|_: &str| None);
    let progress = Progress::new(EventRecorder::new("R1", "direct"));
    let (done, status, _) = run_planned(
        env,
        steps,
        &PlanNotes::default(),
        cwd,
        &settings,
        Instant::now(),
        &progress,
        &[],
        &[],
    )
    .await;
    (done, status)
}

fn setup_of(command: &str) -> PlannedStep {
    PlannedStep {
        role: TestStepRole::Setup,
        ..step_of(command)
    }
}

#[tokio::test]
async fn i1484_a_test_step_that_cannot_be_started_is_not_run_with_no_limit() {
    let work = common::scratch("cmd-1484-test");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let env = env_with(&work, true);
    let bin = unstartable_in(&work, "unstartable-runner");
    let (done, status) = planned_run(&env, &cwd, &[step_of("unstartable-runner --all")]).await;
    assert_eq!(status, TestReportStatus::Ran, "{done:?}");
    assert_eq!(done.len(), 1, "{done:?}");
    let s = &done[0];
    assert!(s.is_not_run(), "{s:?}");
    assert_eq!(
        s.not_run_reason(),
        Some(not_started_reason().as_str()),
        "{s:?}"
    );
    assert_eq!(s.limit_s, None, "{s:?}");
    assert_eq!(s.exit_code, None, "{s:?}");
    assert_eq!(s.counts, None, "{s:?}");
    assert_eq!(s.duration_ms, 0, "{s:?}");
    assert!(!s.timed_out, "{s:?}");
    assert!(
        !s.output_tail.contains(bin.to_string_lossy().as_ref()),
        "{s:?}"
    );
    // The step runner alone gives the same step.
    let alone = run_in(&env, &cwd, &step_of("unstartable-runner --all")).await;
    assert!(alone.is_not_run(), "{alone:?}");
    assert_eq!(alone.not_run_reason(), Some(not_started_reason().as_str()));
    let mut report =
        TestReport::without_steps("01TESTRUN", &"0".repeat(40), TestReportStatus::Ran, None);
    report.steps.push(alone);
    let summary = report.summary();
    assert_eq!(summary.failed_command, None, "{summary:?}");
    assert_eq!(
        summary.sentence(),
        format!(
            "NOT RUN: `unstartable-runner --all` ({}).",
            not_started_reason()
        )
    );
}

#[tokio::test]
async fn i1484_a_setup_that_cannot_be_started_stops_the_tests_behind_it() {
    let work = common::scratch("cmd-1484-setup");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let env = env_with(&work, true);
    let bin = unstartable_in(&work, "unstartable-setup");
    let steps = [
        setup_of("unstartable-setup install"),
        step_of("python3 -m unittest x"),
    ];
    let (done, status) = planned_run(&env, &cwd, &steps).await;
    assert_eq!(done.len(), 2, "{done:?}");
    let setup = &done[0];
    assert!(setup.is_not_run(), "{setup:?}");
    assert_eq!(
        setup.not_run_reason(),
        Some(not_started_reason().as_str()),
        "{setup:?}"
    );
    assert_eq!(setup.limit_s, None, "{setup:?}");
    assert_eq!(setup.exit_code, None, "{setup:?}");
    assert_eq!(setup.duration_ms, 0, "{setup:?}");
    assert!(setup_stops_the_run(setup), "{setup:?}");
    assert_eq!(
        skipped_for_setup(setup),
        "skipped: the setup step `unstartable-setup install` failed"
    );
    let test = &done[1];
    assert!(test.is_not_run(), "{test:?}");
    assert_eq!(
        test.not_run_reason(),
        Some("skipped: the setup step `unstartable-setup install` failed"),
        "{test:?}"
    );
    let scratch = bin.to_string_lossy().to_string();
    for s in &done {
        assert!(!s.output_tail.contains(&scratch), "{s:?}");
    }
    let mut report = TestReport::without_steps("01TESTRUN", &"0".repeat(40), status, None);
    report.steps = done;
    let summary = report.summary();
    assert!(
        !summary.sentence().contains(&scratch),
        "{}",
        summary.sentence()
    );
    assert!(!format!("{summary:?}").contains(&scratch), "{summary:?}");
}

/// Issue 1484: the cause of a start that failed is the text of the system's error code, or the kind of a custom error, never the custom
/// error's own message, which can name a path of the session.
#[test]
fn i1484_the_cause_of_a_failed_start_is_the_os_text_or_the_kind_only() {
    let os = std::io::Error::from_raw_os_error(2);
    assert_eq!(
        start_failure_cause(&os),
        std::io::Error::from_raw_os_error(2).to_string()
    );
    assert!(start_failure_cause(&os).ends_with("(os error 2)"));
    let marker = "/scratch/marker-of-the-session/bin/tool";
    let custom = std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        format!("cannot run {marker}"),
    );
    let cause = start_failure_cause(&custom);
    assert_eq!(cause, std::io::ErrorKind::InvalidInput.to_string());
    assert!(!cause.contains("marker-of-the-session"), "{cause}");
    let other = std::io::Error::other(format!("{marker} is gone"));
    assert_eq!(
        start_failure_cause(&other),
        std::io::ErrorKind::Other.to_string()
    );
    let reason = format!("{COULD_NOT_START}: {}", start_failure_cause(&os));
    assert_eq!(reason, not_started_reason());
    assert!(reason.chars().count() <= 120, "{reason}");
}

/// Issue 1484: a search path that cannot be joined into `PATH` (an entry holds a colon) keeps the command from starting. The step is not run
/// with fixed words for the cause, no limit and no exit code, and the entry's text is not in the reason.
#[tokio::test]
async fn i1484_a_search_path_that_cannot_be_joined_is_not_run_with_fixed_words() {
    let work = common::scratch("cmd-1484-join");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut env = env_with(&work, false);
    let odd = work.join("join-marker:entry");
    std::fs::create_dir_all(&odd).unwrap();
    env.path.push(odd);
    // `python3` is the stand-in of the first entry: a plain command, read and resolved before the search path is joined.
    let (done, status) = planned_run(&env, &cwd, &[step_of("python3 -m unittest x")]).await;
    assert_eq!(status, TestReportStatus::Ran, "{done:?}");
    let s = &done[0];
    assert!(s.is_not_run(), "{s:?}");
    assert_eq!(
        s.not_run_reason(),
        Some("the command could not be started: an entry of the search path holds a colon"),
        "{s:?}"
    );
    assert_eq!(s.limit_s, None, "{s:?}");
    assert_eq!(s.exit_code, None, "{s:?}");
    assert_eq!(s.duration_ms, 0, "{s:?}");
    assert!(!s.output_tail.contains("join-marker"), "{s:?}");
}

/// Issue 1484: a launch the launcher cannot build (a uid split and a sandbox together: `command_argv` refuses it with an error of its own words)
/// keeps the command from starting. The step is not run, its cause is the error's kind, never its message, and it has no limit. Nothing is
/// started: the launcher named here is never run.
#[tokio::test]
async fn i1484_a_launch_that_cannot_be_built_is_not_run_with_the_error_kind() {
    use std::os::unix::fs::MetadataExt;
    let work = common::scratch("cmd-1484-argv");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let me = std::fs::metadata(&cwd).unwrap();
    let mut env = env_with(&work, true);
    env.run_as = Some((me.uid(), me.gid()));
    env.sandbox = Some(agentd::sandbox::Sandbox {
        launcher: work.join("never-run-launcher"),
        policy: std::sync::Arc::new(agentd::sandbox::Policy::for_config(
            &agentd::config::Config::from_vars(|_| None),
            None,
        )),
        identity_helper: None,
    });
    let (done, status) = planned_run(&env, &cwd, &[step_of("python3 -m unittest x")]).await;
    assert_eq!(status, TestReportStatus::Ran, "{done:?}");
    let s = &done[0];
    assert!(s.is_not_run(), "{s:?}");
    assert_eq!(
        s.not_run_reason(),
        Some(
            format!(
                "the command could not be started: {}",
                std::io::ErrorKind::InvalidInput
            )
            .as_str()
        ),
        "{s:?}"
    );
    assert_eq!(s.limit_s, None, "{s:?}");
    assert_eq!(s.exit_code, None, "{s:?}");
    assert!(!s.output_tail.contains("uid split"), "{s:?}");
    assert!(!work.join("never-run-launcher").exists());
}

/// Issue 1484: only a setup whose reason is the not-started words followed by `: ` and a cause stops the steps behind it; a reason that only
/// starts with the same words is another reason, and such a setup did not fail.
#[test]
fn i1484_only_the_not_started_reason_with_its_cause_stops_the_run() {
    let setup = |reason: &str| {
        TestStep::not_run(
            TestStepRole::Setup,
            TestCommandSource::TestCommandFile,
            "make deps",
            reason,
            None,
        )
    };
    let stops = setup(&not_started_reason());
    assert!(setup_stops_the_run(&stops), "{stops:?}");
    for other in [COULD_NOT_START, "the command could not be started later on"] {
        let s = setup(other);
        assert!(s.is_not_run(), "{s:?}");
        assert!(!setup_stops_the_run(&s), "{other:?}: {s:?}");
    }
    // A test step with the reason is no setup.
    let test = TestStep {
        role: TestStepRole::Test,
        ..setup(&not_started_reason())
    };
    assert!(!setup_stops_the_run(&test), "{test:?}");
}

/// Issue 1484: an install the report added (`npm ci`) that cannot be started stops only the test commands that need it, as a failed install
/// does; a command that does not need it still runs.
#[tokio::test]
async fn i1484_an_added_install_that_cannot_be_started_stops_only_the_commands_that_need_it() {
    let work = common::scratch("cmd-1484-install");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let env = env_with(&work, true);
    unstartable_in(&work, "unstartable-npm");
    let install = PlannedStep {
        role: TestStepRole::Setup,
        install: Some(Install::Node),
        ..step_of("unstartable-npm ci")
    };
    let needs = PlannedStep {
        install: Some(Install::Node),
        ..step_of("unstartable-npm test")
    };
    let steps = [install, needs, step_of("python3 -m unittest x")];
    let (done, _) = planned_run(&env, &cwd, &steps).await;
    assert_eq!(done.len(), 3, "{done:?}");
    assert_eq!(
        done[0].not_run_reason(),
        Some(not_started_reason().as_str()),
        "{done:?}"
    );
    assert_eq!(
        done[1].not_run_reason(),
        Some("skipped: the setup step `unstartable-npm ci` failed"),
        "{done:?}"
    );
    assert!(!done[2].is_not_run(), "{done:?}");
    assert_eq!(done[2].exit_code, Some(0), "{done:?}");
}

/// The setups that stopped the tests behind them before issue 1484 still do, with the same words; a setup that cannot be started stops them too.
#[tokio::test]
async fn i1484_the_setups_that_stopped_the_tests_before_still_stop_them() {
    let work = common::scratch("cmd-1484-controls");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let env = env_with(&work, true);
    let unread = "pip install -q -r requirements.txt (see the notes)";
    let (done, _) = planned_run(
        &env,
        &cwd,
        &[setup_of(unread), step_of("python3 -m unittest x")],
    )
    .await;
    assert_eq!(
        done[0].not_run_reason(),
        Some("could not read the command"),
        "{done:?}"
    );
    assert_eq!(
        done[1].not_run_reason(),
        Some(format!("skipped: the setup step `{unread}` could not be read").as_str()),
        "{done:?}"
    );
    let (done, _) = planned_run(
        &env,
        &cwd,
        &[setup_of("exit 3"), step_of("python3 -m unittest x")],
    )
    .await;
    assert!(!done[0].is_not_run(), "{done:?}");
    assert_eq!(done[0].exit_code, Some(3), "{done:?}");
    assert!(done[0].limit_s.is_some(), "{done:?}");
    assert_eq!(
        done[1].not_run_reason(),
        Some("skipped: the setup step `exit 3` failed"),
        "{done:?}"
    );
    unstartable_in(&work, "unstartable-setup");
    let (done, _) = planned_run(
        &env,
        &cwd,
        &[
            setup_of("unstartable-setup"),
            step_of("python3 -m unittest x"),
        ],
    )
    .await;
    assert!(done[0].is_not_run(), "{done:?}");
    assert!(setup_stops_the_run(&done[0]), "{done:?}");
    assert_eq!(
        done[1].not_run_reason(),
        Some("skipped: the setup step `unstartable-setup` failed"),
        "{done:?}"
    );
}

// ---- a launcher that could not start the program (review of issue 1484) ----------------------------------------------------------
// On a stage a step starts behind a launcher: `setpriv` for the uid split, agentd's own sandbox launcher for the Landlock sandbox (behind
// `ham-nobody-exec` on the nobody route, which passes the launcher's code and standard error through). The launcher starts, and a program that
// cannot be started fails inside it. The stand-in launchers here are small Python programs in a scratch folder that behave as the real ones do
// when their exec of the program fails; they switch no user and install no domain, and nothing reaches the network.

/// The exit code of agentd's sandbox launcher when its exec of the program failed (`agentd::sandbox::NOT_STARTED_EXIT`, pinned in
/// `sandbox_cli.rs`). The stand-in gives it as the real launcher does.
const SANDBOX_NOT_STARTED: u8 = 122;

/// How the sandbox launcher's line of [`SANDBOX_NOT_STARTED`] starts (`agentd::sandbox::NOT_STARTED_PREFIX`, pinned in `sandbox_cli.rs`). It is
/// written here, not imported, so these tests build on a tree whose launcher has no such line and fail there on their assertions.
const NOT_STARTED_PREFIX: &str = concat!("agentd sandbox", "-exec: could not start ");

/// The Python interpreter of the stand-in launchers, by its absolute path (the stand-in folder holds a `python3` of its own).
fn python() -> Result<PathBuf, String> {
    ["/usr/bin/python3", "/bin/python3", "/usr/local/bin/python3"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .ok_or_else(|| "no python3 in /usr/bin, /bin or /usr/local/bin".to_string())
}

fn write_program(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A stand-in for agentd's sandbox launcher (its arguments: the subcommand, `--policy-json <json> --`, then the program and its arguments): it
/// executes the program as the real launcher does once its checks pass, and installs no filter and no domain; when that exec fails it prints
/// the launcher's one line ([`NOT_STARTED_PREFIX`] `<program>: <cause>`) and exits with the launcher's code for it.
fn stand_in_sandbox_launcher(dir: &Path, python: &Path) -> PathBuf {
    let p = dir.join("launcher");
    write_program(
        &p,
        &format!(
            "#!{}\nimport os, sys\nprogram = sys.argv[5]\ntry:\n    os.execv(program, sys.argv[5:])\nexcept OSError as e:\n    \
             sys.stderr.write('{NOT_STARTED_PREFIX}%s: %s (os error %d)\\n' % (program, os.strerror(e.errno), e.errno))\n    \
             sys.exit({SANDBOX_NOT_STARTED})\n",
            python.display()
        ),
    );
    p
}

/// A stand-in `setpriv` (util-linux): it skips its options up to `--` and executes the program with `execvp`, as the real one does after it
/// changed the user (this one changes nothing). When that exec fails it prints `setpriv: failed to execute <program>: <strerror>` and exits 127
/// when the program was not found and 126 otherwise, as util-linux's `errexec` does.
fn stand_in_setpriv(dir: &Path, python: &Path) {
    write_program(
        &dir.join("setpriv"),
        &format!(
            "#!{}\nimport errno, os, sys\nargs = sys.argv[sys.argv.index('--') + 1:]\ntry:\n    os.execvp(args[0], args)\nexcept OSError as e:\n    \
             sys.stderr.write('setpriv: failed to execute %s: %s\\n' % (args[0], os.strerror(e.errno)))\n    \
             sys.exit(127 if e.errno == errno.ENOENT else 126)\n",
            python.display()
        ),
    );
}

/// The steps' environment of a stage in the `landlock` mode, with the stand-in launcher in `dir`.
fn sandbox_env(work: &Path, dir: &Path, python: &Path) -> RunEnv {
    let mut env = env_with(work, true);
    env.sandbox = Some(agentd::sandbox::Sandbox {
        launcher: stand_in_sandbox_launcher(dir, python),
        policy: std::sync::Arc::new(agentd::sandbox::Policy::for_config(
            &agentd::config::Config::from_vars(|_| None),
            None,
        )),
        identity_helper: None,
    });
    env
}

/// The steps' environment of a stage in the `uid` mode: a test user (this process's own ids, so no real switch) and the stand-in `setpriv` of
/// `dir` first on the search path, where the launch finds it.
fn setpriv_env(work: &Path, dir: &Path, python: &Path, cwd: &Path) -> RunEnv {
    use std::os::unix::fs::MetadataExt;
    stand_in_setpriv(dir, python);
    let mut env = env_with(work, true);
    env.path.insert(0, dir.to_path_buf());
    let me = std::fs::metadata(cwd).unwrap();
    env.run_as = Some((me.uid(), me.gid()));
    env
}

/// The interpreter of the stand-in launchers, or `None` after the `NOT RUN:` line of a machine that has none.
fn python_or_not_run() -> Option<PathBuf> {
    match python() {
        Ok(p) => Some(p),
        Err(why) => {
            common::not_run(Err(why));
            None
        }
    }
}

/// A step its launcher could not start: not run with `reason`, never started (no exit code, no counts, no time, no limit), no path of the session
/// in its output, and a summary that names it as not run, with no failed command and `all_exit_zero` false.
fn assert_not_started_by_launcher(s: &TestStep, reason: &str, scratch: &Path) {
    assert!(s.is_not_run(), "{s:?}");
    assert_eq!(s.not_run_reason(), Some(reason), "{s:?}");
    assert_eq!(s.limit_s, None, "{s:?}");
    assert_eq!(s.exit_code, None, "{s:?}");
    assert_eq!(s.counts, None, "{s:?}");
    assert_eq!(s.duration_ms, 0, "{s:?}");
    assert!(!s.timed_out, "{s:?}");
    assert!(
        !s.output_tail.contains(scratch.to_string_lossy().as_ref()),
        "{s:?}"
    );
    let mut report =
        TestReport::without_steps("01TESTRUN", &"0".repeat(40), TestReportStatus::Ran, None);
    report.steps.push(s.clone());
    let summary = report.summary();
    assert_eq!(summary.failed_command, None, "{summary:?}");
    assert!(!summary.all_exit_zero, "{summary:?}");
    assert_eq!(
        summary.sentence(),
        format!("NOT RUN: `{}` ({reason}).", s.command)
    );
}

/// A folder of launchers and a checkout under a fresh scratch folder: (work, cwd, launchers).
fn launch_layout(label: &str) -> (PathBuf, PathBuf, PathBuf) {
    let work = common::scratch(label);
    let cwd = work.join("checkout");
    let launchers = work.join("launchers");
    for d in [&cwd, &launchers] {
        std::fs::create_dir_all(d).unwrap();
    }
    (work, cwd, launchers)
}

#[tokio::test]
async fn d1484fix_a_program_the_sandbox_launcher_could_not_start_is_not_run() {
    let Some(python) = python_or_not_run() else {
        return;
    };
    let (work, cwd, launchers) = launch_layout("cmd-d1484fix-sandbox");
    let env = sandbox_env(&work, &launchers, &python);
    unstartable_in(&work, "unstartable-runner");
    let (done, status) = planned_run(&env, &cwd, &[step_of("unstartable-runner --all")]).await;
    assert_eq!(status, TestReportStatus::Ran, "{done:?}");
    assert_eq!(done.len(), 1, "{done:?}");
    // The same words as a program agentd itself could not start (issue 1484): the launcher names the system's error the same way.
    assert_not_started_by_launcher(&done[0], &not_started_reason(), &work);
}

#[tokio::test]
async fn d1484fix_a_program_setpriv_could_not_start_is_not_run() {
    let Some(python) = python_or_not_run() else {
        return;
    };
    let (work, cwd, launchers) = launch_layout("cmd-d1484fix-setpriv");
    let env = setpriv_env(&work, &launchers, &python, &cwd);
    let bin = unstartable_in(&work, "unstartable-runner");
    // Not found (exit 127): the interpreter line names a file that is not there.
    let (done, status) = planned_run(&env, &cwd, &[step_of("unstartable-runner --all")]).await;
    assert_eq!(status, TestReportStatus::Ran, "{done:?}");
    assert_eq!(done.len(), 1, "{done:?}");
    let reason = not_started_reason();
    assert_not_started_by_launcher(&done[0], &reason, &work);
    // Found and not executable (exit 126): the interpreter line names a folder.
    let folder = bin.join("a-folder");
    std::fs::create_dir_all(&folder).unwrap();
    write_program(
        &bin.join("folder-runner"),
        &format!("#!{}\n", folder.display()),
    );
    let (done, _) = planned_run(&env, &cwd, &[step_of("folder-runner --all")]).await;
    // setpriv prints the words of the error alone; the reason names it as every other start that failed does.
    let reason = format!(
        "{COULD_NOT_START}: {}",
        std::io::Error::from_raw_os_error(13)
    );
    assert_not_started_by_launcher(&done[0], &reason, &work);
}

#[tokio::test]
async fn d1484fix_a_setup_its_launcher_could_not_start_stops_the_tests_behind_it() {
    let Some(python) = python_or_not_run() else {
        return;
    };
    for mode in ["sandbox", "setpriv"] {
        let (work, cwd, launchers) = launch_layout(&format!("cmd-d1484fix-setup-{mode}"));
        let env = if mode == "sandbox" {
            sandbox_env(&work, &launchers, &python)
        } else {
            setpriv_env(&work, &launchers, &python, &cwd)
        };
        unstartable_in(&work, "unstartable-setup");
        let steps = [
            setup_of("unstartable-setup install"),
            step_of("python3 -m unittest x"),
        ];
        let (done, _) = planned_run(&env, &cwd, &steps).await;
        assert_eq!(done.len(), 2, "{mode}: {done:?}");
        assert!(done[0].is_not_run(), "{mode}: {done:?}");
        assert_eq!(done[0].limit_s, None, "{mode}: {done:?}");
        assert_eq!(done[0].exit_code, None, "{mode}: {done:?}");
        assert!(setup_stops_the_run(&done[0]), "{mode}: {done:?}");
        assert_eq!(
            done[1].not_run_reason(),
            Some("skipped: the setup step `unstartable-setup install` failed"),
            "{mode}: {done:?}"
        );
    }
}

/// Only the launcher's own signal reads as "not started": its code and its line for exactly the step's program. A program that exits with such a
/// code itself, prints such a line for another program, or prints the line with another code keeps its exit and its limit.
#[tokio::test]
async fn d1484fix_an_exit_of_the_program_itself_behind_a_launcher_stays_an_exit() {
    let Some(python) = python_or_not_run() else {
        return;
    };
    let (work, cwd, launchers) = launch_layout("cmd-d1484fix-own-exit");
    let bin = work.join("stand-in");
    std::fs::create_dir_all(&bin).unwrap();
    let own = bin.join("own-exit");
    let other = bin.join("some-other-program");
    let setpriv_line = |p: &Path| {
        format!(
            "echo 'setpriv: failed to execute {}: No such file or directory' >&2",
            p.display()
        )
    };
    let sandbox_line = |p: &Path| {
        format!(
            "echo '{NOT_STARTED_PREFIX}{}: No such file or directory (os error 2)' >&2",
            p.display()
        )
    };
    let code = i32::from(SANDBOX_NOT_STARTED);
    let cases = [
        ("setpriv", "exit 127".to_string(), 127),
        (
            "setpriv",
            "echo 'cannot execute' >&2\nexit 126".to_string(),
            126,
        ),
        (
            "setpriv",
            format!("{}\nexit 127", setpriv_line(&other)),
            127,
        ),
        ("setpriv", format!("{}\nexit 1", setpriv_line(&own)), 1),
        ("sandbox", format!("exit {code}"), code),
        (
            "sandbox",
            format!("{}\nexit {code}", sandbox_line(&other)),
            code,
        ),
        ("sandbox", format!("{}\nexit 125", sandbox_line(&own)), 125),
    ];
    let sandbox = sandbox_env(&work, &launchers, &python);
    let setpriv = setpriv_env(&work, &launchers, &python, &cwd);
    for (mode, body, want) in cases {
        write_program(&own, &format!("#!/bin/sh\n{body}\n"));
        let env = if mode == "sandbox" {
            &sandbox
        } else {
            &setpriv
        };
        let (done, _) = planned_run(env, &cwd, &[step_of("own-exit --all")]).await;
        let s = &done[0];
        assert!(!s.is_not_run(), "{mode} {body:?}: {s:?}");
        assert_eq!(s.exit_code, Some(want), "{mode} {body:?}: {s:?}");
        assert!(s.limit_s.is_some(), "{mode} {body:?}: {s:?}");
    }
}

/// The launcher's signal counts only in an output that was kept whole: a program that printed so much that the kept tail was cut, and whose kept
/// tail starts with the launcher's line for itself, started and printed it. Such a step keeps its exit and its limit (review of issue 1484).
#[tokio::test]
async fn d1484fix_a_cut_output_that_starts_with_the_launchers_line_stays_an_exit() {
    let Some(python) = python_or_not_run() else {
        return;
    };
    let (work, cwd, launchers) = launch_layout("cmd-d1484fix-cut");
    let bin = work.join("stand-in");
    std::fs::create_dir_all(&bin).unwrap();
    let own = bin.join("chatty");
    let code = i32::from(SANDBOX_NOT_STARTED);
    let env = sandbox_env(&work, &launchers, &python);
    // All on standard error, in order: 64 lines of 100 bytes, the launcher's line for this program, then one line that fills the rest of the
    // 4096 bytes the step keeps. The kept tail then starts exactly at the launcher's line, and the output was cut.
    let line = format!(
        "{NOT_STARTED_PREFIX}{}: No such file or directory (os error 2)",
        own.display()
    );
    let rest = "y".repeat(4096 - (line.len() + 1) - 1);
    let filler = "x".repeat(99);
    write_program(
        &own,
        &format!(
            "#!/bin/sh\ni=0\nwhile [ $i -lt 64 ]; do echo {filler} >&2; i=$((i+1)); done\necho '{line}' >&2\necho {rest} >&2\nexit {code}\n"
        ),
    );
    let s = run_in(&env, &cwd, &step_of("chatty --all")).await;
    assert!(!s.is_not_run(), "{s:?}");
    assert_eq!(s.exit_code, Some(code), "{s:?}");
    assert!(s.output_truncated, "the test needs a cut output: {s:?}");
    assert_eq!(
        s.output_tail.lines().next(),
        Some(line.as_str()),
        "the kept tail starts at the line"
    );
    // Kept whole, the same line from the launcher makes the step not started.
    write_program(
        &own,
        &format!(
            "#!/bin/sh\necho '{NOT_STARTED_PREFIX}{}: No such file or directory (os error 2)' >&2\nexit {code}\n",
            own.display()
        ),
    );
    let s = run_in(&env, &cwd, &step_of("chatty --all")).await;
    assert!(s.is_not_run(), "{s:?}");
    assert_eq!(s.not_run_reason(), Some(not_started_reason().as_str()));
}

/// setpriv's line counts only with setpriv's code for the error it names: 127 for a program it did not find, 126 for any other error. The words of
/// one with the code of the other are the program's own exit (review of issue 1484).
#[tokio::test]
async fn d1484fix_setprivs_line_with_the_other_code_stays_an_exit() {
    let Some(python) = python_or_not_run() else {
        return;
    };
    let (work, cwd, launchers) = launch_layout("cmd-d1484fix-setpriv-code");
    let bin = work.join("stand-in");
    std::fs::create_dir_all(&bin).unwrap();
    let own = bin.join("own-exit");
    let env = setpriv_env(&work, &launchers, &python, &cwd);
    for (words, code) in [
        ("No such file or directory", 126),
        ("Permission denied", 127),
    ] {
        write_program(
            &own,
            &format!(
                "#!/bin/sh\necho 'setpriv: failed to execute {}: {words}' >&2\nexit {code}\n",
                own.display()
            ),
        );
        let s = run_in(&env, &cwd, &step_of("own-exit --all")).await;
        assert!(!s.is_not_run(), "{words} {code}: {s:?}");
        assert_eq!(s.exit_code, Some(code), "{words} {code}: {s:?}");
    }
}

/// Finding 2 of the review of issue 1484: a setup that ran and failed is a failed setup, whatever its output says. One whose kept output starts
/// with the words of a command that could not be read is `failed` for the steps behind it: the decision reads agentd's own not-run mark first.
#[tokio::test]
async fn d1484fix_a_setup_that_ran_and_printed_the_unreadable_words_failed() {
    let work = common::scratch("cmd-d1484fix-unread-words");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let env = env_with(&work, true);
    write_program(
        &work.join("stand-in").join("prints-unread"),
        "#!/bin/sh\necho 'NOT RUN: could not read the command'\nexit 1\n",
    );
    let (done, _) = planned_run(
        &env,
        &cwd,
        &[setup_of("prints-unread"), step_of("python3 -m unittest x")],
    )
    .await;
    assert!(!done[0].is_not_run(), "{done:?}");
    assert_eq!(done[0].exit_code, Some(1), "{done:?}");
    assert_eq!(
        done[0].not_run_reason(),
        Some("could not read the command"),
        "the setup's kept output starts with the words: {done:?}"
    );
    assert!(setup_stops_the_run(&done[0]), "{done:?}");
    assert_eq!(
        skipped_for_setup(&done[0]),
        "skipped: the setup step `prints-unread` failed"
    );
    assert_eq!(
        done[1].not_run_reason(),
        Some("skipped: the setup step `prints-unread` failed"),
        "{done:?}"
    );
}

// ---- quotes inside a command substitution ------------------------------------------------------------------------------------
// Issue 1084: a setup line with single and double quotes inside a double-quoted command substitution was not run ("could not read the
// command"), although `sh -n` accepted it, and the commands after it were skipped.
//
// No process of these cases has a command substitution, a backquote or `${` in its command line or its environment (the repository's rule
// for the machines it is built and tested on): the reader is a function, the shell reads such a line from its standard input, and the step
// runner runs shell lines that hold none.

/// Lines with quotes inside a substitution that `direct_report_command_parse.rs` reads as shell lines, and the line of the issue's steps: each
/// one the shell reads to its end.
const SUBSTITUTION_LINES: [&str; 8] = [
    r#"pytest "$(echo 'a"b')""#,
    r#"printf 'pkg==1.0 %s\n' "$(awk '/^name = "pkg"$/{f=1} f' uv.lock | grep -o 'cp312-[^"]*", hash = "sha256:[0-9a-f]*' | sed 's/.*sha256:/--hash=sha256:/' | tr '\n' ' ')" > pkg.txt"#,
    r#"echo "`printf 'a"b'`""#,
    r#"echo "$(( 1 + $(printf '%s' "2") ))""#,
    r#"printf '%s\n' "$(echo 'name = "x"' | tr '"' X)""#,
    r#"printf '%s\n' "$(printf 'a"b' | tr '"' x)" > x.txt"#,
    "echo $(cat <<'EOF'\nit's\nEOF\n)",
    r#"echo "${x:-"a'b"}""#,
];

fn is_shell(command: &str) -> bool {
    matches!(classify(command), Ok(Parsed::Shell))
}

/// What `sh -n` says of `line` given on its standard input: its exit code and the first line it wrote to standard error. The command line is
/// `sh -n` alone and the environment holds `PATH` alone, so the line is never a word of a command line nor the value of a variable.
fn shell_reads_from_input(line: &str) -> (Option<i32>, String) {
    use std::io::Write;
    let mut child = std::process::Command::new("sh")
        .arg("-n")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(line.as_bytes()).unwrap();
    input.write_all(b"\n").unwrap();
    drop(input);
    let out = child.wait_with_output().unwrap();
    let first = String::from_utf8_lossy(&out.stderr)
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default()
        .to_string();
    (out.status.code(), first)
}

/// The reader leaves each line with quotes inside a substitution to the shell, and the shell reads each one to its end. A shell line then
/// runs through the shell, as a test step and as a setup step, and a setup that ran does not stop the steps after it. The line that runs has
/// quotes of both kinds and a pipe, and no substitution.
#[tokio::test]
async fn i1084_a_line_with_quotes_inside_a_command_substitution_runs_through_the_shell() {
    for line in SUBSTITUTION_LINES {
        assert!(is_shell(line), "{line:?}: {:?}", classify(line));
        assert_eq!(
            shell_reads_from_input(line),
            (Some(0), String::new()),
            "{line:?}"
        );
    }
    let command = r#"printf '%s\n' "name = 'x'" | tr "'" X"#;
    assert!(is_shell(command), "{:?}", classify(command));
    let s = run("cmd-1084-test", command, true).await;
    assert!(!s.is_not_run(), "{:?}", s.output_tail);
    assert_eq!(s.exit_code, Some(0), "{:?}", s.output_tail);
    assert!(s.output_tail.contains("name = XxX"), "{:?}", s.output_tail);

    let work = common::scratch("cmd-1084-setup");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut setup = step_of(command);
    setup.role = TestStepRole::Setup;
    let s = run_in(&env_with(&work, true), &cwd, &setup).await;
    assert_eq!(s.exit_code, Some(0), "{:?}", s.output_tail);
    assert!(!setup_stops_the_run(&s), "{s:?}");
}

/// A substitution that the shell cannot read is left to the shell by the reader, and the shell refuses it with words of its own. A shell line
/// that `sh -n` refuses is not run, nothing is started, and the second line of the output is the shell's own words. The line that goes to the
/// step runner holds no substitution.
#[tokio::test]
async fn i1084_a_substitution_the_shell_cannot_read_is_not_run_with_the_shells_words() {
    // The second line: inside `"${x:+...}"` the shell reads an apostrophe as a plain character, so the double quote after `a` closes the
    // outer pair, and the line ends inside an expansion.
    for broken in [r#"python3 "$(echo 'a)""#, r#"echo "${x:+'a"b'}""#] {
        assert!(is_shell(broken), "{broken:?}: {:?}", classify(broken));
        let (code, words) = shell_reads_from_input(broken);
        assert!(
            matches!(code, Some(1 | 2)),
            "{broken:?}: {code:?} {words:?}"
        );
        assert!(!words.is_empty(), "the shell says why: {broken:?} {code:?}");
    }

    let command = "python3 -m unittest x && && python3 -m unittest y";
    assert!(is_shell(command), "{:?}", classify(command));
    let s = run("cmd-1084-bad", command, true).await;
    unreadable(&s, command);
    assert!(
        args_of(&s).is_empty(),
        "nothing was started: {:?}",
        s.output_tail
    );
    let second = s.output_tail.lines().nth(1).unwrap_or_default();
    assert!(!second.is_empty(), "{:?}", s.output_tail);
    // dash and bash both name the token they could not read.
    assert!(second.contains("&&"), "the shell's own words: {second:?}");
}

/// A limit of the notes in the lifecycle log's command column: a word that starts with `#` inside nested double quotes of a double-quoted
/// `$( )` is cut as a note. Such a cut ends inside the substitution, which is then never closed, so the shell refuses what is left and the
/// step is NOT RUN: never a shorter command that runs. The whole line is one the shell reads.
#[test]
fn i1084_a_note_cut_inside_a_substitution_leaves_a_line_the_shell_refuses() {
    let column = r#"pytest "$(echo "a # b")""#;
    assert_eq!(shell_reads_from_input(column), (Some(0), String::new()));
    let cut = strip_notes(column);
    if cut != column {
        let (code, words) = shell_reads_from_input(&cut);
        assert!(
            matches!(code, Some(1 | 2)) && !words.is_empty(),
            "{cut:?}: {code:?} {words:?}"
        );
    }
}

// ---- a line the shell cannot check -------------------------------------------------------------------------------------------
// A shell line runs only once `sh -n` has read it to the end. A check that cannot be made (no shell to start, an end that is no answer, no
// end in time) says so, and the step is not run, as a command that cannot be read is not.

/// The usual stand-in and directories, with a stand-in `sh` whose script is `body` ahead of them.
fn env_with_shell(work: &Path, body: &str) -> RunEnv {
    let dir = work.join("stand-in-sh");
    std::fs::create_dir_all(&dir).unwrap();
    let sh = dir.join("sh");
    std::fs::write(&sh, body).unwrap();
    std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut env = env_with(work, true);
    env.path.insert(0, dir);
    env
}

const SHELL_LINE: &str = "python3 -m unittest x | tail -3";

/// No shell to start, a shell that ends with a code that is no answer, one that ends with 2 and says nothing, and one stopped by a signal:
/// the step is not run, its second line says why, nothing of the command is started, and a setup in that state ends the run of steps.
#[tokio::test]
async fn i1084_a_shell_line_the_shell_cannot_check_is_not_run_with_why() {
    let s = run("cmd-check-none", SHELL_LINE, false).await;
    unreadable(&s, SHELL_LINE);
    assert_eq!(
        s.output_tail.lines().nth(1),
        Some("could not start the shell syntax check"),
        "{:?}",
        s.output_tail
    );
    for (label, body, why) in [
        (
            "cmd-check-126",
            "#!/bin/sh\nexit 126\n",
            "the shell syntax check gave no answer (exit 126)",
        ),
        (
            "cmd-check-126-words",
            "#!/bin/sh\necho 'cannot execute' >&2\nexit 126\n",
            "the shell syntax check gave no answer (exit 126)",
        ),
        (
            "cmd-check-quiet",
            "#!/bin/sh\nexit 2\n",
            "the shell syntax check gave no answer (exit 2)",
        ),
        (
            "cmd-check-signal",
            "#!/bin/sh\nkill -KILL $$\n",
            "the shell syntax check gave no answer",
        ),
    ] {
        let work = common::scratch(label);
        let cwd = work.join("checkout");
        std::fs::create_dir_all(&cwd).unwrap();
        let env = env_with_shell(&work, body);
        let s = run_in(&env, &cwd, &step_of(SHELL_LINE)).await;
        unreadable(&s, SHELL_LINE);
        assert_eq!(
            s.output_tail.lines().nth(1),
            Some(why),
            "{:?}",
            s.output_tail
        );
        assert!(
            args_of(&s).is_empty(),
            "nothing was started: {:?}",
            s.output_tail
        );
        let mut setup = step_of(SHELL_LINE);
        setup.role = TestStepRole::Setup;
        let s = run_in(&env, &cwd, &setup).await;
        assert!(setup_stops_the_run(&s), "{s:?}");
    }
}

/// A check that does not end within its limit says so with the limit. The step runner's limit is 10 s; this case gives the check shorter
/// ones and a stand-in `sh` that sleeps, and the real shell reads the same line well within 10 s.
#[tokio::test]
async fn i1084_a_check_that_does_not_end_in_time_says_so() {
    let work = common::scratch("cmd-check-slow");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let env = env_with_shell(&work, "#!/bin/sh\nexec sleep 30\n");
    for (limit, why) in [
        (
            Duration::from_millis(200),
            "the shell syntax check timed out after 200 ms",
        ),
        (
            Duration::from_secs(1),
            "the shell syntax check timed out after 1 s",
        ),
    ] {
        assert_eq!(
            shell_check(&env, SHELL_LINE, &cwd, limit).await,
            Err(why.to_string())
        );
    }
    let quick = env_with(&work, true);
    assert_eq!(
        shell_check(&quick, SHELL_LINE, &cwd, Duration::from_secs(10)).await,
        Ok(())
    );
}

/// A shell whose syntax check ends with 1 and says why: its first line of words is the reason the line is not run (only the codes 1 and 2
/// carry the shell's own words; a row of the table above holds that 126 with words is no answer).
#[tokio::test]
async fn i1084_a_refusal_with_exit_1_and_words_gives_the_shells_words() {
    let work = common::scratch("cmd-check-1-words");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let env = env_with_shell(
        &work,
        "#!/bin/sh\necho 'line 1: syntax error near x' >&2\nexit 1\n",
    );
    let s = run_in(&env, &cwd, &step_of(SHELL_LINE)).await;
    unreadable(&s, SHELL_LINE);
    assert!(
        s.output_tail
            .lines()
            .nth(1)
            .unwrap_or_default()
            .contains("line 1: syntax error near x"),
        "{:?}",
        s.output_tail
    );
    assert!(
        args_of(&s).is_empty(),
        "nothing was started: {:?}",
        s.output_tail
    );
}
