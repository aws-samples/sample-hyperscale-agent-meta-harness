//! The base leg of the test report: the session's CPU counts the engine's work once around a base-leg
//! step that agentd reaps, and leaves out the CPU of the step's short children; a base checkout whose HEAD or tracked files changed while
//! the leg ran gives no result.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::d590qfix_support;

use agentd::direct::goal::busy::{BusyProbe, ProcBusy};
use agentd::direct::report::base::{LegPids, Started};
use d590qfix_support::*;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::time::Duration;

const CHANGED: &str = "the base checkout changed while the leg ran";

/// A tracked file of the base checkout changed between the steps. Every result reads `unknown` with the reason, report.md says
/// so in its state, and no test is listed as failing at the base.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_a_base_checkout_changed_between_the_steps_gives_no_result() {
    let r = repo_with(
        "d590qfix-changed",
        &[
            (".ham/test-command", "sh change.sh\nsh check.sh\n"),
            ("change.sh", "echo changed >> notes.txt\nexit 0\n"),
            ("check.sh", FAILS),
            ("notes.txt", "the base\n"),
        ],
    );
    let (started, _log) = r.start(Duration::from_secs(60)).await;
    assert!(matches!(started, Started::Running(_)), "{started:?}");
    let text = wait_ended(&r.md(), WAIT).await;
    assert!(
        text.lines().next().unwrap().contains(CHANGED),
        "the state names the change: {text}"
    );
    assert!(named(&text).is_empty(), "a failing test was named: {text}");
    assert_eq!(
        text.matches(&format!("failing: unknown: {CHANGED}"))
            .count(),
        2,
        "{text}"
    );
}

/// A step that moves HEAD of the base checkout (a commit) gives no result either.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_a_moved_head_of_the_base_checkout_gives_no_result() {
    let commit = "git -c user.name=t -c user.email=t@example.com commit -q --allow-empty -m moved\necho 'FAILED tests/test_calc.py::test_old - assert 1 == 2'\nexit 1\n";
    let r = repo_with(
        "d590qfix-head",
        &[(".ham/test-command", "sh move.sh\n"), ("move.sh", commit)],
    );
    let (started, _log) = r.start(Duration::from_secs(60)).await;
    assert!(matches!(started, Started::Running(_)), "{started:?}");
    let text = wait_ended(&r.md(), WAIT).await;
    assert!(text.lines().next().unwrap().contains(CHANGED), "{text}");
    assert!(named(&text).is_empty(), "{text}");
}

/// The control of the checkout check: a leg whose steps change no tracked file (the cache a test run leaves is untracked) is done and names its
/// failure.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_untracked_caches_of_a_test_run_leave_the_result_as_it_is() {
    let r = repo_with(
        "d590qfix-cache",
        &[
            (".ham/test-command", "sh check.sh\n"),
            (
                "check.sh",
                "mkdir -p .pytest_cache && echo x > .pytest_cache/v\necho 'FAILED tests/test_calc.py::test_old - assert 1 == 2'\nexit 1\n",
            ),
        ],
    );
    let (started, _log) = r.start(Duration::from_secs(60)).await;
    assert!(matches!(started, Started::Running(_)), "{started:?}");
    let text = wait_ended(&r.md(), WAIT).await;
    assert!(text.starts_with("state: done\n"), "{text}");
    assert_eq!(
        named(&text),
        ["  - sh check.sh :: tests/test_calc.py::test_old"]
    );
}

/// One process of a made-up `/proc`: `stat` with its parent, its own CPU (`utime`), the CPU of the children it waited for (`cutime`) and
/// its start.
fn put_proc(root: &Path, pid: u32, ppid: u32, ticks: u64, waited: u64, start: u64) {
    let dir = root.join(pid.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("stat"),
        format!("{pid} (made up) S {ppid} {pid} {pid} 0 -1 0 10 0 0 0 {ticks} 0 {waited} 0 20 0 1 0 {start} 123456 77 0\n"),
    )
    .unwrap();
}

