//! The memory guard of the worker.
//!
//! A command of the engine that uses up the memory of the session's machine takes the session with it: the machine stops answering,
//! and the run loses what it wrote after its newest saved copy. The guard is a thread of the worker of its own, apart from the task
//! that saves the copies and from the engine's input and output:
//!
//! - **The read.** Every interval it reads `MemAvailable` of `/proc/meminfo` once, through a handle it opened at its start and from
//!   the start of the file. At or above the floor it does nothing else: it looks at no process, takes no lock of another thread,
//!   writes no event and no log line, and allocates nothing.
//! - **Under the floor** it looks once at the processes ([`crate::direct::memory_procs`]) and ends the command of the engine that
//!   holds the most resident memory, only when that command holds more than the engine itself. It never ends the engine, the
//!   worker, process 1 or anything that is not below the engine. When no command qualifies it ends nothing and says so once for
//!   that crossing. Where the launch put the identity helper in front of the engine, the worker tells the guard so
//!   ([`Guard::behind_helper`]): the engine is then the helper's one child, and a read at which the helper has no child or more
//!   than one ends nothing. Where the engine runs its session in a server it starts as its one child
//!   (`crate::engine::session_in_server_child` names such an engine),
//!   the worker tells the guard that too ([`Guard::server_child`]): the server is part of the engine and is never ended, the
//!   commands are the server's children, and a read at which the engine has no child or more than one ends nothing. A process
//!   below the engine that runs the worker's own program (the engine's credentials program) is
//!   never signalled and heads no group that is ended. A direct child of the engine that has started no program of its own yet
//!   is no command: it heads no group at that read, and the other commands are judged at the same read.
//! - **After an end** it ends nothing more while a process it signalled is still there. When they are gone, a read at or above the
//!   floor closes the crossing; a read still under the floor lets the look of that read decide again. Every end is said with the
//!   count of the ends of this session. No count ends a run.
//! - **What it says** ([`crate::direct::memory_words`]): one event and one log line for each end, one of each when it ends nothing,
//!   one of each when the figure cannot be read (the guard is then off for the session and the session goes on).
//!
//! The defaults and what they rest on (the measurement of 2026-12-01 on a session machine of 8,016 MiB):
//!
//! - [`DEFAULT_INTERVAL_MS`], 100 ms: the interval at which the guard of the measurement acted; no other interval acted there.
//! - [`DEFAULT_FLOOR_MIB`], 1,024 MiB of available memory: the smallest floor the measurement ran that lies above 522 MiB, which is
//!   the largest average fall of one interval at the fastest measured fill (452 MiB) plus the lowest figure at which an end still
//!   saved the session (70 MiB). It saved at 80 and 400 MiB a second and at the fastest fill.
//!
//! Left out on purpose: a change of the kernel's out-of-memory score (nothing in the measurement tests its effect), a control group
//! (the group file system of a session's machine is read-only), an interval that changes with the figure (a larger mechanism that
//! no run measured), a stop of the run after a count of ends (no measurement supports a count), a restart of the engine (the engine
//! sees its command end and goes on) and a lock of the guard's own memory (the limit of a session's machine is 8 MiB).

use crate::direct::memory_procs::{Choice, Ended, Group, Look, Scanner, Signals, Started, look};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::Duration;

/// The floor of available memory in MiB under which the guard acts (the module's head names its source): the protocol's one
/// definition, which `ham` and control-api use too.
pub const DEFAULT_FLOOR_MIB: u32 = harness_protocol::direct::DEFAULT_MEMORY_GUARD_FLOOR_MIB;
/// The milliseconds between two reads of the available memory (the module's head names its source): the protocol's one definition.
pub const DEFAULT_INTERVAL_MS: u32 = harness_protocol::direct::DEFAULT_MEMORY_GUARD_INTERVAL_MS;

/// The bytes one read of `/proc/meminfo` takes. `MemAvailable` is the third line of the file; the whole file is under 2,000 bytes.
pub const MEMINFO_BYTES: usize = 4096;

