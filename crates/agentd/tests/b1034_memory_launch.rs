//! The memory guard and what stands around the engine (`agentd::direct::memory_procs::{Started, look}`), on made-up
//! process tables. No process is started and no signal is sent here.
//!
//! On the nobody route the worker starts the identity helper, and the helper makes the engine as its one child and stays as that
//! child's parent. The worker tells the guard that the launch has a helper; the guard then takes the helper's one child as the
//! engine. A helper with no child or with more than one names no engine: nothing is ended at that read, and the guard never
//! guesses which process the engine is.
//!
//! Below the engine a process can run the worker's own program: the engine's credentials program. The guard knows it by the file
//! the kernel names as the program of a process, never by a name, and such a process is never signalled and heads no group.
//!
//! A direct child of the engine that has started no program of its own yet still runs the engine's image and reads the engine's
//! memory as its own. The kernel says which process that is. It heads no group at that look.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::config::Config as WorkerConfig;
use agentd::direct::memory_guard::{
    Config, EndFacts, Guard, HeldFacts, MemSource, Parts, PartsMaker, Say, Tick, Unreadable,
};
use agentd::direct::memory_procs::{
    Choice, Ended, Group, Look, PF_FORKNOEXEC, Proc, ProcFs, Scanner, Signals, Started, Table, look,
};
use agentd::direct::memory_words::{Launch, REASON, RunSay, start_launch};
use agentd::engine::{LaunchSpec, command_argv, starts_behind_helper};
use agentd::events::EventRecorder;
use agentd::logging::MemoryLog;
use agentd::sandbox::{NobodyRoute, Policy, Sandbox};
use agentd::secrets::SecretSet;
use harness_protocol::envelope::{EventType, Payload};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WORKER: u32 = 8;
const HELPER: u32 = 40;
const ENGINE: u32 = 41;
const MIB: u64 = 1024;

/// A process of the one user that the worker, the helper and the engine share on the nobody route.
fn proc_(pid: u32, ppid: u32, rss_mib: u64) -> Proc {
    Proc {
        pid,
        ppid,
        start: u64::from(pid) * 10,
        state: 'S',
        kernel: false,
        users: Some((0, 0)),
        rss_kb: Some(rss_mib * MIB),
    }
}

fn table(procs: &[Proc]) -> Table {
    procs.iter().map(|p| (p.pid, p.clone())).collect()
}

/// Process 1, the worker, the identity helper (9 MiB) below the worker, the engine with `engine_mib` below the helper, and what
/// `more` adds.
fn behind_helper(engine_mib: u64, more: &[Proc]) -> Table {
    let mut t = table(&[
        proc_(1, 0, 4),
        proc_(WORKER, 1, 60),
        proc_(HELPER, WORKER, 9),
        proc_(ENGINE, HELPER, engine_mib),
    ]);
    for p in more {
        t.insert(p.pid, p.clone());
    }
    t
}

/// The look of a launch behind the helper: the worker started pid 40 and says that it is the helper.
fn pick(t: &Table) -> Look {
    look(
        t,
        Started {
            pid: HELPER,
            behind_helper: true,
            server_child: false,
        },
        WORKER,
        &|_| None,
        &|_| false,
    )
}

fn ended(look: &Look) -> &Group {
    match &look.choice {
        Choice::End { group, .. } => group,
        Choice::Nothing { .. } => panic!("nothing was chosen: {look:?}"),
    }
}

fn pids(group: &Group) -> Vec<u32> {
    group.members.iter().map(|m| m.pid).collect()
}

const NOTHING_KNOWN: Choice = Choice::Nothing {
    engine_kb: None,
    largest: None,
};

// ---- the selection behind the helper ----

#[test]
fn b1034_behind_the_helper_a_command_is_ended_and_the_engine_is_never_a_member() {
    let t = behind_helper(
        300,
        &[
            proc_(50, ENGINE, 900),
            proc_(51, 50, 200),
            proc_(60, ENGINE, 100),
        ],
    );
    let found = pick(&t);
    assert_eq!(found.engine, ENGINE, "the helper's one child is the engine");
    let group = ended(&found);
    assert_eq!(
        (group.head, pids(group), group.rss_kb),
        (50, vec![50, 51], 1_100 * MIB),
        "the command that holds the most, with what it started: {found:?}"
    );
    assert!(
        matches!(found.choice, Choice::End { engine_kb, .. } if engine_kb == 300 * MIB),
        "the size it is measured against is the engine's own: {found:?}"
    );
    for never in [1, WORKER, HELPER, ENGINE] {
        assert!(
            !pids(group).contains(&never),
            "process {never} is in the group that is ended: {found:?}"
        );
    }
}

#[test]
fn b1034_behind_the_helper_the_engine_as_the_holder_ends_nothing() {
    let t = behind_helper(5_000, &[proc_(50, ENGINE, 900), proc_(60, ENGINE, 100)]);
    let found = pick(&t);
    assert_eq!(found.engine, ENGINE);
    match found.choice {
        Choice::Nothing { engine_kb, largest } => {
            assert_eq!(
                engine_kb,
                Some(5_000 * MIB),
                "the engine's own size is read"
            );
            assert_eq!(
                largest.map(|g| (g.head, g.rss_kb)),
                Some((50, 900 * MIB)),
                "the largest command is named and not ended"
            );
        }
        Choice::End { group, .. } => {
            panic!("the engine itself holds the memory and a group is ended: {group:?}")
        }
    }
}

