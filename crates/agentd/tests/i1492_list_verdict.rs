//! Issue 1492: a shell line of the clean-checkout report runs behind `KEEP_FIRST_FAILURE` (issue 1241), so a list whose earlier command failed
//! keeps that code although its last command passed. Two shapes of a repository's checks did that unseen: a variable set from a search
//! that found nothing (`n=$(... | grep -c x)` prints 0 and exits 1, `m=$(... | grep x)` exits 1) before a line that prints OK. The rule stays;
//! the author's own `exit 0` at the end of the line now counts, and when the kept code replaces the shell's 0 the output holds one more line, written last to standard error,
//! that names the command it came from. Every command here is plain: `true`, `false`, `printf`, `grep -c` on a small file, `exit N`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::report::plan::PlannedStep;
use agentd::direct::report::run::{RunEnv, capture, run_step, run_step_scanned};
use harness_protocol::direct::{TestCommandSource, TestStep, TestStepRole};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The start of the line the report's shell writes when the kept code replaces the shell's 0.
const PREFIX: &str = "hamh report: exit ";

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

fn step(command: &str) -> PlannedStep {
    PlannedStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: command.to_string(),
        logged: None,
        install: None,
        fallback: None,
    }
}

/// The line that names `failed` as the command whose code `code` the report recorded.
fn named(code: i32, failed: &str) -> String {
    format!(
        "{PREFIX}{code} is from an earlier command of this line, whose last command exited 0: {failed}. End the line with \"exit 0\" to give your own verdict."
    )
}

/// `command` run as a step in a checkout that holds `words.txt` (one line, `a`) and `files`; the step and the ports its output named.
async fn run_with(files: &[(&str, &str)], command: &str) -> (TestStep, Vec<u16>) {
    let work = common::scratch("i1492");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("words.txt"), "a\n").unwrap();
    for (name, text) in files {
        std::fs::write(cwd.join(name), text).unwrap();
    }
    let (s, refused) = run_step_scanned(
        &env_for(&work),
        &step(command),
        &cwd,
        Duration::from_secs(30),
        4096,
    )
    .await;
    assert!(!s.is_not_run(), "{command:?} was not run: {s:?}");
    assert!(!s.timed_out, "{command:?} timed out");
    (s, refused)
}

async fn run(command: &str) -> TestStep {
    run_with(&[], command).await.0
}

/// The report's own lines in the tail of `s`.
fn report_lines(s: &TestStep) -> Vec<&str> {
    s.output_tail
        .lines()
        .filter(|l| l.starts_with(PREFIX))
        .collect()
}

/// `command` ends with `code` and its output holds exactly the line that names `failed`.
async fn assert_named(command: &str, code: i32, failed: &str) {
    let s = run(command).await;
    assert_eq!(s.exit_code, Some(code), "{command:?}: {}", s.output_tail);
    assert_eq!(
        report_lines(&s),
        vec![named(code, failed).as_str()],
        "{command:?}: {}",
        s.output_tail
    );
}

/// `command` ends with `code` and its output holds no line of the report's own.
async fn assert_unnamed(command: &str, code: i32) {
    let s = run(command).await;
    assert_eq!(s.exit_code, Some(code), "{command:?}: {}", s.output_tail);
    assert!(
        report_lines(&s).is_empty(),
        "{command:?}: {}",
        s.output_tail
    );
}

/// The two shapes of the issue: a variable set from a search that found nothing, then a line that prints OK. The code stays 1 (issue 1241),
/// and the output names the assignment it came from; the command's own output is still there.
#[tokio::test]
async fn i1492_an_assignment_from_a_search_that_found_nothing_is_named() {
    for assignment in [
        "n=$(printf 'a\\n' | grep -c x)",
        "m=$(printf 'a\\n' | grep x)",
        "h=$(grep -c -E ' x$' words.txt)",
    ] {
        let command = format!("{assignment}; echo OK");
        let s = run(&command).await;
        assert_eq!(s.exit_code, Some(1), "{command:?}: {}", s.output_tail);
        assert!(
            s.output_tail.lines().any(|l| l == "OK"),
            "{}",
            s.output_tail
        );
        assert_eq!(
            report_lines(&s),
            vec![named(1, assignment).as_str()],
            "{command:?}: {}",
            s.output_tail
        );
    }
}

/// The same lines with the author's verdict at the end, `exit 0`: the step exits 0 and the report writes nothing.
#[tokio::test]
async fn i1492_the_same_lines_ending_with_exit_0_keep_0_with_no_line() {
    for command in [
        "n=$(printf 'a\\n' | grep -c x); echo OK; exit 0",
        "m=$(printf 'a\\n' | grep x); echo OK; exit 0",
        "n=$(printf 'a\\n' | grep -c x)\necho OK\nexit 0",
    ] {
        assert_unnamed(command, 0).await;
    }
}

