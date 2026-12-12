//! Issue 1241: a step whose shell line joins commands with `;` or a line break gets the exit code of a command that failed in it, not 0 because
//! its last command passed. A goal check `pytest -q; mtp selftest --red; audit` ran as one shell line, the selftest exited 1 and the audit 0, and
//! the Tests line read "exited 0". What `&&`, `||` and a pipe give is the shell's own and stays: `false && true` exits 1, `false || true` and
//! `false | true` exit 0. Every command here is harmless: `true`, `false`, `exit N`, `echo` of plain text.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::report::plan::PlannedStep;
use agentd::direct::report::run::{RunEnv, run_step};
use harness_protocol::direct::{TestCommandSource, TestStepRole};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn env_for(work: &Path) -> RunEnv {
    RunEnv {
        sandbox: None,
        work: work.to_path_buf(),
        run_as: None,
        path: vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    }
}

fn step(role: TestStepRole, command: &str) -> PlannedStep {
    PlannedStep {
        role,
        source: TestCommandSource::TestCommandFile,
        command: command.to_string(),
        logged: None,
        install: None,
        fallback: None,
    }
}

async fn exit_of_role(role: TestStepRole, command: &str) -> Option<i32> {
    let work = common::scratch("i1241");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let s = run_step(
        &env_for(&work),
        &step(role, command),
        &cwd,
        Duration::from_secs(30),
        4096,
    )
    .await;
    assert!(!s.is_not_run(), "{command:?} was not run: {s:?}");
    assert!(!s.timed_out, "{command:?} timed out");
    s.exit_code
}

async fn exit_of(command: &str) -> Option<i32> {
    exit_of_role(TestStepRole::Test, command).await
}

/// The case of the issue: the first command of a `;` list fails, the last passes. The step must not read as exit 0.
#[tokio::test]
async fn i1241_a_semicolon_list_whose_first_command_fails_keeps_its_exit_code() {
    assert_eq!(exit_of("false; true").await, Some(1));
    assert_eq!(exit_of("true; false; echo after").await, Some(1));
    assert_eq!(exit_of("sh -c 'exit 3'; true; true").await, Some(3));
}

/// The same list with line breaks in place of `;` (a planned step can hold one; no plan source gives one today).
#[tokio::test]
async fn i1241_a_newline_list_whose_first_command_fails_keeps_its_exit_code() {
    assert_eq!(exit_of("false\ntrue").await, Some(1));
    assert_eq!(exit_of("echo one\nsh -c 'exit 5'\necho two").await, Some(5));
}

/// A setup line runs the same way: an install list whose first command failed is a failed setup.
#[tokio::test]
async fn i1241_a_setup_list_whose_first_command_fails_is_a_failed_setup() {
    assert_eq!(
        exit_of_role(TestStepRole::Setup, "false; true").await,
        Some(1)
    );
}

/// The first failure is kept when later ones follow, and a list that itself ends with a nonzero code keeps that code.
#[tokio::test]
async fn i1241_the_first_failure_is_kept_and_a_failing_end_keeps_its_own_code() {
    assert_eq!(
        exit_of("sh -c 'exit 2'; sh -c 'exit 7'; true").await,
        Some(2)
    );
    assert_eq!(exit_of("false; exit 3").await, Some(3));
    // A failure that a later command did not read is kept even after one that was read.
    assert_eq!(exit_of("false; echo $?; false; true").await, Some(1));
}

/// An `&&` list already gave the failing command's exit, and still does.
#[tokio::test]
async fn i1241_an_and_list_still_fails() {
    assert_eq!(exit_of("false && true").await, Some(1));
    assert_eq!(exit_of("true && false").await, Some(1));
}

/// What the shell gives `||`, a pipe, a negation and a condition is kept: each of these exits 0, as on the base.
#[tokio::test]
async fn i1241_or_lists_pipes_and_conditions_keep_what_the_shell_gives() {
    for command in [
        "false || true",
        "false | true",
        "! false",
        "if false; then echo no; fi; true",
        "false || true; true",
        "test -e /no/such/file && echo there; true",
        // A command that reads the exit code right after the failure handles it, as `||` does (b1062 runs such a line).
        "false; echo exit=$?; true",
        "false; echo \"exit=${?}\"",
        "false; if [ $? -ne 0 ]; then echo handled; fi",
    ] {
        assert_eq!(exit_of(command).await, Some(0), "{command:?}");
    }
}

/// The traps leave the shell's `$_` (the last word of the command before) as the line set it: a line that reads it after a command that passed
/// prints what it did without the traps.
#[tokio::test]
async fn i1241_the_last_word_of_the_command_before_is_kept() {
    let work = common::scratch("i1241-last-word");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let s = run_step(
        &env_for(&work),
        &step(
            TestStepRole::Test,
            "echo hello >/dev/null; echo \"word=$_\"",
        ),
        &cwd,
        Duration::from_secs(30),
        4096,
    )
    .await;
    assert_eq!(s.exit_code, Some(0), "{}", s.output_tail);
    assert!(
        s.output_tail.lines().any(|l| l == "word=hello"),
        "{}",
        s.output_tail
    );
}

/// The exit code of `command` run in a checkout that holds the file `env.sh` with `body` (a file the line sources).
async fn exit_with_sourced(body: &str, command: &str) -> Option<i32> {
    exit_with_files(
        &[("env.sh", body), ("outer.sh", ". ./env.sh\ntrue\n")],
        command,
    )
    .await
}

