//! The memory guard of the worker (`agentd::direct::memory_guard`): the read of the available memory, what one read leads
//! to, when the guard ends a command again, and what it costs above the floor. Every figure here is scripted and every process is
//! made up: no machine is put under memory pressure, no process is started and no signal is sent.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::memory_guard::{
    Config, DEFAULT_FLOOR_MIB, DEFAULT_INTERVAL_MS, EndFacts, Guard, HeldFacts, MEMINFO_BYTES,
    MemSource, Meminfo, Parts, Say, Tick, Unreadable, parse_available_kb, spawn,
};
use agentd::direct::memory_procs::{Ended, Proc, Scanner, Signals, Table};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WORKER: u32 = 8;
const ENGINE: u32 = 45;
const MIB: u64 = 1024;

// ---- the read ----

#[test]
fn b1034_the_figure_is_read_in_every_form_the_file_has() {
    let real = b"MemTotal:        8208384 kB\nMemFree:          123456 kB\nMemAvailable:    1048576 kB\nBuffers:            2048 kB\n";
    assert_eq!(parse_available_kb(real, true), Some(1_048_576));
    assert_eq!(
        parse_available_kb(b"MemAvailable:\t77 kB\n", true),
        Some(77),
        "a tab"
    );
    assert_eq!(
        parse_available_kb(b"MemAvailable: 0 kB\n", true),
        Some(0),
        "one space, and zero"
    );
    assert_eq!(
        parse_available_kb(b"MemAvailable:5 kB\n", true),
        Some(5),
        "no space"
    );
    assert_eq!(
        parse_available_kb(b"MemAvailable:   12\n", true),
        Some(12),
        "a line without a unit is in kB"
    );
    assert_eq!(
        parse_available_kb(b"MemAvailable:   12 kB  \n", true),
        Some(12),
        "spaces at the end"
    );
    assert_eq!(
        parse_available_kb(b"MemTotal: 9 kB\nMemAvailable: 31 kB", true),
        Some(31),
        "the last line of a whole file needs no line end"
    );
}

#[test]
fn b1034_a_figure_that_is_not_there_is_never_guessed() {
    assert_eq!(
        parse_available_kb(b"MemTotal: 9 kB\nMemFree: 3 kB\n", true),
        None,
        "a missing line"
    );
    assert_eq!(parse_available_kb(b"", true), None);
    assert_eq!(
        parse_available_kb(b"SwapMemAvailable: 9 kB\n", true),
        None,
        "another line that ends in the name"
    );
    assert_eq!(
        parse_available_kb(b"MemTotal: 1 kB MemAvailable: 9 kB\n", true),
        None,
        "the name is not at a line's start"
    );
    assert_eq!(parse_available_kb(b"MemAvailable: many kB\n", true), None);
    assert_eq!(parse_available_kb(b"MemAvailable: -5 kB\n", true), None);
    assert_eq!(
        parse_available_kb(b"MemAvailable: 12 MB\n", true),
        None,
        "another unit"
    );
    assert_eq!(parse_available_kb(b"MemAvailable: 12 kB 7\n", true), None);
    assert_eq!(parse_available_kb(b"MemAvailable:\n", true), None);
    assert_eq!(
        parse_available_kb(b"MemAvailable: 99999999999999999999999 kB\n", true),
        None,
        "a number that does not fit"
    );
    // A read that filled its buffer may have cut the line: `1048` of `1048576` is not the figure.
    assert_eq!(
        parse_available_kb(b"MemTotal: 9 kB\nMemAvailable:    1048", false),
        None
    );
    assert_eq!(
        parse_available_kb(b"MemTotal: 9 kB\nMemAvailable:    1048 kB\n", false),
        Some(1_048)
    );
}

