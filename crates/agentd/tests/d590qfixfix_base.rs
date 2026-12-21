//! Issue 590, the base leg of the clean-checkout test report: the CPU of a leg process that its parent did not wait for (an orphan handed
//! to process 1) is never taken for the engine's; the memory guard's thread writes the state and kills the leg's processes and leaves the
//! removal of its folders to a thread of its own; the base checkout is read before the engine's user gets it, its HEAD must name the base
//! commit, and a checkout the leg cannot read has a state of its own.
//!
//! agentd starts `chown`, `setpriv` and `git` by name and a test cannot change its own environment, so the tests of the checkout start
//! their own program once more with stand-ins first on the search path, or with a variable git reads ([`second_process`], as
//! `i905_cut_write.rs` does). No sandboxed process is started.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::d590qfix_support;

use agentd::direct::goal::busy::{BusyProbe, ProcBusy};
use agentd::direct::memory_guard::{
    Config, EndFacts, Guard, HeldFacts, MemSource, Parts, Say, Tick, Unreadable,
};
use agentd::direct::memory_procs::{Ended, Proc, Scanner, Signals, Table};
use agentd::direct::report::base::{BaseLeg, LegPids, Started};
use d590qfix_support::*;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::time::Duration;

pub const CHANGED: &str = "the base checkout changed while the leg ran";

// ---- the session's CPU around a leg process that no parent of the leg waited for -------------------------------------------------

/// One process of a made-up `/proc`: `stat` with its parent, its own CPU (`utime`), the CPU of the children it waited for (`cutime`) and
/// its start.
pub fn put_proc(root: &Path, pid: u32, ppid: u32, ticks: u64, waited: u64, start: u64) {
    let dir = root.join(pid.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("stat"),
        format!("{pid} (made up) S {ppid} {pid} {pid} 0 -1 0 10 0 0 0 {ticks} 0 {waited} 0 20 0 1 0 {start} 123456 77 0\n"),
    )
    .unwrap();
}

pub fn total(root: &Path, busy: u64) {
    std::fs::write(
        root.join("stat"),
        format!("cpu  {busy} 0 0 90000 0 0 0 0 0 0\n"),
    )
    .unwrap();
}

pub const AGENTD: u32 = 4242;
pub const ENGINE: u32 = 4343;

pub fn probe(root: &Path, leg: &LegPids) -> ProcBusy {
    ProcBusy::new(root.to_path_buf(), AGENTD, Arc::new(AtomicU32::new(ENGINE)))
        .with_base_leg(leg.clone())
}

/// A step (900, agentd's child) killed at its limit dies before its child (910): agentd reaps the step, whose waited CPU never held its
/// child, and the child, handed to process 1, is reaped there. No waited CPU of the leg or of agentd grows by the child's life, so what
/// the last reading had of it is not taken off again: the engine's command beside it (70 ticks) is all the session's work.
#[test]
fn d590qfixfix_a_child_whose_step_died_first_is_no_session_work_when_process_1_reaps_it() {
    let root = common::scratch("d590qfixfix-busy-orphan");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 5000, ENGINE, 0, 0, 40);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    put_proc(&root, 910, 900, 0, 0, 31);
    leg.insert(900, 30);
    leg.insert(910, 31);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    // The step used 50 ticks and its child 200: the leg's work.
    put_proc(&root, 900, AGENTD, 50, 0, 30);
    put_proc(&root, 910, 900, 200, 0, 31);
    total(&root, 1250);
    assert_eq!(p.read(), Some(0), "the base leg's work is no session work");
    // The step used 100 more and died first; agentd reaped it (its whole life, 150). Its child, handed to process 1, used nothing more and
    // died there before the next reading. The engine's command used 70.
    std::fs::remove_dir_all(root.join("900")).unwrap();
    leg.remove(900);
    std::fs::remove_dir_all(root.join("910")).unwrap();
    leg.remove(910);
    put_proc(&root, AGENTD, 1, 0, 150, 10);
    put_proc(&root, 5000, ENGINE, 70, 0, 40);
    total(&root, 1420);
    assert_eq!(
        p.read(),
        Some(70),
        "the orphan's CPU of the last reading was added back as session work"
    );
}

