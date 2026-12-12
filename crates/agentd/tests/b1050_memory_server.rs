//! The memory guard on an engine that runs its session in a server of its own (`agentd::direct::memory_procs::look`, the
//! guard and its start), on made-up process tables, a made-up `/proc` folder and small real processes.
//!
//! OpenCode's `acp` command, the process the worker starts, runs the session in a server it starts as its one child
//! (`opencode serve --stdio --port 0`), and every command of a tool call runs below that server. The worker tells the guard so from
//! its launch (`agentd::engine::session_in_server_child`); the guard then takes the engine's one child as the engine's server: the
//! server is never a candidate and never a member, and the commands are the server's children. Cline runs its session and its
//! commands itself: its direct children are its commands, as before.
//!
//! The tables of the first tests are the trees a session machine showed in its own process listing: OpenCode 1 -> 7 (the worker)
//! -> 44 (`opencode acp`) -> 55 (`opencode serve`) -> 104 (the command that fills the memory), and Cline 1 -> 8 -> 46 -> 111.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::config::Config as WorkerConfig;
use agentd::direct::memory_guard::{
    Config, EndFacts, Guard, HeldFacts, MemSource, Parts, PartsMaker, Say, Tick, Unreadable,
};
use agentd::direct::memory_procs::{
    Choice, Ended, Group, KernelSignals, Look, Proc, ProcFs, Scanner, Signals, Started, Table,
    choose, look,
};
use agentd::direct::memory_words::{Launch, REASON, RunSay, launch_of, start_launch};
use agentd::engine::{LaunchSpec, session_in_server_child};
use agentd::events::EventRecorder;
use agentd::logging::MemoryLog;
use agentd::sandbox::{NobodyRoute, Policy, Sandbox};
use agentd::secrets::SecretSet;
use harness_protocol::envelope::{EventType, Payload};
use std::collections::BTreeMap;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MIB: u64 = 1024;
/// The engine's user on a session machine.
const AGENT: u32 = 901;
const RUN: &str = "01K6A0000000000000000000S7";

// The OpenCode tree of the session machine, and the identity helper of the nobody route.
const OC_WORKER: u32 = 7;
const OC_HELPER: u32 = 40;
const OC_MAIN: u32 = 44;
const OC_SERVER: u32 = 55;
const OC_FILL: u32 = 104;
// The Cline tree.
const CL_WORKER: u32 = 8;
const CL_ENGINE: u32 = 46;
const CL_FILL: u32 = 111;

const FILL: &str = "python3 memgrow.py --grow --rate-mb-s 80";
const SERVER: &str = "/opt/harness/bin/opencode serve --stdio --port 0";

fn proc_(pid: u32, ppid: u32, uid: u32, rss_mib: u64) -> Proc {
    Proc {
        pid,
        ppid,
        start: u64::from(pid) * 10,
        state: 'S',
        kernel: false,
        users: Some((uid, uid)),
        rss_kb: Some(rss_mib * MIB),
    }
}

fn table(procs: &[Proc]) -> Table {
    procs.iter().map(|p| (p.pid, p.clone())).collect()
}

/// The OpenCode machine: process 1, the worker, two programs of process 1, the engine's main process `opencode acp` with
/// `main_mib`, its server `opencode serve` with `server_mib`, and what `more` adds.
fn opencode(main_mib: u64, server_mib: u64, more: &[Proc]) -> Table {
    let mut t = table(&[
        proc_(1, 0, 0, 4),
        proc_(OC_WORKER, 1, 0, 60),
        proc_(24, 1, AGENT, 30),
        proc_(25, 1, 0, 30),
        proc_(OC_MAIN, OC_WORKER, AGENT, main_mib),
        proc_(OC_SERVER, OC_MAIN, AGENT, server_mib),
    ]);
    for p in more {
        t.insert(p.pid, p.clone());
    }
    t
}