/// Why the available memory could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unreadable {
    /// The file could not be opened or read: the kind of the error.
    File(String),
    /// The file has no `MemAvailable` line the guard can read.
    NoFigure,
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unreadable::File(kind) => write!(f, "the file could not be read ({kind})"),
            Unreadable::NoFigure => f.write_str("the file has no MemAvailable line in kB"),
        }
    }
}

/// `MemAvailable` in kB from the bytes of `/proc/meminfo`: the line that starts `MemAvailable:`, any run of spaces or tabs, a whole
/// number, then `kB` or nothing before the end of the line. `None` for a file without the line, for a number that does not parse,
/// for another unit and for a line that the read cut (no line end, when `whole` says that the file went on).
pub fn parse_available_kb(bytes: &[u8], whole: bool) -> Option<u64> {
    const NAME: &[u8] = b"MemAvailable:";
    let mut rest = bytes;
    loop {
        let (line, ended, next) = match rest.iter().position(|b| *b == b'\n') {
            Some(i) => (&rest[..i], true, &rest[i + 1..]),
            None => (rest, false, &rest[rest.len()..]),
        };
        if let Some(value) = line.strip_prefix(NAME) {
            if !ended && !whole {
                return None;
            }
            let text = std::str::from_utf8(value).ok()?;
            let mut fields = text.split_ascii_whitespace();
            let kb: u64 = fields.next()?.parse().ok()?;
            return match (fields.next(), fields.next()) {
                (None, _) | (Some("kB"), None) => Some(kb),
                _ => None,
            };
        }
        if !ended {
            return None;
        }
        rest = next;
    }
}

/// Where the guard reads the available memory. The product's is [`Meminfo`]; a test gives scripted figures and counts the reads.
pub trait MemSource: Send {
    /// The available memory of the machine in kB.
    fn available_kb(&mut self) -> Result<u64, Unreadable>;
}

/// `/proc/meminfo`, opened once and read from its start each time into a buffer of its own.
#[derive(Debug)]
pub struct Meminfo {
    file: std::fs::File,
    buf: [u8; MEMINFO_BYTES],
}

impl Meminfo {
    pub fn open(path: &Path) -> Result<Self, Unreadable> {
        let file = std::fs::File::open(path).map_err(|e| Unreadable::File(e.kind().to_string()))?;
        Ok(Self {
            file,
            buf: [0; MEMINFO_BYTES],
        })
    }
}

impl MemSource for Meminfo {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        let n = self
            .file
            .read_at(&mut self.buf, 0)
            .map_err(|e| Unreadable::File(e.kind().to_string()))?;
        parse_available_kb(&self.buf[..n], n < MEMINFO_BYTES).ok_or(Unreadable::NoFigure)
    }
}

/// The floor and the interval of one session's guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub floor_mib: u32,
    pub interval: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            floor_mib: DEFAULT_FLOOR_MIB,
            interval: Duration::from_millis(u64::from(DEFAULT_INTERVAL_MS)),
        }
    }
}

/// The facts of one end, for the event and the log line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndFacts {
    /// The available memory the read gave, in MiB.
    pub left_mib: u64,
    pub floor_mib: u32,
    /// The command line of the ended command as the look read it (not redacted, not cut); `None` when it could not be read.
    pub command: Option<String>,
    /// The resident memory of the ended group, in MiB.
    pub held_mib: u64,
    /// The engine's own resident memory, in MiB: its main process's, with its server's where the engine runs one.
    pub engine_mib: u64,
    pub engine_pid: u32,
    /// Every process of the group, in the order of the signals, with what came of each.
    pub processes: Vec<(u32, Ended)>,
    /// The count of ends of this session, this one included.
    pub count: u32,
}

/// The facts of a crossing at which nothing was ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldFacts {
    pub left_mib: u64,
    pub floor_mib: u32,
    pub engine_pid: u32,
    /// The engine's own resident memory in MiB (its main process's, with its server's where the engine runs one); `None` when
    /// there is no engine process, it could not be read, or the engine's server is not named at this read.
    pub engine_mib: Option<u64>,
    /// The largest command below the engine: its pid and its resident memory in MiB.
    pub largest: Option<(u32, u64)>,
}

/// Where the guard says what it did. The product's is [`crate::direct::memory_words::RunSay`].
pub trait Say: Send {
    fn ended(&mut self, facts: &EndFacts);
    fn not_ended(&mut self, facts: &HeldFacts);
    fn off(&mut self, why: &Unreadable);
}