#[test]
fn b1034_behind_the_helper_a_group_must_hold_more_than_that_engine() {
    // The helper holds 9 MiB and the engine 300: a command of 200 holds more than the helper and less than the engine.
    for (command_mib, ends) in [(200, false), (300, false), (301, true)] {
        let t = behind_helper(300, &[proc_(50, ENGINE, command_mib)]);
        let found = pick(&t);
        assert_eq!(
            matches!(found.choice, Choice::End { .. }),
            ends,
            "a command of {command_mib} MiB beside an engine of 300: {found:?}"
        );
    }
}

#[test]
fn b1034_a_helper_with_two_children_names_no_engine_and_nothing_is_ended() {
    // A second child of the helper, with a large process below it, beside the engine and its large command.
    let t = behind_helper(
        300,
        &[
            proc_(42, HELPER, 10),
            proc_(70, 42, 4_000),
            proc_(50, ENGINE, 900),
        ],
    );
    assert_eq!(
        pick(&t),
        Look {
            engine: 0,
            choice: NOTHING_KNOWN
        },
        "the guard does not guess which of the two is the engine"
    );
    // A child that has ended and was not collected yet still stands in the table: it counts.
    let mut dead = proc_(42, HELPER, 0);
    dead.state = 'Z';
    dead.rss_kb = None;
    let t = behind_helper(300, &[dead, proc_(50, ENGINE, 900)]);
    assert_eq!(pick(&t).engine, 0);
    assert_eq!(pick(&t).choice, NOTHING_KNOWN);
}

#[test]
fn b1034_a_helper_without_a_child_names_no_engine_and_nothing_is_ended() {
    // The helper has started and has not made its child yet; a large tree of the worker stands beside it.
    let t = table(&[
        proc_(1, 0, 4),
        proc_(WORKER, 1, 60),
        proc_(HELPER, WORKER, 9),
        proc_(90, WORKER, 10),
        proc_(91, 90, 3_000),
    ]);
    assert_eq!(
        pick(&t),
        Look {
            engine: 0,
            choice: NOTHING_KNOWN
        }
    );
    // No helper process at all, and a started pid that is no process of a launch.
    let gone = table(&[proc_(1, 0, 4), proc_(WORKER, 1, 60)]);
    assert_eq!(pick(&gone).engine, 0);
    assert_eq!(pick(&gone).choice, NOTHING_KNOWN);
    let t = behind_helper(300, &[proc_(50, ENGINE, 900)]);
    for pid in [0, 1, WORKER] {
        let found = look(
            &t,
            Started {
                pid,
                behind_helper: true,
                server_child: false,
            },
            WORKER,
            &|_| None,
            &|_| false,
        );
        assert_eq!(
            (found.engine, &found.choice),
            (0, &NOTHING_KNOWN),
            "a helper pid of {pid}"
        );
    }
}

#[test]
fn b1034_a_helper_whose_one_child_has_ended_ends_nothing() {
    let mut t = behind_helper(300, &[proc_(50, ENGINE, 900)]);
    let engine = t.get_mut(&ENGINE).unwrap();
    engine.state = 'Z';
    engine.rss_kb = None;
    let found = pick(&t);
    assert_eq!(found.choice, NOTHING_KNOWN, "{found:?}");
}

#[test]
fn b1034_the_helper_is_never_a_member_whatever_it_holds_and_whatever_the_table_says() {
    // The helper holds more than everything else.
    let mut t = behind_helper(300, &[proc_(50, ENGINE, 900), proc_(51, 50, 200)]);
    t.get_mut(&HELPER).unwrap().rss_kb = Some(9_000 * MIB);
    assert_eq!(pids(ended(&pick(&t))), vec![50, 51]);
    // A table that changed while it was read: the helper's parent link points below the engine's command. Whatever such a table
    // leads to, neither the helper nor the engine is in a group.
    t.get_mut(&HELPER).unwrap().ppid = 51;
    let found = pick(&t);
    assert_eq!(found.engine, ENGINE);
    let group = match &found.choice {
        Choice::End { group, .. } => Some(group),
        Choice::Nothing { largest, .. } => largest.as_ref(),
    };
    let members = group.map(pids).unwrap_or_default();
    assert!(
        !members.contains(&HELPER) && !members.contains(&ENGINE),
        "{found:?}"
    );
}

#[test]
fn b1034_the_launch_is_the_workers_word_and_is_never_read_from_the_tree() {
    // A launch without a helper whose engine has one child: the started process is the engine, and its one child is a command.
    let direct = table(&[
        proc_(1, 0, 4),
        proc_(WORKER, 1, 60),
        proc_(45, WORKER, 300),
        proc_(111, 45, 900),
    ]);
    let found = look(
        &direct,
        Started {
            pid: 45,
            behind_helper: false,
            server_child: false,
        },
        WORKER,
        &|_| None,
        &|_| false,
    );
    assert_eq!(found.engine, 45);
    assert_eq!(pids(ended(&found)), vec![111]);
    // The same table read as a launch behind a helper: pid 45 would be the helper and pid 111 the engine. Nothing is below it.
    let found = look(
        &direct,
        Started {
            pid: 45,
            behind_helper: true,
            server_child: false,
        },
        WORKER,
        &|_| None,
        &|_| false,
    );
    assert_eq!(found.engine, 111);
    assert!(
        matches!(
            found.choice,
            Choice::Nothing {
                engine_kb: Some(_),
                largest: None
            }
        ),
        "{found:?}"
    );
}

// ---- the guard behind the helper: what one read leads to ----