/// The Cline machine: process 1, the worker, two programs of process 1, the engine with `engine_mib`, and what `more` adds.
fn cline(engine_mib: u64, more: &[Proc]) -> Table {
    let mut t = table(&[
        proc_(1, 0, 0, 4),
        proc_(CL_WORKER, 1, 0, 60),
        proc_(26, 1, AGENT, 30),
        proc_(27, 1, 0, 30),
        proc_(CL_ENGINE, CL_WORKER, AGENT, engine_mib),
    ]);
    for p in more {
        t.insert(p.pid, p.clone());
    }
    t
}

/// What the worker started for OpenCode: `opencode acp` itself, which runs its session in a server child.
const OPENCODE: Started = Started {
    pid: OC_MAIN,
    behind_helper: false,
    server_child: true,
};

/// What the worker started for Cline: the engine itself, which runs no server.
const CLINE: Started = Started {
    pid: CL_ENGINE,
    behind_helper: false,
    server_child: false,
};

const NO_SERVER: Choice = Choice::Nothing {
    engine_kb: None,
    largest: None,
};

fn pick(t: &Table, started: Started, worker: u32) -> Look {
    look(t, started, worker, &|_| None, &|_| false)
}

fn ended(look: &Look) -> (&Group, u64) {
    match &look.choice {
        Choice::End { group, engine_kb } => (group, *engine_kb),
        Choice::Nothing { .. } => panic!("nothing was chosen: {look:?}"),
    }
}

fn pids(group: &Group) -> Vec<u32> {
    group.members.iter().map(|m| m.pid).collect()
}

// ---- the choice on the trees of the session machine ----

/// Issue 524: a Codex machine as the launch makes it (no process table of a Codex session machine is recorded yet): the worker starts the
/// Node adapter codex-acp (`node .../codex-acp/index.js`), whose one child is the Codex binary's app server (`codex app-server`), and a
/// command runs below the app server. Neither Codex process is ended, whatever each holds; the command is, and the engine's own memory is
/// the adapter's with the app server's.
#[test]
fn i524_on_codex_the_adapter_and_the_app_server_are_the_engine_and_never_ended() {
    const CX_WORKER: u32 = 9;
    const CX_ADAPTER: u32 = 48;
    const CX_APP_SERVER: u32 = 58;
    const CX_FILL: u32 = 120;
    let codex = Started {
        pid: CX_ADAPTER,
        behind_helper: false,
        server_child: session_in_server_child("codex"),
    };
    let tree = |adapter_mib: u64, server_mib: u64, fill_mib: u64| {
        table(&[
            proc_(1, 0, 0, 4),
            proc_(CX_WORKER, 1, 0, 60),
            proc_(CX_ADAPTER, CX_WORKER, AGENT, adapter_mib),
            proc_(CX_APP_SERVER, CX_ADAPTER, AGENT, server_mib),
            proc_(CX_FILL, CX_APP_SERVER, AGENT, fill_mib),
        ])
    };
    let found = pick(&tree(90, 400, 6_000), codex, CX_WORKER);
    let (group, engine_kb) = ended(&found);
    assert_eq!(
        (group.head, pids(group), engine_kb),
        (CX_FILL, vec![CX_FILL], 490 * MIB),
        "the command alone, never the adapter or the app server: {found:?}"
    );
    // The app server holds the most: nothing is ended.
    let found = pick(&tree(90, 7_000, 500), codex, CX_WORKER);
    assert!(
        matches!(found.choice, Choice::Nothing { .. }),
        "the app server is part of the engine and is never ended: {found:?}"
    );
}

#[test]
fn b1050_on_opencode_the_command_below_the_server_is_ended_and_the_server_is_not() {
    let t = opencode(102, 300, &[proc_(OC_FILL, OC_SERVER, AGENT, 6_200)]);
    let found = pick(&t, OPENCODE, OC_WORKER);
    assert_eq!(
        found.engine, OC_MAIN,
        "the engine is the process the worker started"
    );
    let (group, engine_kb) = ended(&found);
    assert_eq!(
        (group.head, pids(group), group.rss_kb, engine_kb),
        (OC_FILL, vec![OC_FILL], 6_200 * MIB, 402 * MIB),
        "the fill alone, never the server; the engine's own memory is its main process and its server: {found:?}"
    );
}