fn total(root: &Path, busy: u64) {
    std::fs::write(
        root.join("stat"),
        format!("cpu  {busy} 0 0 90000 0 0 0 0 0 0\n"),
    )
    .unwrap();
}

const AGENTD: u32 = 4242;
const ENGINE: u32 = 4343;

fn probe(root: &Path, leg: &LegPids) -> ProcBusy {
    ProcBusy::new(root.to_path_buf(), AGENTD, Arc::new(AtomicU32::new(ENGINE)))
        .with_base_leg(leg.clone())
}

/// A base-leg step (agentd's child) reaped between two readings. agentd's waited CPU grows by the step's whole life, the
/// engine's command used 400 ticks in the same interval, and those 400 are counted once: neither lost nor taken for the base leg.
#[test]
fn d590qfix_a_base_step_reaped_between_two_readings_leaves_the_engines_work_counted_once() {
    let root = common::scratch("d590qfix-busy-reap");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 5000, ENGINE, 0, 0, 40);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    leg.insert(900, 30);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    // The step used 300 ticks; nothing else ran.
    put_proc(&root, 900, AGENTD, 300, 0, 30);
    total(&root, 1300);
    assert_eq!(p.read(), Some(0), "the base step is no session work");
    // The step used 200 more and agentd reaped it (its whole life, 500, is agentd's waited CPU now); the engine's command used 400.
    std::fs::remove_dir_all(root.join("900")).unwrap();
    leg.remove(900);
    put_proc(&root, AGENTD, 1, 0, 500, 10);
    put_proc(&root, 5000, ENGINE, 400, 0, 40);
    total(&root, 1900);
    assert_eq!(
        p.read(),
        Some(400),
        "the engine's command work is counted once"
    );
}

/// A base-leg step whose short children (gone before any look found them) used 300 ticks. Their CPU is in the step's waited
/// CPU and is no session work, so a stalled engine beside them stays idle.
#[test]
fn d590qfix_the_short_children_of_a_base_step_are_no_session_work() {
    let root = common::scratch("d590qfix-busy-short");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    leg.insert(900, 30);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    put_proc(&root, 900, AGENTD, 0, 300, 30);
    total(&root, 1300);
    assert_eq!(
        p.read(),
        Some(0),
        "the base step's short children were read as the session's work"
    );
}

/// A child of a step (910) and its own child (920) are gone since the last reading; the step's waited CPU now holds both (200 + 50). What
/// the last reading had of 910, the step's direct child, is taken off once; 920's parent is gone too, so nothing of it is taken off, and
/// the step's grown waited CPU still covers it: a stalled engine stays idle. An orphan that process 1 reaps is in `d590qfixfix_base.rs`.
#[test]
fn d590qfix_a_reaped_child_of_a_step_is_taken_off_once_through_its_parent() {
    let root = common::scratch("d590qfix-busy-grand");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    put_proc(&root, 910, 900, 0, 0, 31);
    put_proc(&root, 920, 910, 0, 0, 32);
    for (pid, start) in [(900, 30), (910, 31), (920, 32)] {
        leg.insert(pid, start);
    }
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    put_proc(&root, 910, 900, 100, 0, 31);
    put_proc(&root, 920, 910, 100, 0, 32);
    total(&root, 1200);
    assert_eq!(p.read(), Some(0));
    // 910 and then 920 are gone: 920 was waited for by 910 (gone too), 910 by the step, whose waited CPU now holds both (200 + 50).
    std::fs::remove_dir_all(root.join("910")).unwrap();
    std::fs::remove_dir_all(root.join("920")).unwrap();
    put_proc(&root, 900, AGENTD, 0, 250, 30);
    total(&root, 1250);
    assert_eq!(p.read(), Some(0), "the reaped children were counted");
}
