//! The CPU of the session outside agentd and the engine.
//!
//! The brake inside a round ([`watch`](crate::direct::goal::watch)) ends a run that makes tool calls and changes no file. A run that waits for a
//! cold build of tens of minutes on two vCPUs with `sleep 60; tail build.log` looks like that, and such a run can be ended
//! that way. The evidence of a running command ([`command`](crate::direct::goal::command)) watches the processes of the engine's user by session
//! and age; this is the second signal and needs none of that: how much CPU the machine used that is neither agentd's nor the engine's own.
//!
//! The reading is a counter of clock ticks (100 a second, the unit of `/proc`) that only goes up, so the watch can take the CPU used over any
//! stretch from two readings. It is the busy time of the machine, `user + nice + system` of the first line of `/proc/stat`, less what agentd's
//! own process, the children it waited for (git) and the engine's own processes used (`utime + stime` of `/proc/<pid>/stat`, and `cutime + cstime`
//! for agentd). What the engine runs for the model (a build, a test run,
//! a package install, `rg`) is a process of its own and stays in the count, and so does any other process the engine starts. The idle, iowait,
//! irq and steal times never count. Only the machine's total is read, so no CPU is counted twice.
//!
//! The engine's own processes are named from the launch, as the reap after a cancel and the memory guard name them:
//! the process the worker started; behind the identity helper (the nobody route) the helper's one child, which is the engine; and for an engine
//! that runs its session in a server it starts as its one child, that server, below which its commands run. What these processes
//! waited for is not taken off: those are the engine's commands. A launch with neither reads no process list. When a child the launch names
//! is not there or is not one (no child, or more than one), the reading is unknown (`None`): which process is the engine is never guessed,
//! and the next reading that names them all is a new origin. The watch keeps the readings it had before the gap, so the gap counts as
//! no command work.
//!
//! The engine's process id comes from the driver control ([`DriverCtl::engine_pid_cell`](crate::direct::hooks::DriverCtl)): the engine is started
//! again for a fresh session, and the pid changes with it. A restarted engine's ticks are taken off from its first reading on, at most what the machine
//! used in that interval.

use crate::direct::goal::command::parse_stat;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// Who reads the CPU of the session. The real one is [`ProcBusy`]; a test names its own.
pub trait BusyProbe: Send + Sync + std::fmt::Debug {
    /// The CPU the session used outside agentd and the engine, as a counter of clock ticks that never goes down; its first value is 0 (the
    /// origin), so the counter shows what was used since the first reading. `None` when `/proc` could not be read: no evidence.
    fn read(&self) -> Option<u64>;
}

/// `user + nice + system` of the first line of the text of `/proc/stat` (`cpu  100 5 50 1000 ...`). `None` for a text that does not start with
/// that line or whose numbers do not parse.
pub fn busy_ticks(stat: &str) -> Option<u64> {
    let mut fields = stat.lines().next()?.strip_prefix("cpu")?.split_whitespace();
    let mut next = || fields.next()?.parse::<u64>().ok();
    let (user, nice, system) = (next()?, next()?, next()?);
    Some(user.saturating_add(nice).saturating_add(system))
}

/// A process: its pid, its start time and what it has used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Own {
    pid: u32,
    start: u64,
    ticks: u64,
    /// The CPU of the children the process has waited for.
    waited: u64,
}

#[derive(Debug, Default)]
struct State {
    /// The totals at the previous reading; `None` before the first.
    total: Option<u64>,
    agentd: u64,
    /// The engine's own processes at the previous reading; `None` before the first and after a reading that could not name them.
    engine: Option<Vec<Own>>,
    /// What has been used since the first reading.
    used: u64,
}

/// What the worker knows of its launch of the engine, from the launch and never from the process table: which processes
/// beside the one it started are the engine's own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BusyLaunch {
    /// The identity helper stands in front of the engine (`crate::engine::sandbox_starts_behind_helper`, the fact the reap after a cancel
    /// reads): the process the worker started is the helper, and the engine is its one child.
    pub behind_helper: bool,
    /// The engine runs its session in a server it starts as its one child (`crate::engine::session_in_server_child`); the engine's commands
    /// run below that server.
    pub server_child: bool,
}

impl BusyLaunch {
    /// The words of the worker's log line for these facts: empty for a launch with neither.
    pub fn words(&self) -> &'static str {
        match (self.behind_helper, self.server_child) {
            (false, false) => "",
            (true, false) => " (the engine is the identity helper's one child)",
            (false, true) => " (and the server the engine runs its session in)",
            (true, true) => {
                " (the engine is the identity helper's one child, and the server it runs its session in)"
            }
        }
    }

    /// The launch facts of a run whose sandbox is `sandbox` and whose engine profile is `engine`.
    pub fn of_run(sandbox: Option<&crate::sandbox::Sandbox>, engine: &str) -> Self {
        Self {
            behind_helper: crate::engine::sandbox_starts_behind_helper(sandbox),
            server_child: crate::engine::session_in_server_child(engine),
        }
    }
}