#[test]
fn b1050_the_server_is_never_a_member_whatever_it_holds() {
    // The server holds the most: nothing is ended, and the largest command it names is the fill.
    let t = opencode(102, 7_000, &[proc_(OC_FILL, OC_SERVER, AGENT, 500)]);
    let found = pick(&t, OPENCODE, OC_WORKER);
    match &found.choice {
        Choice::Nothing {
            engine_kb,
            largest: Some(g),
        } => assert_eq!(
            (*engine_kb, g.head, pids(g)),
            (Some(7_102 * MIB), OC_FILL, vec![OC_FILL]),
            "{found:?}"
        ),
        other => panic!("the server holds the most, so nothing is ended: {other:?}"),
    }

    // A fill larger than both, with a process of its own: the fill and its process, never the server or the main process.
    let t = opencode(
        102,
        7_000,
        &[
            proc_(OC_FILL, OC_SERVER, AGENT, 8_000),
            proc_(105, OC_FILL, AGENT, 100),
        ],
    );
    let found = pick(&t, OPENCODE, OC_WORKER);
    let (group, _) = ended(&found);
    assert_eq!(
        (group.head, pids(group)),
        (OC_FILL, vec![OC_FILL, 105]),
        "{found:?}"
    );

    // Of two commands below the server, the one with the larger sum.
    let t = opencode(
        102,
        300,
        &[
            proc_(OC_FILL, OC_SERVER, AGENT, 2_000),
            proc_(106, OC_SERVER, AGENT, 900),
            proc_(107, 106, AGENT, 1_500),
        ],
    );
    let found = pick(&t, OPENCODE, OC_WORKER);
    let (group, _) = ended(&found);
    assert_eq!(
        (group.head, pids(group)),
        (106, vec![106, 107]),
        "{found:?}"
    );
}

#[test]
fn b1050_behind_the_identity_helper_the_server_is_the_one_child_of_the_engine() {
    let t = table(&[
        proc_(1, 0, 0, 4),
        proc_(OC_WORKER, 1, 0, 60),
        proc_(OC_HELPER, OC_WORKER, 0, 9),
        proc_(OC_MAIN, OC_HELPER, 0, 102),
        proc_(OC_SERVER, OC_MAIN, 0, 300),
        proc_(OC_FILL, OC_SERVER, 0, 6_200),
    ]);
    let started = Started {
        pid: OC_HELPER,
        behind_helper: true,
        server_child: true,
    };
    let found = pick(&t, started, OC_WORKER);
    assert_eq!(
        found.engine, OC_MAIN,
        "the engine is the helper's one child"
    );
    let (group, engine_kb) = ended(&found);
    assert_eq!(
        (group.head, pids(group), engine_kb),
        (OC_FILL, vec![OC_FILL], 402 * MIB),
        "{found:?}"
    );
}

#[test]
fn b1050_an_engine_with_no_child_or_with_two_names_no_server_and_ends_nothing() {
    // No child yet: the server has not started.
    let mut t = opencode(102, 300, &[]);
    t.remove(&OC_SERVER);
    let found = pick(&t, OPENCODE, OC_WORKER);
    assert_eq!((found.engine, found.choice), (OC_MAIN, NO_SERVER));

    // Two children: which one is the server is never guessed, however much the other holds.
    let t = opencode(
        102,
        300,
        &[
            proc_(OC_FILL, OC_SERVER, AGENT, 6_200),
            proc_(56, OC_MAIN, AGENT, 5_000),
        ],
    );
    let found = pick(&t, OPENCODE, OC_WORKER);
    assert_eq!((found.engine, found.choice), (OC_MAIN, NO_SERVER));
}