/// The same orphan with a stalled engine: nothing but the leg ran, and the session reads idle.
#[test]
fn d590qfixfix_a_stalled_engine_beside_an_orphan_of_the_leg_stays_idle() {
    let root = common::scratch("d590qfixfix-busy-orphan-idle");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    put_proc(&root, 910, 900, 0, 0, 31);
    leg.insert(900, 30);
    leg.insert(910, 31);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    put_proc(&root, 900, AGENTD, 10, 0, 30);
    put_proc(&root, 910, 900, 300, 0, 31);
    total(&root, 1310);
    assert_eq!(p.read(), Some(0));
    // The step used 40 more and was reaped by agentd (life 50); its child, killed with it, used nothing more and was reaped by process 1.
    std::fs::remove_dir_all(root.join("900")).unwrap();
    leg.remove(900);
    std::fs::remove_dir_all(root.join("910")).unwrap();
    leg.remove(910);
    put_proc(&root, AGENTD, 1, 0, 50, 10);
    total(&root, 1350);
    assert_eq!(p.read(), Some(0), "a stalled engine looks busy");
}

/// The control: the child outlives its step by a reading (its parent is process 1 at that reading) and then dies. Its CPU while it lived
/// is the leg's, and its death takes nothing off: a stalled engine stays idle.
#[test]
fn d590qfixfix_a_child_seen_under_process_1_before_it_dies_stays_the_legs() {
    let root = common::scratch("d590qfixfix-busy-orphan-seen");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    put_proc(&root, 910, 900, 0, 0, 31);
    leg.insert(900, 30);
    leg.insert(910, 31);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    // The step used 30 and was reaped by agentd; its child used 100 and is process 1's now.
    std::fs::remove_dir_all(root.join("900")).unwrap();
    leg.remove(900);
    put_proc(&root, AGENTD, 1, 0, 30, 10);
    put_proc(&root, 910, 1, 100, 0, 31);
    total(&root, 1130);
    assert_eq!(p.read(), Some(0));
    // The child used 50 more and died; process 1 reaped it.
    std::fs::remove_dir_all(root.join("910")).unwrap();
    leg.remove(910);
    total(&root, 1180);
    // Those 50 are seen by nobody once it is gone; the 100 of the last reading are not added back.
    assert!(
        p.read().unwrap() <= 50,
        "the orphan's earlier CPU was added back"
    );
}

/// A child of a step (910) is reaped by the step, whose waited CPU grows by that child's life only; the child's own child (920) outlived
/// it, was handed to process 1 and died there. Only the child the step waited for is taken off: a stalled engine stays idle.
#[test]
fn d590qfixfix_a_grandchild_handed_to_process_1_is_not_taken_off_through_a_live_step() {
    let root = common::scratch("d590qfixfix-busy-grand-orphan");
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
    put_proc(&root, 920, 910, 200, 0, 32);
    total(&root, 1300);
    assert_eq!(p.read(), Some(0));
    // 910 used 100 more and the step reaped it (the step's waited CPU: 200, 910's life only); 920, an orphan of process 1, used nothing
    // more and is gone too.
    for pid in [910, 920] {
        std::fs::remove_dir_all(root.join(pid.to_string())).unwrap();
        leg.remove(pid);
    }
    put_proc(&root, 900, AGENTD, 0, 200, 30);
    total(&root, 1400);
    assert_eq!(
        p.read(),
        Some(0),
        "the orphan's CPU was taken off through a step that never waited for it"
    );
}

// ---- the step's own children, waited for and gone in the same interval as the step ------------------------------------------------------

