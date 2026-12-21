//! The processes the memory guard reads and ends.
//!
//! Under the floor the guard looks once at the process table of the session's machine and picks at most one command of the engine:
//!
//! - **The engine** is the process the worker started. Where the launch put the identity helper in front of it (the nobody route),
//!   the started process is the helper, which stays as the engine's parent, and the engine is the helper's one child at this look
//!   ([`look`]). The worker says which launch it is; the look never reads it from a name. A helper with no child or with more than
//!   one names no engine, and nothing is picked at that look.
//! - **The candidates** are the processes whose chain of parent links reaches the engine's main process at this look, or the
//!   engine's server where the engine runs one. They are grouped by the direct child of that process on the chain: one group is
//!   one command of the engine with everything below it. The size of a group is the sum of the resident memory (`VmRSS`) of its
//!   processes.
//! - **The engine's server.** An engine can run its session in a server that its main process starts as its one child, with every
//!   command of the engine below that server (`crate::engine::session_in_server_child` names such an engine). The worker says so
//!   from the launch
//!   ([`Started::server_child`]); the look never reads it from a name. The server is the main process's one child at this look; a
//!   main process with no child or with more than one names no server, and nothing is picked at that look. A server that is no
//!   live process of the engine's user, or whose memory cannot be read, names nothing either. The server is part of the engine:
//!   ending it would end the engine's session.
//! - **The pick** is the group with the largest sum, and only when that sum is larger than the engine's own resident memory: the
//!   main process's, with the server's where the engine runs one. Otherwise nothing is picked: the engine itself holds the memory,
//!   or nothing below it does.
//! - **Never a candidate**: process 1; the worker; the engine's main process and server; the helper above it; any process the worker
//!   started that is not the engine (its chain reaches the worker without passing the engine); a process whose real or effective
//!   user is not the engine's; a
//!   kernel thread; a process that is no descendant of the engine at this look (one left to process 1, which only the rule of
//!   [`orphans`] may end, or one below the session's container runtime). A process that ends or changes while it is read (no `stat`, no `status`, no `VmRSS`, a zombie) is left
//!   out: nothing about it is guessed.
//! - **A direct child of the engine that has started no program of its own yet** heads no group at that look. Between its fork
//!   and its exec a process still runs the engine's image: what it reads as its memory is the engine's (a copy of it after a
//!   fork, the same after a start that shares the address space), and it can read larger than the engine does. The kernel says
//!   which process that is ([`PF_FORKNOEXEC`] in the flags of `stat`, read before any `status`). Every other group is judged at
//!   the same look. A forked process deeper inside a command stays a member: it is a copy of the command's own program.
//! - **The worker's own program** below the engine is never signalled and heads no group: the engine's credentials program
//!   (`agentd creds`, the `credential_process` of the engine's AWS profile) is started by the engine or by one of its commands, as
//!   the engine's user. A process runs the worker's own program when the kernel's link to its program (`/proc/<pid>/exe`) leads
//!   to the same file as the worker's own link, by device and inode ([`Scanner::own_program`]). No name is compared. A process
//!   whose link cannot be read is judged as any other process below the engine.
//! - **What earlier commands left to process 1** (issue 1356): a command that forks and exits leaves its children to process 1,
//!   outside the engine's tree, and the commands above never see them. Under the floor the look also groups the live processes of
//!   the engine's user whose chain of parent links reaches process 1 without passing the worker, the engine or what stands above
//!   the engine: one group is one direct child of process 1 with everything below it ([`orphans`]). A group whose head runs the
//!   worker's own program is left out whole, and so is every process that runs it. The guard ends such a group only by the rule of
//!   [`crate::direct::memory_guard`]: it is the largest holder of the look and every member carries the marks of the reap
//!   ([`crate::direct::memory_guard::Marks`], `crate::direct::messages::reap::Reaper`).
//! - **The end** is one `SIGKILL` for each process of the group by itself, never a signal to a process group. The kernel's handle
//!   of a process (a pidfd) names one process for good, so the start time read after the handle was opened says whether it is
//!   still the process of the look. Where the kernel gives no handle the start time is read again right before the signal.

