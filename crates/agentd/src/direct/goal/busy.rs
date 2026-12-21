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
use std::collections::{BTreeMap, BTreeSet};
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
    /// agentd's waited CPU (`cutime + cstime`) at the previous reading: what the base leg's counter reads its reaped steps from.
    agentd_waited: u64,
    /// The engine's own processes at the previous reading; `None` before the first and after a reading that could not name them.
    engine: Option<Vec<Own>>,
    /// Issue 590: the base leg's processes at the previous reading, by `(pid, start)` ([`LegProc`], [`LegCpu`]).
    leg: BTreeMap<(u32, u64), LegProc>,
    /// Issue 590: the processes of the leg that are gone and that no waited CPU held yet ([`LegCpu::unreaped`]).
    unreaped: BTreeMap<(u32, u64), (LegProc, u32)>,
    /// What has been used since the first reading.
    used: u64,
}

/// Issue 590: one process of the base leg at a reading: its parent, its own CPU and the CPU of the children it waited for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LegProc {
    ppid: u32,
    ticks: u64,
    waited: u64,
}

impl LegProc {
    /// Its whole CPU: its own and that of the children it waited for.
    fn life(&self) -> u64 {
        self.ticks.saturating_add(self.waited)
    }
}

/// Issue 590: the base leg's own counter between two readings. A live process of the leg counts what its whole CPU (its own and that of
/// the children it waited for) grew by. A process of the leg that is gone since the last reading was counted up to its last reading; when
/// a process that is still there (agentd, or a live process of the leg) waited for it, the waiter's waited CPU now holds its whole life,
/// and what the counter had of it is counted again there, so it is taken off once ([`LegCpu::reaped`]).
///
/// Which gone processes were waited for is read from the waiters' growth. Below each waiter the gone processes are taken parents first
/// (a gone process below a gone parent only when that parent was taken), each while the growth of the waiter's waited CPU still holds
/// what the last reading had of it. A process that is gone from the leg's set but still in the process table with the same start (a
/// zombie its parent has not reaped yet, or a process the set forgot when the leg killed it) is in no waited CPU: it is never taken while
/// it is there, and it is kept ([`LegCpu::unreaped`]) for the reading of its reap. A step (agentd's own child) that is gone while
/// agentd's waited CPU does not hold it is kept the same way, for at most [`UNREAPED_READINGS`] readings.
///
/// agentd is no subreaper: a process whose parent died first is handed to process 1 and reaped there, in no waited CPU of the leg or of
/// agentd (the case of a step killed at its limit, whose children die after it). The growth of a waiter's waited CPU also holds what the
/// processes it reaped used since the last reading, and agentd's git, so such an orphan whose last reading fits in what is left of that
/// growth is taken off too. That is the design's bound: a process taken off that nobody waited for makes one interval read busier, by at
/// most its last life, and the next reading no longer holds it. With no such orphan in the descent, the waited descendants of a reaped
/// step are taken off and none of the CPU of the engine's commands in that interval is hidden, but a step that has exited and is not
/// reaped yet, or a waited descendant left out, carries its own gone waited descendants, whose CPU is counted again at the reap. An orphan
/// taken first can use the room a waited descendant needed, which is then counted again with its gone waited descendants: that interval
/// hides at most that subtree less the orphan's last life, which is capped by the dead step's growth plus agentd's own git CPU since the last reading.
/// Processes too short to be found by the leg's look are in their parent's waited CPU and are counted with it.
#[derive(Debug, Default)]
struct LegCpu {
    /// What the live processes of the leg used since the last reading.
    grown: u64,
    /// What the last reading had of the processes that are gone and that agentd or a live process of the leg waited for.
    reaped: u64,
    /// The processes that are gone from the leg's look and that no waited CPU holds yet (a step agentd has not reaped, a zombie below a live
    /// step), by `(pid, start)`: their last reading and the readings they have been kept.
    unreaped: BTreeMap<(u32, u64), (LegProc, u32)>,
}

/// How many readings a process that is not reaped yet is kept for ([`LegCpu::unreaped`]): the runtime reaps an exited child soon,
/// so a few readings are enough; one that is still not held then is no longer taken off.
const UNREAPED_READINGS: u32 = 4;