/// A step (900) waits for its child (910), and both end in the same interval: the step reaps the child, agentd reaps the step, and agentd's
/// waited CPU grows by the step's whole life, the child's included. What the last reading had of both is taken off once, so the engine's
/// command beside them (5000, 100 ticks) is the session's work and is not lost.
#[test]
fn d590qfixfix_a_step_and_the_child_it_waited_for_ending_together_leave_the_engines_work_counted() {
    let root = common::scratch("d590qfixfix-busy-together");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 5000, ENGINE, 0, 0, 40);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    put_proc(&root, 910, 900, 0, 0, 31);
    leg.insert(900, 30);
    leg.insert(910, 31);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    put_proc(&root, 900, AGENTD, 10, 0, 30);
    put_proc(&root, 910, 900, 200, 0, 31);
    total(&root, 1210);
    assert_eq!(p.read(), Some(0));
    // The child used 50 more and the step waited for it (waited 250), then the step used 10 more and agentd reaped it (life 270).
    for pid in [900, 910] {
        std::fs::remove_dir_all(root.join(pid.to_string())).unwrap();
        leg.remove(pid);
    }
    put_proc(&root, AGENTD, 1, 0, 270, 10);
    put_proc(&root, 5000, ENGINE, 100, 0, 40);
    total(&root, 1370);
    assert_eq!(
        p.read(),
        Some(100),
        "the engine's command work was lost around a step that ended with its child"
    );
}

/// A child of a live step (910) waits for its own child (920), and both end in the same interval: the step's waited CPU grows by both
/// lives. What the last reading had of both is taken off once, so the engine's command beside them (100 ticks) is not lost.
#[test]
fn d590qfixfix_a_child_and_its_own_waited_child_below_a_live_step_leave_the_engines_work_counted() {
    let root = common::scratch("d590qfixfix-busy-chain");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 5000, ENGINE, 0, 0, 40);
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
    // 920 used 50 more and 910 waited for it; 910 ended and the step waited for it (waited 250).
    for pid in [910, 920] {
        std::fs::remove_dir_all(root.join(pid.to_string())).unwrap();
        leg.remove(pid);
    }
    put_proc(&root, 900, AGENTD, 0, 250, 30);
    put_proc(&root, 5000, ENGINE, 100, 0, 40);
    total(&root, 1350);
    assert_eq!(
        p.read(),
        Some(100),
        "the engine's command work was lost around a chain of children the step waited for"
    );
}

/// A step (900) has exited but agentd has not yet reaped it at a reading (it is a zombie, which the leg's look leaves out), while another
/// process of the leg (920, a child the step left to process 1) works on. agentd's waited CPU has not grown, so nothing of the step is
/// taken off at that reading, and a stalled engine stays idle; at the next reading agentd has reaped it, and the session is still idle.
#[test]
fn d590qfixfix_a_step_gone_before_agentd_reaped_it_takes_nothing_off_and_a_stalled_engine_stays_idle()
 {
    let root = common::scratch("d590qfixfix-busy-unreaped");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    put_proc(&root, 920, 900, 0, 0, 32);
    leg.insert(900, 30);
    leg.insert(920, 32);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    put_proc(&root, 900, AGENTD, 50, 0, 30);
    total(&root, 1050);
    assert_eq!(p.read(), Some(0));
    // The step exited and is not reaped yet (gone from the leg's look); its child, now process 1's, used 100.
    std::fs::remove_dir_all(root.join("900")).unwrap();
    leg.remove(900);
    put_proc(&root, 920, 1, 100, 0, 32);
    total(&root, 1150);
    assert_eq!(
        p.read(),
        Some(0),
        "a stalled engine looks busy while agentd has not reaped the step"
    );
    // agentd reaps the step (its whole life, 50); nothing else ran.
    put_proc(&root, AGENTD, 1, 0, 50, 10);
    total(&root, 1150);
    assert_eq!(
        p.read(),
        Some(0),
        "a stalled engine looks busy after the reap"
    );
}

/// A step is reaped one reading late while the engine's command works (80 ticks): the 50 of the step's last reading are taken off at the
/// reap, once, so the engine's work in that interval is counted and the step's earlier work is not.
#[test]
fn d590qfixfix_a_step_reaped_a_reading_late_is_taken_off_at_the_reap() {
    let root = common::scratch("d590qfixfix-busy-late-reap");
    let leg = LegPids::new();
    let p = probe(&root, &leg);
    put_proc(&root, AGENTD, 1, 0, 0, 10);
    put_proc(&root, ENGINE, AGENTD, 0, 0, 20);
    put_proc(&root, 5000, ENGINE, 0, 0, 40);
    put_proc(&root, 900, AGENTD, 0, 0, 30);
    leg.insert(900, 30);
    total(&root, 1000);
    assert_eq!(p.read(), Some(0));
    put_proc(&root, 900, AGENTD, 50, 0, 30);
    total(&root, 1050);
    assert_eq!(p.read(), Some(0));
    // The step exited; agentd has not reaped it and nothing ran.
    std::fs::remove_dir_all(root.join("900")).unwrap();
    leg.remove(900);
    assert_eq!(p.read(), Some(0));
    // agentd reaps it (50) and the engine's command uses 80.
    put_proc(&root, AGENTD, 1, 0, 50, 10);
    put_proc(&root, 5000, ENGINE, 80, 0, 40);
    total(&root, 1130);
    assert_eq!(
        p.read(),
        Some(80),
        "the step's last reading was not taken off at its late reap"
    );
}