use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, Signal, kill_process, pidfd_open, pidfd_send_signal};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// `PF_KTHREAD` of the kernel's process flags (`include/linux/sched.h`): the process is a kernel thread.
pub const PF_KTHREAD: u64 = 0x0020_0000;

/// `PF_FORKNOEXEC` of the kernel's process flags (`include/linux/sched.h`): the process was forked and has not executed a program
/// since. The kernel sets it on every new process and clears it when the process executes a program.
pub const PF_FORKNOEXEC: u64 = 0x0000_0040;

/// The most parent links one chain is followed, so a table that changed while it was read cannot loop.
const MAX_CHAIN: usize = 512;

/// One process of a look.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    /// The parent process (0 for the first process of a machine).
    pub ppid: u32,
    /// `starttime` of `stat`: with the pid it tells a process from a later one that reused the pid.
    pub start: u64,
    /// The state letter of `stat` (`Z` a zombie, `X` dead).
    pub state: char,
    /// The process is a kernel thread ([`PF_KTHREAD`]).
    pub kernel: bool,
    /// The real and the effective user of `status`; `None` when the file was not read or could not be read.
    pub users: Option<(u32, u32)>,
    /// `VmRSS` of `status` in kB; `None` when the file was not read, could not be read or has no such line (a kernel thread, a
    /// process that is ending).
    pub rss_kb: Option<u64>,
}

impl Proc {
    fn alive(&self) -> bool {
        self.state != 'Z' && self.state != 'X'
    }
}

/// The processes of one look, by pid.
pub type Table = BTreeMap<u32, Proc>;

/// One process of a group, as the look read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub pid: u32,
    pub start: u64,
    pub rss_kb: u64,
}

/// One command of the engine with everything below it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// The engine's direct child: the command.
    pub head: u32,
    /// The processes of the group in the order they are signalled: the command first, then the largest holder first.
    pub members: Vec<Member>,
    /// The sum of the members' resident memory in kB.
    pub rss_kb: u64,
}

/// What one look decides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// `group` is ended: it holds the most and more than the engine itself (`engine_kb`).
    End { group: Group, engine_kb: u64 },
    /// Nothing is ended. `engine_kb` is the engine's own resident memory (`None` when there is no engine process or it could not be
    /// read); `largest` is the largest group below it, when there is one.
    Nothing {
        engine_kb: Option<u64>,
        largest: Option<Group>,
    },
}

/// The engine's direct child on the chain of parent links from `pid` up to `engine`; `None` when the chain does not reach the
/// engine, or passes a process of `never` on its way (process 1, the worker, what stands above the engine).
fn head_below(table: &Table, engine: u32, pid: u32, never: &BTreeSet<u32>) -> Option<u32> {
    let mut cur = pid;
    for _ in 0..MAX_CHAIN {
        if never.contains(&cur) {
            return None;
        }
        let p = table.get(&cur)?;
        if p.ppid == engine {
            return Some(cur);
        }
        if p.ppid == 0 || p.ppid == cur {
            return None;
        }
        cur = p.ppid;
    }
    None
}

/// The processes that are never below the engine, whatever a table that changed while it was read says: process 1, the worker
/// (`worker`, 0 when the caller does not know it), the engine itself and what stands above the engine on its own chain of parent
/// links (the worker and process 1 in a session's machine).
fn never_below(table: &Table, engine: u32, worker: u32) -> BTreeSet<u32> {
    let mut out = BTreeSet::from([0, 1, worker, engine]);
    let mut cur = engine;
    for _ in 0..MAX_CHAIN {
        let Some(p) = table.get(&cur) else { break };
        if p.ppid == 0 || p.ppid == cur {
            break;
        }
        out.insert(p.ppid);
        if p.ppid == engine {
            // A loop of parent links back to the engine.
            break;
        }
        cur = p.ppid;
    }
    out
}