/// What the scripted process table says and what the guard did with it.
#[derive(Default)]
struct World {
    table: Mutex<Table>,
    /// The processes that run the worker's own program.
    own: Mutex<Vec<u32>>,
    /// The processes that have started no program of their own yet.
    unstarted: Mutex<Vec<u32>>,
    scanned: Mutex<Vec<u32>>,
    signals: Mutex<Vec<u32>>,
    ended: Mutex<Vec<EndFacts>>,
    held: Mutex<Vec<HeldFacts>>,
}

struct Procs(Arc<World>);

impl Scanner for Procs {
    fn scan(&self, started: u32) -> Option<Table> {
        self.0.scanned.lock().unwrap().push(started);
        Some(self.0.table.lock().unwrap().clone())
    }
    fn same(&self, pid: u32, start: u64) -> Option<bool> {
        self.0
            .table
            .lock()
            .unwrap()
            .get(&pid)
            .map(|p| p.start == start)
    }
    fn command(&self, pid: u32) -> Option<String> {
        (pid == 50).then(|| "bash -c cargo test --workspace".to_string())
    }
    fn own_program(&self, pid: u32) -> Option<bool> {
        Some(self.0.own.lock().unwrap().contains(&pid))
    }
    fn unstarted(&self, pid: u32) -> bool {
        self.0.unstarted.lock().unwrap().contains(&pid)
    }
}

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
        self.0.ended.lock().unwrap().push(facts.clone());
    }
    fn not_ended(&mut self, facts: &HeldFacts) {
        self.0.held.lock().unwrap().push(facts.clone());
    }
    fn off(&mut self, _why: &Unreadable) {}
}

/// Always 700 MiB left: under the floor of 1,024.
struct Low;

impl MemSource for Low {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        Ok(700 * MIB)
    }
}

fn world(t: Table) -> Arc<World> {
    let w = Arc::new(World::default());
    *w.table.lock().unwrap() = t;
    w
}

fn guard(w: &Arc<World>) -> Guard {
    Guard::new(
        Config::default(),
        Parts {
            mem: Box::new(Low),
            procs: Box::new(Procs(w.clone())),
            signals: Box::new(Recorded(w.clone())),
        },
        Arc::new(AtomicU32::new(HELPER)),
        WORKER,
        Box::new(Told(w.clone())),
    )
    .behind_helper(true)
}

#[test]
fn b1034_the_guard_behind_the_helper_signals_the_command_and_names_the_real_engine() {
    let w = world(behind_helper(
        300,
        &[
            proc_(50, ENGINE, 900),
            proc_(51, 50, 200),
            proc_(60, ENGINE, 100),
        ],
    ));
    let mut g = guard(&w);
    assert_eq!(g.tick(), Tick::Ended);
    assert_eq!(
        *w.signals.lock().unwrap(),
        vec![50, 51],
        "the command and what it started, and nothing else"
    );
    assert_eq!(
        *w.scanned.lock().unwrap(),
        vec![HELPER],
        "the look reads the tree below the process the worker started"
    );
    let facts = w.ended.lock().unwrap()[0].clone();
    assert_eq!(
        (
            facts.engine_pid,
            facts.engine_mib,
            facts.held_mib,
            facts.count
        ),
        (ENGINE, 300, 1_100, 1),
        "the facts name the engine, not the helper: {facts:?}"
    );
    assert_eq!(
        facts.command.as_deref(),
        Some("bash -c cargo test --workspace")
    );
}

#[test]
fn b1034_the_guard_behind_the_helper_ends_nothing_when_the_engine_holds_the_memory_and_says_so_once()
 {
    let w = world(behind_helper(5_000, &[proc_(50, ENGINE, 900)]));
    let mut g = guard(&w);
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert_eq!(g.tick(), Tick::NotEnded { said: false });
    assert!(w.signals.lock().unwrap().is_empty());
    assert_eq!(
        *w.held.lock().unwrap(),
        vec![HeldFacts {
            left_mib: 700,
            floor_mib: 1_024,
            engine_pid: ENGINE,
            engine_mib: Some(5_000),
            largest: Some((50, 900)),
        }]
    );
}

#[test]
fn b1034_a_helper_with_no_child_or_two_ends_nothing_at_that_read_and_it_is_said_once_for_the_crossing()
 {
    // Two children: nothing is ended although a command holds more than the engine.
    let two = behind_helper(300, &[proc_(42, HELPER, 10), proc_(50, ENGINE, 900)]);
    let w = world(two);
    let mut g = guard(&w);
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert_eq!(g.tick(), Tick::NotEnded { said: false });
    assert!(w.signals.lock().unwrap().is_empty(), "nothing is signalled");
    assert_eq!(
        *w.held.lock().unwrap(),
        vec![HeldFacts {
            left_mib: 700,
            floor_mib: 1_024,
            engine_pid: 0,
            engine_mib: None,
            largest: None,
        }],
        "said once, in the facts of the line that says nothing was ended, with no engine named"
    );
    // No child: the same.
    *w.table.lock().unwrap() = table(&[
        proc_(1, 0, 4),
        proc_(WORKER, 1, 60),
        proc_(HELPER, WORKER, 9),
    ]);
    assert_eq!(g.tick(), Tick::NotEnded { said: false });
    assert!(w.signals.lock().unwrap().is_empty());
    // At a later read of the same crossing the helper has its one child again: that read decides, and the command is ended.
    *w.table.lock().unwrap() = behind_helper(300, &[proc_(50, ENGINE, 900)]);
    assert_eq!(g.tick(), Tick::Ended);
    assert_eq!(*w.signals.lock().unwrap(), vec![50]);
    assert_eq!(w.ended.lock().unwrap()[0].engine_pid, ENGINE);
    assert_eq!(w.held.lock().unwrap().len(), 1, "nothing more was said");
}