#[test]
fn b1034_the_file_is_opened_once_and_read_from_its_start_each_time() {
    let dir = common::scratch("b1034m");
    let path = dir.join("meminfo");
    std::fs::write(&path, b"MemTotal: 8208384 kB\nMemAvailable: 4000000 kB\n").unwrap();
    let mut source = Meminfo::open(&path).unwrap();
    assert_eq!(source.available_kb(), Ok(4_000_000));
    assert_eq!(
        source.available_kb(),
        Ok(4_000_000),
        "a second read starts at the start again"
    );
    // The same file, written again in place: the handle the source opened reads the new figure.
    std::fs::write(&path, b"MemTotal: 8208384 kB\nMemAvailable:  900000 kB\n").unwrap();
    assert_eq!(source.available_kb(), Ok(900_000));
    std::fs::write(&path, b"MemTotal: 8208384 kB\n").unwrap();
    assert_eq!(
        source.available_kb(),
        Err(Unreadable::NoFigure),
        "the line is gone"
    );
    // A file longer than one read whose line stands past the buffer is not read as far as that line.
    let mut long = vec![b'x'; MEMINFO_BYTES];
    long.extend_from_slice(b"\nMemAvailable: 5 kB\n");
    std::fs::write(&path, &long).unwrap();
    assert_eq!(source.available_kb(), Err(Unreadable::NoFigure));
}

#[test]
fn b1034_a_file_that_cannot_be_read_is_said_as_such() {
    let dir = common::scratch("b1034u");
    assert!(
        matches!(Meminfo::open(&dir.join("none")), Err(Unreadable::File(_))),
        "no such file"
    );
    // A folder opens and does not read.
    let mut folder = Meminfo::open(&dir).unwrap();
    assert!(matches!(folder.available_kb(), Err(Unreadable::File(_))));
    assert!(Unreadable::NoFigure.to_string().contains("MemAvailable"));
}

#[test]
fn b1034_the_defaults_are_the_measured_ones() {
    assert_eq!((DEFAULT_FLOOR_MIB, DEFAULT_INTERVAL_MS), (1_024, 100));
    assert_eq!(
        Config::default(),
        Config {
            floor_mib: 1_024,
            interval: Duration::from_millis(100)
        }
    );
}

// ---- the scripted parts ----

/// Figures in MiB, one for each read; the last one repeats. `Err` is a read that fails.
struct Figures {
    left: VecDeque<Result<u64, Unreadable>>,
    reads: Arc<AtomicUsize>,
}

impl MemSource for Figures {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let next = if self.left.len() > 1 {
            self.left.pop_front().unwrap()
        } else {
            self.left.front().cloned().unwrap()
        };
        next.map(|mib| mib * MIB)
    }
}

/// What the scripted process table says and how often it was asked.
#[derive(Default)]
struct World {
    table: Mutex<Option<Table>>,
    /// The processes that are still there, by `(pid, start)`; a pid in `reused` has another start time now.
    there: Mutex<Vec<(u32, u64)>>,
    reused: Mutex<Vec<u32>>,
    scans: AtomicUsize,
    sames: AtomicUsize,
    commands: AtomicUsize,
    signals: Mutex<Vec<u32>>,
    said: Mutex<Vec<String>>,
    ended: Mutex<Vec<EndFacts>>,
    held: Mutex<Vec<HeldFacts>>,
}

struct Procs(Arc<World>);

impl Scanner for Procs {
    fn scan(&self, _engine: u32) -> Option<Table> {
        self.0.scans.fetch_add(1, Ordering::SeqCst);
        self.0.table.lock().unwrap().clone()
    }
    fn same(&self, pid: u32, start: u64) -> Option<bool> {
        self.0.sames.fetch_add(1, Ordering::SeqCst);
        if self.0.reused.lock().unwrap().contains(&pid) {
            return Some(false);
        }
        self.0
            .there
            .lock()
            .unwrap()
            .contains(&(pid, start))
            .then_some(true)
    }
    fn command(&self, pid: u32) -> Option<String> {
        self.0.commands.fetch_add(1, Ordering::SeqCst);
        (pid == 111).then(|| "bash -c cargo test --workspace".to_string())
    }
}

/// Records each signal. Like the kernel's, it asks `same` first and sends nothing to a process that is gone or changed.
struct Recorded(Arc<World>);