/// Issue 1356: the direct child of process 1 on the chain of parent links from `pid` up to process 1; `None` when the chain passes a
/// process of `never` other than process 1 itself (the worker, the engine and what stands above it) or does not reach process 1.
fn head_left(table: &Table, pid: u32, never: &BTreeSet<u32>) -> Option<u32> {
    let mut cur = pid;
    for _ in 0..MAX_CHAIN {
        if never.contains(&cur) {
            return None;
        }
        let p = table.get(&cur)?;
        if p.ppid == 1 {
            return Some(cur);
        }
        if p.ppid == 0 || p.ppid == cur {
            return None;
        }
        cur = p.ppid;
    }
    None
}

/// Issue 1356: what earlier commands left to process 1 at one look ([`orphans`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Orphans {
    /// The sum of the resident memory of every process of the groups, in kB.
    pub total_kb: u64,
    /// Every group, the largest first (of two equal sums the lower pid first). A group is one direct child of process 1 with
    /// everything below it, its members in the order they are signalled: the head first, then the largest holder first.
    pub groups: Vec<Group>,
}

impl Orphans {
    /// The largest group, when there is one.
    pub fn largest(&self) -> Option<&Group> {
        self.groups.first()
    }
}

/// Issue 1356: the processes of the engine's user that earlier commands left to process 1 (the module's head states the rule).
/// `engine` is the engine's main process of the look ([`Look::engine`]); its users name whose processes count. `None` when there
/// is no engine, or its users cannot be read: whose processes they are is never guessed. Process 1, the worker, the engine and
/// what stands above it, kernel threads, zombies, processes of another user and processes whose memory was not read are never
/// members; a process that runs the worker's own program (`own_program`) is no member, and a group whose head runs it is left
/// out whole.
pub fn orphans(
    table: &Table,
    engine: u32,
    worker: u32,
    own_program: &dyn Fn(u32) -> Option<bool>,
) -> Option<Orphans> {
    // A worker that is process 1 has its own children where the left processes stand: nothing tells them apart.
    if engine <= 1 || engine == worker || worker <= 1 {
        return None;
    }
    let users = table
        .get(&engine)
        .filter(|p| p.alive() && !p.kernel)?
        .users?;
    let never = never_below(table, engine, worker);
    let mut asked: BTreeMap<u32, bool> = BTreeMap::new();
    let mut runs_own = |pid: u32| {
        *asked
            .entry(pid)
            .or_insert_with(|| own_program(pid) == Some(true))
    };
    let mut groups: BTreeMap<u32, Group> = BTreeMap::new();
    for p in table.values() {
        if never.contains(&p.pid) || p.kernel || !p.alive() || p.users != Some(users) {
            continue;
        }
        let Some(rss_kb) = p.rss_kb else { continue };
        let Some(head) = head_left(table, p.pid, &never) else {
            continue;
        };
        if runs_own(head) || runs_own(p.pid) {
            continue;
        }
        let group = groups.entry(head).or_insert_with(|| Group {
            head,
            members: Vec::new(),
            rss_kb: 0,
        });
        group.rss_kb = group.rss_kb.saturating_add(rss_kb);
        group.members.push(Member {
            pid: p.pid,
            start: p.start,
            rss_kb,
        });
    }
    let mut groups: Vec<Group> = groups
        .into_values()
        .map(|mut g| {
            let head = g.head;
            g.members
                .sort_by_key(|m| (m.pid != head, std::cmp::Reverse(m.rss_kb), m.pid));
            g
        })
        .collect();
    groups.sort_by(|a, b| b.rss_kb.cmp(&a.rss_kb).then(a.head.cmp(&b.head)));
    let total_kb = groups
        .iter()
        .fold(0u64, |sum, g| sum.saturating_add(g.rss_kb));
    Some(Orphans { total_kb, groups })
}

