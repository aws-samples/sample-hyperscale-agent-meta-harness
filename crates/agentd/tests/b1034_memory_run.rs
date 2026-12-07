//! The memory guard in a whole run of the worker (in process, with the stand-in engine and the stand-in bucket).
//!
//! The guard starts with the engine and stops with the stage loop. The figure of the available memory is scripted and the process
//! table is made up around the run's real engine process; the signals are recorded, none is sent. A run of the rig that gives no
//! parts of its own reads plenty of memory (`direct_support::PlentyOfMemory`), so no test of the rig depends on the memory of the
//! machine it runs on.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::memory_guard::{MemSource, Parts, PartsMaker, Unreadable};
use agentd::direct::memory_procs::{Ended, Proc, Scanner, Signals, Table};
use agentd::direct::memory_words::{REASON, ended_sentence};
use direct_support::{Direct, Opts, RUN};
use harness_protocol::envelope::EventType;
use harness_protocol::runtime::TurnOutcome;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// The made-up command below the engine. No signal is sent to it: the signals are recorded.
const COMMAND: u32 = 4_000_000;

/// What the scripted parts saw and did.
#[derive(Default)]
struct World {
    reads: AtomicU32,
    engine: AtomicU32,
    signalled: Mutex<Vec<u32>>,
}

/// 600 MiB at the first read, plenty afterwards.
struct LowOnce(Arc<World>);

impl MemSource for LowOnce {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        let first = self.0.reads.fetch_add(1, Ordering::SeqCst) == 0;
        Ok(if first { 600 * 1024 } else { 64 * 1024 * 1024 })
    }
}

/// Process 1, the worker (this test process), the run's engine with 100 MiB and one command below it with 2,000 MiB.
struct MadeUp(Arc<World>);

impl Scanner for MadeUp {
    fn scan(&self, engine: u32) -> Option<Table> {
        self.0.engine.store(engine, Ordering::SeqCst);
        let worker = std::process::id();
        let p = |pid: u32, ppid: u32, mib: u64| Proc {
            pid,
            ppid,
            start: 77,
            state: 'S',
            kernel: false,
            users: Some((901, 901)),
            rss_kb: Some(mib * 1024),
        };
        Some(
            [
                p(1, 0, 4),
                p(worker, 1, 60),
                p(engine, worker, 100),
                p(COMMAND, engine, 2_000),
            ]
            .into_iter()
            .map(|p| (p.pid, p))
            .collect(),
        )
    }
    fn same(&self, pid: u32, _start: u64) -> Option<bool> {
        (!self.0.signalled.lock().unwrap().contains(&pid)).then_some(true)
    }
    fn command(&self, _pid: u32) -> Option<String> {
        Some("bash -c cargo build --release".to_string())
    }
}

struct Recorded(Arc<World>);

impl Signals for Recorded {
    fn end(&mut self, pid: u32, same: &dyn Fn() -> Option<bool>) -> Ended {
        match same() {
            Some(true) => {
                self.0.signalled.lock().unwrap().push(pid);
                Ended::Signalled { pinned: true }
            }
            Some(false) => Ended::Changed,
            None => Ended::Gone,
        }
    }
}

struct Scripted(Arc<World>);

impl PartsMaker for Scripted {
    fn make(&self) -> Result<Parts, Unreadable> {
        Ok(Parts {
            mem: Box::new(LowOnce(self.0.clone())),
            procs: Box::new(MadeUp(self.0.clone())),
            signals: Box::new(Recorded(self.0.clone())),
        })
    }
}

fn guard_lines(d: &Direct) -> Vec<String> {
    d.log
        .lines()
        .into_iter()
        .filter(|l| l.starts_with("direct turn memory guard"))
        .collect()
}

fn guard_notices(d: &Direct) -> Vec<serde_json::Value> {
    d.events_of(EventType::TurnProgress)
        .into_iter()
        .filter(|v| v["kind"] == "notify" && v["reason"] == REASON)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn b1034_a_run_whose_machine_runs_low_ends_the_command_says_so_and_goes_on() {
    let world = Arc::new(World::default());
    let d = Direct::start(Opts {
        memory: Some(Arc::new(Scripted(world.clone()))),
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    // The run goes on and ends as a run without the crossing ends.
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");

    let engine = world.engine.load(Ordering::SeqCst);
    assert_ne!(
        engine, 0,
        "TRIGGER PRESENT is not shown: the guard never looked at the processes"
    );
    assert!(
        engine != std::process::id() && engine > 1,
        "the engine of the look is the run's engine process"
    );
    assert_eq!(
        *world.signalled.lock().unwrap(),
        vec![COMMAND],
        "one signal, to the command alone"
    );

    let lines = guard_lines(&d);
    assert_eq!(
        lines.len(),
        2,
        "the start line and the line of the end: {lines:?}"
    );
    assert_eq!(
        lines[0],
        "direct turn memory guard on floor_mib=1024 interval_ms=100"
    );
    assert_eq!(
        lines[1],
        format!(
            "direct turn memory guard ended n=1 left_mib=600 floor_mib=1024 held_mib=2000 engine_pid={engine} engine_mib=100 pids={COMMAND}:pidfd command=bash -c cargo build --release"
        )
    );
    let notices = guard_notices(&d);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(
        notices[0]["detail"],
        ended_sentence(
            "Cline",
            RUN,
            600,
            Some("bash -c cargo build --release"),
            2_000,
            1
        )
    );
    assert_eq!(notices[0]["memoryGuard"]["count"], 1);
    assert_eq!(
        notices[0]["memoryGuard"]["lines"].as_array().map(Vec::len),
        Some(4),
        "the sentences one by one, for a client that shows each on a line of its own"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn b1034_a_run_with_plenty_of_memory_writes_the_start_line_and_nothing_else() {
    let d = Direct::start(Opts::default()).await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        guard_lines(&d),
        vec!["direct turn memory guard on floor_mib=1024 interval_ms=100"]
    );
    assert!(guard_notices(&d).is_empty());
}