#[test]
fn b1034_a_guard_of_a_launch_without_a_helper_reads_the_started_process_as_the_engine() {
    // The guard as every launch without a helper builds it: the started process is the engine.
    let w = world(table(&[
        proc_(1, 0, 4),
        proc_(WORKER, 1, 60),
        proc_(HELPER, WORKER, 300),
        proc_(50, HELPER, 900),
    ]));
    let mut g = Guard::new(
        Config::default(),
        Parts {
            mem: Box::new(Low),
            procs: Box::new(Procs(w.clone())),
            signals: Box::new(Recorded(w.clone())),
        },
        Arc::new(AtomicU32::new(HELPER)),
        WORKER,
        Box::new(Told(w.clone())),
    );
    assert_eq!(g.tick(), Tick::Ended);
    assert_eq!(*w.signals.lock().unwrap(), vec![50]);
    assert_eq!(w.ended.lock().unwrap()[0].engine_pid, HELPER);
}

/// A process table that cannot be listed.
struct Unlisted;

impl Scanner for Unlisted {
    fn scan(&self, _started: u32) -> Option<Table> {
        None
    }
    fn same(&self, _pid: u32, _start: u64) -> Option<bool> {
        None
    }
    fn command(&self, _pid: u32) -> Option<String> {
        None
    }
}

#[test]
fn b1034_a_table_that_cannot_be_listed_names_no_engine_behind_the_helper() {
    let unlisted = |behind: bool| {
        let w = world(Table::new());
        let mut g = Guard::new(
            Config::default(),
            Parts {
                mem: Box::new(Low),
                procs: Box::new(Unlisted),
                signals: Box::new(Recorded(w.clone())),
            },
            Arc::new(AtomicU32::new(HELPER)),
            WORKER,
            Box::new(Told(w.clone())),
        )
        .behind_helper(behind);
        assert_eq!(g.tick(), Tick::NotEnded { said: true });
        assert!(w.signals.lock().unwrap().is_empty());
        let held = w.held.lock().unwrap()[0].clone();
        (held.engine_pid, held.engine_mib, held.largest)
    };
    // Behind the helper the started process is not the engine, and no table says which process is: no engine is named.
    assert_eq!(unlisted(true), (0, None, None));
    // Without a helper the started process is the engine, as before.
    assert_eq!(unlisted(false), (HELPER, None, None));
}

// ---- what the worker hands over: the fact of the launch, and the guard it starts with it ----

fn sandbox(helper: Option<&str>) -> Sandbox {
    let policy = Policy::for_config(&WorkerConfig::from_vars(|_| None), None);
    let policy = match helper {
        Some(_) => policy.with_nobody(NobodyRoute {
            agentd_ipc: "ipc:[4026531839]".to_string(),
            agentd_user: "user:[4026531837]".to_string(),
        }),
        None => policy,
    };
    Sandbox {
        launcher: PathBuf::from("/opt/harness/bin/agentd"),
        policy: Arc::new(policy),
        identity_helper: helper.map(PathBuf::from),
    }
}

fn spec(run_as: Option<(u32, u32)>, sandbox: Option<Sandbox>) -> LaunchSpec {
    let d = common::scratch("b1034-launch");
    LaunchSpec {
        argv: vec!["git".to_string(), "--version".to_string()],
        env: BTreeMap::new(),
        cwd: d.clone(),
        path: vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        stderr_log: d.join("stderr.log"),
        run_as,
        sandbox,
    }
}

#[test]
fn b1034_a_launch_says_that_a_helper_stays_in_front_exactly_when_its_command_line_starts_with_the_helper()
 {
    const HELPER_PATH: &str = "/opt/harness/bin/ham-nobody-exec";
    // The nobody route: the helper is the program the worker starts, and the launch says so.
    let nobody = spec(None, Some(sandbox(Some(HELPER_PATH))));
    assert_eq!(command_argv(&nobody).unwrap()[0], HELPER_PATH);
    assert!(starts_behind_helper(&nobody));
    // Every other launch starts a program that replaces itself by the engine.
    let landlock = spec(None, Some(sandbox(None)));
    assert_eq!(
        command_argv(&landlock).unwrap()[0],
        "/opt/harness/bin/agentd"
    );
    assert!(!starts_behind_helper(&landlock));
    let split = spec(Some((1001, 1002)), None);
    assert!(command_argv(&split).unwrap()[0].ends_with("setpriv"));
    assert!(!starts_behind_helper(&split));
    let plain = spec(None, None);
    assert_eq!(command_argv(&plain).unwrap()[0], "/usr/bin/git");
    assert!(!starts_behind_helper(&plain));
}

const RUN: &str = "01JMEMORYGUARDLAUNCH0000000";

/// The parts of a guard whose figure is always under the floor and whose process table is the world's.
struct Maker(Arc<World>);

impl PartsMaker for Maker {
    fn make(&self) -> Result<Parts, Unreadable> {
        Ok(Parts {
            mem: Box::new(Low),
            procs: Box::new(Procs(self.0.clone())),
            signals: Box::new(Recorded(self.0.clone())),
        })
    }
}