/// A literal `exit 0` of the line's own shell is the author's verdict, also in a function of the line and behind `&&`.
#[tokio::test]
async fn i1492_an_exit_0_of_the_line_itself_counts() {
    for command in [
        "false; echo OK; exit 0",
        "f() { exit 0; }; false; f",
        "false; true && exit 0",
    ] {
        assert_unnamed(command, 0).await;
    }
}

/// A bare `exit`, an `exit` with a variable and an `exit 0` in a subshell state no verdict of the line: the kept code stays, and is named.
#[tokio::test]
async fn i1492_a_bare_exit_or_an_exit_0_in_a_subshell_states_no_verdict() {
    assert_named("false; true; exit", 1, "false").await;
    assert_named("false; (exit 0)", 1, "false").await;
    assert_named("rc=0; false; exit \"$rc\"", 1, "false").await;
}

/// A line whose shell itself ends nonzero keeps that code, and the report writes nothing: the code is the shell's own.
#[tokio::test]
async fn i1492_a_line_that_ends_nonzero_keeps_its_code_with_no_line() {
    assert_unnamed("false; exit 3", 3).await;
    assert_unnamed("true; false", 1).await;
    assert_unnamed("false; sh -c 'exit 4'", 4).await;
    // `set -e` ends the shell at the failure, with its code.
    assert_unnamed("set -e; false; true", 1).await;
}

/// A code the next command read with `$?` is handled and leaves no text: the line names the later failure that was kept, never the 7.
#[tokio::test]
async fn i1492_a_handled_code_is_not_named() {
    assert_named("sh -c 'exit 7'; echo \"$?\"; false; true", 1, "false").await;
}

/// Of two failures the first is kept, and it is the one named.
#[tokio::test]
async fn i1492_the_first_of_two_failures_is_named() {
    assert_named("sh -c 'exit 2'; sh -c 'exit 7'; true", 2, "sh -c 'exit 2'").await;
}

/// A failure inside a file the line sources is the file's: nothing is kept and nothing is named; around it, the line's own failure is named.
#[tokio::test]
async fn i1492_a_failure_in_a_sourced_file_names_nothing() {
    let files = [("env.sh", "false\ntrue\n")];
    let (s, _) = run_with(&files, ". ./env.sh; true").await;
    assert_eq!(s.exit_code, Some(0), "{}", s.output_tail);
    assert!(report_lines(&s).is_empty(), "{}", s.output_tail);
    let (s, _) = run_with(&files, "sh -c 'exit 5'; . ./env.sh; true").await;
    assert_eq!(s.exit_code, Some(5), "{}", s.output_tail);
    assert_eq!(
        report_lines(&s),
        vec![named(5, "sh -c 'exit 5'").as_str()],
        "{}",
        s.output_tail
    );
}

/// The failed command's text is printed as one line: a line break becomes a space, and a quote, a percent sign, a glob and a backslash stay
/// as written.
#[tokio::test]
async fn i1492_the_failed_command_is_printed_as_one_line() {
    let failed = "v=$(printf '%s\\n' \"it's 50% *?[ab] \\\\ x\nnext\" | grep -c q)";
    assert!(failed.contains('\n') && failed.contains('\\'));
    assert_named(&format!("{failed}; echo OK"), 1, &failed.replace('\n', " ")).await;
}

/// The options and the field separator a line sets do not change what is kept and named.
#[tokio::test]
async fn i1492_set_options_and_a_changed_ifs_keep_the_line() {
    assert_named("set -u; set -f; IFS=:; false; echo OK", 1, "false").await;
    assert_named("set -E; false; true", 1, "false").await;
    assert_unnamed("set -u; set -f; IFS=:; false; echo OK; exit 0", 0).await;
}

/// A secret-shaped value built at run time inside the failed command is redacted in the stored tail, as every other output is.
#[tokio::test]
async fn i1492_a_secret_in_the_failed_command_is_redacted() {
    let key_id = format!("AKIA{}", "Q7".repeat(8));
    let s = run(&format!("n=$(printf 'a\\n' | grep -c {key_id}); echo OK")).await;
    assert_eq!(s.exit_code, Some(1), "{}", s.output_tail);
    assert_eq!(report_lines(&s).len(), 1, "{}", s.output_tail);
    assert!(!s.output_tail.contains(&key_id), "{}", s.output_tail);
    assert!(!s.output_tail.contains("Q7Q7Q7Q7"), "{}", s.output_tail);
}