impl LegCpu {
    /// The counter from the leg's processes `then` (the last reading) and `now`; `agentd` is agentd's pid, `agentd_waited` what agentd's
    /// waited CPU grew by since the last reading, `unreaped` the processes an earlier reading kept ([`LegCpu::unreaped`]), and `not_reaped`
    /// the gone processes that are still in the process table with the same start (a zombie, or a process the leg's set forgot when it
    /// killed it).
    fn between(
        then: &BTreeMap<(u32, u64), LegProc>,
        now: &BTreeMap<(u32, u64), LegProc>,
        agentd: u32,
        agentd_waited: u64,
        unreaped: &BTreeMap<(u32, u64), (LegProc, u32)>,
        not_reaped: &BTreeSet<(u32, u64)>,
    ) -> Self {
        let mut out = Self::default();
        for (key, p) in now {
            let before = then.get(key).map_or(0, LegProc::life);
            out.grown = out.grown.saturating_add(p.life().saturating_sub(before));
        }
        // The processes an earlier reading kept are gone processes of this interval too.
        let mut gone: BTreeMap<(u32, u64), LegProc> = then
            .iter()
            .filter(|(key, _)| !now.contains_key(key))
            .map(|(key, p)| (*key, *p))
            .collect();
        let mut kept_for: BTreeMap<(u32, u64), u32> = BTreeMap::new();
        for (key, (p, n)) in unreaped {
            if !now.contains_key(key) && !gone.contains_key(key) {
                gone.insert(*key, *p);
                kept_for.insert(*key, *n);
            }
        }
        // The gone processes by their parent at the last reading.
        let mut gone_below: BTreeMap<u32, Vec<(u32, u64)>> = BTreeMap::new();
        for (key, p) in &gone {
            gone_below.entry(p.ppid).or_default().push(*key);
        }
        let below = |pid: u32| gone_below.get(&pid).into_iter().flatten().copied();
        // A process not reaped yet is kept for a later reading, a few readings at most.
        let keep = |out: &mut Self, key: (u32, u64)| {
            let n = kept_for.get(&key).copied().unwrap_or(0) + 1;
            if n <= UNREAPED_READINGS {
                out.unreaped.insert(key, (gone[&key], n));
            }
        };
        // The waiters: agentd, and each live process of the leg that was there at the last reading, with what its waited CPU grew by.
        let waiters =
            std::iter::once((agentd, agentd_waited)).chain(now.iter().filter_map(|(key, p)| {
                let t = then.get(key)?;
                Some((key.0, p.waited.saturating_sub(t.waited)))
            }));
        for (waiter, mut room) in waiters {
            // Parents first: below the waiter, each gone process while the growth holds its last reading, and then the ones below it.
            let mut queue: std::collections::VecDeque<(u32, u64)> = below(waiter).collect();
            while let Some(key) = queue.pop_front() {
                if not_reaped.contains(&key) {
                    keep(&mut out, key);
                    continue;
                }
                let life = gone[&key].life();
                if room < life {
                    // A step that agentd has not reaped yet is kept for a later reading.
                    if waiter == agentd {
                        keep(&mut out, key);
                    }
                    continue;
                }
                room -= life;
                out.reaped = out.reaped.saturating_add(life);
                queue.extend(below(key.0));
            }
        }
        out
    }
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
    /// Issue 590: the processes of the report's base leg, whose CPU is no work of the session ([`with_base_leg`](Self::with_base_leg)).
    base_leg: crate::direct::report::base::LegPids,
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
            base_leg: crate::direct::report::base::LegPids::global(),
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

    /// Issue 590: the probe takes the CPU of the processes of `leg` off the session's, as it takes the engine's: the base leg of the
    /// clean-checkout test report runs while the engine works, and a stalled engine beside it is still stalled. By default the set of every
    /// base leg of this agentd ([`LegPids::global`](crate::direct::report::base::LegPids::global)); a test names its own.
    pub fn with_base_leg(mut self, leg: crate::direct::report::base::LegPids) -> Self {
        self.base_leg = leg;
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
        let agentd_waited = agentd.waited;
        let agentd = agentd.ticks.saturating_add(agentd.waited);
        let engine = self.engine_own(self.engine.load(Ordering::SeqCst));
        // Issue 590: the base leg's processes (by pid and start, so a reused pid is another) go through a counter of their own.
        let leg = self.leg_now();
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let not_reaped = self.still_there(g.leg.keys().chain(g.unreaped.keys()), &leg);
        let leg_cpu = LegCpu::between(
            &g.leg,
            &leg,
            self.agentd,
            agentd_waited.saturating_sub(g.agentd_waited),
            &g.unreaped,
            &not_reaped,
        );
        g.leg = leg;
        g.unreaped = leg_cpu.unreaped.clone();
        g.agentd_waited = agentd_waited;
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
        // A step agentd reaped in this interval is in agentd's waited CPU with its whole life; what the leg's counter had of it at the last
        // reading was taken off then, so it comes off agentd's delta here, and agentd's delta plus the leg's growth is counted once.
        let by_agentd_and_leg = agentd
            .saturating_sub(g.agentd)
            .saturating_add(leg_cpu.grown)
            .saturating_sub(leg_cpu.reaped);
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
            .saturating_add(gained.saturating_sub(by_agentd_and_leg.saturating_add(by_engine)));
        g.total = Some(total);
        g.agentd = agentd;
        g.engine = Some(engine);
        Some(g.used)
    }
}

impl ProcBusy {
    /// Issue 590: of the processes `keys` of the leg that are not in `now`, the ones still in the process table with the same start: a
    /// zombie (it has exited and its parent has not reaped it yet) or a process the leg's set forgot when it killed it and that has not died
    /// yet. No waited CPU holds them.
    fn still_there<'a>(
        &self,
        keys: impl Iterator<Item = &'a (u32, u64)>,
        now: &BTreeMap<(u32, u64), LegProc>,
    ) -> BTreeSet<(u32, u64)> {
        keys.filter(|key| !now.contains_key(key))
            .filter(|(pid, start)| {
                std::fs::read(self.root.join(pid.to_string()).join("stat"))
                    .ok()
                    .and_then(parse_stat)
                    .is_some_and(|s| s.start == *start)
            })
            .copied()
            .collect()
    }

    /// Issue 590: the live processes of the base leg at this reading, by `(pid, start)`: their parent, their own CPU and that of the
    /// children they waited for.
    fn leg_now(&self) -> BTreeMap<(u32, u64), LegProc> {
        let mut out = BTreeMap::new();
        for (pid, start) in self.base_leg.snapshot() {
            if let Some(stat) = std::fs::read(self.root.join(pid.to_string()).join("stat"))
                .ok()
                .and_then(parse_stat)
                .filter(|s| s.start == start && s.state != 'Z' && s.state != 'X')
            {
                out.insert(
                    (pid, start),
                    LegProc {
                        ppid: stat.ppid,
                        ticks: stat.ticks,
                        waited: stat.waited,
                    },
                );
            }
        }
        out
    }
}