// ---- the memory guard's thread leaves the removal of the leg's folders to a thread of its own -----------------------------------------

pub const WORKER: u32 = 8;
pub const GUARD_ENGINE: u32 = 45;
pub const MIB: u64 = 1024;

/// Always 100 MiB available: under the floor.
pub struct Low;

impl MemSource for Low {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        Ok(100 * MIB)
    }
}

fn proc_(pid: u32, ppid: u32, rss_mib: u64) -> Proc {
    Proc {
        pid,
        ppid,
        start: u64::from(pid) * 10,
        state: 'S',
        kernel: false,
        users: Some((901, 901)),
        rss_kb: Some(rss_mib * MIB),
    }
}

/// Process 1, the worker, the engine and its command 111.
pub struct Procs;

impl Scanner for Procs {
    fn scan(&self, _engine: u32) -> Option<Table> {
        Some(
            [
                proc_(1, 0, 4),
                proc_(WORKER, 1, 60),
                proc_(GUARD_ENGINE, WORKER, 600),
                proc_(111, GUARD_ENGINE, 3_000),
            ]
            .into_iter()
            .map(|p| (p.pid, p))
            .collect(),
        )
    }
    fn same(&self, pid: u32, start: u64) -> Option<bool> {
        (pid == 111 && start == 1_110).then_some(true)
    }
    fn command(&self, pid: u32) -> Option<String> {
        (pid == 111).then(|| "cargo test --workspace".to_string())
    }
}

pub struct NoSignals;

impl Signals for NoSignals {
    fn end(&mut self, _pid: u32, _same: &dyn Fn() -> Option<bool>) -> Ended {
        Ended::Gone
    }
}

pub struct Quiet;

impl Say for Quiet {
    fn ended(&mut self, _facts: &EndFacts) {}
    fn not_ended(&mut self, _facts: &HeldFacts) {}
    fn off(&mut self, _why: &Unreadable) {}
}

/// The work folders of the legs under the agent data folder `agent` (`base-<ULID>`).
pub fn work_folders(agent: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(agent)
        .map(|d| {
            d.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("base-"))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A base leg whose step made 20,000 files in its checkout and then waits. A read under the floor stops it: when the guard's tick
/// returns, report.md says `state: stopped: low memory`, but the leg's work folder (its checkout) is still there, because its removal
/// runs on a thread of its own, which waits at a gate the test opens once it has looked; the step is killed and the folder is gone soon
/// after.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfixfix_the_guards_tick_returns_before_the_legs_folders_are_removed() {
    let pidfile = common::scratch("d590qfixfix-mem-pid").join("step.pid");
    let busy: &'static str = Box::leak(
        format!(
            "mkdir many && cd many && seq 1 20000 | xargs touch && cd ..\necho $$ > {}\nexec sleep 600\n",
            pidfile.display()
        )
        .into_boxed_str(),
    );
    let r = repo_with(
        "d590qfixfix-mem",
        &[(".ham/test-command", "sh busy.sh\n"), ("busy.sh", busy)],
    );
    let (started, log) = r.start(Duration::from_secs(300)).await;
    assert!(matches!(started, Started::Running(_)), "{started:?}");
    // The removal waits at a gate until the test has looked, so the look never races the remover.
    let gate = agentd::direct::report::base::Gate::new();
    if let Started::Running(leg) = &started {
        leg.hold_removal(gate.clone());
    }
    let step = pid_in(&pidfile, WAIT)
        .await
        .expect("the leg's step started");
    let work = work_folders(&r.root.join("agent"));
    assert_eq!(work.len(), 1, "one work folder: {work:?}");
    let mut guard = Guard::new(
        Config::default(),
        Parts {
            mem: Box::new(Low),
            procs: Box::new(Procs),
            signals: Box::new(NoSignals),
        },
        Arc::new(AtomicU32::new(GUARD_ENGINE)),
        WORKER,
        Box::new(Quiet),
    );
    let tick = guard.tick();
    let there = work[0].exists();
    let text = std::fs::read_to_string(r.md()).unwrap();
    gate.open();
    assert_eq!(tick, Tick::BaseLegStopped);
    assert_eq!(
        text.lines().next(),
        Some("state: stopped: low memory"),
        "{text}"
    );
    assert!(
        there,
        "the guard's thread removed the leg's work folder before its tick returned: {:?}",
        log.lines()
    );
    assert!(
        gone_within(step, Duration::from_secs(20)).await,
        "the step outlived the stop"
    );
    let until = std::time::Instant::now() + WAIT;
    while work[0].exists() && std::time::Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!work[0].exists(), "the leg's work folder was never removed");
}

