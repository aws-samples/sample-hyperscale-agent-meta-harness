//! The memory guard of the worker.
//!
//! A command of the engine that uses up the memory of the session's machine takes the session with it: the machine stops answering,
//! and the run loses what it wrote after its newest saved copy. The guard is a thread of the worker of its own, apart from the task
//! that saves the copies and from the engine's input and output:
//!
//! - **The read.** Every interval it reads `MemAvailable` of `/proc/meminfo` once, through a handle it opened at its start and from
//!   the start of the file. At or above the floor it does nothing else: it looks at no process, takes no lock of another thread,
//!   writes no event and no log line, and allocates nothing.
//! - **Under the floor** it first stops a running base leg of the clean-checkout test report
//!   and ends nothing else at that read; with no
//!   base leg it looks once at the processes ([`crate::direct::memory_procs`]) and ends the command of the engine that
//!   holds the most resident memory, only when that command holds more than the engine itself. It never ends the engine, the
//!   worker or process 1, and of what is not below the engine only a group that earlier commands left to process 1 (issue 1356,
//!   below). When no command qualifies it ends nothing and says so once for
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
//! - **Outside the engine's tree** (issue 1356): under the floor the same look also takes `MemTotal`, `Shmem` and `AnonPages`
//!   from the bytes of the same read ([`MemSource::figures`]), the worker's own resident memory and the groups of the engine's
//!   user that earlier commands left to process 1 ([`crate::direct::memory_procs::orphans`]), and names the largest holder
//!   ([`holder_of`]). The largest such group is ended only when it is the holder and the marks of the run's reap own every
//!   member ([`Marks`]); when shared memory is the holder the memory-backed folders the engine writes are named ([`Folders`]),
//!   and only a command below the engine that holds more than the engine is ended: that frees its own memory.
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

use crate::direct::memory_procs::{
    Choice, Ended, Group, Look, Scanner, Signals, Started, Table, look, orphans,
};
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
    parse_kb(bytes, whole, b"MemAvailable:")
}