/// What the worker started for the engine, as the worker itself knows it from the launch (`crate::engine::starts_behind_helper`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Started {
    /// The pid of the process the worker started (`DriverCtl::engine_pid_cell`): 0 while there is none.
    pub pid: u32,
    /// The launch put the identity helper in front of the engine. The helper makes the engine as its one child and stays as that
    /// child's parent for the whole session, so `pid` is the helper's and the engine is the helper's one child.
    pub behind_helper: bool,
    /// The engine runs its session in a server that its main process starts as its one child, and every command of the engine
    /// runs below that server (`crate::engine::session_in_server_child`). The server is
    /// then part of the engine, never a command.
    pub server_child: bool,
}

/// What one look found: the engine's main process and the decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Look {
    /// The pid of the engine's main process: the started process itself, or the one child of the identity helper. 0 when the
    /// launch has a helper and the look does not find exactly one child of it: the look then names no engine.
    pub engine: u32,
    pub choice: Choice,
}

impl Look {
    /// The look of a table that could not be listed: nothing about it is guessed.
    pub fn unread(started: Started) -> Self {
        Self {
            engine: if started.behind_helper {
                0
            } else {
                started.pid
            },
            choice: Choice::Nothing {
                engine_kb: None,
                largest: None,
            },
        }
    }
}

/// The one process of `table` whose parent is `helper`, in whatever state it stands (a child that has ended and was not collected
/// yet counts). `None` when the helper has no child or more than one.
fn one_child(table: &Table, helper: u32) -> Option<u32> {
    let mut children = table
        .values()
        .filter(|p| p.ppid == helper && p.pid != helper);
    match (children.next(), children.next()) {
        (Some(only), None) => Some(only.pid),
        _ => None,
    }
}

/// The decision of one look for what the worker started (the module's head states the rule). Where the launch has no helper the
/// started process is the engine. Where it has one, the engine is the helper's one child at this look; a helper with no child or
/// with more than one names no engine, and nothing is ended at this look: which process the engine is, is never guessed, and
/// never read from a name. Where the launch says that the engine runs its session in a server of its own
/// ([`Started::server_child`]), the server is the engine's one child at this look; an engine with no child or with more than one
/// names no server, and nothing is ended at this look. `worker` is the pid of the worker itself. `own_program` says of a process
/// below the engine whether it
/// runs the worker's own program ([`Scanner::own_program`]); it is asked once for each such process. `unstarted` says of a direct
/// child of the engine (or of its server) whether it has started no program of its own yet ([`Scanner::unstarted`]); it is asked
/// once for each.
pub fn look(
    table: &Table,
    started: Started,
    worker: u32,
    own_program: &dyn Fn(u32) -> Option<bool>,
    unstarted: &dyn Fn(u32) -> bool,
) -> Look {
    let engine = if !started.behind_helper {
        started.pid
    } else if started.pid <= 1 || started.pid == worker {
        0
    } else {
        one_child(table, started.pid).unwrap_or(0)
    };
    let choice = if started.server_child {
        // The engine's server is the engine's one child at this look: which process it is, is never guessed.
        match one_child(table, engine) {
            Some(server) => {
                choose_knowing(table, engine, Some(server), worker, own_program, unstarted)
            }
            None => Choice::Nothing {
                engine_kb: None,
                largest: None,
            },
        }
    } else {
        choose_knowing(table, engine, None, worker, own_program, unstarted)
    };
    Look { engine, choice }
}

/// The decision of one look when the engine's main process is known and nothing is known of the programs the processes run (the
/// module's head states the rule). `engine` is its pid (0 for none) and `worker` the pid of the worker itself.
pub fn choose(table: &Table, engine: u32, worker: u32) -> Choice {
    choose_knowing(table, engine, None, worker, &|_| None, &|_| false)
}