impl Signals for Recorded {
    fn end(&mut self, pid: u32, same: &dyn Fn() -> Option<bool>) -> Ended {
        match same() {
            Some(true) => {
                self.0.signals.lock().unwrap().push(pid);
                Ended::Signalled { pinned: true }
            }
            Some(false) => Ended::Changed,
            None => Ended::Gone,
        }
    }
}

struct Told(Arc<World>);

impl Say for Told {
    fn ended(&mut self, facts: &EndFacts) {
        self.0
            .said
            .lock()
            .unwrap()
            .push(format!("ended {}", facts.count));
        self.0.ended.lock().unwrap().push(facts.clone());
    }
    fn not_ended(&mut self, facts: &HeldFacts) {
        self.0.said.lock().unwrap().push("not ended".to_string());
        self.0.held.lock().unwrap().push(facts.clone());
    }
    fn off(&mut self, why: &Unreadable) {
        self.0.said.lock().unwrap().push(format!("off: {why}"));
    }
}

fn proc_(pid: u32, ppid: u32, user: u32, rss_mib: u64) -> Proc {
    Proc {
        pid,
        ppid,
        start: u64::from(pid) * 10,
        state: 'S',
        kernel: false,
        users: Some((user, user)),
        rss_kb: Some(rss_mib * MIB),
    }
}

/// Process 1, the worker, the engine with `engine_mib`, and one command (pid 111 with the children 112 and 113) that holds
/// `command_mib` in all.
fn table(engine_mib: u64, command_mib: u64) -> Table {
    [
        proc_(1, 0, 0, 4),
        proc_(WORKER, 1, 0, 60),
        proc_(ENGINE, WORKER, 901, engine_mib),
        proc_(111, ENGINE, 901, 4),
        proc_(112, 111, 901, command_mib - 104),
        proc_(113, 111, 901, 100),
    ]
    .into_iter()
    .map(|p| (p.pid, p))
    .collect()
}

fn world(engine_mib: u64, command_mib: u64) -> Arc<World> {
    let w = Arc::new(World::default());
    *w.table.lock().unwrap() = Some(table(engine_mib, command_mib));
    *w.there.lock().unwrap() = vec![(111, 1_110), (112, 1_120), (113, 1_130)];
    w
}

fn guard(w: &Arc<World>, figures: &[Result<u64, Unreadable>]) -> (Guard, Arc<AtomicUsize>) {
    let reads = Arc::new(AtomicUsize::new(0));
    let parts = Parts {
        mem: Box::new(Figures {
            left: figures.iter().cloned().collect(),
            reads: reads.clone(),
        }),
        procs: Box::new(Procs(w.clone())),
        signals: Box::new(Recorded(w.clone())),
    };
    let g = Guard::new(
        Config::default(),
        parts,
        Arc::new(AtomicU32::new(ENGINE)),
        WORKER,
        Box::new(Told(w.clone())),
    );
    (g, reads)
}

/// The engine's one command is now the process `pid` alone, holding `mib`; every earlier process is gone.
fn run_command(w: &World, pid: u32, mib: u64) {
    let mut t = table(600, 3_000);
    for old in [111, 112, 113] {
        t.remove(&old);
    }
    t.insert(pid, proc_(pid, ENGINE, 901, mib));
    *w.table.lock().unwrap() = Some(t);
    *w.there.lock().unwrap() = vec![(pid, u64::from(pid) * 10)];
}

fn said(w: &World) -> Vec<String> {
    w.said.lock().unwrap().clone()
}

// ---- one read and what follows ----

#[test]
fn b1034_at_or_above_the_floor_a_read_is_all_that_happens() {
    let w = world(600, 3_000);
    // Exactly the floor counts as above it; the last kB under it does not.
    let (mut g, reads) = guard(&w, &[Ok(8_000), Ok(1_024)]);
    for _ in 0..1_000 {
        assert_eq!(g.tick(), Tick::Calm);
    }
    assert_eq!(
        reads.load(Ordering::SeqCst),
        1_000,
        "one read for each tick"
    );
    assert_eq!(
        w.scans.load(Ordering::SeqCst),
        0,
        "no look at the processes"
    );
    assert_eq!(w.sames.load(Ordering::SeqCst), 0);
    assert_eq!(w.commands.load(Ordering::SeqCst), 0);
    assert!(w.signals.lock().unwrap().is_empty());
    assert!(said(&w).is_empty(), "nothing is said: {:?}", said(&w));
}

