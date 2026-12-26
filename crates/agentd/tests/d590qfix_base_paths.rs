//! The base leg of the test report: the leg's failure and refusal paths, its state lines and the notes of the
//! first prompt, each driven through a real leg in this process (the `agentd serve` tests of `i590_base_tests.rs` drive the same paths in a
//! child process, which writes no coverage profile). Each test says whether it covers behaviour that already existed before these tests;
//! none changes an earlier assertion.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::d590qfix_support;

use agentd::direct::report::base::{
    BaseFiles, CommandLines, Started, all_unknown, report_md, stop_for_low_memory,
};
use d590qfix_support::*;
use std::time::Duration;

/// Behaviour that existed: a command that exits 1 and names its failure, one that passes, one stopped at its limit (with a child of its
/// own, which the leg's look finds) and one the plan never started (a failed `setup:` line stops the steps behind it). report.md shows each
/// with its exit code, counts, limit and log, and says `unknown` with the reason for the stopped one and the one not run.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_state_lines_of_failing_passing_timed_out_and_skipped_commands() {
    let r = repo_with(
        "d590qfix-lines",
        &[
            (
                ".ham/test-command",
                "sh check.sh\nsh pass.sh\nsh slow.sh\nsetup: sh broken.sh\nsh never.sh\n",
            ),
            ("check.sh", FAILS),
            ("pass.sh", "echo '3 passed in 0.01s'\nexit 0\n"),
            ("slow.sh", "sh -c 'sleep 30' &\nsleep 30\n"),
            ("broken.sh", "exit 3\n"),
            ("never.sh", FAILS),
        ],
    );
    let (started, _log) = r.start(Duration::from_secs(2)).await;
    assert!(matches!(started, Started::Running(_)), "{started:?}");
    let text = wait_ended(&r.md(), WAIT).await;
    assert!(text.starts_with("state: done\n"), "{text}");
    assert_eq!(
        named(&text),
        ["  - sh check.sh :: tests/test_calc.py::test_old"]
    );
    assert!(
        text.contains("counts: 1 passed, 1 failed, 0 skipped"),
        "{text}"
    );
    assert!(
        text.contains("counts: 3 passed, 0 failed, 0 skipped"),
        "{text}"
    );
    assert!(text.contains("limit: 2 s"), "{text}");
    assert!(
        text.contains("failing: unknown: timed out at the limit of 2 s"),
        "{text}"
    );
    assert!(text.contains("exit: none"), "{text}");
    assert!(text.contains("failing: unknown: not run: "), "{text}");
    assert!(
        text.contains(&r.dir().join("logs/1.log").display().to_string()),
        "{text}"
    );
    assert!(
        text.contains("summary: 5 commands, 1 failing tests named, 3 unknown"),
        "{text}"
    );
}

/// Behaviour that existed: a later start of the same base keeps a `report.md` that says `state: done` and runs nothing (`Started::Kept`).
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_a_second_start_of_a_done_base_keeps_its_report() {
    let r = repo_with(
        "d590qfix-kept",
        &[(".ham/test-command", "sh check.sh\n"), ("check.sh", FAILS)],
    );
    let (first, _log) = r.start(Duration::from_secs(60)).await;
    assert!(matches!(first, Started::Running(_)), "{first:?}");
    let text = wait_ended(&r.md(), WAIT).await;
    assert!(text.starts_with("state: done\n"), "{text}");
    let (second, log) = r.start(Duration::from_secs(60)).await;
    assert!(matches!(second, Started::Kept), "{second:?}");
    assert_eq!(std::fs::read_to_string(r.md()).unwrap(), text);
    assert!(
        log.lines().iter().any(|l| l.contains("is kept")),
        "{:?}",
        log.lines()
    );
}

/// Behaviour that existed: a base folder whose name is a file is refused; the leg writes nothing there and the session goes on.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_a_base_folder_that_is_a_file_is_refused() {
    let r = repo_with(
        "d590qfix-notdir",
        &[(".ham/test-command", "sh check.sh\n"), ("check.sh", FAILS)],
    );
    std::fs::create_dir_all(r.dir().parent().unwrap()).unwrap();
    std::fs::write(r.dir(), "a file").unwrap();
    let err = BaseFiles::claim(&r.dir(), "01MA0000000000000000000001").unwrap_err();
    assert!(err.to_string().contains("is not a folder"), "{err}");
    let (started, log) = r.start(Duration::from_secs(60)).await;
    assert!(matches!(started, Started::Nothing), "{started:?}");
    assert_eq!(std::fs::read_to_string(r.dir()).unwrap(), "a file");
    assert!(
        log.lines().iter().any(|l| l.contains("is not a folder")),
        "{:?}",
        log.lines()
    );
}