#[test]
fn b1050_a_server_that_cannot_be_read_or_is_not_the_engines_ends_nothing() {
    let fill = [proc_(OC_FILL, OC_SERVER, AGENT, 6_200)];
    let mut unread = opencode(102, 300, &fill);
    unread.get_mut(&OC_SERVER).unwrap().rss_kb = None;
    let mut other_user = opencode(102, 300, &fill);
    other_user.get_mut(&OC_SERVER).unwrap().users = Some((0, 0));
    let mut zombie = opencode(102, 300, &fill);
    zombie.get_mut(&OC_SERVER).unwrap().state = 'Z';
    let mut kernel = opencode(102, 300, &fill);
    kernel.get_mut(&OC_SERVER).unwrap().kernel = true;
    for (what, t) in [
        ("unread", unread),
        ("of another user", other_user),
        ("a zombie", zombie),
        ("a kernel thread", kernel),
    ] {
        let found = pick(&t, OPENCODE, OC_WORKER);
        assert_eq!(
            found.choice, NO_SERVER,
            "a server that is {what}: {found:?}"
        );
    }
}

#[test]
fn b1050_the_engines_own_memory_is_its_main_process_and_its_server() {
    let with_fill = |mib| opencode(102, 300, &[proc_(OC_FILL, OC_SERVER, AGENT, mib)]);
    for mib in [350, 402] {
        let found = pick(&with_fill(mib), OPENCODE, OC_WORKER);
        assert!(
            matches!(
                found.choice,
                Choice::Nothing { engine_kb: Some(kb), largest: Some(ref g) } if kb == 402 * MIB && g.head == OC_FILL
            ),
            "a fill of {mib} MiB holds no more than the engine's 402: {found:?}"
        );
    }
    let found = pick(&with_fill(403), OPENCODE, OC_WORKER);
    let (group, engine_kb) = ended(&found);
    assert_eq!((group.head, engine_kb), (OC_FILL, 402 * MIB));
}

#[test]
fn b1050_on_cline_the_engines_direct_child_is_the_command_as_before() {
    let t = cline(193, &[proc_(CL_FILL, CL_ENGINE, AGENT, 6_100)]);
    let found = pick(&t, CLINE, CL_WORKER);
    assert_eq!(found.engine, CL_ENGINE);
    let (group, engine_kb) = ended(&found);
    assert_eq!(
        (group.head, pids(group), engine_kb),
        (CL_FILL, vec![CL_FILL], 193 * MIB),
        "{found:?}"
    );

    // A command that runs in a shell of its own: the shell heads the group, and both are ended, the shell first.
    let t = cline(
        193,
        &[
            proc_(120, CL_ENGINE, AGENT, 3),
            proc_(121, 120, AGENT, 6_000),
        ],
    );
    let found = pick(&t, CLINE, CL_WORKER);
    let (group, _) = ended(&found);
    assert_eq!(
        (group.head, pids(group)),
        (120, vec![120, 121]),
        "{found:?}"
    );
}

// ---- what the worker hands over ----

fn sandbox_with_helper() -> Sandbox {
    let policy =
        Policy::for_config(&WorkerConfig::from_vars(|_| None), None).with_nobody(NobodyRoute {
            agentd_ipc: "ipc:[4026531839]".to_string(),
            agentd_user: "user:[4026531837]".to_string(),
        });
    Sandbox {
        launcher: PathBuf::from("/opt/harness/bin/agentd"),
        policy: Arc::new(policy),
        identity_helper: Some(PathBuf::from("/opt/harness/bin/ham-nobody-exec")),
    }
}

fn spec(sandbox: Option<Sandbox>) -> LaunchSpec {
    let d = common::scratch("b1050-launch");
    LaunchSpec {
        argv: vec!["/opt/harness/bin/opencode".to_string(), "acp".to_string()],
        env: BTreeMap::new(),
        cwd: d.clone(),
        path: vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        stderr_log: d.join("stderr.log"),
        run_as: None,
        sandbox,
    }
}