#[test]
fn b1034_under_the_floor_one_look_ends_the_largest_command_and_says_so() {
    let w = world(600, 3_000);
    let (mut g, _) = guard(&w, &[Ok(812)]);
    assert_eq!(g.tick(), Tick::Ended);
    assert_eq!(w.scans.load(Ordering::SeqCst), 1, "one look");
    // Each process by itself: the command first, then the largest holder.
    assert_eq!(*w.signals.lock().unwrap(), vec![111, 112, 113]);
    let facts = w.ended.lock().unwrap()[0].clone();
    assert_eq!(
        facts,
        EndFacts {
            left_mib: 812,
            floor_mib: 1_024,
            command: Some("bash -c cargo test --workspace".to_string()),
            held_mib: 3_000,
            engine_mib: 600,
            engine_pid: ENGINE,
            processes: vec![
                (111, Ended::Signalled { pinned: true }),
                (112, Ended::Signalled { pinned: true }),
                (113, Ended::Signalled { pinned: true }),
            ],
            count: 1,
        }
    );
    assert_eq!((g.ends(), said(&w)), (1, vec!["ended 1".to_string()]));
}

#[test]
fn b1034_the_last_kb_under_the_floor_is_under_it() {
    struct Kb(u64);
    impl MemSource for Kb {
        fn available_kb(&mut self) -> Result<u64, Unreadable> {
            Ok(self.0)
        }
    }
    let w = world(600, 3_000);
    let parts = |kb| Parts {
        mem: Box::new(Kb(kb)),
        procs: Box::new(Procs(w.clone())),
        signals: Box::new(Recorded(w.clone())),
    };
    let make = |kb| {
        Guard::new(
            Config::default(),
            parts(kb),
            Arc::new(AtomicU32::new(ENGINE)),
            WORKER,
            Box::new(Told(w.clone())),
        )
    };
    assert_eq!(make(1_024 * MIB).tick(), Tick::Calm);
    assert_eq!(make(1_024 * MIB - 1).tick(), Tick::Ended);
}

#[test]
fn b1034_a_pid_that_another_process_took_between_the_look_and_the_signal_is_not_signalled() {
    let w = world(600, 3_000);
    w.reused.lock().unwrap().push(112);
    w.there.lock().unwrap().retain(|(pid, _)| *pid != 113);
    let (mut g, _) = guard(&w, &[Ok(812)]);
    assert_eq!(g.tick(), Tick::Ended);
    assert_eq!(
        *w.signals.lock().unwrap(),
        vec![111],
        "only the process that is still the one of the look"
    );
    assert_eq!(
        w.ended.lock().unwrap()[0].processes,
        vec![
            (111, Ended::Signalled { pinned: true }),
            (112, Ended::Changed),
            (113, Ended::Gone)
        ]
    );
}

#[test]
fn b1034_a_group_whose_processes_all_left_before_their_signals_is_no_end() {
    let w = world(600, 3_000);
    w.there.lock().unwrap().clear();
    let (mut g, _) = guard(&w, &[Ok(812)]);
    assert_eq!(g.tick(), Tick::NotEnded { said: false });
    assert_eq!(g.ends(), 0);
    assert!(
        said(&w).is_empty(),
        "nothing was ended and nothing is said: {:?}",
        said(&w)
    );
    // The next read looks again.
    assert_eq!(g.tick(), Tick::NotEnded { said: false });
    assert_eq!(w.scans.load(Ordering::SeqCst), 2);
}