/// The figure of the line of `/proc/meminfo` that starts with `name` (the name with its colon), read by the rule of
/// [`parse_available_kb`].
fn parse_kb(bytes: &[u8], whole: bool, name: &[u8]) -> Option<u64> {
    let mut rest = bytes;
    loop {
        let (line, ended, next) = match rest.iter().position(|b| *b == b'\n') {
            Some(i) => (&rest[..i], true, &rest[i + 1..]),
            None => (rest, false, &rest[rest.len()..]),
        };
        if let Some(value) = line.strip_prefix(name) {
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

/// Issue 1356: the figures of `/proc/meminfo` beside `MemAvailable` that say where the memory is, in kB. Each is `None` when its
/// line is missing or cannot be read by the rule of [`parse_available_kb`]: nothing is guessed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Figures {
    /// `MemTotal`: the memory of the machine.
    pub total_kb: Option<u64>,
    /// `Shmem`: shared memory, which holds the files of memory-backed folders (tmpfs) and POSIX shared memory.
    pub shmem_kb: Option<u64>,
    /// `AnonPages`: the memory of processes that no file backs.
    pub anon_kb: Option<u64>,
}

/// [`Figures`] from the bytes of `/proc/meminfo` (`whole` as for [`parse_available_kb`]).
pub fn parse_figures(bytes: &[u8], whole: bool) -> Figures {
    Figures {
        total_kb: parse_kb(bytes, whole, b"MemTotal:"),
        shmem_kb: parse_kb(bytes, whole, b"Shmem:"),
        anon_kb: parse_kb(bytes, whole, b"AnonPages:"),
    }
}

/// Where the guard reads the available memory. The product's is [`Meminfo`]; a test gives scripted figures and counts the reads.
pub trait MemSource: Send {
    /// The available memory of the machine in kB.
    fn available_kb(&mut self) -> Result<u64, Unreadable>;
    /// Issue 1356: the other figures of the bytes the last [`MemSource::available_kb`] read, with no read of their own. The guard
    /// asks for them only under the floor. A source that does not know says that nothing was read.
    fn figures(&mut self) -> Figures {
        Figures::default()
    }
}

/// `/proc/meminfo`, opened once and read from its start each time into a buffer of its own.
#[derive(Debug)]
pub struct Meminfo {
    file: std::fs::File,
    buf: [u8; MEMINFO_BYTES],
    /// The bytes the last read gave (0 before the first).
    len: usize,
}

impl Meminfo {
    pub fn open(path: &Path) -> Result<Self, Unreadable> {
        let file = std::fs::File::open(path).map_err(|e| Unreadable::File(e.kind().to_string()))?;
        Ok(Self {
            file,
            buf: [0; MEMINFO_BYTES],
            len: 0,
        })
    }
}

impl MemSource for Meminfo {
    fn available_kb(&mut self) -> Result<u64, Unreadable> {
        let n = self
            .file
            .read_at(&mut self.buf, 0)
            .map_err(|e| Unreadable::File(e.kind().to_string()))?;
        self.len = n;
        parse_available_kb(&self.buf[..n], n < MEMINFO_BYTES).ok_or(Unreadable::NoFigure)
    }

    fn figures(&mut self) -> Figures {
        let n = self.len;
        parse_figures(&self.buf[..n], n < MEMINFO_BYTES)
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

/// Issue 1356: what holds the most memory at a look under the floor ([`holder_of`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holder {
    /// The engine itself: its main process, with its server where it runs one.
    Engine,
    /// The largest command below the engine.
    Command,
    /// The largest group of the engine user's processes that earlier commands left to process 1.
    Left,
    /// Shared memory (`Shmem`): memory-backed files and POSIX shared memory. Ending a process frees none of it.
    Shmem,
    /// The worker itself, which the guard never ends.
    Worker,
    /// None of the figures could be read.
    Unread,
}

impl Holder {
    /// The word of the log line and of the member `holder`.
    pub fn word(self) -> &'static str {
        match self {
            Holder::Engine => "engine",
            Holder::Command => "command",
            Holder::Left => "left",
            Holder::Shmem => "shmem",
            Holder::Worker => "worker",
            Holder::Unread => "unread",
        }
    }
}

/// Issue 1356: the holder of a look, from the figures in kB that could be read: the largest, and of two equal figures the one
/// named first (the engine, its largest command, the largest group left to process 1, shared memory, the worker), so that a tie
/// never ends what the order before it keeps. [`Holder::Unread`] when no figure could be read. Every figure that was read is
/// weighed, the group left to process 1 too when the engine's figure is unread, so the holder is the one the look's own figures
/// show; what the guard may end at such a look is decided where it ends (a left group is ended only at a look that read the
/// engine's figure, `Guard::tick`), and the card names the unread engine in a conclusion of its own
/// (`memory_words::not_ended_seen_lines`).
pub fn holder_of(
    engine_kb: Option<u64>,
    command_kb: Option<u64>,
    left_kb: Option<u64>,
    shmem_kb: Option<u64>,
    worker_kb: Option<u64>,
) -> Holder {
    let mut best: Option<(Holder, u64)> = None;
    for (who, kb) in [
        (Holder::Engine, engine_kb),
        (Holder::Command, command_kb),
        (Holder::Left, left_kb),
        (Holder::Shmem, shmem_kb),
        (Holder::Worker, worker_kb),
    ] {
        if let Some(kb) = kb
            && best.is_none_or(|(_, top)| kb > top)
        {
            best = Some((who, kb));
        }
    }
    best.map_or(Holder::Unread, |(who, _)| who)
}

/// Issue 1356: what earlier commands left to process 1, as a look under the floor read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrphanSeen {
    /// The resident memory of every such process of the engine's user, in kB.
    pub total_kb: u64,
    /// The largest group: the pid of its head, its program (the first word of its command line, without its folder, redacted with
    /// the run's secrets and cut to `memory_words::PROGRAM_CHARS` by [`Say::shown_program`]; `None` when it could not be read) and
    /// its resident memory in kB.
    pub largest: Option<(u32, Option<String>, u64)>,
}

/// Issue 1356: what a look under the floor saw outside the engine's tree, beside [`HeldFacts`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    /// `MemTotal`, `Shmem` and `AnonPages` of the same read as the available memory.
    pub figures: Figures,
    /// The worker's own resident memory in kB.
    pub worker_kb: Option<u64>,
    /// What earlier commands left to process 1; `None` when it could not be read (no engine at this look).
    pub orphans: Option<OrphanSeen>,
    pub holder: Holder,
    /// Where shared memory holds the most: every memory-backed folder that holds the engine's TMPDIR, the work tree or a shared
    /// scratch folder, or stands below one of them, with its used kB (`None` when it could not be read). Empty otherwise.
    pub folders: Vec<(std::path::PathBuf, Option<u64>)>,
}

