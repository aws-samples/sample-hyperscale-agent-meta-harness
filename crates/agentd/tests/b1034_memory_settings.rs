//! The settings of the memory guard as the worker reads them from the stored request (`memoryGuard`): the guard is on
//! by default, a run can switch it off and set its floor and its interval, and a number outside its bounds ends the run before any
//! model call with a sentence. Nothing is moved to the nearest bound. The figures are scripted; no signal is sent.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::memory_guard::{Config, MemSource, Parts, PartsMaker, Unreadable};
use agentd::direct::memory_procs::{Ended, Scanner, Signals, Table};
use agentd::direct::request::memory_guard;
use direct_support::{Direct, Opts};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::DirectOutcome;
use harness_protocol::runtime::TurnOutcome;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

fn start(member: Option<serde_json::Value>) -> StartDirectRunRequest {
    let mut v = json!({
        "prompt": "Return every word in upper case.",
        "target": {"mode": "s3-only"},
        "model": "us.anthropic.claude-sonnet-5-5",
    });
    if let Some(m) = member {
        v["memoryGuard"] = m;
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn b1034_a_request_without_the_member_runs_the_guard_with_the_measured_defaults() {
    assert_eq!(memory_guard(&start(None)), Ok(Some(Config::default())));
    assert_eq!(
        Config::default(),
        Config {
            floor_mib: 1_024,
            interval: Duration::from_millis(100)
        }
    );
    // A member that says nothing, and one that says "on", are the defaults too.
    assert_eq!(
        memory_guard(&start(Some(json!({})))),
        Ok(Some(Config::default()))
    );
    assert_eq!(
        memory_guard(&start(Some(json!({"enabled": true})))),
        Ok(Some(Config::default()))
    );
}

#[test]
fn b1034_the_member_switches_the_guard_off_and_sets_its_floor_and_its_interval() {
    assert_eq!(
        memory_guard(&start(Some(json!({"enabled": false})))),
        Ok(None)
    );
    assert_eq!(
        memory_guard(&start(Some(json!({"floorMib": 128, "intervalMs": 500})))),
        Ok(Some(Config {
            floor_mib: 128,
            interval: Duration::from_millis(500)
        }))
    );
    assert_eq!(
        memory_guard(&start(Some(json!({"floorMib": 2_048})))),
        Ok(Some(Config {
            floor_mib: 2_048,
            interval: Duration::from_millis(100)
        }))
    );
    assert_eq!(
        memory_guard(&start(Some(json!({"intervalMs": 50})))),
        Ok(Some(Config {
            floor_mib: 1_024,
            interval: Duration::from_millis(50)
        }))
    );
}

#[test]
fn b1034_a_number_outside_its_bounds_is_refused_with_a_sentence_and_never_moved_to_a_bound() {
    for (member, sentence) in [
        (
            json!({"floorMib": 127}),
            "memoryGuard.floorMib is 127 MiB; it must be 128 to 2048 (leaving it out means 1024)",
        ),
        (
            json!({"floorMib": 2_049}),
            "memoryGuard.floorMib is 2049 MiB; it must be 128 to 2048 (leaving it out means 1024)",
        ),
        (
            json!({"intervalMs": 49}),
            "memoryGuard.intervalMs is 49 ms; it must be 50 to 500 (leaving it out means 100)",
        ),
        (
            json!({"intervalMs": 501}),
            "memoryGuard.intervalMs is 501 ms; it must be 50 to 500 (leaving it out means 100)",
        ),
        // Also when the same member switches the guard off.
        (
            json!({"enabled": false, "intervalMs": 1}),
            "memoryGuard.intervalMs is 1 ms; it must be 50 to 500 (leaving it out means 100)",
        ),
    ] {
        assert_eq!(
            memory_guard(&start(Some(member.clone()))),
            Err(sentence.to_string()),
            "{member}"
        );
    }
}

// ---- whole runs ----

/// 600 MiB at every read: under the default floor of 1,024 MiB and above a floor of 512 MiB.
struct Low(Arc<AtomicU32>);

impl MemSource for Low {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(600 * 1024)
    }
}

struct NoProcesses(Arc<AtomicU32>);

impl Scanner for NoProcesses {
    fn scan(&self, _engine: u32) -> Option<Table> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Some(Table::new())
    }
    fn same(&self, _pid: u32, _start: u64) -> Option<bool> {
        None
    }
    fn command(&self, _pid: u32) -> Option<String> {
        None
    }
}

