//! The base leg of the test report, each on a real leg in this process: declared services
//! leave every command unknown, the note says a new first error line can be the change's, a log larger than the cap keeps its head and
//! tail, only pytest ids are read from `ERROR` lines and a command that exited 0 names no failing test.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::d590qfix_support;

use agentd::direct::report::base::{Started, note};
use agentd::direct::report::parse::failing_names;
use d590qfix_support::*;
use std::path::Path;
use std::time::Duration;

const SERVICES_UNKNOWN: &str = "the repository declares services the base leg did not start";

/// A repository whose Compose file declares postgres. The leg starts no stand-in and runs nothing; every command reads
/// `unknown` with the reason, report.md says so, and no test is listed as failing at the base.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_declared_services_leave_every_command_unknown_and_name_no_failing_test() {
    let r = repo_with(
        "d590qfix-svc",
        &[
            (".ham/test-command", "sh check.sh\nsh other.sh\n"),
            ("check.sh", FAILS),
            ("other.sh", FAILS),
            (
                "compose.yaml",
                "services:\n  db:\n    image: postgres:16\n    ports:\n      - \"5432:5432\"\n",
            ),
        ],
    );
    let (started, _log) = r.start(Duration::from_secs(60)).await;
    assert!(
        !matches!(started, Started::Nothing),
        "the note names the file: {started:?}"
    );
    let text = wait_ended(&r.md(), WAIT).await;
    assert!(named(&text).is_empty(), "a failing test was named: {text}");
    assert_eq!(
        text.matches(&format!("failing: unknown: {SERVICES_UNKNOWN}"))
            .count(),
        2,
        "{text}"
    );
    assert!(
        text.lines().next().unwrap().contains(SERVICES_UNKNOWN),
        "{text}"
    );
    assert!(
        text.contains("summary: 2 commands, 0 failing tests named, 2 unknown"),
        "{text}"
    );
    assert!(
        !r.dir().join("logs/1.log").exists(),
        "a command of the leg ran"
    );
}

/// The note says that a listed test that now fails with a different first error line can be the change's (report.md names each
/// command's log), and that a leg stopped for low memory lists nothing as failing.
#[test]
fn d590qfix_the_note_says_a_new_first_error_line_can_be_the_changes() {
    let dir = Path::new("/var/lib/agentd/r/direct/config/base-tests");
    let n = note(dir, "0123456789abcdef0123456789abcdef01234567");
    assert!(
        n.contains(
            "a listed test that now fails with a different first error line can be the change's"
        ),
        "{n}"
    );
    assert!(n.contains("`state: stopped: low memory`"), "{n}");
}

/// The bytes of the head and of the tail a copied log keeps.
const CAP: usize = 128 * 1024;

/// A step that prints a head line, 1 MiB of `x`, then its failing line. The copied log keeps the first and the last 128 KiB
/// with one line that says how many bytes were cut between them, and the failing name is still read.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_a_log_larger_than_the_cap_keeps_its_head_and_tail_and_says_what_was_cut() {
    let chatty = "echo 'HEAD-OF-THE-LOG'\nhead -c 1048576 /dev/zero | tr '\\000' x\necho\necho 'FAILED tests/test_calc.py::test_old - assert 1 == 2'\necho '1 failed in 0.01s'\nexit 1\n";
    let r = repo_with(
        "d590qfix-log",
        &[
            (".ham/test-command", "sh chatty.sh\n"),
            ("chatty.sh", chatty),
        ],
    );
    let (started, _log) = r.start(Duration::from_secs(120)).await;
    assert!(matches!(started, Started::Running(_)), "{started:?}");
    let text = wait_ended(&r.md(), WAIT).await;
    assert!(text.starts_with("state: done"), "{text}");
    assert_eq!(
        named(&text),
        ["  - sh chatty.sh :: tests/test_calc.py::test_old"]
    );
    let bytes = std::fs::read(r.dir().join("logs/1.log")).unwrap();
    let log = String::from_utf8_lossy(&bytes);
    assert!(log.starts_with("HEAD-OF-THE-LOG\n"), "the head is kept");
    assert!(
        log.trim_end().ends_with("1 failed in 0.01s"),
        "the tail is kept"
    );
    // The whole output: the head line (16), 1 MiB, a newline, the failing line (52) and the summary (18).
    let whole = 16 + 1_048_576 + 1 + 52 + 18;
    let line = format!("\n[the harness cut {} bytes here]\n", whole - 2 * CAP);
    assert_eq!(log.matches(&line).count(), 1, "no line {line:?}");
    assert_eq!(bytes.len(), 2 * CAP + line.len(), "the copied log's size");
}

/// An `ERROR` line names a test only with a pytest id, a path that ends in `.py` alone or with `::<name>`; a logging line names
/// none.
#[test]
fn d590qfix_error_lines_name_only_pytest_ids() {
    assert_eq!(failing_names("ERROR connection refused\n"), None);
    assert_eq!(
        failing_names("ERROR root:db.py:12 could not connect\nERROR: something\n"),
        None
    );
    assert_eq!(
        failing_names(
            "ERROR tests/test_db.py::test_query - ConnectionRefusedError\nERROR tests/test_broken.py\nERROR 2 errors in 0.1s\n"
        )
        .unwrap(),
        ["tests/test_db.py::test_query", "tests/test_broken.py"]
    );
}

/// A command that exited 0 lists no failing names, whatever its output printed.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_a_command_that_exited_0_lists_no_failing_names() {
    let passes = "echo 'FAILED tests/test_calc.py::test_flaky - retried'\necho 'ERROR tests/test_db.py::test_query'\necho '2 passed in 0.01s'\nexit 0\n";
    let r = repo_with(
        "d590qfix-exit0",
        &[(".ham/test-command", "sh check.sh\n"), ("check.sh", passes)],
    );
    let (started, _log) = r.start(Duration::from_secs(60)).await;
    assert!(matches!(started, Started::Running(_)), "{started:?}");
    let text = wait_ended(&r.md(), WAIT).await;
    assert!(text.contains("exit: 0"), "{text}");
    assert!(text.contains("failing: none named"), "{text}");
    assert!(named(&text).is_empty(), "{text}");
    assert!(text.contains("0 failing tests named, 0 unknown"), "{text}");
}

/// Issue 1514: a value the leg knows (the password of the session's broker) stays hidden in the name of a failing test, whatever its form.
#[tokio::test(flavor = "multi_thread")]
async fn i1514_p7_a_known_value_in_the_name_of_a_failing_test_stays_hidden() {
    let r = repo_with(
        "i1514-known",
        &[
            (".ham/test-command", "sh check.sh\n"),
            (
                "check.sh",
                "echo \"FAILED tests/test_a.py::test_login[$BROKER_PASSWORD] - boom\"\necho '1 failed in 0.01s'\nexit 1\n",
            ),
        ],
    );
    let value: String = ('a'..='z').cycle().skip(5).take(30).collect();
    let mut input = r.input(Duration::from_secs(60));
    input
        .engine_env
        .insert("BROKER_PASSWORD".into(), value.clone());
    let log = agentd::logging::MemoryLog::new();
    let _started = agentd::direct::report::base::BaseLeg::start(input, WAIT, log).await;
    let text = wait_ended(&r.md(), WAIT).await;
    assert!(text.contains("tests/test_a.py::test_login["), "{text}");
    assert!(!text.contains(&value[..8]), "{text}");
}
