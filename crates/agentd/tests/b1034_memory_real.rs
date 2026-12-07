//! The memory guard with real processes, the machine's own process table and the kernel's signals
//! (`agentd::direct::memory_procs::{ProcFs, KernelSignals}`).
//!
//! The processes are small: a made-up engine (a shell script that waits) with two commands below it, one that holds about 16 MiB in
//! a shell variable and one that holds nothing to speak of. The figure of the available memory is scripted: no machine is put under
//! memory pressure. The test process stands where the worker stands: it is the parent of the made-up engine.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::memory_guard::{
    Config, EndFacts, Guard, HeldFacts, MemSource, Parts, Say, Tick, Unreadable,
};
use agentd::direct::memory_procs::{
    Choice, Ended, KernelSignals, ProcFs, Scanner, Signals, choose,
};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(60);

/// Ends the made-up engine and everything in its process group when the test ends, however it ends.
struct Family(Child);

impl Drop for Family {
    fn drop(&mut self) {
        if let Some(group) = i32::try_from(self.0.id())
            .ok()
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        let _ = self.0.wait();
    }
}

/// A made-up engine with two commands below it. Each script is a file, so no command line holds more than `bash <file>`.
fn start_engine(dir: &std::path::Path) -> Family {
    let big = dir.join("build.sh");
    let small = dir.join("lint.sh");
    let engine = dir.join("engine.sh");
    // The build keeps 16,000,000 characters in a variable (a builtin: no further process) and waits beside one child.
    std::fs::write(&big, "printf -v held '%16000000s' ''\nsleep 600 &\nwait\n").unwrap();
    std::fs::write(&small, "sleep 600 &\nwait\n").unwrap();
    std::fs::write(
        &engine,
        format!(
            "bash {} &\nbash {} &\nwait\n",
            big.display(),
            small.display()
        ),
    )
    .unwrap();
    let child = Command::new("bash")
        .arg(&engine)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    Family(child)
}

struct Scripted(Vec<u64>, usize);

impl MemSource for Scripted {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        let mib = self.0[self.1.min(self.0.len() - 1)];
        self.1 += 1;
        Ok(mib * 1024)
    }
}

#[derive(Default)]
struct Heard {
    ended: Mutex<Vec<EndFacts>>,
    held: Mutex<Vec<HeldFacts>>,
}

struct Told(Arc<Heard>);

impl Say for Told {
    fn ended(&mut self, facts: &EndFacts) {
        self.0.ended.lock().unwrap().push(facts.clone());
    }
    fn not_ended(&mut self, facts: &HeldFacts) {
        self.0.held.lock().unwrap().push(facts.clone());
    }
    fn off(&mut self, _why: &Unreadable) {}
}