fn say(rec: &Arc<EventRecorder>, log: &Arc<MemoryLog>) -> RunSay {
    RunSay {
        rec: rec.clone(),
        log: log.clone(),
        secrets: SecretSet::new(Vec::new()),
        activity: agentd::acp::Activity::new(),
        run_id: RUN.to_string(),
        engine: "Cline".to_string(),
    }
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn b1034_a_guard_started_for_a_launch_behind_the_helper_ends_the_command_and_says_which_engine() {
    let w = world(behind_helper(
        300,
        &[proc_(50, ENGINE, 900), proc_(51, 50, 200)],
    ));
    let maker: Arc<dyn PartsMaker> = Arc::new(Maker(w.clone()));
    let rec = EventRecorder::new(RUN, "direct");
    let log = MemoryLog::new();
    let running = start_launch(
        Some(Config::default()),
        Some(&maker),
        Arc::new(AtomicU32::new(HELPER)),
        Launch {
            behind_helper: true,
            server_child: false,
        },
        say(&rec, &log),
    )
    .unwrap();
    wait_for("the guard did not end the command", || {
        !w.signals.lock().unwrap().is_empty()
    });
    running.stop();
    assert_eq!(*w.signals.lock().unwrap(), vec![50, 51]);
    let lines = log.lines();
    let line = lines
        .iter()
        .find(|l| l.starts_with("direct turn memory guard ended n=1 "))
        .unwrap_or_else(|| panic!("no line of the end: {lines:?}"));
    assert!(
        line.contains(" engine_pid=41 engine_mib=300 pids=50:pidfd,51:pidfd "),
        "{line}"
    );
    let notices: Vec<_> = rec
        .drain()
        .into_iter()
        .filter(|e| e.event_type == EventType::TurnProgress)
        .filter_map(|e| match e.payload {
            Payload::Inline { value } => Some(value),
            _ => None,
        })
        .filter(|v| v["kind"] == "notify" && v["reason"] == REASON)
        .collect();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0]["memoryGuard"]["what"], "ended");
    assert!(
        w.signals
            .lock()
            .unwrap()
            .iter()
            .all(|pid| *pid != ENGINE && *pid != HELPER),
        "neither the engine nor the helper got a signal"
    );
    assert_eq!(
        w.scanned.lock().unwrap().first().copied(),
        Some(HELPER),
        "the cell holds the process the worker started"
    );
}

// ---- the worker's own program below the engine ----
//
// The engine's credentials program is the worker's own program, started by the engine or by one of its commands as the engine's
// user. A process that runs the worker's own program is never signalled and heads no group that is ended.

const OWN_ENGINE: u32 = 45;
const CREDS: u32 = 200;

/// Process 1, the worker and an engine of 100 MiB that the worker started itself, and what `more` adds.
fn direct(more: &[Proc]) -> Table {
    let mut t = table(&[
        proc_(1, 0, 4),
        proc_(WORKER, 1, 60),
        proc_(OWN_ENGINE, WORKER, 100),
    ]);
    for p in more {
        t.insert(p.pid, p.clone());
    }
    t
}

const STARTED_ITSELF: Started = Started {
    pid: OWN_ENGINE,
    behind_helper: false,
    server_child: false,
};

/// The look of that launch when the processes of `own` run the worker's own program and every other one runs another.
fn pick_knowing(t: &Table, own: &[u32]) -> Look {
    look(
        t,
        STARTED_ITSELF,
        WORKER,
        &|pid| Some(own.contains(&pid)),
        &|_| false,
    )
}

#[test]
fn b1034_the_credentials_program_alone_below_the_engine_is_never_ended() {
    // It holds more than the engine. A look that does not know its program picks it, as before.
    let t = direct(&[proc_(CREDS, OWN_ENGINE, 150)]);
    let unknown = look(&t, STARTED_ITSELF, WORKER, &|_| None, &|_| false);
    assert_eq!(pids(ended(&unknown)), vec![CREDS]);
    let other = look(&t, STARTED_ITSELF, WORKER, &|_| Some(false), &|_| false);
    assert_eq!(pids(ended(&other)), vec![CREDS]);
    // A look that knows it runs the worker's own program ends nothing and names no largest command.
    assert_eq!(
        pick_knowing(&t, &[CREDS]).choice,
        Choice::Nothing {
            engine_kb: Some(100 * MIB),
            largest: None,
        }
    );
}

#[test]
fn b1034_the_credentials_program_beside_a_large_command_is_no_member_and_the_command_is_ended() {
    // The credentials program holds the most of all: it is still not the pick.
    let t = direct(&[
        proc_(CREDS, OWN_ENGINE, 950),
        proc_(111, OWN_ENGINE, 800),
        proc_(112, 111, 100),
    ]);
    let found = pick_knowing(&t, &[CREDS]);
    let group = ended(&found);
    assert_eq!(
        (group.head, pids(group), group.rss_kb),
        (111, vec![111, 112], 900 * MIB),
        "{found:?}"
    );
}

#[test]
fn b1034_the_workers_program_inside_a_command_is_not_signalled_and_not_counted() {
    // A command whose tool asks for credentials: the credentials program stands inside the command's group.
    let t = direct(&[
        proc_(111, OWN_ENGINE, 4),
        proc_(112, 111, 900),
        proc_(113, 112, 50),
        proc_(114, 113, 7),
    ]);
    let found = pick_knowing(&t, &[113]);
    let group = ended(&found);
    assert_eq!(
        (group.head, pids(group), group.rss_kb),
        (111, vec![111, 112, 114], 911 * MIB),
        "the command is ended without the worker's program: {found:?}"
    );
    // What the worker's program holds does not count towards the command: 64 MiB beside an engine of 100 end nothing.
    let small = direct(&[
        proc_(111, OWN_ENGINE, 4),
        proc_(112, 111, 60),
        proc_(113, 112, 50),
    ]);
    assert!(matches!(
        look(&small, STARTED_ITSELF, WORKER, &|_| None, &|_| false).choice,
        Choice::End { .. }
    ));
    assert!(matches!(
        pick_knowing(&small, &[113]).choice,
        Choice::Nothing {
            largest: Some(_),
            ..
        }
    ));
}