/// Behaviour that existed: a write whose temporary file cannot be made (a folder holds its name) fails and leaves no `report.md`.
#[test]
fn d590qfix_a_write_that_fails_leaves_no_half_file() {
    let dir = common::scratch("d590qfix-badwrite").join("base-tests");
    let files = BaseFiles::claim(&dir, "01MA0000000000000000000002").unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir(dir.join(".01MA0000000000000000000002.tmp")).unwrap();
    assert!(files.write("report.md", b"state: done\n").is_err());
    assert!(!dir.join("report.md").exists());
}

/// New behaviour (the lines of declared services and of a changed checkout): a command with no exit code and no names reads `exit: none` and `unknown`.
#[test]
fn d590qfix_every_command_unknown_reads_exit_none_and_counts_no_name() {
    let lines: Vec<CommandLines> = all_unknown(&["sh a.sh".into(), "sh b.sh".into()], "why");
    let text = report_md("not run: why", "0123", "01MA0000000000000000000003", &lines);
    assert_eq!(text.matches("exit: none\n").count(), 2, "{text}");
    assert_eq!(text.matches("failing: unknown: why\n").count(), 2, "{text}");
    assert!(
        text.contains("summary: 2 commands, 0 failing tests named, 2 unknown"),
        "{text}"
    );
}

/// New behaviour (the memory guard's stop): with no leg running the guard's hook stops nothing.
#[test]
fn d590qfix_the_low_memory_hook_stops_nothing_when_no_leg_runs() {
    assert_eq!(stop_for_low_memory(), None);
}

/// New behaviour (the memory guard's stop): a leg the engine's end stopped is no longer running, so the guard's hook leaves it and its file alone.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_a_leg_stopped_by_the_engines_end_is_not_stopped_again() {
    let r = repo_with(
        "d590qfix-endstop",
        &[
            (".ham/test-command", "sh slow.sh\n"),
            ("slow.sh", "sleep 600\n"),
        ],
    );
    let (started, _log) = r.start(Duration::from_secs(300)).await;
    let Started::Running(leg) = started else {
        panic!("{started:?}")
    };
    assert!(wait_for(&r.md(), "state: running", WAIT).await.is_some());
    leg.stop().await;
    let text = std::fs::read_to_string(r.md()).unwrap();
    assert!(
        text.starts_with("state: stopped: the engine ended first\n"),
        "{text}"
    );
    assert_eq!(leg.stop_now("stopped: low memory"), None);
    assert_eq!(stop_for_low_memory(), None);
    assert_eq!(std::fs::read_to_string(r.md()).unwrap(), text);
}

// ---- the notes of the first prompt (hooks.rs) ------------------------------------------------------------------------------------

use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::logging::{LogSink, MemoryLog};
use std::sync::Arc;

struct Panics;

impl DirectHook for Panics {
    fn name(&self) -> &'static str {
        "panics"
    }
    fn first_prompt_note(&self) -> Option<String> {
        panic!("a note that panics")
    }
}

struct Notes(&'static str);

impl DirectHook for Notes {
    fn name(&self) -> &'static str {
        "notes"
    }
    fn first_prompt_note(&self) -> Option<String> {
        Some(self.0.to_string())
    }
}

/// Behaviour that existed (the hooks.rs lines of the coverage list): a module whose note panics is switched off and counts as no note;
/// the notes of the other modules are kept in module order and joined by a blank line; a prompt that carried them clears them.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_a_note_that_panics_switches_its_module_off_and_the_others_are_kept() {
    let log = MemoryLog::new();
    let hooks = Hooks::new(vec![
        Arc::new(Notes("first note")) as Arc<dyn DirectHook>,
        Arc::new(Panics),
        Arc::new(Notes("second note")),
    ])
    .with_log(log.clone() as Arc<dyn LogSink>);
    let prompt = hooks
        .first_prompt("the task", Duration::from_secs(60))
        .await;
    assert_eq!(prompt, "the task");
    assert_eq!(
        hooks.first_prompt_notes().as_deref(),
        Some("first note\n\nsecond note")
    );
    assert!(
        log.lines()
            .iter()
            .any(|l| l.contains("panicked in first_prompt_note")),
        "{:?}",
        log.lines()
    );
    hooks.first_prompt_notes_sent();
    assert_eq!(hooks.first_prompt_notes(), None);
}

/// Behaviour that existed (the log cap keeps it): a command that runs out of disk ends the leg with `state: stopped: out of disk`, and the
/// commands behind it are listed as not run.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_a_command_out_of_disk_stops_the_leg_as_out_of_disk() {
    let r = repo_with(
        "d590qfix-disk",
        &[
            (".ham/test-command", "sh full.sh\nsh check.sh\n"),
            (
                "full.sh",
                "echo 'OSError: [Errno 28] No space left on device'\nexit 1\n",
            ),
            ("check.sh", FAILS),
        ],
    );
    let (started, _log) = crate::common::on_a_full_disk(r.start(Duration::from_secs(60))).await;
    assert!(matches!(started, Started::Running(_)), "{started:?}");
    let text = wait_ended(&r.md(), WAIT).await;
    assert!(text.starts_with("state: stopped: out of disk\n"), "{text}");
    assert!(named(&text).is_empty(), "{text}");
}