struct NoSignals;

impl Signals for NoSignals {
    fn end(&mut self, _pid: u32, _same: &dyn Fn() -> Option<bool>) -> Ended {
        Ended::Gone
    }
}

#[derive(Default)]
struct Counted {
    reads: Arc<AtomicU32>,
    scans: Arc<AtomicU32>,
}

impl PartsMaker for Counted {
    fn make(&self) -> Result<Parts, Unreadable> {
        Ok(Parts {
            mem: Box::new(Low(self.reads.clone())),
            procs: Box::new(NoProcesses(self.scans.clone())),
            signals: Box::new(NoSignals),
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

#[tokio::test(flavor = "multi_thread")]
async fn b1034_a_run_that_switches_the_guard_off_reads_no_memory_and_says_so_in_its_log() {
    let counted = Arc::new(Counted::default());
    let d = Direct::start(Opts {
        memory: Some(counted.clone()),
        memory_guard: Some(json!({"enabled": false})),
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        guard_lines(&d),
        vec!["direct turn memory guard off by=setting"]
    );
    assert_eq!(
        counted.reads.load(Ordering::SeqCst),
        0,
        "no read: no guard was started"
    );
    assert_eq!(counted.scans.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn b1034_a_run_with_its_own_floor_and_interval_runs_the_guard_with_them() {
    // 600 MiB are left at every read. With the run's floor of 512 MiB that is above the floor: the guard looks at no process.
    let counted = Arc::new(Counted::default());
    let d = Direct::start(Opts {
        memory: Some(counted.clone()),
        memory_guard: Some(json!({"floorMib": 512, "intervalMs": 250})),
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        guard_lines(&d),
        vec!["direct turn memory guard on floor_mib=512 interval_ms=250"]
    );
    assert!(
        counted.reads.load(Ordering::SeqCst) >= 1,
        "the guard read the figure"
    );
    assert_eq!(
        counted.scans.load(Ordering::SeqCst),
        0,
        "above the run's floor nothing is looked at"
    );

    // The same figure under the default floor: the guard looks (and finds no command to end).
    let counted = Arc::new(Counted::default());
    let d = Direct::start(Opts {
        memory: Some(counted.clone()),
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert!(
        counted.scans.load(Ordering::SeqCst) >= 1,
        "TRIGGER PRESENT is not shown: 600 MiB is under the default floor"
    );
    let lines = guard_lines(&d);
    assert_eq!(
        lines[0],
        "direct turn memory guard on floor_mib=1024 interval_ms=100"
    );
    assert!(
        lines[1].starts_with("direct turn memory guard ended nothing left_mib=600 floor_mib=1024 "),
        "{lines:?}"
    );
    assert_eq!(lines.len(), 2, "said once for the crossing: {lines:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn b1034_a_stored_number_outside_its_bounds_ends_the_run_before_any_model_call() {
    let counted = Arc::new(Counted::default());
    let d = Direct::start(Opts {
        memory: Some(counted.clone()),
        memory_guard: Some(json!({"floorMib": 64})),
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_ne!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedSetupFailed, "{s:?}");
    assert!(
        d.prompts_received().is_empty(),
        "the engine never got a prompt"
    );
    assert_eq!(
        s.detail.as_deref(),
        Some("memoryGuard.floorMib is 64 MiB; it must be 128 to 2048 (leaving it out means 1024)")
    );
    assert_eq!(
        counted.reads.load(Ordering::SeqCst),
        0,
        "no guard was started with a number outside its bounds"
    );
}