#[test]
fn b1034_when_no_command_holds_more_than_the_engine_nothing_is_ended_and_it_is_said_once_for_the_crossing()
 {
    let w = world(5_000, 300);
    let (mut g, _) = guard(
        &w,
        &[Ok(700), Ok(650), Ok(600), Ok(4_000), Ok(500), Ok(500)],
    );
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert_eq!(g.tick(), Tick::NotEnded { said: false });
    assert_eq!(g.tick(), Tick::NotEnded { said: false });
    assert!(w.signals.lock().unwrap().is_empty(), "nothing is signalled");
    assert_eq!(said(&w), vec!["not ended"], "once for this crossing");
    assert_eq!(
        w.scans.load(Ordering::SeqCst),
        3,
        "each read under the floor looks again: a command may grow later"
    );
    assert_eq!(
        w.held.lock().unwrap()[0],
        HeldFacts {
            left_mib: 700,
            floor_mib: 1_024,
            engine_pid: ENGINE,
            engine_mib: Some(5_000),
            largest: Some((111, 300)),
        }
    );
    // Back at the floor the crossing is over; the next one is said again.
    assert_eq!(g.tick(), Tick::Calm);
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert_eq!(g.tick(), Tick::NotEnded { said: false });
    assert_eq!(said(&w), vec!["not ended", "not ended"]);
    assert_eq!(g.ends(), 0);
}

#[test]
fn b1034_a_table_that_cannot_be_listed_or_has_no_engine_ends_nothing() {
    let w = world(600, 3_000);
    *w.table.lock().unwrap() = None;
    let (mut g, _) = guard(&w, &[Ok(700)]);
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert_eq!(
        w.held.lock().unwrap()[0],
        HeldFacts {
            left_mib: 700,
            floor_mib: 1_024,
            engine_pid: ENGINE,
            engine_mib: None,
            largest: None
        }
    );
    assert!(w.signals.lock().unwrap().is_empty());
}

// ---- when the guard ends a command again ----

#[test]
fn b1034_after_an_end_nothing_more_is_ended_while_a_signalled_process_is_still_there() {
    let w = world(600, 3_000);
    let (mut g, _) = guard(&w, &[Ok(812)]);
    assert_eq!(g.tick(), Tick::Ended);
    let scans = w.scans.load(Ordering::SeqCst);
    // The signalled processes take their time to go; the figure stays low.
    for _ in 0..5 {
        assert_eq!(g.tick(), Tick::Waiting);
    }
    assert_eq!(
        w.scans.load(Ordering::SeqCst),
        scans,
        "no further look while it waits"
    );
    assert_eq!(w.signals.lock().unwrap().len(), 3, "no further signal");
    // Two are gone, one is still there: still nothing.
    w.there.lock().unwrap().retain(|(pid, _)| *pid == 112);
    assert_eq!(g.tick(), Tick::Waiting);
    assert_eq!(said(&w), vec!["ended 1"]);
}

#[test]
fn b1034_when_the_processes_are_gone_and_the_figure_is_back_the_next_crossing_ends_again_with_its_count()
 {
    let w = world(600, 3_000);
    let (mut g, _) = guard(&w, &[Ok(812), Ok(700), Ok(6_000), Ok(900)]);
    assert_eq!(g.tick(), Tick::Ended);
    assert_eq!(g.tick(), Tick::Waiting);
    w.there.lock().unwrap().clear();
    assert_eq!(
        g.tick(),
        Tick::Calm,
        "gone and the figure is back: the guard is armed again"
    );
    // The engine runs the command again (a new process) and the machine runs low again.
    run_command(&w, 211, 2_800);
    assert_eq!(g.tick(), Tick::Ended);
    assert_eq!(w.signals.lock().unwrap().last(), Some(&211));
    assert_eq!(
        (g.ends(), said(&w)),
        (2, vec!["ended 1".to_string(), "ended 2".to_string()])
    );
    assert_eq!(
        w.ended.lock().unwrap()[1].count,
        2,
        "every end carries the running count"
    );
}