/// The command lines of the processes below `engine`, by the engine's direct child, once both commands stand with their children
/// and the build holds its memory.
fn wait_for_the_commands(fs: &ProcFs, engine: u32, worker: u32) -> (u32, Vec<u32>, u32, Vec<u32>) {
    let deadline = Instant::now() + WAIT;
    loop {
        let table = fs.scan(engine).unwrap();
        let heads: Vec<u32> = table
            .values()
            .filter(|p| p.ppid == engine)
            .map(|p| p.pid)
            .collect();
        let find = |name: &str| {
            heads
                .iter()
                .copied()
                .find(|pid| fs.command(*pid).is_some_and(|c| c.ends_with(name)))
        };
        if let (Some(big), Some(small)) = (find("build.sh"), find("lint.sh")) {
            let below = |head: u32| -> Vec<u32> {
                table
                    .values()
                    .filter(|p| p.pid == head || p.ppid == head)
                    .map(|p| p.pid)
                    .collect()
            };
            let held = table[&big].rss_kb.unwrap_or(0);
            if below(big).len() == 2 && below(small).len() == 2 && held > 12 * 1024 {
                // The look sees what the test built: the build is the largest command and holds more than the made-up engine.
                assert!(
                    matches!(choose(&table, engine, worker), Choice::End { ref group, .. } if group.head == big),
                    "TRIGGER PRESENT is not shown: {:?}",
                    choose(&table, engine, worker)
                );
                return (big, below(big), small, below(small));
            }
        }
        assert!(
            Instant::now() < deadline,
            "the made-up commands did not come up: {heads:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn gone(fs: &ProcFs, pid: u32) -> bool {
    fs.scan(0)
        .is_some_and(|t| t.get(&pid).is_none_or(|p| p.state == 'Z' || p.state == 'X'))
}

#[test]
fn b1034_the_command_that_holds_the_memory_is_ended_and_everything_else_lives() {
    let dir = common::scratch("b1034r");
    let mut family = start_engine(&dir);
    let engine = family.0.id();
    let worker = std::process::id();
    let fs = ProcFs::default();
    let (big, big_pids, small, small_pids) = wait_for_the_commands(&fs, engine, worker);

    let heard = Arc::new(Heard::default());
    let mut guard = Guard::new(
        Config::default(),
        Parts {
            // Above the floor, under it once, then above it again.
            mem: Box::new(Scripted(vec![6_000, 700, 6_000], 0)),
            procs: Box::new(ProcFs::default()),
            signals: Box::new(KernelSignals::default()),
        },
        Arc::new(AtomicU32::new(engine)),
        worker,
        Box::new(Told(heard.clone())),
    );
    assert_eq!(guard.tick(), Tick::Calm);
    assert_eq!(guard.tick(), Tick::Ended);

    let facts = heard.ended.lock().unwrap()[0].clone();
    let signalled: Vec<u32> = facts.processes.iter().map(|(pid, _)| *pid).collect();
    let mut want = big_pids.clone();
    want.sort_by_key(|pid| *pid != big);
    assert_eq!(
        signalled, want,
        "the build and its child, the build first: {facts:?}"
    );
    assert!(
        facts
            .processes
            .iter()
            .all(|(_, came)| matches!(came, Ended::Signalled { .. })),
        "{facts:?}"
    );
    assert!(facts.held_mib >= 12, "the build held its 16 MiB: {facts:?}");
    assert!(
        facts
            .command
            .as_deref()
            .is_some_and(|c| c.ends_with("build.sh")),
        "{facts:?}"
    );
    assert_eq!(
        (facts.left_mib, facts.count, facts.engine_pid),
        (700, 1, engine)
    );

    // The build's processes are gone.
    let deadline = Instant::now() + WAIT;
    while !big_pids.iter().all(|pid| gone(&fs, *pid)) {
        assert!(
            Instant::now() < deadline,
            "the ended command is still there"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // The made-up engine, the other command with its child, and the test process live.
    assert!(
        family.0.try_wait().unwrap().is_none(),
        "the made-up engine was ended"
    );
    for pid in &small_pids {
        assert!(
            !gone(&fs, *pid),
            "process {pid} of the other command (head {small}) was ended"
        );
    }
    assert_eq!(guard.tick(), Tick::Calm, "the figure is back");
    assert_eq!(guard.ends(), 1);
    assert!(heard.held.lock().unwrap().is_empty());
}

#[test]
fn b1034_the_kernel_signal_goes_to_the_process_of_the_look_alone() {
    let start_of = |fs: &ProcFs, pid: u32| fs.scan(0).unwrap()[&pid].start;
    let sleeper = || {
        Command::new("sleep")
            .arg("600")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    };
    let fs = ProcFs::default();
    for handles in [true, false] {
        let mut child = sleeper();
        let pid = child.id();
        let start = start_of(&fs, pid);
        let mut signals = KernelSignals { handles };
        // Another start time: the pid belongs to another process than the one of the look. Nothing is sent.
        assert_eq!(
            signals.end(pid, &|| fs.same(pid, start + 1)),
            Ended::Changed
        );
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            child.try_wait().unwrap().is_none(),
            "a process that was not the one of the look was ended"
        );
        // The process of the look: one SIGKILL.
        let came = signals.end(pid, &|| fs.same(pid, start));
        assert!(matches!(came, Ended::Signalled { .. }), "{came:?}");
        if !handles {
            assert_eq!(came, Ended::Signalled { pinned: false });
        }
        assert_eq!(child.wait().unwrap().signal(), Some(9));
        // Gone now: nothing is sent and it says so.
        assert_eq!(signals.end(pid, &|| fs.same(pid, start)), Ended::Gone);
    }
}

#[test]
fn b1034_process_one_and_a_number_that_is_no_process_are_refused_before_anything_is_asked() {
    let asked = AtomicU32::new(0);
    // `same` would say that the process changed, so nothing could be sent whatever the code did; it must not even be asked.
    let same = || {
        asked.fetch_add(1, Ordering::SeqCst);
        Some(false)
    };
    let mut signals = KernelSignals::default();
    assert_eq!(signals.end(1, &same), Ended::Gone);
    assert_eq!(signals.end(0, &same), Ended::Gone);
    assert_eq!(signals.end(u32::MAX, &same), Ended::Gone);
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}