#[test]
fn b1034_a_group_headed_by_the_workers_program_is_left_out_whole() {
    let alone = direct(&[proc_(CREDS, OWN_ENGINE, 5), proc_(201, CREDS, 900)]);
    assert_eq!(
        pick_knowing(&alone, &[CREDS]).choice,
        Choice::Nothing {
            engine_kb: Some(100 * MIB),
            largest: None,
        },
        "nothing below the worker's program is signalled either"
    );
    let beside = direct(&[
        proc_(CREDS, OWN_ENGINE, 5),
        proc_(201, CREDS, 900),
        proc_(111, OWN_ENGINE, 300),
    ]);
    let found = pick_knowing(&beside, &[CREDS]);
    assert_eq!(pids(ended(&found)), vec![111], "{found:?}");
}

#[test]
fn b1034_each_process_below_the_engine_is_asked_once_and_no_other_process_is_asked() {
    let t = direct(&[
        proc_(111, OWN_ENGINE, 4),
        proc_(112, 111, 900),
        proc_(113, 112, 20),
        proc_(CREDS, OWN_ENGINE, 5),
        // A helper of the worker and a process left to process 1: not below the engine.
        proc_(90, WORKER, 3_000),
        proc_(95, 1, 3_000),
    ]);
    let asked = std::cell::RefCell::new(Vec::new());
    let found = look(
        &t,
        STARTED_ITSELF,
        WORKER,
        &|pid| {
            asked.borrow_mut().push(pid);
            Some(false)
        },
        &|_| false,
    );
    assert_eq!(pids(ended(&found)), vec![111, 112, 113]);
    let mut asked = asked.into_inner();
    asked.sort_unstable();
    assert_eq!(asked, vec![111, 112, 113, CREDS]);
}

#[test]
fn b1034_behind_the_helper_the_credentials_program_is_never_ended_either() {
    let t = behind_helper(100, &[proc_(CREDS, ENGINE, 150)]);
    let started = Started {
        pid: HELPER,
        behind_helper: true,
        server_child: false,
    };
    let found = look(&t, started, WORKER, &|pid| Some(pid == CREDS), &|_| false);
    assert_eq!(found.engine, ENGINE);
    assert_eq!(
        found.choice,
        Choice::Nothing {
            engine_kb: Some(100 * MIB),
            largest: None,
        }
    );
}

#[test]
fn b1034_the_guard_asks_its_scanner_which_processes_run_the_workers_program() {
    let w = world(direct(&[proc_(CREDS, OWN_ENGINE, 950)]));
    *w.own.lock().unwrap() = vec![CREDS];
    let mut g = Guard::new(
        Config::default(),
        Parts {
            mem: Box::new(Low),
            procs: Box::new(Procs(w.clone())),
            signals: Box::new(Recorded(w.clone())),
        },
        Arc::new(AtomicU32::new(OWN_ENGINE)),
        WORKER,
        Box::new(Told(w.clone())),
    );
    // Alone: nothing is ended, and it is said once.
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert!(w.signals.lock().unwrap().is_empty());
    assert_eq!(w.held.lock().unwrap()[0].largest, None);
    // Beside a command that holds less than it and more than the engine: the command is ended.
    *w.table.lock().unwrap() = direct(&[
        proc_(CREDS, OWN_ENGINE, 950),
        proc_(50, OWN_ENGINE, 800),
        proc_(51, 50, 100),
    ]);
    assert_eq!(g.tick(), Tick::Ended);
    assert_eq!(*w.signals.lock().unwrap(), vec![50, 51]);
    assert_eq!(w.ended.lock().unwrap()[0].held_mib, 900);
}

/// Writes one process folder of a made-up `/proc`: `stat`, `status` and, when `program` names a file, the link `exe` to it.
fn write_proc(root: &Path, pid: u32, ppid: u32, rss_mib: u64, program: Option<&Path>) {
    let dir = root.join(pid.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("stat"),
        format!(
            "{pid} (made up) S {ppid} {pid} {pid} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 {} 0 0 0\n",
            u64::from(pid) * 10
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("status"),
        format!(
            "Name:\tmade up\nUid:\t0\t0\t0\t0\nVmRSS:\t{:>8} kB\n",
            rss_mib * MIB
        ),
    )
    .unwrap();
    if let Some(program) = program {
        std::os::unix::fs::symlink(program, dir.join("exe")).unwrap();
    }
}

#[test]
fn b1034_the_workers_program_is_known_by_the_file_itself_and_never_by_a_name() {
    let root = common::scratch("b1034own");
    let file = |folder: &str, name: &str| {
        let dir = root.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, b"the bytes of a program").unwrap();
        path
    };
    // The worker's program; the same file under another name; another file with the same name and the same bytes.
    let worker_program = file("bin", "agentd");
    let renamed = root.join("bin").join("some-tool");
    std::fs::hard_link(&worker_program, &renamed).unwrap();
    let same_name = file("elsewhere", "agentd");

    let proc_root = root.join("proc");
    std::fs::create_dir_all(proc_root.join("self")).unwrap();
    std::os::unix::fs::symlink(&worker_program, proc_root.join("self").join("exe")).unwrap();
    write_proc(&proc_root, 1, 0, 4, None);
    write_proc(&proc_root, WORKER, 1, 60, Some(&worker_program));
    write_proc(
        &proc_root,
        OWN_ENGINE,
        WORKER,
        100,
        Some(&file("bin", "engine")),
    );
    write_proc(&proc_root, CREDS, OWN_ENGINE, 950, Some(&renamed));
    write_proc(&proc_root, 201, OWN_ENGINE, 300, Some(&same_name));
    write_proc(&proc_root, 202, OWN_ENGINE, 20, None);
    let fs = ProcFs::at(proc_root.clone());

    assert_eq!(
        fs.own_program(CREDS),
        Some(true),
        "the same file under another name"
    );
    assert_eq!(
        fs.own_program(201),
        Some(false),
        "another file that carries the worker's name"
    );
    assert_eq!(fs.own_program(OWN_ENGINE), Some(false));
    assert_eq!(fs.own_program(202), None, "a link that cannot be read");
    assert_eq!(fs.own_program(999), None, "no such process");

    // The look of that folder: the process that runs the worker's file is no pick though it holds the most; the process that
    // only carries its name is a command like any other; the process whose link cannot be read is judged as before.
    let t = fs.scan(OWN_ENGINE).unwrap();
    let found = look(
        &t,
        STARTED_ITSELF,
        WORKER,
        &|pid| fs.own_program(pid),
        &|_| false,
    );
    assert_eq!(pids(ended(&found)), vec![201], "{found:?}");
    assert!(matches!(
        look(
            &t,
            STARTED_ITSELF,
            WORKER,
            &|pid| if pid == 201 {
                Some(true)
            } else {
                fs.own_program(pid)
            },
            &|_| false
        )
        .choice,
        Choice::Nothing {
            largest: Some(ref g),
            ..
        } if g.head == 202
    ));

    // A folder whose own link cannot be read knows no process to run the worker's program.
    let bare = root.join("proc-bare");
    write_proc(&bare, CREDS, OWN_ENGINE, 950, Some(&worker_program));
    assert_eq!(ProcFs::at(bare).own_program(CREDS), None);
}