#[test]
fn b1034_when_the_processes_are_gone_and_the_figure_is_still_low_the_look_of_that_read_decides_again()
 {
    let w = world(600, 3_000);
    let (mut g, _) = guard(&w, &[Ok(812)]);
    assert_eq!(g.tick(), Tick::Ended);
    assert_eq!(g.tick(), Tick::Waiting);
    // The ended command is gone and another one (pid 121) holds the memory now.
    run_command(&w, 121, 2_500);
    assert_eq!(g.tick(), Tick::Ended, "the same read looks and decides");
    assert_eq!(w.signals.lock().unwrap().last(), Some(&121));
    assert_eq!(g.ends(), 2);
    // Many ends end no run: the guard goes on in the same way, and each end is said with its count.
    for n in 3..=40_u32 {
        run_command(&w, 200 + n, 2_500);
        assert_eq!(g.tick(), Tick::Ended);
        assert_eq!(g.ends(), n);
    }
    assert_eq!(said(&w).len(), 40);
    assert_eq!(said(&w).last().map(String::as_str), Some("ended 40"));
}

#[test]
fn b1034_a_figure_that_cannot_be_read_turns_the_guard_off_and_says_so_once() {
    let w = world(600, 3_000);
    let (mut g, reads) = guard(&w, &[Ok(4_000), Err(Unreadable::NoFigure)]);
    assert_eq!(g.tick(), Tick::Calm);
    assert_eq!(g.tick(), Tick::Off);
    assert_eq!(said(&w), vec![format!("off: {}", Unreadable::NoFigure)]);
    assert_eq!(w.scans.load(Ordering::SeqCst), 0);
    assert_eq!(reads.load(Ordering::SeqCst), 2);
}

// ---- what it costs ----

#[test]
fn b1034_nothing_the_guard_holds_grows_with_the_count_of_reads() {
    let w = world(600, 3_000);
    let (mut g, _) = guard(&w, &[Ok(812), Ok(8_000)]);
    assert_eq!(g.footprint(), 0, "nothing is held before the first end");
    assert_eq!(g.tick(), Tick::Ended);
    let after_one = g.footprint();
    for _ in 0..10_000 {
        g.tick();
    }
    assert_eq!(
        g.footprint(),
        after_one,
        "10,000 reads above the floor hold nothing more"
    );
    // 200 ends hold what one end holds: the list of signalled processes is replaced, never added to.
    let (mut g, _) = guard(&w, &[Ok(812)]);
    run_command(&w, 1_000, 2_500);
    assert_eq!(g.tick(), Tick::Ended);
    let after_first = g.footprint();
    for n in 1..200_u32 {
        run_command(&w, 1_000 + n, 2_500);
        assert_eq!(g.tick(), Tick::Ended);
    }
    assert_eq!(g.ends(), 200);
    assert_eq!(g.footprint(), after_first);
}

// ---- the thread ----

#[test]
fn b1034_the_thread_reads_at_its_interval_and_ends_when_it_is_stopped() {
    let w = world(600, 3_000);
    let (g, reads) = guard(&w, &[Ok(8_000)]);
    let running = spawn(g).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while reads.load(Ordering::SeqCst) < 3 {
        assert!(
            Instant::now() < deadline,
            "the thread made {} reads",
            reads.load(Ordering::SeqCst)
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    running.stop();
    let stopped_at = reads.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(350));
    assert_eq!(
        reads.load(Ordering::SeqCst),
        stopped_at,
        "a stopped guard reads no more"
    );
    assert_eq!(w.scans.load(Ordering::SeqCst), 0);
}

#[test]
fn b1034_a_guard_that_is_dropped_or_off_ends_its_thread() {
    let w = world(600, 3_000);
    let (g, reads) = guard(&w, &[Ok(8_000)]);
    drop(spawn(g).unwrap());
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut last = reads.load(Ordering::SeqCst);
    loop {
        std::thread::sleep(Duration::from_millis(350));
        let now = reads.load(Ordering::SeqCst);
        if now == last {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the thread of a dropped guard still reads"
        );
        last = now;
    }
    // A guard that cannot read says so once and its thread ends by itself: `stop` returns.
    let (g, reads) = guard(&w, &[Err(Unreadable::NoFigure)]);
    let running = spawn(g).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while said(&w).is_empty() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    running.stop();
    assert_eq!((reads.load(Ordering::SeqCst), said(&w).len()), (1, 1));
}