// ---- the base checkout: read before the engine's user gets it, its HEAD the base commit, a read failure of its own ---------------------

/// The program of this machine's search path named `name`, outside the test's temp folder (where the stand-ins are).
pub fn real(name: &str) -> PathBuf {
    std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join(name))
                .find(|p| p.is_file() && !p.starts_with(std::env::temp_dir()))
        })
        .unwrap_or_else(|| panic!("{name} on the search path"))
}

/// A folder of stand-ins, each `(name, shell text)`: the text runs with `$real` set to the program of the search path, then that program
/// runs as it was asked.
pub fn stand_ins(label: &str, programs: &[(&str, &str)]) -> PathBuf {
    let bin = common::scratch(label).join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for (name, before) in programs {
        let path = bin.join(name);
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\nreal='{}'\n{before}\nexec \"$real\" \"$@\"\n",
                real(name).display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    bin
}

/// In the first process the test starts itself once more with `env` (the variable `var` marks that process), waits for it and wants it
/// to have passed; the answer is then `false`. In the second process the answer is `true`, and the test goes on.
pub fn second_process(test: &str, var: &str, env: &[(&str, String)]) -> bool {
    if std::env::var_os(var).is_some() {
        return true;
    }
    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(var, "1")
        .stdin(std::process::Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("test result: ok. 1 passed"),
        "{test}, in the second process:\n{text}"
    );
    print!("{}", String::from_utf8_lossy(&out.stdout));
    false
}

/// The search path with `bin` first.
pub fn path_with(bin: &Path) -> String {
    format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

/// The user and group of this process.
pub fn own_ids() -> (u32, u32) {
    let m = std::fs::metadata("/proc/self").unwrap();
    (m.uid(), m.gid())
}

/// The `chown` stand-in: before it gives the base checkout away, a tracked file of it is written (what the engine's user could do once it
/// has the folder). The `setpriv` stand-in runs the command as this user (the test runs as one user).
const CHOWN_WRITES: &str = "for a; do last=\"$a\"; done\ncase \"$last\" in */checkout) printf 'written in the window\\n' >> \"$last/notes.txt\";; esac";
pub const SETPRIV_AS_IS: &str =
    "while [ \"$#\" -gt 0 ] && [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"";

/// A tracked file of the base checkout is written while the checkout is given to the engine's user, after the note went out and before
/// the steps. The leg read the checkout before that, so the write is a change: no result, and no test is listed as failing at the base.
#[test]
fn d590qfixfix_a_write_while_the_checkout_is_given_to_the_engines_user_gives_no_result() {
    const VAR: &str = "D590QFIXFIX_SECOND_CHOWN";
    let bin = std::env::var_os(VAR).is_none().then(|| {
        stand_ins(
            "d590qfixfix-chown-bin",
            &[("chown", CHOWN_WRITES), ("setpriv", SETPRIV_AS_IS)],
        )
    });
    if !second_process(
        "d590qfixfix_base::d590qfixfix_a_write_while_the_checkout_is_given_to_the_engines_user_gives_no_result",
        VAR,
        &bin.map(|b| vec![("PATH", path_with(&b))])
            .unwrap_or_default(),
    ) {
        return;
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let r = repo_with(
        "d590qfixfix-chown",
        &[
            (".ham/test-command", "sh check.sh\n"),
            ("check.sh", FAILS),
            ("notes.txt", "the base\n"),
        ],
    );
    let mut input = r.input(Duration::from_secs(60));
    input.engine_uid = Some(own_ids());
    let text = rt.block_on(async {
        let started = BaseLeg::start(input, WAIT, agentd::logging::MemoryLog::new()).await;
        assert!(matches!(started, Started::Running(_)), "{started:?}");
        wait_ended(&r.md(), WAIT).await
    });
    assert!(
        std::fs::read_to_string(r.dir().join("logs/1.log")).is_ok_and(|l| l.contains("test_old")),
        "the step ran: {text}"
    );
    assert!(
        text.lines().next().unwrap().contains(CHANGED),
        "a write before the steps became the leg's baseline: {text}"
    );
    assert!(named(&text).is_empty(), "a failing test was named: {text}");
}

/// The `git` stand-in: after the checkout of the base, HEAD names a branch at the base commit instead of the commit.
const GIT_SYMBOLIC_HEAD: &str = "for a; do if [ \"$a\" = checkout ]; then \"$real\" \"$@\" || exit $?; \"$real\" update-ref refs/heads/side HEAD && exec \"$real\" symbolic-ref HEAD refs/heads/side; fi; done";

/// The checkout's `.git/HEAD` names a branch at the base commit, and a step commits on that branch: the bytes of `.git/HEAD` stay as they
/// were, but HEAD is no longer the base commit. HEAD is compared with the base commit itself, so the leg gives no result.
#[test]
fn d590qfixfix_a_head_that_is_not_the_base_commit_gives_no_result() {
    const VAR: &str = "D590QFIXFIX_SECOND_HEAD";
    let bin = std::env::var_os(VAR)
        .is_none()
        .then(|| stand_ins("d590qfixfix-head-bin", &[("git", GIT_SYMBOLIC_HEAD)]));
    if !second_process(
        "d590qfixfix_base::d590qfixfix_a_head_that_is_not_the_base_commit_gives_no_result",
        VAR,
        &bin.map(|b| vec![("PATH", path_with(&b))])
            .unwrap_or_default(),
    ) {
        return;
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let step = format!(
        "git -c user.name=t -c user.email=t@example.com commit -q --allow-empty -m moved\n{FAILS}"
    );
    let step: &'static str = Box::leak(step.into_boxed_str());
    let r = repo_with(
        "d590qfixfix-head",
        &[(".ham/test-command", "sh move.sh\n"), ("move.sh", step)],
    );
    let text = rt.block_on(async {
        let (started, _log) = r.start(Duration::from_secs(60)).await;
        assert!(matches!(started, Started::Running(_)), "{started:?}");
        wait_ended(&r.md(), WAIT).await
    });
    assert!(
        text.lines().next().unwrap().contains(CHANGED),
        "a HEAD that names another commit kept the result: {text}"
    );
    assert!(named(&text).is_empty(), "a failing test was named: {text}");
}

/// A checkout whose index this reading does not know (version 4, which `GIT_INDEX_VERSION=4` makes git write) cannot be read: the leg
/// runs nothing and says so with a state of its own, not as a checkout that changed.
#[test]
fn d590qfixfix_a_checkout_the_leg_cannot_read_has_a_state_of_its_own() {
    const VAR: &str = "D590QFIXFIX_SECOND_INDEX";
    if !second_process(
        "d590qfixfix_base::d590qfixfix_a_checkout_the_leg_cannot_read_has_a_state_of_its_own",
        VAR,
        &[("GIT_INDEX_VERSION", "4".to_string())],
    ) {
        return;
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let r = repo_with(
        "d590qfixfix-index",
        &[(".ham/test-command", "sh check.sh\n"), ("check.sh", FAILS)],
    );
    let text = rt.block_on(async {
        let _ = r.start(Duration::from_secs(60)).await;
        wait_ended(&r.md(), WAIT).await
    });
    assert_eq!(
        text.lines().next(),
        Some("state: not run: the base checkout could not be read"),
        "{text}"
    );
    assert!(named(&text).is_empty(), "a failing test was named: {text}");
}