// ---- a direct child of the engine that has started no program of its own yet ----
//
// Between its fork and its exec a process still runs the engine's image, and what it reads as its memory is the engine's. The
// kernel says which process that is. Such a child of the engine is no command yet: it heads no group at that look, and every other
// group is judged at the same look.

const UNSTARTED: u32 = 300;

/// The look of the launch of [`direct`] when the processes of `unstarted` have started no program of their own yet.
fn pick_unstarted(t: &Table, unstarted: &[u32]) -> Look {
    look(t, STARTED_ITSELF, WORKER, &|_| None, &|pid| {
        unstarted.contains(&pid)
    })
}

const ENGINE_HOLDS_AND_NOTHING_ELSE: Choice = Choice::Nothing {
    engine_kb: Some(100 * MIB),
    largest: None,
};

#[test]
fn b1034_a_direct_child_that_has_started_no_program_heads_no_group() {
    assert_eq!(PF_FORKNOEXEC, 0x40);
    // It reads larger than the engine. A look that knows nothing of it picks it, as before.
    let t = direct(&[proc_(UNSTARTED, OWN_ENGINE, 150)]);
    assert_eq!(pids(ended(&pick_unstarted(&t, &[]))), vec![UNSTARTED]);
    assert_eq!(
        pick_unstarted(&t, &[UNSTARTED]).choice,
        ENGINE_HOLDS_AND_NOTHING_ELSE
    );
    // The flag is read before the memory. A child that started its program between the two reads shows its own small memory and
    // is still left out at that look.
    let t = direct(&[proc_(UNSTARTED, OWN_ENGINE, 2)]);
    assert_eq!(
        pick_unstarted(&t, &[UNSTARTED]).choice,
        ENGINE_HOLDS_AND_NOTHING_ELSE
    );
}

#[test]
fn b1034_a_command_beside_an_unstarted_child_is_ended_at_the_same_look() {
    // The unstarted child reads the most of all.
    let t = direct(&[
        proc_(UNSTARTED, OWN_ENGINE, 950),
        proc_(111, OWN_ENGINE, 800),
        proc_(112, 111, 100),
    ]);
    let found = pick_unstarted(&t, &[UNSTARTED]);
    let group = ended(&found);
    assert_eq!(
        (group.head, pids(group), group.rss_kb),
        (111, vec![111, 112], 900 * MIB),
        "{found:?}"
    );
    // A command that holds less than the engine is named and not ended, as without the child.
    let t = direct(&[
        proc_(UNSTARTED, OWN_ENGINE, 950),
        proc_(111, OWN_ENGINE, 60),
    ]);
    assert!(matches!(
        pick_unstarted(&t, &[UNSTARTED]).choice,
        Choice::Nothing {
            largest: Some(ref g),
            ..
        } if g.head == 111
    ));
}

#[test]
fn b1034_an_unstarted_process_inside_a_command_stays_a_member() {
    // A command whose main process holds less than the engine and whose forked worker holds the rest.
    let t = direct(&[proc_(111, OWN_ENGINE, 40), proc_(112, 111, 90)]);
    let found = pick_unstarted(&t, &[112]);
    let group = ended(&found);
    assert_eq!(
        (pids(group), group.rss_kb),
        (vec![111, 112], 130 * MIB),
        "the forked worker is counted and signalled: {found:?}"
    );
}

#[test]
fn b1034_what_stands_below_an_unstarted_child_is_left_out_with_it() {
    let t = direct(&[proc_(UNSTARTED, OWN_ENGINE, 5), proc_(301, UNSTARTED, 900)]);
    assert_eq!(
        pick_unstarted(&t, &[UNSTARTED]).choice,
        ENGINE_HOLDS_AND_NOTHING_ELSE
    );
}

