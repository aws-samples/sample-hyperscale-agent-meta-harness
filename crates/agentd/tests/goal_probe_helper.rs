//! The evidence of a running command on a launch with the identity helper in front of the engine (the nobody route of the
//! `landlock` mode, issue 1063). The worker starts the helper; the helper makes the engine as its one child and stays its parent, so
//! the pid the driver control holds is the helper's. The probe takes the helper's one child as the engine
//! (`ProcProbe::with_helper_in_front`, from the fact `agentd::engine::sandbox_starts_behind_helper` gives) and never guesses: a helper
//! with no child or with more than one names no engine and the sample is `Unknown`. A launch without the helper reads as before. The
//! tests read a fabricated `/proc`; `goal_probe_helper_real.rs` runs the same rules with real processes.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::goal::command::{CommandProbe, ProcProbe};
use agentd::direct::goal::watch::Command;
use common::scratch;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

const BOOT: u64 = 5_000_000;
/// The process the worker started: the identity helper on the nobody route, the engine on a launch without it.
const STARTED: u32 = 200;
/// The helper's one child: the engine.
const ENGINE: u32 = 201;
/// The session of the worker's processes (neither the helper nor the engine starts one of its own).
const WORKER_SESSION: u32 = 50;

fn uptime(root: &Path, ticks: u64) {
    std::fs::write(
        root.join("uptime"),
        format!("{}.{:02} 1.00\n", ticks / 100, ticks % 100),
    )
    .unwrap();
}