/// What one read led to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tick {
    /// At or above the floor: nothing else was done.
    Calm,
    /// Under the floor, and a process signalled at an earlier read is still there: nothing was ended.
    Waiting,
    /// Under the floor: a command was ended and said.
    Ended,
    /// Under the floor: no command qualified. `said` is true for the first such read of this crossing.
    NotEnded { said: bool },
    /// The figure could not be read: the guard said so and is off.
    Off,
}

/// The parts of a guard that touch the machine.
pub struct Parts {
    pub mem: Box<dyn MemSource>,
    pub procs: Box<dyn Scanner>,
    pub signals: Box<dyn Signals>,
}

impl std::fmt::Debug for Parts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Parts").finish_non_exhaustive()
    }
}

impl Parts {
    /// The machine's own: `/proc/meminfo`, `/proc` and the kernel's signals.
    pub fn of_machine() -> Result<Self, Unreadable> {
        Ok(Self {
            mem: Box::new(Meminfo::open(Path::new("/proc/meminfo"))?),
            procs: Box::new(crate::direct::memory_procs::ProcFs::default()),
            signals: Box::new(crate::direct::memory_procs::KernelSignals::default()),
        })
    }
}

/// The parts of a guard when a test gives its own (`App::memory_parts`). The product never sets it.
pub trait PartsMaker: Send + Sync {
    fn make(&self) -> Result<Parts, Unreadable>;
}

/// The guard of one session. [`Guard::tick`] is one read with what follows from it; [`spawn`] runs it on a thread of its own.
pub struct Guard {
    cfg: Config,
    parts: Parts,
    /// The pid of the process the worker started for the engine (`DriverCtl::engine_pid_cell`): 0 while there is none.
    engine: Arc<AtomicU32>,
    /// The launch put the identity helper in front of the engine ([`Guard::behind_helper`]).
    behind_helper: bool,
    /// The engine runs its session in a server it starts as its one child ([`Guard::server_child`]).
    server_child: bool,
    worker: u32,
    say: Box<dyn Say>,
    /// The processes signalled at the last end that were still there at the last look at them: `(pid, start time)`.
    pending: Vec<(u32, u64)>,
    /// This crossing was already told that nothing was ended.
    told: bool,
    ends: u32,
}

impl std::fmt::Debug for Guard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Guard")
            .field("cfg", &self.cfg)
            .field("pending", &self.pending)
            .field("ends", &self.ends)
            .finish_non_exhaustive()
    }
}

impl Guard {
    pub fn new(
        cfg: Config,
        parts: Parts,
        engine: Arc<AtomicU32>,
        worker: u32,
        say: Box<dyn Say>,
    ) -> Self {
        Self {
            cfg,
            parts,
            engine,
            behind_helper: false,
            server_child: false,
            worker,
            say,
            pending: Vec::new(),
            told: false,
            ends: 0,
        }
    }

    /// Says whether the launch put the identity helper in front of the engine (`crate::engine::starts_behind_helper`). The pid
    /// the guard was given is then the helper's, and each look takes the helper's one child as the engine
    /// ([`crate::direct::memory_procs::look`]). A guard that is not told so takes the started process for the engine.
    #[must_use]
    pub fn behind_helper(mut self, behind: bool) -> Self {
        self.behind_helper = behind;
        self
    }

    /// Says whether the engine runs its session in a server that its main process starts as its one child
    /// (`crate::engine::session_in_server_child`). Each look then takes that one child as the engine's server, which is never
    /// ended, and judges the server's children as the engine's commands ([`crate::direct::memory_procs::look`]).
    #[must_use]
    pub fn server_child(mut self, server: bool) -> Self {
        self.server_child = server;
        self
    }

    /// The count of ends of this session.
    pub fn ends(&self) -> u32 {
        self.ends
    }

    /// What the guard holds that could grow: the room of its list of signalled processes. A test holds it equal across reads.
    pub fn footprint(&self) -> usize {
        self.pending.capacity()
    }