/// The report's line is no fact about the session: words of the failed command that the scan reads in other lines (a full disk, a missing
/// container runtime, a missing program, test counts, a refused port) change no reading of the step. The line stays in the tail.
#[tokio::test]
async fn i1492_words_in_the_failed_command_change_no_reading() {
    for words in [
        "No space left on device",
        "docker: command not found",
        "3 passed",
        "connection refused to 127.0.0.1:5432",
    ] {
        let failed = format!("n=$(grep -c '{words}' words.txt)");
        let command = format!("{failed}; echo OK");
        let (s, refused) = run_with(&[], &command).await;
        assert_eq!(s.exit_code, Some(1), "{command:?}: {s:?}");
        assert!(s.counts.is_none(), "{command:?}: {s:?}");
        assert!(refused.is_empty(), "{command:?}: {refused:?}");
        assert_eq!(
            report_lines(&s),
            vec![named(1, &failed).as_str()],
            "{command:?}: {}",
            s.output_tail
        );
    }
}

/// `run::capture` reads standard output only: the report's line goes to standard error, so what a helper printed is what it returns, and a
/// line whose earlier command failed is still no answer.
#[tokio::test]
async fn i1492_capture_returns_the_same_standard_output() {
    let work = common::scratch("i1492-capture");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let env = env_for(&work);
    let limit = Duration::from_secs(30);
    assert_eq!(
        capture(&env, "false; printf 'out\\n'", &cwd, limit).await,
        None
    );
    assert_eq!(
        capture(&env, "printf 'a b\\n'; true", &cwd, limit).await,
        Some("a b\n".to_string())
    );
}

/// A step keeps the command's own output as it was beside the report's line (the two streams are read apart, so their order is not fixed).
#[tokio::test]
async fn i1492_the_step_keeps_the_commands_own_output() {
    let work = common::scratch("i1492-plain");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let s = run_step(
        &env_for(&work),
        &step("false; printf 'one\\ntwo\\n'"),
        &cwd,
        Duration::from_secs(30),
        4096,
    )
    .await;
    assert_eq!(s.exit_code, Some(1), "{}", s.output_tail);
    let own: Vec<&str> = s
        .output_tail
        .lines()
        .filter(|l| !l.starts_with(PREFIX))
        .collect();
    assert_eq!(own, vec!["one", "two"], "{}", s.output_tail);
    assert_eq!(report_lines(&s), vec![named(1, "false").as_str()]);
}

/// A command whose own output ends with no line break leaves the report's line on the same scan line as its last text when the scan reads
/// standard output first (the two streams are read in either order, so each line runs a few times): the failed command's words still change
/// no reading, and the command's own text in front of the report's line is read as before (a pytest summary with no line break after it
/// still gives its counts).
#[tokio::test]
async fn i1492_the_line_after_output_with_no_line_break_changes_no_reading() {
    let failed = "n=$(grep -c 'No space left on device' words.txt)";
    for _ in 0..8 {
        let (s, _) = run_with(&[], &format!("{failed}; printf OK")).await;
        assert_eq!(s.exit_code, Some(1), "{s:?}");
        assert!(s.counts.is_none(), "{s:?}");
        assert!(
            s.output_tail.contains(&named(1, failed)),
            "{}",
            s.output_tail
        );
        assert!(s.output_tail.contains("OK"), "{}", s.output_tail);
        let (s, _) = run_with(&[], "false; printf '3 passed in 0.12s'").await;
        assert_eq!(s.exit_code, Some(1), "{s:?}");
        let counts = s.counts.unwrap_or_else(|| panic!("no counts: {s:?}"));
        assert_eq!((counts.passed, counts.failed), (3, 0), "{s:?}");
    }
}

/// The base leg's reading of failing tests (`parse::failing_names`) takes the name of a test from the command's own text, never from the
/// report's line behind it: a `FAILED <id>` line with no line break of its own keeps its id.
#[test]
fn i1492_a_failing_name_ends_before_the_report_line() {
    let output = format!("FAILED tests/test_a.py::test_x{}\n", named(1, "false"));
    assert_eq!(
        agentd::direct::report::parse::failing_names(&output),
        Some(vec!["tests/test_a.py::test_x".to_string()])
    );
    assert_eq!(
        agentd::direct::report::parse::failing_names(&format!("{}\n", named(1, "false"))),
        None
    );
}

/// What bash keeps in `BASH_COMMAND` is the command in its own spacing, without a comment: `exit  0` and `exit 0 # done` read as `exit 0` and
/// count, while another number form (`exit 00`) and a redirect (`exit 0 2>/dev/null`) do not and keep the first failure.
#[tokio::test]
async fn i1492_the_written_forms_of_exit_0_that_count() {
    assert_unnamed("false; exit  0", 0).await;
    assert_unnamed("false; exit 0 # done", 0).await;
    assert_named("false; exit 00", 1, "false").await;
    assert_named("false; exit 0 2>/dev/null", 1, "false").await;
}