/// Issue 1346: tests that failed on a full disk are not listed as tests that already fail at the base.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_failed_tests_of_the_base_on_a_full_disk_are_not_named_as_failing_there() {
    let full = "echo 'No space left on device'\necho 'FAILED tests/test_a.py::test_x - OSError'\necho '1 failed, 2 passed in 0.01s'\nexit 1\n";
    let r = repo_with(
        "i1346d-base",
        &[(".ham/test-command", "sh full.sh\n"), ("full.sh", full)],
    );
    let _started = crate::common::on_a_full_disk(r.start(Duration::from_secs(60))).await;
    let text = wait_ended(&r.md(), WAIT).await;
    assert!(text.starts_with("state: stopped: out of disk\n"), "{text}");
    assert!(named(&text).is_empty(), "{text}");
    assert!(
        text.contains("failing: unknown: the disk was full"),
        "{text}"
    );
}

/// Issue 1346: the words of a full disk on a disk with room hide no test that already fails at the base.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_failing_tests_of_the_base_that_only_print_the_words_are_named() {
    let words = "echo 'No space left on device'\necho 'FAILED tests/test_a.py::test_x - OSError'\necho '1 failed, 2 passed in 0.01s'\nexit 1\n";
    let r = repo_with(
        "i1346d-base-words",
        &[(".ham/test-command", "sh words.sh\n"), ("words.sh", words)],
    );
    let _started = r.start(Duration::from_secs(60)).await;
    let text = wait_ended(&r.md(), WAIT).await;
    assert!(text.starts_with("state: done\n"), "{text}");
    assert_eq!(named(&text).len(), 1, "{text}");
}

/// New behaviour (the log cap): one piece of output larger than the tail replaces the whole tail; the copy keeps the head, one cut line
/// and the last bytes, and reads the failing name of the piece.
#[test]
fn d590qfix_one_piece_larger_than_the_tail_replaces_it() {
    use agentd::direct::report::base::{LOG_KEEP, StepLog};
    let mut log = StepLog::default();
    log.feed(&vec![b'h'; LOG_KEEP]);
    log.feed(b"old tail\n");
    let mut piece = vec![b'x'; 3 * LOG_KEEP];
    piece.extend_from_slice(b"\nFAILED tests/test_big.py::test_it - x\n");
    log.feed(&piece);
    let copied = log.copied();
    let cut = 9 + 3 * LOG_KEEP + 39 - LOG_KEEP;
    let line = format!("\n[the harness cut {cut} bytes here]\n");
    assert_eq!(copied.len(), 2 * LOG_KEEP + line.len());
    let text = String::from_utf8_lossy(&copied);
    assert!(text.contains(&line), "no cut line");
    assert!(!text.contains("old tail"));
    assert!(text.ends_with("FAILED tests/test_big.py::test_it - x\n"));
    assert_eq!(log.names().unwrap(), ["tests/test_big.py::test_it"]);
}

/// Behaviour that existed: a base that is no commit id, and an id that names an annotated tag (its checkout is not at that id), are refused
/// by the clean checkout; report.md says `state: not run: the clean checkout of the base failed: ...` and no leg runs.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_a_base_that_is_no_commit_is_refused_by_the_clean_checkout() {
    let r = repo_with(
        "d590qfix-nocommit",
        &[(".ham/test-command", "sh check.sh\n"), ("check.sh", FAILS)],
    );
    let log = MemoryLog::new();
    let mut input = r.input(Duration::from_secs(60));
    input.base = "not-a-commit".to_string();
    let started = agentd::direct::report::base::BaseLeg::start(input, WAIT, log.clone()).await;
    assert!(matches!(started, Started::Nothing), "{started:?}");
    let text = std::fs::read_to_string(r.md()).unwrap();
    assert!(
        text.starts_with(
            "state: not run: the clean checkout of the base failed: the base is not a commit id\n"
        ),
        "{text}"
    );
    common::git(
        &r.repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "tag",
            "-a",
            "v1",
            "-m",
            "a tag",
        ],
    );
    let tag = common::git(&r.repo, &["rev-parse", "v1"]);
    let mut input = r.input(Duration::from_secs(60));
    input.base = tag;
    let started = agentd::direct::report::base::BaseLeg::start(input, WAIT, log).await;
    assert!(matches!(started, Started::Nothing), "{started:?}");
    let text = std::fs::read_to_string(r.md()).unwrap();
    assert!(
        text.starts_with("state: not run: the clean checkout of the base failed: the checkout is not at the base commit\n"),
        "{text}"
    );
}