/// [`choose`], knowing which processes below the engine run the worker's own program (`own_program`) and which direct children
/// of the engine have started no program of their own yet (`unstarted`). A process that runs the worker's own program is no
/// member of a group, and a group whose head is one is left out whole; a process of which `own_program` says `None` is judged as
/// any other. A group whose head is unstarted is left out whole: that child is no command yet. `server` is the engine's server
/// where the engine runs one: its direct children are then the commands, and its memory counts as the engine's.
fn choose_knowing(
    table: &Table,
    engine: u32,
    server: Option<u32>,
    worker: u32,
    own_program: &dyn Fn(u32) -> Option<bool>,
    unstarted: &dyn Fn(u32) -> bool,
) -> Choice {
    let nothing = Choice::Nothing {
        engine_kb: None,
        largest: None,
    };
    if engine <= 1 || engine == worker {
        return nothing;
    }
    let Some(own) = table.get(&engine).filter(|p| p.alive() && !p.kernel) else {
        return nothing;
    };
    let (Some(users), Some(engine_kb)) = (own.users, own.rss_kb) else {
        return nothing;
    };
    // The process whose direct children are the engine's commands: the engine itself, or its server, which is part of the engine
    // and whose memory counts as the engine's.
    let (top, engine_kb) = match server {
        None => (engine, engine_kb),
        Some(server) => {
            let Some(s) = table
                .get(&server)
                .filter(|p| p.alive() && !p.kernel && p.users == Some(users))
            else {
                return nothing;
            };
            let Some(server_kb) = s.rss_kb else {
                return nothing;
            };
            (server, engine_kb.saturating_add(server_kb))
        }
    };
    let never = never_below(table, top, worker);
    let mut groups: BTreeMap<u32, Group> = BTreeMap::new();
    // Which processes below the engine run the worker's own program: each is asked once.
    let mut asked: BTreeMap<u32, bool> = BTreeMap::new();
    let mut runs_own = |pid: u32| {
        *asked
            .entry(pid)
            .or_insert_with(|| own_program(pid) == Some(true))
    };
    // Which direct children of the engine have started no program of their own yet: each is asked once.
    let mut heads: BTreeMap<u32, bool> = BTreeMap::new();
    let mut not_a_command_yet = |head: u32| *heads.entry(head).or_insert_with(|| unstarted(head));
    for p in table.values() {
        if never.contains(&p.pid) {
            continue;
        }
        if p.kernel || !p.alive() || p.users != Some(users) {
            continue;
        }
        let Some(rss_kb) = p.rss_kb else { continue };
        let Some(head) = head_below(table, top, p.pid, &never) else {
            continue;
        };
        // A direct child of the engine (or of its server) that has started no program yet still runs the engine's own image: it is
        // no command, and what it reads as its memory is the engine's.
        if not_a_command_yet(head) {
            continue;
        }
        // The worker's own program (the engine's credentials program is one) is never signalled and heads no group.
        if runs_own(head) || runs_own(p.pid) {
            continue;
        }
        let group = groups.entry(head).or_insert_with(|| Group {
            head,
            members: Vec::new(),
            rss_kb: 0,
        });
        group.rss_kb = group.rss_kb.saturating_add(rss_kb);
        group.members.push(Member {
            pid: p.pid,
            start: p.start,
            rss_kb,
        });
    }
    // The largest sum; of two equal sums the command with the lower pid, so that one table always gives one answer.
    let largest = groups
        .into_values()
        .max_by(|a, b| a.rss_kb.cmp(&b.rss_kb).then(b.head.cmp(&a.head)))
        .map(|mut g| {
            let head = g.head;
            g.members
                .sort_by_key(|m| (m.pid != head, std::cmp::Reverse(m.rss_kb), m.pid));
            g
        });
    match largest {
        Some(group) if group.rss_kb > engine_kb => Choice::End { group, engine_kb },
        largest => Choice::Nothing {
            engine_kb: Some(engine_kb),
            largest,
        },
    }
}

