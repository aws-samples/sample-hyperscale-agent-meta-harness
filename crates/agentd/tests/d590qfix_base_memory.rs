//! The base leg of the test report and the memory guard: under the memory guard's floor a running base leg is stopped before
//! anything else, with `state: stopped: low memory`, and the guard ends no command of the engine at that read; with no base leg the guard
//! is what it was. The guard's figures and the engine's processes are scripted (as in `b1034_memory_guard.rs`); the base leg is real.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::d590qfix_support;

use agentd::direct::memory_guard::{
    Config, EndFacts, Guard, HeldFacts, MemSource, Parts, Say, Tick, Unreadable,
};
use agentd::direct::memory_procs::{Ended, Proc, Scanner, Signals, Table};
use agentd::direct::report::base::Started;
use d590qfix_support::*;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WORKER: u32 = 8;
const ENGINE: u32 = 45;
const MIB: u64 = 1024;

/// Always 100 MiB available: under the floor.
struct Low;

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

/// Process 1, the worker, the engine (600 MiB) and its command 111, which holds 3,000 MiB: the command the guard ends.
struct Procs;

impl Scanner for Procs {
    fn scan(&self, _engine: u32) -> Option<Table> {
        Some(
            [
                proc_(1, 0, 4),
                proc_(WORKER, 1, 60),
                proc_(ENGINE, WORKER, 600),
                proc_(111, ENGINE, 3_000),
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

#[derive(Clone, Default)]
struct Signalled(Arc<Mutex<Vec<u32>>>);

impl Signals for Signalled {
    fn end(&mut self, pid: u32, same: &dyn Fn() -> Option<bool>) -> Ended {
        if same() == Some(true) {
            self.0.lock().unwrap().push(pid);
            Ended::Signalled { pinned: true }
        } else {
            Ended::Gone
        }
    }
}

struct Quiet;

impl Say for Quiet {
    fn ended(&mut self, _facts: &EndFacts) {}
    fn not_ended(&mut self, _facts: &HeldFacts) {}
    fn off(&mut self, _why: &Unreadable) {}
}

fn low_guard(signals: &Signalled) -> Guard {
    Guard::new(
        Config::default(),
        Parts {
            mem: Box::new(Low),
            procs: Box::new(Procs),
            signals: Box::new(signals.clone()),
        },
        Arc::new(AtomicU32::new(ENGINE)),
        WORKER,
        Box::new(Quiet),
    )
}

/// A busy base leg and a read under the floor: the guard stops the leg (its step ends, report.md says `state: stopped: low memory` and
/// lists nothing as failing) and ends no command of the engine; at the next read no leg runs and the guard ends the engine's largest
/// command as before.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_under_the_floor_the_guard_stops_a_busy_base_leg_before_the_engines_command() {
    let pidfile = common::scratch("d590qfix-mem-pid").join("step.pid");
    let busy: &'static str = Box::leak(
        format!(
            "echo $$ > {}\necho 'FAILED tests/test_calc.py::test_old - assert 0'\nexec sleep 600\n",
            pidfile.display()
        )
        .into_boxed_str(),
    );
    let r = repo_with(
        "d590qfix-mem",
        &[(".ham/test-command", "sh busy.sh\n"), ("busy.sh", busy)],
    );
    let (started, log) = r.start(Duration::from_secs(300)).await;
    assert!(matches!(started, Started::Running(_)), "{started:?}");
    let step = pid_in(&pidfile, WAIT)
        .await
        .expect("the leg's step started");
    assert!(
        wait_for(&r.md(), "state: running", WAIT).await.is_some(),
        "report.md says state: running"
    );
    let signals = Signalled::default();
    let mut guard = low_guard(&signals);
    let first = guard.tick();
    let signalled = signals.0.lock().unwrap().clone();
    let went = gone_within(step, Duration::from_secs(20)).await;
    assert_ne!(
        first,
        Tick::Ended,
        "the guard ended the engine's command while a base leg ran"
    );
    assert!(
        signalled.is_empty(),
        "a command of the engine was signalled: {signalled:?}"
    );
    assert!(went, "the leg's step outlived the stop: {:?}", log.lines());
    let text = wait_ended(&r.md(), WAIT).await;
    assert_eq!(
        text.lines().next(),
        Some("state: stopped: low memory"),
        "{text}"
    );
    assert!(named(&text).is_empty(), "{text}");
    // No leg runs any more: the next read under the floor ends the engine's largest command, as before the base leg.
    assert_eq!(guard.tick(), Tick::Ended);
    assert_eq!(*signals.0.lock().unwrap(), vec![111]);
    // The leg's own task wrote nothing over the stop.
    assert_eq!(std::fs::read_to_string(r.md()).unwrap(), text);
}

/// With no base leg the guard is what it was: the first read under the floor ends the engine's largest command. (Behaviour that existed
/// before the base leg; the control of the test above.)
#[test]
fn d590qfix_with_no_base_leg_the_guard_ends_the_engines_largest_command() {
    let signals = Signalled::default();
    assert_eq!(low_guard(&signals).tick(), Tick::Ended);
    assert_eq!(*signals.0.lock().unwrap(), vec![111]);
}