/// The real probe, over a `/proc` tree (the real one in the product, a written one in a test).
#[derive(Debug)]
pub struct ProcBusy {
    root: PathBuf,
    agentd: u32,
    engine: Arc<AtomicU32>,
    launch: BusyLaunch,
    state: Mutex<State>,
}

impl ProcBusy {
    /// `agentd` is agentd's own process id; `engine` holds the engine's (0: there is none), see the driver control.
    pub fn new(root: PathBuf, agentd: u32, engine: Arc<AtomicU32>) -> Self {
        Self {
            root,
            agentd,
            engine,
            launch: BusyLaunch::default(),
            state: Mutex::new(State::default()),
        }
    }

    /// The probe of a run: as [`new`](Self::new), with the launch facts of its sandbox and engine profile ([`BusyLaunch::of_run`]).
    pub fn for_run(
        root: PathBuf,
        agentd: u32,
        engine: Arc<AtomicU32>,
        sandbox: Option<&crate::sandbox::Sandbox>,
        profile: &str,
    ) -> Self {
        Self::new(root, agentd, engine).with_launch(BusyLaunch::of_run(sandbox, profile))
    }

    /// The probe with these launch facts.
    pub fn with_launch(mut self, launch: BusyLaunch) -> Self {
        self.launch = launch;
        self
    }

    /// The launch facts the probe reads by.
    pub fn launch(&self) -> BusyLaunch {
        self.launch
    }

    /// The engine's own processes at this reading ([`BusyLaunch`]): empty while the worker has started none, or when the process it started is
    /// not in the table (it counts as none); `None` when the launch names a child that this reading does not find as exactly one process, or
    /// the table cannot be listed.
    fn engine_own(&self, started: u32) -> Option<Vec<Own>> {
        if started == 0 {
            return Some(Vec::new());
        }
        let Some(first) = self.own(started) else {
            return Some(Vec::new());
        };
        if !self.launch.behind_helper && !self.launch.server_child {
            return Some(vec![first]);
        }
        let parents = self.parents()?;
        let mut own = vec![first];
        let engine = if self.launch.behind_helper {
            let engine = one_child(&parents, started)?;
            own.push(self.own(engine)?);
            engine
        } else {
            started
        };
        if self.launch.server_child {
            let server = one_child(&parents, engine)?;
            own.push(self.own(server)?);
        }
        Some(own)
    }

    /// Every process of the table with its parent: `(pid, ppid)`. A process that ended while the table was read is left out; `None` when the
    /// table cannot be listed.
    fn parents(&self) -> Option<Vec<(u32, u32)>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&self.root).ok()?.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            if let Some(stat) = std::fs::read(entry.path().join("stat"))
                .ok()
                .and_then(parse_stat)
            {
                out.push((pid, stat.ppid));
            }
        }
        Some(out)
    }

    fn own(&self, pid: u32) -> Option<Own> {
        let stat = parse_stat(std::fs::read(self.root.join(pid.to_string()).join("stat")).ok()?)?;
        Some(Own {
            pid,
            start: stat.start,
            ticks: stat.ticks,
            waited: stat.waited,
        })
    }
}

/// The one process of `table` whose parent is `parent`; `None` when it has none or more than one.
fn one_child(table: &[(u32, u32)], parent: u32) -> Option<u32> {
    let mut children = table
        .iter()
        .filter(|(pid, ppid)| *ppid == parent && *pid != parent);
    match (children.next(), children.next()) {
        (Some((only, _)), None) => Some(*only),
        _ => None,
    }
}

impl BusyProbe for ProcBusy {
    fn read(&self) -> Option<u64> {
        let total = busy_ticks(&std::fs::read_to_string(self.root.join("stat")).ok()?)?;
        // agentd's own CPU must be known: without it the count could not be told from agentd's work.
        // What agentd used itself and in the processes it started and waited for (git, for the snapshots and the fingerprint of the tree).
        let agentd = self.own(self.agentd)?;
        let agentd = agentd.ticks.saturating_add(agentd.waited);
        let engine = self.engine_own(self.engine.load(Ordering::SeqCst));
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let Some(engine) = engine else {
            // The engine's own processes are not named at this reading: no reading, and the next one that names them is a new origin.
            g.total = Some(total);
            g.agentd = agentd;
            g.engine = None;
            return None;
        };
        let (Some(before), Some(then)) = (g.total, g.engine.as_ref()) else {
            g.total = Some(total);
            g.agentd = agentd;
            g.engine = Some(engine);
            return Some(g.used);
        };
        let gained = total.saturating_sub(before);
        let by_agentd = agentd.saturating_sub(g.agentd);
        let by_engine = engine
            .iter()
            .map(|now| {
                match then
                    .iter()
                    .find(|t| t.pid == now.pid && t.start == now.start)
                {
                    Some(t) => now.ticks.saturating_sub(t.ticks),
                    // a process that is new since the previous reading has used everything it has used so far in this interval, at most
                    None => now.ticks,
                }
            })
            .fold(0u64, u64::saturating_add);
        g.used = g
            .used
            .saturating_add(gained.saturating_sub(by_agentd.saturating_add(by_engine)));
        g.total = Some(total);
        g.agentd = agentd;
        g.engine = Some(engine);
        Some(g.used)
    }
}