/// The fields of `/proc/<pid>/stat` a look reads: `(state, parent, flags, start time)`. The command name is printed raw by the
/// kernel and may hold spaces and parentheses, so the fields start after the last `)`. `None` for a line that is too short or whose
/// numbers do not parse.
pub fn parse_stat(bytes: &[u8]) -> Option<(char, u32, u64, u64)> {
    let end = bytes.iter().rposition(|b| *b == b')')?;
    let rest = std::str::from_utf8(&bytes[end + 1..]).ok()?;
    // state ppid pgrp session tty tpgid flags minflt cminflt majflt cmajflt utime stime cutime cstime prio nice threads itreal starttime
    let f: Vec<&str> = rest.split_whitespace().collect();
    if f.len() < 20 {
        return None;
    }
    Some((
        f[0].chars().next()?,
        f[1].parse().ok()?,
        f[6].parse().ok()?,
        f[19].parse().ok()?,
    ))
}

/// The real and the effective user (`Uid:`) and the resident memory in kB (`VmRSS:`) of the bytes of `/proc/<pid>/status`. The
/// `Name:` line is raw bytes, so the file is read as lines of bytes. A `VmRSS` line in another unit than kB is not read.
pub fn parse_status(bytes: &[u8]) -> (Option<(u32, u32)>, Option<u64>) {
    let line = |name: &[u8]| {
        bytes
            .split(|b| *b == b'\n')
            .find_map(|l| l.strip_prefix(name))
            .and_then(|l| std::str::from_utf8(l).ok())
    };
    let users = line(b"Uid:").and_then(|l| {
        let mut f = l.split_whitespace();
        Some((f.next()?.parse().ok()?, f.next()?.parse().ok()?))
    });
    let rss_kb = line(b"VmRSS:").and_then(|l| {
        let mut f = l.split_whitespace();
        let n: u64 = f.next()?.parse().ok()?;
        (f.next() == Some("kB") && f.next().is_none()).then_some(n)
    });
    (users, rss_kb)
}

/// What the guard reads of the processes. The product's is [`ProcFs`]; a test counts the calls or gives a made-up table.
pub trait Scanner: Send {
    /// One look at every process. `engine` is the pid of the process the worker started: the engine, or the identity helper in
    /// front of it. `status` is read for that process and for the processes below it, the only ones [`look`] needs it of. `None`
    /// when the table cannot be listed.
    fn scan(&self, engine: u32) -> Option<Table>;
    /// Whether `pid` is still the process that had the start time `start`: `Some(true)` it is and it is not a zombie,
    /// `Some(false)` another process has the pid, `None` no such process (or a zombie: its memory is gone).
    fn same(&self, pid: u32, start: u64) -> Option<bool>;
    /// The command line of `pid` on one line, its arguments separated by one space; `None` when it cannot be read or is empty.
    fn command(&self, pid: u32) -> Option<String>;
    /// Whether `pid` runs the worker's own program: `Some(true)` when the file the kernel names as the program of `pid` is the
    /// same file as the worker's own, `Some(false)` when it is another file, `None` when one of the two cannot be read. The file
    /// itself is compared, never a name: a command can take any name. A scanner that does not know says `None`.
    fn own_program(&self, _pid: u32) -> Option<bool> {
        None
    }
    /// Whether the kernel said at the last look ([`Scanner::scan`]) that `pid` was forked and has not executed a program since
    /// ([`PF_FORKNOEXEC`]). The flag is read before the memory of the process is, so a process that is not flagged had started
    /// its program before its memory was read. A scanner that does not know says `false`.
    fn unstarted(&self, _pid: u32) -> bool {
        false
    }
    /// Issue 1356: the resident memory (`VmRSS`) of `pid` in kB, read now; the guard asks it of the worker itself. `None` when it
    /// cannot be read. A scanner that does not know says `None`.
    fn rss_kb(&self, _pid: u32) -> Option<u64> {
        None
    }
}