#[test]
fn b1050_the_launch_says_that_opencode_runs_its_session_in_a_server_child() {
    assert!(session_in_server_child("opencode"));
    // Issue 524: the process agentd starts for Codex is the Node adapter, whose one child is the Codex app server, so both Codex
    // processes are the engine's and the guard takes neither for a command.
    assert!(session_in_server_child("codex"));
    for other in ["cline", "fake-acp", "pi", ""] {
        assert!(!session_in_server_child(other), "{other:?}");
    }
    let server = Launch {
        behind_helper: false,
        server_child: true,
    };
    assert_eq!(launch_of(&spec(None), "opencode"), server);
    assert_eq!(launch_of(&spec(None), "cline"), Launch::default());
    assert_eq!(
        launch_of(&spec(Some(sandbox_with_helper())), "opencode"),
        Launch {
            behind_helper: true,
            server_child: true,
        }
    );
    assert_eq!(
        launch_of(&spec(Some(sandbox_with_helper())), "cline"),
        Launch {
            behind_helper: true,
            server_child: false,
        }
    );
}

// ---- the guard with a stand-in process table ----

#[derive(Default)]
struct World {
    table: Mutex<Table>,
    /// The available memory the next read gives, in MiB (0 until a test sets it: under the floor).
    left_mib: AtomicU64,
    signals: Mutex<Vec<u32>>,
    ended: Mutex<Vec<EndFacts>>,
    held: Mutex<Vec<HeldFacts>>,
}

struct Procs(Arc<World>);

impl Scanner for Procs {
    fn scan(&self, _started: u32) -> Option<Table> {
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
        Some(
            match pid {
                OC_SERVER => SERVER,
                OC_MAIN => "/opt/harness/bin/opencode acp",
                _ => FILL,
            }
            .to_string(),
        )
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

struct Figure(Arc<World>);

impl MemSource for Figure {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        Ok(self.0.left_mib.load(Ordering::SeqCst) * MIB)
    }
}

fn world(t: Table) -> Arc<World> {
    let w = Arc::new(World::default());
    *w.table.lock().unwrap() = t;
    w.left_mib.store(700, Ordering::SeqCst);
    w
}

fn parts(w: &Arc<World>) -> Parts {
    Parts {
        mem: Box::new(Figure(w.clone())),
        procs: Box::new(Procs(w.clone())),
        signals: Box::new(Recorded(w.clone())),
    }
}

#[test]
fn b1050_three_fills_in_one_session_are_ended_one_after_another_and_the_server_lives() {
    let w = world(opencode(102, 300, &[]));
    let mut g = Guard::new(
        Config::default(),
        parts(&w),
        Arc::new(AtomicU32::new(OC_MAIN)),
        OC_WORKER,
        Box::new(Told(w.clone())),
    )
    .server_child(true);
    for (n, fill) in [(1, 104), (2, 106), (3, 108)] {
        w.table
            .lock()
            .unwrap()
            .insert(fill, proc_(fill, OC_SERVER, AGENT, 6_200));
        w.left_mib.store(700, Ordering::SeqCst);
        assert_eq!(g.tick(), Tick::Ended, "fill {n}");
        let signals = w.signals.lock().unwrap().clone();
        assert!(
            !signals.contains(&OC_SERVER) && !signals.contains(&OC_MAIN),
            "fill {n}: the server and the engine get no signal: {signals:?}"
        );
        // The fill ends by its signal, and the memory is back.
        w.table.lock().unwrap().remove(&fill);
        w.left_mib.store(6_000, Ordering::SeqCst);
        assert_eq!(g.tick(), Tick::Calm, "fill {n}");
    }
    assert_eq!(
        *w.signals.lock().unwrap(),
        vec![104, 106, 108],
        "each fill alone"
    );
    let facts: Vec<_> = w
        .ended
        .lock()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f.count,
                f.engine_pid,
                f.engine_mib,
                f.held_mib,
                f.command.clone(),
            )
        })
        .collect();
    let said = |count: u32| (count, OC_MAIN, 402_u64, 6_200_u64, Some(FILL.to_string()));
    assert_eq!(facts, vec![said(1), said(2), said(3)]);
    assert_eq!(g.ends(), 3);
}