/// The exit code of `command` run in a checkout that holds `files` (name and text).
async fn exit_with_files(files: &[(&str, &str)], command: &str) -> Option<i32> {
    let work = common::scratch("i1241-sourced");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    for (name, text) in files {
        std::fs::write(cwd.join(name), text).unwrap();
    }
    let s = run_step(
        &env_for(&work),
        &step(TestStepRole::Test, command),
        &cwd,
        Duration::from_secs(30),
        4096,
    )
    .await;
    assert!(!s.is_not_run(), "{command:?} was not run: {s:?}");
    assert!(!s.timed_out, "{command:?} timed out");
    s.exit_code
}

/// A command that fails inside a file the line sources is the file's, not the line's: a line that sources a file whose inner command
/// fails and whose last command passes, then runs a passing command, exits 0 (`source venv/bin/activate; pytest -q`).
#[tokio::test]
async fn i1241_a_line_that_sources_a_file_whose_inner_command_fails_exits_zero() {
    let body = "false\ncommand -v no-such-program-i1241 >/dev/null\ntrue\n";
    for command in [
        ". ./env.sh; true",
        "source ./env.sh; echo ok",
        "source ./env.sh\ntrue",
        // A file sourced by a sourced file is inside a sourced file too.
        ". ./outer.sh; true",
    ] {
        assert_eq!(
            exit_with_sourced(body, command).await,
            Some(0),
            "{command:?}"
        );
    }
}

/// A sourced file whose own last command ends nonzero (a `[ -n "$X" ] && ...` whose test is false) hands that status to the `source`
/// command; it is the file's status, not a failure of the line: the line still exits 0, and a line that reads `$?` still sees the code.
#[tokio::test]
async fn i1241_a_sourced_file_whose_last_command_ends_nonzero_is_no_failure_of_the_line() {
    let body = "false\n[ -n \"\" ] && echo set\n";
    for command in [
        ". ./env.sh; true",
        "source ./env.sh; echo ok",
        ". ./outer2.sh; true",
    ] {
        assert_eq!(
            exit_with_files(&[("env.sh", body), ("outer2.sh", ". ./env.sh\n")], command).await,
            Some(0),
            "{command:?}"
        );
    }
    let work = common::scratch("i1241-sourced-status");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("env.sh"), body).unwrap();
    let s = run_step(
        &env_for(&work),
        &step(TestStepRole::Test, ". ./env.sh; echo \"status=$?\""),
        &cwd,
        Duration::from_secs(30),
        4096,
    )
    .await;
    assert_eq!(s.exit_code, Some(0), "{}", s.output_tail);
    assert!(
        s.output_tail.lines().any(|l| l == "status=1"),
        "{}",
        s.output_tail
    );
}

/// The line's own commands still count around a sourced file: an earlier command of the line that failed keeps its code.
#[tokio::test]
async fn i1241_a_line_whose_own_earlier_command_fails_keeps_its_code_around_a_source() {
    let body = "false\ntrue\n";
    assert_eq!(
        exit_with_sourced(body, "false; . ./env.sh; true").await,
        Some(1)
    );
    assert_eq!(
        exit_with_sourced(body, "sh -c 'exit 4'; source ./env.sh; echo ok").await,
        Some(4)
    );
    assert_eq!(
        exit_with_sourced(body, ". ./env.sh; sh -c 'exit 6'; true").await,
        Some(6)
    );
}

/// A source command that itself fails (the file is missing) is a failed command of the line.
#[tokio::test]
async fn i1241_a_source_of_a_missing_file_still_fails_the_line() {
    let code = exit_with_sourced("true\n", "source missing-file; true").await;
    assert!(matches!(code, Some(c) if c != 0), "{code:?}");
    let code = exit_with_sourced("true\n", ". ./missing-file; true").await;
    assert!(matches!(code, Some(c) if c != 0), "{code:?}");
    // Outside POSIX mode the shell goes on after a missing file; the failed source is still the line's.
    let code = exit_with_sourced("true\n", "set +o posix; source missing-file; true").await;
    assert!(matches!(code, Some(c) if c != 0), "{code:?}");
}

/// The trap that notes a source leaves `$_` as the source left it (its last word).
#[tokio::test]
async fn i1241_a_source_keeps_the_last_word_of_the_command() {
    let work = common::scratch("i1241-source-word");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("env.sh"), "true\n").unwrap();
    let s = run_step(
        &env_for(&work),
        &step(
            TestStepRole::Test,
            "echo hello >/dev/null; . ./env.sh; echo \"word=$_\"",
        ),
        &cwd,
        Duration::from_secs(30),
        4096,
    )
    .await;
    assert_eq!(s.exit_code, Some(0), "{}", s.output_tail);
    assert!(
        s.output_tail.lines().any(|l| l == "word=./env.sh"),
        "{}",
        s.output_tail
    );
}

/// Lists whose commands all pass still exit 0.
#[tokio::test]
async fn i1241_passing_lists_still_exit_zero() {
    for command in [
        "true; true",
        "true\ntrue",
        "echo a; echo b\necho c",
        "true && true",
    ] {
        assert_eq!(exit_of(command).await, Some(0), "{command:?}");
    }
}