impl Seen {
    /// A look that read nothing outside the engine's tree.
    pub fn unread() -> Self {
        Self {
            figures: Figures::default(),
            worker_kb: None,
            orphans: None,
            holder: Holder::Unread,
            folders: Vec::new(),
        }
    }
}

/// Issue 1356: the facts of an end of a group that earlier commands left to process 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftFacts {
    pub left_mib: u64,
    pub floor_mib: u32,
    /// The pid of the group's head, the direct child of process 1.
    pub pid: u32,
    /// The program of the head (the first word of its command line without its folder, redacted: [`Say::shown_program`]); `None`
    /// when unread.
    pub program: Option<String>,
    /// The resident memory of the ended group, in MiB.
    pub held_mib: u64,
    pub engine_pid: u32,
    pub engine_mib: Option<u64>,
    /// Every process of the group, in the order of the signals, with what came of each.
    pub processes: Vec<(u32, Ended)>,
    /// The count of ends of this session, this one included.
    pub count: u32,
    /// What the look saw, read before the signals.
    pub seen: Seen,
}

/// Where the guard says what it did. The product's is [`crate::direct::memory_words::RunSay`].
pub trait Say: Send {
    fn ended(&mut self, facts: &EndFacts);
    fn not_ended(&mut self, facts: &HeldFacts);
    fn off(&mut self, why: &Unreadable);
    /// Issue 1356: a crossing at which nothing was ended, with what the look saw outside the engine's tree. A sayer that does not
    /// know it says [`Say::not_ended`].
    fn not_ended_seen(&mut self, facts: &HeldFacts, _seen: &Seen) {
        self.not_ended(facts);
    }
    /// Issue 1356: the guard ended a group that earlier commands left to process 1. A sayer that does not know it says nothing.
    fn ended_left(&mut self, _facts: &LeftFacts) {}
    /// Issue 1356: an end of a command at a look whose holder is shared memory (`Shmem`): ending the command frees its own memory,
    /// and `folders` are the memory-backed folders of the look ([`Seen::folders`]). A sayer that does not know it says
    /// [`Say::ended`].
    fn ended_shmem(&mut self, facts: &EndFacts, _folders: &[(std::path::PathBuf, Option<u64>)]) {
        self.ended(facts);
    }
    /// Issue 1356: the program of the command line `command` as every sentence, member and log field shows it, redacted with what
    /// the sayer knows of the run's secrets. The look calls it once, where the program enters [`Seen`]. A sayer that knows no
    /// secret says [`crate::direct::memory_words::program_of`].
    fn shown_program(&self, command: &str) -> Option<String> {
        crate::direct::memory_words::program_of(command)
    }
}

/// Issue 1356: whether the processes of a group left to process 1 are this run's engine's, by the marks of the reap
/// (`crate::direct::messages::reap::Reaper`: the run's tag, the engine's own user, the sandbox's filter mark; never a process the
/// reap protects). The product's is the run's reaper ([`crate::direct::memory_words::outside_of`]); a test gives its own.
pub trait Marks: Send {
    /// `true` only when every one of `members` is, at this call, the process of the look (pid and start time) and the engine's.
    fn owns_all(&self, members: &[crate::direct::memory_procs::Member]) -> bool;
}

/// Issue 1356: where the guard finds the memory-backed folders ([`crate::direct::memory_mounts`]).
pub trait Folders: Send {
    /// Every memory-backed mount that holds one of `watched` or stands below one of them, once, with its used kB.
    fn memory_backed(
        &self,
        watched: &[std::path::PathBuf],
    ) -> Vec<(std::path::PathBuf, Option<u64>)>;
}

/// Issue 1356: what the guard is given of the run to judge what lies outside the engine's tree. With no marks the guard ends
/// nothing outside it; with no folders it names none.
#[derive(Default)]
pub struct Outside {
    pub marks: Option<Box<dyn Marks>>,
    pub folders: Option<Box<dyn Folders>>,
    /// The folders whose memory-backed mounts the guard names: the engine's TMPDIR, the work tree and the shared scratch folders.
    pub watched: Vec<std::path::PathBuf>,
}