#[test]
fn b1050_with_no_server_named_nothing_is_ended_and_it_is_said_once_for_the_crossing() {
    let w = world(opencode(
        102,
        300,
        &[
            proc_(OC_FILL, OC_SERVER, AGENT, 6_200),
            proc_(56, OC_MAIN, AGENT, 5_000),
        ],
    ));
    let mut g = Guard::new(
        Config::default(),
        parts(&w),
        Arc::new(AtomicU32::new(OC_MAIN)),
        OC_WORKER,
        Box::new(Told(w.clone())),
    )
    .server_child(true);
    assert_eq!(g.tick(), Tick::NotEnded { said: true });
    assert_eq!(g.tick(), Tick::NotEnded { said: false });
    assert!(w.signals.lock().unwrap().is_empty());
    assert_eq!(
        *w.held.lock().unwrap(),
        vec![HeldFacts {
            left_mib: 700,
            floor_mib: Config::default().floor_mib,
            engine_pid: OC_MAIN,
            engine_mib: None,
            largest: None,
        }]
    );
}

// ---- the guard that the worker starts, with its line and its notice ----

struct Maker(Arc<World>);

impl PartsMaker for Maker {
    fn make(&self) -> Result<Parts, Unreadable> {
        Ok(parts(&self.0))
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
fn b1050_a_guard_started_for_opencode_names_the_fill_in_its_line_and_its_notice() {
    let w = world(opencode(
        102,
        300,
        &[proc_(OC_FILL, OC_SERVER, AGENT, 6_200)],
    ));
    let maker: Arc<dyn PartsMaker> = Arc::new(Maker(w.clone()));
    let rec = EventRecorder::new(RUN, "direct");
    let log = MemoryLog::new();
    let running = start_launch(
        Some(Config::default()),
        Some(&maker),
        Arc::new(AtomicU32::new(OC_MAIN)),
        Launch {
            behind_helper: false,
            server_child: true,
        },
        RunSay {
            rec: rec.clone(),
            log: log.clone(),
            secrets: SecretSet::new(Vec::new()),
            activity: agentd::acp::Activity::new(),
            run_id: RUN.to_string(),
            engine: "OpenCode".to_string(),
        },
    )
    .unwrap();
    wait_for("the guard did not end a command", || {
        !w.signals.lock().unwrap().is_empty()
    });
    running.stop();
    assert_eq!(*w.signals.lock().unwrap(), vec![OC_FILL], "the fill alone");
    let lines = log.lines();
    let line = lines
        .iter()
        .find(|l| l.starts_with("direct turn memory guard ended n=1 "))
        .unwrap_or_else(|| panic!("no line of the end: {lines:?}"));
    assert!(
        line.ends_with(&format!(
            " engine_pid={OC_MAIN} engine_mib=402 pids={OC_FILL}:pidfd command={FILL}"
        )),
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
    let detail = notices[0]["detail"].as_str().unwrap();
    assert!(
        detail.contains("python3 memgrow.py") && !detail.contains("opencode serve"),
        "the notice names the fill, not the engine's server: {detail}"
    );
}

// ---- a made-up /proc folder ----

/// Writes one process folder of a made-up `/proc`: `stat`, `status` of the user `uid` and `cmdline`.
fn write_proc(root: &Path, pid: u32, ppid: u32, uid: u32, rss_mib: u64, argv: &[&str]) {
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
            "Name:\tmade up\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\nVmRSS:\t{:>8} kB\n",
            rss_mib * MIB
        ),
    )
    .unwrap();
    let mut cmdline = Vec::new();
    for arg in argv {
        cmdline.extend_from_slice(arg.as_bytes());
        cmdline.push(0);
    }
    std::fs::write(dir.join("cmdline"), cmdline).unwrap();
}

#[test]
fn b1050_a_look_at_a_proc_folder_of_opencode_ends_the_fill_and_never_the_server() {
    let root = common::scratch("b1050proc");
    write_proc(&root, 1, 0, 0, 4, &["/opt/harness/bin/agentd", "serve"]);
    write_proc(
        &root,
        OC_WORKER,
        1,
        0,
        60,
        &["/opt/harness/bin/agentd", "serve", "--behind-first-process"],
    );
    write_proc(
        &root,
        OC_MAIN,
        OC_WORKER,
        AGENT,
        102,
        &["/opt/harness/bin/opencode", "acp"],
    );
    write_proc(
        &root,
        OC_SERVER,
        OC_MAIN,
        AGENT,
        300,
        &[
            "/opt/harness/bin/opencode",
            "serve",
            "--stdio",
            "--port",
            "0",
        ],
    );
    write_proc(
        &root,
        OC_FILL,
        OC_SERVER,
        AGENT,
        6_200,
        &["python3", "memgrow.py", "--grow", "--rate-mb-s", "80"],
    );
    let fs = ProcFs::at(root.clone());
    let t = fs.scan(OC_MAIN).unwrap();
    // TRIGGER PRESENT: read without the launch's word, this tree makes the server the command, as the session machine did.
    let unaware = look(
        &t,
        Started {
            server_child: false,
            ..OPENCODE
        },
        OC_WORKER,
        &|pid| fs.own_program(pid),
        &|pid| fs.unstarted(pid),
    );
    assert_eq!(
        ended(&unaware).0.head,
        OC_SERVER,
        "TRIGGER PRESENT is not shown: {unaware:?}"
    );
    let found = look(
        &t,
        OPENCODE,
        OC_WORKER,
        &|pid| fs.own_program(pid),
        &|pid| fs.unstarted(pid),
    );
    let (group, engine_kb) = ended(&found);
    assert_eq!(
        (group.head, pids(group), engine_kb),
        (OC_FILL, vec![OC_FILL], 402 * MIB),
        "{found:?}"
    );
    assert_eq!(fs.command(group.head).as_deref(), Some(FILL));

    // The guard on that folder: it signals the fill alone and names it.
    let heard = Arc::new(World::default());
    let mut g = Guard::new(
        Config::default(),
        Parts {
            mem: Box::new(Figure(heard.clone())),
            procs: Box::new(fs),
            signals: Box::new(Recorded(heard.clone())),
        },
        Arc::new(AtomicU32::new(OC_MAIN)),
        OC_WORKER,
        Box::new(Told(heard.clone())),
    )
    .server_child(true);
    assert_eq!(g.tick(), Tick::Ended);
    assert_eq!(*heard.signals.lock().unwrap(), vec![OC_FILL]);
    let facts = heard.ended.lock().unwrap()[0].clone();
    assert_eq!(
        (
            facts.engine_pid,
            facts.engine_mib,
            facts.held_mib,
            facts.command.as_deref()
        ),
        (OC_MAIN, 402, 6_200, Some(FILL))
    );
}

// ---- small real processes ----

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

/// A made-up OpenCode: a script (the engine's main process) that starts a server script as its one child; the server starts two
/// commands, one that holds about 16 MiB in a shell variable and a small one, each with a child that waits. Each script is a file,
/// so no command line holds more than `bash <file>`.
fn start_opencode(dir: &Path) -> Family {
    let fill = dir.join("fill.sh");
    let small = dir.join("lint.sh");
    let server = dir.join("server.sh");
    let main = dir.join("acp.sh");
    std::fs::write(&fill, "printf -v held '%16000000s' ''\nsleep 600 &\nwait\n").unwrap();
    std::fs::write(&small, "sleep 600 &\nwait\n").unwrap();
    std::fs::write(
        &server,
        format!(
            "bash {} &\nbash {} &\nwait\n",
            fill.display(),
            small.display()
        ),
    )
    .unwrap();
    std::fs::write(&main, format!("bash {} &\nwait\n", server.display())).unwrap();
    let child = Command::new("bash")
        .arg(&main)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    Family(child)
}

/// The server, the fill and the small command, once the server is the main process's one child, both commands stand with their
/// children and the fill holds its memory.
fn wait_for_the_tree(fs: &ProcFs, main: u32) -> (u32, u32, u32) {
    let deadline = Instant::now() + WAIT;
    loop {
        let t = fs.scan(main).unwrap();
        let children =
            |of: u32| -> Vec<u32> { t.values().filter(|p| p.ppid == of).map(|p| p.pid).collect() };
        let below_main = children(main);
        if below_main.len() == 1 {
            let server = below_main[0];
            let heads = children(server);
            let find = |name: &str| {
                heads
                    .iter()
                    .copied()
                    .find(|pid| fs.command(*pid).is_some_and(|c| c.ends_with(name)))
            };
            if let (Some(fill), Some(small)) = (find("fill.sh"), find("lint.sh")) {
                let held = t[&fill].rss_kb.unwrap_or(0);
                if children(fill).len() == 1 && children(small).len() == 1 && held > 12 * MIB {
                    return (server, fill, small);
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "the made-up engine did not come up: {below_main:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn gone(fs: &ProcFs, pid: u32) -> bool {
    fs.scan(0)
        .is_some_and(|t| t.get(&pid).is_none_or(|p| p.state == 'Z' || p.state == 'X'))
}

#[test]
fn b1050_with_real_processes_the_command_below_the_server_is_ended_and_the_server_lives() {
    let dir = common::scratch("b1050real");
    let family = start_opencode(&dir);
    let main = family.0.id();
    let worker = std::process::id();
    let fs = ProcFs::default();
    let (server, fill, small) = wait_for_the_tree(&fs, main);
    let t = fs.scan(main).unwrap();
    // TRIGGER PRESENT: read without the launch's word, the server heads the largest command, as on the session machine.
    assert!(
        matches!(choose(&t, main, worker), Choice::End { ref group, .. } if group.head == server),
        "TRIGGER PRESENT is not shown: {:?}",
        choose(&t, main, worker)
    );
    let first_child = |of: u32| t.values().find(|p| p.ppid == of).map(|p| p.pid).unwrap();
    let fill_child = first_child(fill);
    let small_child = first_child(small);

    let heard = Arc::new(World::default());
    let mut g = Guard::new(
        Config::default(),
        Parts {
            mem: Box::new(Figure(heard.clone())),
            procs: Box::new(ProcFs::default()),
            signals: Box::new(KernelSignals::default()),
        },
        Arc::new(AtomicU32::new(main)),
        worker,
        Box::new(Told(heard.clone())),
    )
    .server_child(true);
    assert_eq!(g.tick(), Tick::Ended);
    let facts = heard.ended.lock().unwrap()[0].clone();
    let signalled: Vec<u32> = facts.processes.iter().map(|(pid, _)| *pid).collect();
    assert_eq!(
        signalled,
        vec![fill, fill_child],
        "the fill and its child, the fill first: {facts:?}"
    );
    assert!(
        facts
            .command
            .as_deref()
            .is_some_and(|c| c.ends_with("fill.sh")),
        "{facts:?}"
    );
    let deadline = Instant::now() + WAIT;
    while !(gone(&fs, fill) && gone(&fs, fill_child)) {
        assert!(Instant::now() < deadline, "the fill did not end");
        std::thread::sleep(Duration::from_millis(20));
    }
    for (what, pid) in [
        ("the engine", main),
        ("its server", server),
        ("the small command", small),
        ("its child", small_child),
    ] {
        assert!(!gone(&fs, pid), "{what} ({pid}) was ended");
    }
    drop(family);
}