/// The process table of the machine (`/proc`, or another folder of the same shape for a test).
#[derive(Clone, Debug)]
pub struct ProcFs {
    root: PathBuf,
    /// The file of the worker's own program: the device and the inode behind `<root>/self/exe`, read once. `None` when it cannot
    /// be read: no process is then known to run it.
    own: Option<(u64, u64)>,
    /// The processes whose flags said at the last look that they were forked and have not executed a program since.
    unstarted: Arc<Mutex<BTreeSet<u32>>>,
    /// The pid of the worker ([`ProcFs::with_worker`]): 0 when it is not known. Nothing below it is read as left to process 1.
    worker: u32,
    /// Issue 590: the processes of the report's base leg, never in a look's table ([`ProcFs::with_base_leg`]).
    base_leg: crate::direct::report::base::LegPids,
}

impl Default for ProcFs {
    fn default() -> Self {
        Self::at(PathBuf::from("/proc"))
    }
}

/// The file behind the kernel's link to the program of a process (`<root>/<who>/exe`): its device and its inode. The link is
/// followed by the kernel to the file itself, whatever name the process was started under and wherever the file stands now.
fn program_file(root: &std::path::Path, who: &str) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let file = std::fs::metadata(root.join(who).join("exe")).ok()?;
    Some((file.dev(), file.ino()))
}

impl ProcFs {
    pub fn at(root: PathBuf) -> Self {
        let own = program_file(&root, "self");
        Self {
            root,
            own,
            unstarted: Arc::default(),
            worker: 0,
            base_leg: crate::direct::report::base::LegPids::global(),
        }
    }

    /// Says which process is the worker: a look then never reads what stands below it as left to process 1. The worker stands
    /// above the engine, so a look that names the engine knows it anyway; this holds where the engine has ended.
    #[must_use]
    pub fn with_worker(mut self, worker: u32) -> Self {
        self.worker = worker;
        self
    }

    /// Issue 590: a look leaves the processes of `leg` out of its table: the base leg of the clean-checkout test report runs as the engine's
    /// user while the engine works, and none of its processes is a command or an orphan of the engine. By default the set of every base leg
    /// of this agentd ([`LegPids::global`](crate::direct::report::base::LegPids::global)); a test names its own.
    #[must_use]
    pub fn with_base_leg(mut self, leg: crate::direct::report::base::LegPids) -> Self {
        self.base_leg = leg;
        self
    }

    fn stat(&self, pid: u32) -> Option<(char, u32, u64, u64)> {
        parse_stat(&std::fs::read(self.root.join(pid.to_string()).join("stat")).ok()?)
    }
}

impl Scanner for ProcFs {
    fn scan(&self, engine: u32) -> Option<Table> {
        // The flags are read here, with the table and before any `status`: what a look learns of the memory of a process is read
        // after what it learns of its flags.
        let mut unstarted = BTreeSet::new();
        let listed: Option<Table> = std::fs::read_dir(&self.root).ok().map(|dir| {
            dir.filter_map(Result::ok)
                .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
                .filter_map(|pid| {
                    let (state, ppid, flags, start) = self.stat(pid)?;
                    if self.base_leg.holds(pid, start) {
                        return None;
                    }
                    if flags & PF_FORKNOEXEC != 0 {
                        unstarted.insert(pid);
                    }
                    Some((
                        pid,
                        Proc {
                            pid,
                            ppid,
                            start,
                            state,
                            kernel: flags & PF_KTHREAD != 0,
                            users: None,
                            rss_kb: None,
                        },
                    ))
                })
                .collect()
        });
        // What the last look knew is replaced whole; a look that could not list the table knows of no such process.
        *self
            .unstarted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = unstarted;
        let mut table = listed?;
        if engine <= 1 {
            // No engine: nothing is below it, and no `status` is read.
            return Some(table);
        }
        let never = never_below(&table, engine, self.worker);
        // Issue 1356: what earlier commands left to process 1 is read too, for the total the guard reports and the rule of [`orphans`].
        let wanted: Vec<u32> = table
            .keys()
            .copied()
            .filter(|pid| {
                *pid == engine
                    || head_below(&table, engine, *pid, &never).is_some()
                    || head_left(&table, *pid, &never).is_some()
            })
            .collect();
        for pid in wanted {
            let Ok(status) = std::fs::read(self.root.join(pid.to_string()).join("status")) else {
                continue;
            };
            let (users, rss_kb) = parse_status(&status);
            if let Some(p) = table.get_mut(&pid) {
                p.users = users;
                p.rss_kb = rss_kb;
            }
        }
        Some(table)
    }