    /// One read of the available memory and what follows from it (the module's head states the rule).
    pub fn tick(&mut self) -> Tick {
        let kb = match self.parts.mem.available_kb() {
            Ok(kb) => kb,
            Err(why) => {
                self.say.off(&why);
                return Tick::Off;
            }
        };
        let left_mib = kb / 1024;
        if left_mib >= u64::from(self.cfg.floor_mib) {
            // At or above the floor nothing else happens. A crossing that was told is over.
            self.told = false;
            return Tick::Calm;
        }
        if !self.pending.is_empty() {
            let procs = &self.parts.procs;
            self.pending
                .retain(|(pid, start)| procs.same(*pid, *start) == Some(true));
            if !self.pending.is_empty() {
                return Tick::Waiting;
            }
        }
        let started = Started {
            pid: self.engine.load(Ordering::SeqCst),
            behind_helper: self.behind_helper,
            server_child: self.server_child,
        };
        let Look {
            engine: engine_pid,
            choice,
        } = match self.parts.procs.scan(started.pid) {
            Some(table) => {
                let procs = &self.parts.procs;
                look(
                    &table,
                    started,
                    self.worker,
                    &|pid| procs.own_program(pid),
                    &|pid| procs.unstarted(pid),
                )
            }
            // The table could not be listed: nothing about it is guessed.
            None => Look::unread(started),
        };
        match choice {
            Choice::End { group, engine_kb } => self.end(left_mib, engine_pid, &group, engine_kb),
            Choice::Nothing { engine_kb, largest } => {
                let said = !self.told;
                if said {
                    self.told = true;
                    self.say.not_ended(&HeldFacts {
                        left_mib,
                        floor_mib: self.cfg.floor_mib,
                        engine_pid,
                        engine_mib: engine_kb.map(|kb| kb / 1024),
                        largest: largest.map(|g| (g.head, g.rss_kb / 1024)),
                    });
                }
                Tick::NotEnded { said }
            }
        }
    }

    fn end(&mut self, left_mib: u64, engine_pid: u32, group: &Group, engine_kb: u64) -> Tick {
        // Read before the signals: afterwards the command line is gone.
        let command = self.parts.procs.command(group.head);
        let mut processes = Vec::with_capacity(group.members.len());
        let mut signalled = Vec::new();
        for m in &group.members {
            let procs = &self.parts.procs;
            let came = self
                .parts
                .signals
                .end(m.pid, &|| procs.same(m.pid, m.start));
            if matches!(came, Ended::Signalled { .. }) {
                signalled.push((m.pid, m.start));
            }
            processes.push((m.pid, came));
        }
        if signalled.is_empty() {
            // Every process of the group left or changed before its signal: nothing was ended, and the next read looks again.
            return Tick::NotEnded { said: false };
        }
        self.pending = signalled;
        self.ends = self.ends.saturating_add(1);
        self.say.ended(&EndFacts {
            left_mib,
            floor_mib: self.cfg.floor_mib,
            command,
            held_mib: group.rss_kb / 1024,
            engine_mib: engine_kb / 1024,
            engine_pid,
            processes,
            count: self.ends,
        });
        Tick::Ended
    }
}

/// A running guard. [`Running::stop`] ends its thread and waits for it; dropping it ends the thread at its next wake.
#[derive(Debug)]
pub struct Running {
    stop: Option<Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Running {
    /// Ends the thread and waits for it: at most the rest of one look.
    pub fn stop(mut self) {
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Runs `guard` on a thread of its own named `memory-guard`: one [`Guard::tick`], then a wait of the interval, until the guard is
/// off or the returned [`Running`] is stopped or dropped. The thread is no task of the runtime, so nothing the runtime does can
/// hold it.
pub fn spawn(mut guard: Guard) -> std::io::Result<Running> {
    let (stop, stopped) = channel::<()>();
    let interval = guard.cfg.interval;
    let thread = std::thread::Builder::new()
        .name("memory-guard".to_string())
        .spawn(move || {
            loop {
                if guard.tick() == Tick::Off {
                    break;
                }
                match stopped.recv_timeout(interval) {
                    Err(RecvTimeoutError::Timeout) => {}
                    _ => break,
                }
            }
        })?;
    Ok(Running {
        stop: Some(stop),
        thread: Some(thread),
    })
}