impl std::fmt::Debug for Outside {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Outside")
            .field("marks", &self.marks.is_some())
            .field("folders", &self.folders.is_some())
            .field("watched", &self.watched)
            .finish()
    }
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
    /// Under the floor: a running base leg of the test report was stopped, and nothing of the engine's was ended.
    BaseLegStopped,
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
            procs: Box::new(
                crate::direct::memory_procs::ProcFs::default().with_worker(std::process::id()),
            ),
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
    /// Issue 1356: what the guard is given to judge what lies outside the engine's tree ([`Guard::outside`]).
    outside: Outside,
    /// Issue 590: stops every running base leg of the test report under the floor (`report::base::stop_for_low_memory`).
    base_leg: fn() -> Option<Vec<(u32, u64)>>,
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
            outside: Outside::default(),
            base_leg: crate::direct::report::base::stop_for_low_memory,
        }
    }

    /// Issue 1356: gives the guard the marks of the run's reap and the mount table, and the folders whose memory-backed mounts it
    /// names. A guard without marks ends nothing outside the engine's tree; one without a mount table names no folder.
    #[must_use]
    pub fn outside(mut self, outside: Outside) -> Self {
        self.outside = outside;
        self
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
        // Issue 590: a running base leg of the clean-checkout test report is stopped before anything else; the engine's
        // commands are looked at only when no leg ran. The processes it killed are waited for like the members of an end.
        if let Some(killed) = (self.base_leg)() {
            self.pending = killed;
            return Tick::BaseLegStopped;
        }
        let started = Started {
            pid: self.engine.load(Ordering::SeqCst),
            behind_helper: self.behind_helper,
            server_child: self.server_child,
        };
        let table = self.parts.procs.scan(started.pid);
        let Look {
            engine: engine_pid,
            choice,
        } = match &table {
            Some(table) => {
                let procs = &self.parts.procs;
                look(
                    table,
                    started,
                    self.worker,
                    &|pid| procs.own_program(pid),
                    &|pid| procs.unstarted(pid),
                )
            }
            // The table could not be listed: nothing about it is guessed.
            None => Look::unread(started),
        };
        // Issue 1356: what lies outside the engine's tree, read under the floor only and from the bytes of the same read.
        let (engine_kb, command_kb) = match &choice {
            Choice::End { group, engine_kb } => (Some(*engine_kb), Some(group.rss_kb)),
            Choice::Nothing { engine_kb, largest } => {
                (*engine_kb, largest.as_ref().map(|g| g.rss_kb))
            }
        };
        let (mut seen, left) = self.see(table.as_ref(), engine_pid, engine_kb, command_kb);
        // A look that names no engine or server, or cannot read its memory, ends nothing (`src/direct/AGENTS.md`): a left group that
        // holds the most is named as the holder, and only a look that read the engine's figure ends it.
        if seen.holder == Holder::Left
            && engine_kb.is_some()
            && let Some(group) = left
            && self
                .outside
                .marks
                .as_ref()
                .is_some_and(|m| m.owns_all(&group.members))
        {
            return self.end_left(left_mib, engine_pid, engine_kb, &group, seen);
        }
        let shmem = seen.holder == Holder::Shmem;
        if shmem && let Some(folders) = &self.outside.folders {
            // Ending a process frees no shared memory: the folders that hold it are named.
            seen.folders = folders.memory_backed(&self.outside.watched);
        }
        if let Choice::End { group, engine_kb } = choice {
            // A command that holds more than the engine is ended under shared memory too: that frees its own memory (issue 1356),
            // and its notice names the folders.
            let folders = shmem.then(|| std::mem::take(&mut seen.folders));
            return self.end(left_mib, engine_pid, &group, engine_kb, folders);
        }
        let said = !self.told;
        if said {
            self.told = true;
            let largest = match choice {
                Choice::End { group, .. } => Some(group),
                Choice::Nothing { largest, .. } => largest,
            };
            self.say.not_ended_seen(
                &HeldFacts {
                    left_mib,
                    floor_mib: self.cfg.floor_mib,
                    engine_pid,
                    engine_mib: engine_kb.map(|kb| kb / 1024),
                    largest: largest.map(|g| (g.head, g.rss_kb / 1024)),
                },
                &seen,
            );
        }
        Tick::NotEnded { said }
    }

    /// Issue 1356: the figures of the same read, the worker's own memory, what earlier commands left to process 1 and the holder of
    /// the look, with the largest group left to process 1.
    fn see(
        &mut self,
        table: Option<&Table>,
        engine_pid: u32,
        engine_kb: Option<u64>,
        command_kb: Option<u64>,
    ) -> (Seen, Option<Group>) {
        let figures = self.parts.mem.figures();
        let worker_kb = self.parts.procs.rss_kb(self.worker);
        let procs = &self.parts.procs;
        let say = &self.say;
        let found =
            table.and_then(|t| orphans(t, engine_pid, self.worker, &|pid| procs.own_program(pid)));
        let left = found.as_ref().and_then(|o| o.largest().cloned());
        // The program is redacted once, here, where it enters what the look saw: no sentence, member or log field shows it raw.
        let orphans = found.map(|o| OrphanSeen {
            total_kb: o.total_kb,
            largest: o.largest().map(|g| {
                (
                    g.head,
                    procs
                        .command(g.head)
                        .as_deref()
                        .and_then(|c| say.shown_program(c)),
                    g.rss_kb,
                )
            }),
        });
        let holder = holder_of(
            engine_kb,
            command_kb,
            left.as_ref().map(|g| g.rss_kb),
            figures.shmem_kb,
            worker_kb,
        );
        (
            Seen {
                figures,
                worker_kb,
                orphans,
                holder,
                folders: Vec::new(),
            },
            left,
        )
    }

    /// Issue 1356: ends the group that earlier commands left to process 1 the way an end of a command does: one signal to each
    /// member, each checked against its start time.
    fn end_left(
        &mut self,
        left_mib: u64,
        engine_pid: u32,
        engine_kb: Option<u64>,
        group: &Group,
        seen: Seen,
    ) -> Tick {
        let Some(Signalled {
            processes,
            signalled,
        }) = self.signal(group)
        else {
            return Tick::NotEnded { said: false };
        };
        self.pending = signalled;
        self.ends = self.ends.saturating_add(1);
        let program = seen
            .orphans
            .as_ref()
            .and_then(|o| o.largest.as_ref())
            .and_then(|(_, program, _)| program.clone());
        self.say.ended_left(&LeftFacts {
            left_mib,
            floor_mib: self.cfg.floor_mib,
            pid: group.head,
            program,
            held_mib: group.rss_kb / 1024,
            engine_pid,
            engine_mib: engine_kb.map(|kb| kb / 1024),
            processes,
            count: self.ends,
            seen,
        });
        Tick::Ended
    }

    /// One signal to each member of `group`: what came of each, and the processes that were signalled. `None` when none was.
    fn signal(&mut self, group: &Group) -> Option<Signalled> {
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
        (!signalled.is_empty()).then_some(Signalled {
            processes,
            signalled,
        })
    }

    /// Ends the command `group`. `shmem_folders` is `Some` when shared memory is the holder of the look, with its memory-backed
    /// folders ([`Say::ended_shmem`]).
    fn end(
        &mut self,
        left_mib: u64,
        engine_pid: u32,
        group: &Group,
        engine_kb: u64,
        shmem_folders: Option<Vec<(std::path::PathBuf, Option<u64>)>>,
    ) -> Tick {
        // Read before the signals: afterwards the command line is gone.
        let command = self.parts.procs.command(group.head);
        let Some(Signalled {
            processes,
            signalled,
        }) = self.signal(group)
        else {
            // Every process of the group left or changed before its signal: nothing was ended, and the next read looks again.
            return Tick::NotEnded { said: false };
        };
        self.pending = signalled;
        self.ends = self.ends.saturating_add(1);
        let facts = EndFacts {
            left_mib,
            floor_mib: self.cfg.floor_mib,
            command,
            held_mib: group.rss_kb / 1024,
            engine_mib: engine_kb / 1024,
            engine_pid,
            processes,
            count: self.ends,
        };
        match shmem_folders {
            Some(folders) => self.say.ended_shmem(&facts, &folders),
            None => self.say.ended(&facts),
        }
        Tick::Ended
    }
}

/// What the signals of one group came to: every member with what came of it, and the members signalled, `(pid, start time)`.
struct Signalled {
    processes: Vec<(u32, Ended)>,
    signalled: Vec<(u32, u64)>,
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