    fn same(&self, pid: u32, start: u64) -> Option<bool> {
        let (state, _, _, now) = self.stat(pid)?;
        if state == 'Z' || state == 'X' {
            return None;
        }
        Some(now == start)
    }

    fn command(&self, pid: u32) -> Option<String> {
        let bytes = std::fs::read(self.root.join(pid.to_string()).join("cmdline")).ok()?;
        let line = bytes
            .split(|b| *b == 0)
            .filter(|arg| !arg.is_empty())
            .map(String::from_utf8_lossy)
            .collect::<Vec<_>>()
            .join(" ");
        (!line.trim().is_empty()).then_some(line)
    }

    fn own_program(&self, pid: u32) -> Option<bool> {
        let own = self.own?;
        Some(program_file(&self.root, &pid.to_string())? == own)
    }

    fn unstarted(&self, pid: u32) -> bool {
        self.unstarted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&pid)
    }

    fn rss_kb(&self, pid: u32) -> Option<u64> {
        parse_status(&std::fs::read(self.root.join(pid.to_string()).join("status")).ok()?).1
    }
}

/// What came of the end of one process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// `SIGKILL` was sent to the process of the look. `pinned`: through the kernel's handle of that process.
    Signalled { pinned: bool },
    /// The process was gone before the signal: nothing was sent.
    Gone,
    /// Another process has the pid now: nothing was sent.
    Changed,
    /// The kernel refused the signal.
    Refused,
}

/// How the guard ends one process. The product's is [`KernelSignals`]; a test records the calls.
pub trait Signals: Send {
    /// Sends `SIGKILL` to `pid` when `same` says that it is still the process of the look. `same` is asked after the process was
    /// pinned, or right before the signal where the kernel pins nothing.
    fn end(&mut self, pid: u32, same: &dyn Fn() -> Option<bool>) -> Ended;
}

/// The kernel's signals: one process at a time, through a pidfd where the kernel gives one.
#[derive(Clone, Copy, Debug)]
pub struct KernelSignals {
    /// Ask the kernel for a handle of the process first. A test of the other path says `false`.
    pub handles: bool,
}

impl Default for KernelSignals {
    fn default() -> Self {
        Self { handles: true }
    }
}

impl Signals for KernelSignals {
    fn end(&mut self, pid: u32, same: &dyn Fn() -> Option<bool>) -> Ended {
        // Process 1 and anything that is no pid of one process (0 and below name groups to the kernel) are refused here once more.
        let Some(target) = i32::try_from(pid)
            .ok()
            .filter(|p| *p > 1)
            .and_then(Pid::from_raw)
        else {
            return Ended::Gone;
        };
        let handle = if self.handles {
            match pidfd_open(target, PidfdFlags::empty()) {
                Ok(fd) => Some(fd),
                Err(Errno::SRCH) => return Ended::Gone,
                // A kernel without the call, or one that refuses it here: the start time is read right before the signal instead.
                Err(_) => None,
            }
        } else {
            None
        };
        match same() {
            Some(true) => {}
            Some(false) => return Ended::Changed,
            None => return Ended::Gone,
        }
        let sent = match &handle {
            Some(fd) => pidfd_send_signal(fd, Signal::KILL),
            None => kill_process(target, Signal::KILL),
        };
        match sent {
            Ok(()) => Ended::Signalled {
                pinned: handle.is_some(),
            },
            Err(Errno::SRCH) => Ended::Gone,
            Err(_) => Ended::Refused,
        }
    }
}