/// One process in the fake table: its parent, its session, the CPU it used and when it started (ticks after boot).
fn proc_(root: &Path, pid: u32, ppid: u32, session: u32, ticks: u64, start: u64) {
    let dir = root.join(pid.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    // pid (comm) state ppid pgrp session tty tpgid flags minflt cminflt majflt cmajflt utime stime cutime cstime prio nice threads itreal starttime ...
    let stat = format!(
        "{pid} (x) S {ppid} {pid} {session} 0 -1 4194560 10 0 0 0 {ticks} 0 0 0 20 0 1 0 {start} 123456 77 18446744073709551615"
    );
    std::fs::write(dir.join("stat"), stat).unwrap();
}

fn gone(root: &Path, pid: u32) {
    std::fs::remove_dir_all(root.join(pid.to_string())).unwrap();
}

/// A table with process 1 and the started process; `engine` adds the started process's one child. 50 percent of a CPU makes an
/// interval active.
fn table(label: &str, engine: bool, helper: bool) -> (PathBuf, Arc<AtomicU32>, ProcProbe) {
    let root = scratch(label).join("proc");
    std::fs::create_dir_all(&root).unwrap();
    uptime(&root, BOOT);
    proc_(&root, 1, 0, 1, 0, 0);
    proc_(&root, STARTED, 1, WORKER_SESSION, 2, BOOT - 100_000);
    if engine {
        proc_(&root, ENGINE, STARTED, WORKER_SESSION, 500, BOOT - 99_990);
    }
    let cell = Arc::new(AtomicU32::new(STARTED));
    let probe =
        ProcProbe::for_engine_family_in(&root, cell.clone(), 50).with_helper_in_front(helper);
    (root, cell, probe)
}

#[test]
fn behind_the_helper_its_one_child_is_the_engine_and_a_command_below_it_is_active() {
    let (root, _cell, probe) = table("helper-one-child", true, true);
    assert!(probe.helper_in_front());
    probe.rebaseline();
    let t0 = Instant::now();
    // The model starts a job through a shell, in a session of its own, below the engine.
    proc_(&root, 150, ENGINE, 150, 0, BOOT + 10);
    uptime(&root, BOOT + 100);
    assert!(
        matches!(probe.sample(t0), Command::Unknown),
        "no interval yet"
    );
    // The engine's own work is in the baseline; the job used a whole CPU over ten seconds.
    proc_(&root, ENGINE, STARTED, WORKER_SESSION, 9_000, BOOT - 99_990);
    proc_(&root, 150, ENGINE, 150, 1_000, BOOT + 10);
    uptime(&root, BOOT + 1_100);
    let at = t0 + Duration::from_secs(10);
    assert!(matches!(probe.sample(at), Command::Active { .. }));
    // The job ends: the engine's own CPU alone is no command.
    gone(&root, 150);
    proc_(
        &root,
        ENGINE,
        STARTED,
        WORKER_SESSION,
        20_000,
        BOOT - 99_990,
    );
    uptime(&root, BOOT + 2_100);
    assert!(matches!(
        probe.sample(at + Duration::from_secs(10)),
        Command::Idle
    ));
}

#[test]
fn behind_the_helper_a_second_child_of_the_helper_is_not_the_engines_and_names_no_engine() {
    let (root, _cell, probe) = table("helper-two-children", true, true);
    probe.rebaseline();
    let t0 = Instant::now();
    uptime(&root, BOOT + 100);
    assert!(
        matches!(probe.sample(t0), Command::Unknown),
        "no interval yet"
    );
    // A second child of the helper, in a session of its own, uses ten CPUs: which child is the engine is never guessed.
    proc_(&root, 300, STARTED, 300, 0, BOOT + 150);
    uptime(&root, BOOT + 200);
    assert!(matches!(
        probe.sample(t0 + Duration::from_secs(1)),
        Command::Unknown
    ));
    proc_(&root, 300, STARTED, 300, 100_000, BOOT + 150);
    uptime(&root, BOOT + 1_200);
    assert!(
        matches!(probe.sample(t0 + Duration::from_secs(11)), Command::Unknown),
        "the helper's second child is not a command of the engine"
    );
    // It is left to init: one child again, and what runs below the engine counts again.
    proc_(&root, 300, 1, 300, 110_000, BOOT + 150);
    proc_(&root, 150, ENGINE, 150, 0, BOOT + 1_250);
    uptime(&root, BOOT + 1_300);
    let _ = probe.sample(t0 + Duration::from_secs(13));
    proc_(&root, 150, ENGINE, 150, 1_000, BOOT + 1_250);
    uptime(&root, BOOT + 2_300);
    assert!(matches!(
        probe.sample(t0 + Duration::from_secs(23)),
        Command::Active { .. }
    ));
}

#[test]
fn behind_the_helper_a_helper_with_no_child_names_no_engine() {
    let (root, _cell, probe) = table("helper-no-child", false, true);
    probe.rebaseline();
    let t0 = Instant::now();
    uptime(&root, BOOT + 100);
    assert!(matches!(probe.sample(t0), Command::Unknown));
    uptime(&root, BOOT + 1_100);
    assert!(
        matches!(probe.sample(t0 + Duration::from_secs(10)), Command::Unknown),
        "the helper has made no engine: no evidence, not an idle engine"
    );
    // The helper makes the engine and the session begins: a job below the engine is a command.
    proc_(&root, ENGINE, STARTED, WORKER_SESSION, 500, BOOT + 1_150);
    probe.rebaseline();
    proc_(&root, 150, ENGINE, 150, 0, BOOT + 1_200);
    uptime(&root, BOOT + 1_300);
    let _ = probe.sample(t0 + Duration::from_secs(12));
    proc_(&root, ENGINE, STARTED, WORKER_SESSION, 5_000, BOOT + 1_150);
    proc_(&root, 150, ENGINE, 150, 1_000, BOOT + 1_200);
    uptime(&root, BOOT + 2_300);
    assert!(matches!(
        probe.sample(t0 + Duration::from_secs(22)),
        Command::Active { .. }
    ));
}

#[test]
fn a_session_that_begins_while_the_helper_names_no_engine_takes_its_baseline_when_it_names_one() {
    let (root, _cell, probe) = table("helper-late-baseline", true, true);
    probe.rebaseline();
    let t0 = Instant::now();
    uptime(&root, BOOT + 100);
    let _ = probe.sample(t0);
    // The engine ends and a new session begins before the helper names an engine again: no baseline can be taken then, and the one of
    // the session before is not kept.
    gone(&root, ENGINE);
    probe.rebaseline();
    // The helper's new child, in a session of its own, is the engine and works: the first sample that names it takes the baseline, so
    // its own CPU is never a command's.
    proc_(&root, ENGINE + 1, STARTED, ENGINE + 1, 500, BOOT + 150);
    uptime(&root, BOOT + 200);
    assert!(matches!(
        probe.sample(t0 + Duration::from_secs(1)),
        Command::Unknown
    ));
    proc_(&root, ENGINE + 1, STARTED, ENGINE + 1, 20_000, BOOT + 150);
    uptime(&root, BOOT + 1_200);
    assert!(
        matches!(probe.sample(t0 + Duration::from_secs(11)), Command::Idle),
        "the engine's own CPU is not a command's"
    );
}

#[test]
fn without_the_helper_the_started_process_is_the_engine_and_its_second_child_is_a_command() {
    // The tree of the two-children test, read by a probe of a launch without the helper and by the probe as it is built for such a
    // launch (`for_engine_family_in` alone): the started process is the engine, and its child in a session of its own is a command.
    for (label, flag) in [
        ("plain-two-children", Some(false)),
        ("as-built-two-children", None),
    ] {
        let (root, cell, probe) = table(label, true, false);
        let probe = match flag {
            Some(helper) => probe.with_helper_in_front(helper),
            None => ProcProbe::for_engine_family_in(&root, cell.clone(), 50),
        };
        assert!(!probe.helper_in_front(), "{label}");
        probe.rebaseline();
        let t0 = Instant::now();
        proc_(&root, 300, STARTED, 300, 0, BOOT + 50);
        uptime(&root, BOOT + 100);
        assert!(matches!(probe.sample(t0), Command::Unknown), "{label}");
        proc_(&root, 300, STARTED, 300, 1_000, BOOT + 50);
        uptime(&root, BOOT + 1_100);
        assert!(
            matches!(
                probe.sample(t0 + Duration::from_secs(10)),
                Command::Active { .. }
            ),
            "{label}"
        );
        // No engine yet reads as an empty table, as before.
        cell.store(0, Ordering::SeqCst);
        proc_(&root, 300, STARTED, 300, 2_000, BOOT + 50);
        uptime(&root, BOOT + 2_100);
        assert!(
            matches!(probe.sample(t0 + Duration::from_secs(20)), Command::Idle),
            "{label}"
        );
    }
}

#[test]
fn the_first_sample_after_a_helper_that_named_no_engine_is_a_new_origin() {
    let (root, _cell, probe) = table("helper-new-origin", true, true);
    probe.rebaseline();
    let t0 = Instant::now();
    proc_(&root, 150, ENGINE, 150, 0, BOOT + 10);
    uptime(&root, BOOT + 100);
    assert!(
        matches!(probe.sample(t0), Command::Unknown),
        "no interval yet"
    );
    // A second child of the helper: no engine is named, and the job below the engine works on while no sample can judge it.
    proc_(&root, 300, STARTED, 300, 0, BOOT + 150);
    proc_(&root, 150, ENGINE, 150, 900, BOOT + 10);
    uptime(&root, BOOT + 1_100);
    assert!(matches!(
        probe.sample(t0 + Duration::from_secs(10)),
        Command::Unknown
    ));
    // One child again: the gap is not judged, so this sample starts a new interval and has none to judge.
    proc_(&root, 300, 1, 300, 0, BOOT + 150);
    proc_(&root, 150, ENGINE, 150, 1_800, BOOT + 10);
    uptime(&root, BOOT + 2_100);
    assert!(
        matches!(probe.sample(t0 + Duration::from_secs(20)), Command::Unknown),
        "the first sample after the gap is a new origin"
    );
    proc_(&root, 150, ENGINE, 150, 2_700, BOOT + 10);
    uptime(&root, BOOT + 3_100);
    assert!(matches!(
        probe.sample(t0 + Duration::from_secs(30)),
        Command::Active { .. }
    ));
}