#[test]
fn b1034_only_the_direct_children_of_the_engine_are_asked_whether_they_have_started() {
    let t = direct(&[
        proc_(111, OWN_ENGINE, 4),
        proc_(112, 111, 900),
        proc_(113, 112, 20),
        proc_(UNSTARTED, OWN_ENGINE, 5),
        proc_(90, WORKER, 3_000),
    ]);
    let asked = std::cell::RefCell::new(Vec::new());
    let found = look(&t, STARTED_ITSELF, WORKER, &|_| None, &|pid| {
        asked.borrow_mut().push(pid);
        false
    });
    assert_eq!(pids(ended(&found)), vec![111, 112, 113]);
    let mut asked = asked.into_inner();
    asked.sort_unstable();
    assert_eq!(asked, vec![111, UNSTARTED], "each once");
}

#[test]
fn b1034_behind_the_helper_an_unstarted_child_of_the_engine_heads_no_group() {
    let t = behind_helper(100, &[proc_(UNSTARTED, ENGINE, 150)]);
    let started = Started {
        pid: HELPER,
        behind_helper: true,
        server_child: false,
    };
    // The helper's one child is the engine whatever its own flags say: it is never asked.
    let found = look(&t, started, WORKER, &|_| None, &|pid| {
        assert_ne!(pid, ENGINE);
        pid == UNSTARTED
    });
    assert_eq!(found.engine, ENGINE);
    assert_eq!(found.choice, ENGINE_HOLDS_AND_NOTHING_ELSE);
}

#[test]
fn b1034_the_guard_asks_its_scanner_which_children_have_started_no_program() {
    let w = world(direct(&[proc_(UNSTARTED, OWN_ENGINE, 950)]));
    *w.unstarted.lock().unwrap() = vec![UNSTARTED];
    let mut g = Guard::new(
        Config::default(),
        Parts {
            mem: Box::new(Low),
            procs: Box::new(Procs(w.clone())),
            signals: Box::new(Recorded(w.clone())),
        },
        Arc::new(AtomicU32::new(OWN_ENGINE)),
        WORKER,
        Box::new(Told(w.clone())),
    );
    // Alone: nothing is ended, and it is said once.
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert_eq!(g.tick(), Tick::NotEnded { said: false });
    assert!(w.signals.lock().unwrap().is_empty());
    assert_eq!(w.held.lock().unwrap()[0].largest, None);
    // The child has started its program and holds its own memory: it is a command now, and it is ended.
    w.unstarted.lock().unwrap().clear();
    assert_eq!(g.tick(), Tick::Ended);
    assert_eq!(*w.signals.lock().unwrap(), vec![UNSTARTED]);
}

/// Writes the `stat` of a process folder of a made-up `/proc` anew, with the command name `comm` and the kernel flags `flags`.
fn write_stat(root: &Path, pid: u32, ppid: u32, comm: &str, flags: u64) {
    std::fs::write(
        root.join(pid.to_string()).join("stat"),
        format!(
            "{pid} ({comm}) S {ppid} {pid} {pid} 0 -1 {flags} 0 0 0 0 0 0 0 0 20 0 1 0 {} 0 0 0\n",
            u64::from(pid) * 10
        ),
    )
    .unwrap();
}

#[test]
fn b1034_a_look_at_a_proc_folder_knows_which_processes_have_started_no_program() {
    let root = common::scratch("b1034un");
    write_proc(&root, 1, 0, 4, None);
    write_proc(&root, WORKER, 1, 60, None);
    write_proc(&root, OWN_ENGINE, WORKER, 100, None);
    // A direct child of the engine that was forked and has executed nothing: it reads more than the engine.
    write_proc(&root, UNSTARTED, OWN_ENGINE, 200, None);
    write_stat(&root, UNSTARTED, OWN_ENGINE, "engine", 0x0040_0040);
    // A command that has executed, with a forked worker of its own whose command name holds brackets and a number.
    write_proc(&root, 111, OWN_ENGINE, 40, None);
    write_stat(&root, 111, OWN_ENGINE, "build", 0x0040_0000);
    write_proc(&root, 112, 111, 90, None);
    write_stat(&root, 112, 111, "a) S 1 64 (b", 0x0040_0040);
    let fs = ProcFs::at(root.clone());
    assert!(!fs.unstarted(UNSTARTED), "before a look nothing is known");

    let t = fs.scan(OWN_ENGINE).unwrap();
    assert_eq!(
        [UNSTARTED, 111, 112, OWN_ENGINE, 999].map(|pid| fs.unstarted(pid)),
        [true, false, true, false, false]
    );
    let found = look(
        &t,
        STARTED_ITSELF,
        WORKER,
        &|pid| fs.own_program(pid),
        &|pid| fs.unstarted(pid),
    );
    let group = ended(&found);
    assert_eq!(
        (pids(group), group.rss_kb),
        (vec![111, 112], 130 * MIB),
        "the command with its forked worker, and not the child that has started nothing: {found:?}"
    );

    // The child executes its program: the next look knows, and the child is a command like any other.
    write_stat(&root, UNSTARTED, OWN_ENGINE, "tool", 0x0040_0000);
    let t = fs.scan(OWN_ENGINE).unwrap();
    assert!(!fs.unstarted(UNSTARTED));
    let found = look(
        &t,
        STARTED_ITSELF,
        WORKER,
        &|pid| fs.own_program(pid),
        &|pid| fs.unstarted(pid),
    );
    assert_eq!(pids(ended(&found)), vec![UNSTARTED], "{found:?}");

    // A look that cannot list the folder knows of no such process any more.
    let gone = ProcFs::at(root.join("none"));
    assert!(gone.scan(OWN_ENGINE).is_none());
    assert!(!gone.unstarted(112));
}
