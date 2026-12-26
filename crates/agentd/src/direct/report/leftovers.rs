//! What the finished session leaves on the disk, and what the clean-checkout report frees of it before its checkout (issue 1346).
//!
//! The engine has ended and its work is committed, bundled, uploaded and copied (invariant 9) before the report step. [`free`] then empties:
//!
//! * the session's temp folder (`<agent data>/tmp`, the engine's `TMPDIR`). The folder stays;
//! * the npm cache below the engine's home ([`super::room::engine_caches`]);
//! * cargo's downloads in the cargo home agentd placed (`<home>/.cargo/registry` and `<home>/.cargo/git`);
//! * the cargo target folder agentd placed (`<agent data>/cargo-target`). The folder stays. A folder the deployment names
//!   (`AGENTD_CARGO_TARGET_DIR`) is not the run's own and stays as it is.
//!
//! Why nothing can need them: every later session of the run (a later slice, the repair session, the report session) and a `ham continue` have a
//! runtime session id of their own (`dispatcher::ids::runtime_session_id`), so another machine; behind the report step the end sequence
//! (`crate::direct`) reads agentd's own folders only; the container runtime has a home, a store and a run folder of its own; and a second
//! invocation on this machine makes the folders again and fetches or builds what it needs.
//!
//! A folder stays, with its size in the log, when a process still works in it (a running container that has a folder of it mounted too, where agentd may read its processes) or when a variable the report hands to its commands names a path
//! in it. Everything else in the engine's home (the harness's `.gitconfig`, `.m2/settings.xml`, `.cargo/config.toml` and `.hamh-toolchains`,
//! and every file of the engine's or the user's commands) stays, because the code does not show that nothing reads it; the log names the largest when the volume is short of room.
//! The work tree and the saved copies are in none of these folders.
//!
//! No size is read by a walk without a bound: one folder has [`ROOM_WALK`], and all folders of one list have [`WALKS_TIME`] together.

use crate::direct::cargo::{TARGET_FOLDER, home_dir};
use crate::direct::disk::{WalkBudget, used_bytes};
use crate::direct::prune::{empty_folder, make_folders_writable, remove_below};
use crate::direct::report::room::{DISK_PREFIX, ROOM_WALK, engine_caches, engine_tmp_of};
use crate::direct::report::volumes::DiskRule;
use harness_core::refusal::redact;
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long the walks of one list of folders may take together; a folder whose turn comes later is left out of the list.
pub const WALKS_TIME: Duration = Duration::from_secs(10);
/// How long the look for a process that works in one of the folders may take. A look that is not done by then keeps the folders.
const PROCESS_LOOK: Duration = Duration::from_secs(2);
/// The most folders of the home the log names.
const HOME_NAMED: usize = 8;
/// The most characters of a name the engine's side chose that a line keeps.
const NAME_CHARS: usize = 60;

/// The size of one folder or file: its name in a line, the bytes, and whether its walk was cut short (the bytes are then a lower bound).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub name: String,
    pub bytes: u64,
    pub cut: bool,
}

impl Held {
    /// `<name> <n> MiB`, or `<name> at least <n> MiB`.
    pub fn words(&self) -> String {
        let least = if self.cut { "at least " } else { "" };
        format!("{} {least}{} MiB", self.name, self.bytes >> 20)
    }
}

/// What [`free`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Freed {
    /// Each folder that was emptied, with the estimated bytes.
    pub freed: Vec<Held>,
    /// Each folder of the session that was left, with its size and why.
    pub left: Vec<(Held, &'static str)>,
    /// What stays in the engine's home, the largest first; empty when the volume has room, because nobody needs the sizes then.
    pub home: Vec<Held>,
    /// How many entries of the home no walk had time for.
    pub home_unmeasured: usize,
}

impl Freed {
    /// The log line: what was freed, what was left and why, and the largest entries of the home that stay.
    pub fn line(&self) -> String {
        let list = |items: &[Held]| items.iter().map(Held::words).collect::<Vec<_>>().join(", ");
        let mut parts = vec![if self.freed.is_empty() {
            "nothing of the finished session to free".to_string()
        } else {
            format!("freed {}", list(&self.freed))
        }];
        parts.extend(
            self.left
                .iter()
                .map(|(held, why)| format!("left {} ({why})", held.words())),
        );
        if !self.home.is_empty() || self.home_unmeasured > 0 {
            let shown = &self.home[..self.home.len().min(HOME_NAMED)];
            let more = match self.home.len() - shown.len() {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            let named = format!("{}{more}", list(shown));
            parts.push(format!(
                "left in the engine's home {}",
                with_unmeasured(named, self.home_unmeasured)
            ));
        }
        format!("direct report room: {}", parts.join("; "))
    }
}

/// The sizes of `folders` (name and path), the largest first: each walk bounded by [`ROOM_WALK`], all of them by [`WALKS_TIME`]. A link and a
/// path that cannot be read are left out; a plain file counts with its own blocks.
pub fn sizes(folders: Vec<(String, PathBuf)>) -> Vec<Held> {
    sizes_within(folders, WALKS_TIME).0
}

/// `list` with how many folders no walk had time for, when there are any.
fn with_unmeasured(list: String, unmeasured: usize) -> String {
    let folders = match unmeasured {
        0 => return list,
        1 => "1 folder was".to_string(),
        n => format!("{n} folders were"),
    };
    let sep = if list.is_empty() { "" } else { "; " };
    format!("{list}{sep}{folders} not measured in time")
}

/// [`sizes`] with `time` for all walks together, and how many folders that time left out.
fn sizes_within(folders: Vec<(String, PathBuf)>, time: Duration) -> (Vec<Held>, usize) {
    let until = Instant::now() + time;
    let mut unmeasured = 0;
    let mut held: Vec<Held> = folders
        .into_iter()
        .filter_map(|(name, path)| {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                unmeasured += 1;
                return None;
            }
            let meta = std::fs::symlink_metadata(&path).ok()?;
            let (bytes, whole) = if meta.is_dir() {
                let budget = WalkBudget {
                    entries: ROOM_WALK.entries,
                    time: ROOM_WALK.time.min(left),
                };
                used_bytes(&path, budget)?
            } else if meta.is_file() {
                (meta.blocks().saturating_mul(512), true)
            } else {
                return None;
            };
            Some(Held {
                name,
                bytes,
                cut: !whole,
            })
        })
        .collect();
    held.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    (held, unmeasured)
}

/// The entries of `dir` with `prefix` in front of their names, a name the engine's side chose redacted, without control characters and cut.
pub fn entries_of(dir: &Path, prefix: &str) -> Vec<(String, PathBuf)> {
    let Ok(listing) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    listing
        .flatten()
        .take(ROOM_WALK.entries)
        .map(|e| {
            let name: String = redact(&e.file_name().to_string_lossy())
                .chars()
                .filter(|c| !c.is_control())
                .take(NAME_CHARS)
                .collect();
            (format!("{prefix}{name}"), e.path())
        })
        .collect()
}

/// One folder of the session that may go: its name in the log, the folder agentd made that holds it, the entry below it, and whether only what
/// is in the entry goes.
struct Candidate {
    name: &'static str,
    root: PathBuf,
    rel: PathBuf,
    keep_folder: bool,
}

impl Candidate {
    fn path(&self) -> PathBuf {
        self.root.join(&self.rel)
    }

    /// Something is there to go: an entry, or for a folder that stays an entry in it.
    fn holds_something(&self) -> bool {
        let path = self.path();
        match std::fs::symlink_metadata(&path) {
            Ok(m) if self.keep_folder => {
                m.is_dir()
                    && std::fs::read_dir(&path).is_ok_and(|mut entries| entries.next().is_some())
            }
            Ok(_) => true,
            Err(_) => false,
        }
    }

    /// Removes it and returns the estimated bytes.
    fn remove(&self) -> u64 {
        if self.keep_folder {
            empty_folder(&self.path())
        } else {
            remove_below(&self.root, &self.rel).0
        }
    }
}

fn candidates(agent_data: &Path, home: &Path, npm_cache: Option<&str>) -> Vec<Candidate> {
    let below = |name, root: &Path, rel: PathBuf, keep_folder| Candidate {
        name,
        root: root.to_path_buf(),
        rel,
        keep_folder,
    };
    let mut out = Vec::new();
    // The engine's temp folder is the one beside its home, in the run's own folder; any other place is not agentd's to empty.
    if engine_tmp_of(home).is_some_and(|tmp| tmp.parent() == Some(agent_data)) {
        out.push(below(
            "the session's temp folder",
            agent_data,
            PathBuf::from("tmp"),
            true,
        ));
    }
    for rel in engine_caches(home, npm_cache) {
        out.push(below("the npm cache", home, rel, false));
    }
    if let Ok(cargo) = home_dir(home).strip_prefix(home) {
        for part in ["registry", "git"] {
            out.push(below("cargo's downloads", home, cargo.join(part), false));
        }
    }
    out.push(below(
        "the cargo target folder",
        agent_data,
        PathBuf::from(TARGET_FOLDER),
        true,
    ));
    out
}

/// The processes of the engine's side that [`worked_in`] looks for.
#[derive(Clone, Debug, Default)]
pub struct EngineProcesses {
    /// The user the engine runs as, when it is not agentd's own.
    pub uid: Option<u32>,
    /// The container runtime's long-lived processes, which the harness started (`StartupCtx::runtime_pids`).
    pub known: Vec<u32>,
}

impl EngineProcesses {
    /// The process `pid` of the table `proc` is a live process of the engine's user, none of the known ones and below none of them.
    fn is(&self, proc: &Path, pid: &std::ffi::OsStr) -> bool {
        let Some(uid) = self.uid else { return false };
        let status = status_of(proc, pid);
        field(&status, "Uid:") == Some(uid.to_string().as_str())
            && field(&status, "State:") != Some("Z")
            && !pid.to_str().is_some_and(|p| self.below_a_known(proc, p))
    }

    /// Whether the process `pid` is a known one or below one, to any depth, as `messages::reap::Reaper` shields them: what the container runtime
    /// starts later runs as the engine's user. A known process that is gone has nothing below it: its children have another parent by then.
    fn below_a_known(&self, proc: &Path, pid: &str) -> bool {
        let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
        let mut at = pid.parse::<u32>().ok();
        while let Some(pid) = at.filter(|p| *p > 0 && seen.insert(*p)) {
            let status = status_of(proc, pid.to_string().as_ref());
            if status.is_empty() {
                return false;
            }
            if self.known.contains(&pid) {
                return true;
            }
            at = field(&status, "PPid:").and_then(|p| p.parse().ok());
        }
        false
    }
}

/// `/proc/<pid>/status`; empty when the process is gone.
fn status_of(proc: &Path, pid: &std::ffi::OsStr) -> String {
    std::fs::read_to_string(proc.join(pid).join("status")).unwrap_or_default()
}

/// The first word behind `name` in a status file.
fn field<'a>(status: &'a str, name: &str) -> Option<&'a str> {
    let mut lines = status.lines();
    lines.find_map(|l| l.strip_prefix(name)?.split_whitespace().next())
}

/// Whether `mountinfo`, the mount table of a process (`/proc/<pid>/mountinfo`), has a mount whose source is in `folder`, as a container started
/// with a folder of the session has it. The table names a source by its path inside its file system, so the end of the folder's path is looked
/// for, at least its last three names; a match by chance only keeps a folder.
pub fn mounted_from(mountinfo: &str, folder: &Path) -> bool {
    let names: Vec<_> = folder.iter().skip(1).collect();
    let ends: Vec<PathBuf> = (0..names.len().saturating_sub(2))
        .map(|from| Path::new("/").join(names[from..].iter().collect::<PathBuf>()))
        .collect();
    mountinfo
        .lines()
        .filter_map(|l| l.split(' ').nth(3))
        .any(|source| ends.iter().any(|end| Path::new(source).starts_with(end)))
}

/// For each of `folders` whether a process works in it: its working directory, its program or one of its open files is there, or a folder of it
/// is mounted for the process ([`mounted_from`]). `None` when
/// the look was not done within [`PROCESS_LOOK`]. `proc` is the process table (`/proc`).
///
/// A process of the engine's user `engine.uid` that is there and whose links or mounts agentd may not read gives `None` as well, because
/// nothing shows that it works in none of them; `engine.known`, the container runtime's long-lived processes, are the harness's own, and they and
/// everything below them are passed over when they cannot be read. Any other process that cannot be read is passed over too: where the engine runs as agentd's own user (`engine.uid` is `None`), agentd's
/// own processes cannot be told from it.
pub fn worked_in(proc: &Path, folders: &[PathBuf], engine: &EngineProcesses) -> Option<Vec<bool>> {
    let until = Instant::now() + PROCESS_LOOK;
    // The kernel's links hold resolved paths. The folder's own name is not resolved: a link in its place is removed as a link.
    let real: Vec<Option<PathBuf>> = folders
        .iter()
        .map(|f| Some(f.parent()?.canonicalize().ok()?.join(f.file_name()?)))
        .collect();
    let mut used = vec![false; folders.len()];
    let mut mounted = vec![false; folders.len()];
    let mut tables: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut mark = |link: PathBuf| match std::fs::read_link(link) {
        Ok(to) => {
            for (used, folder) in used.iter_mut().zip(&real) {
                *used |= folder.as_ref().is_some_and(|f| to.starts_with(f));
            }
            true
        }
        // The process ended.
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    };
    for entry in std::fs::read_dir(proc).ok()?.flatten() {
        let name = entry.file_name();
        if !name.as_encoded_bytes().iter().all(u8::is_ascii_digit) {
            continue;
        }
        let process = entry.path();
        // Reading its working directory needs the same right as reading its program, its files and its mounts.
        let read = mark(process.join("cwd"));
        if !read && engine.is(proc, &name) {
            return None;
        }
        mark(process.join("exe"));
        // Each mount namespace once.
        if std::fs::read_link(process.join("ns/mnt")).is_ok_and(|ns| tables.insert(ns))
            && let Ok(table) = std::fs::read_to_string(process.join("mountinfo"))
        {
            for (mounted, folder) in mounted.iter_mut().zip(folders) {
                *mounted |= mounted_from(&table, folder);
            }
        }
        for file in std::fs::read_dir(process.join("fd"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if Instant::now() > until {
                return None;
            }
            mark(file.path());
        }
        if Instant::now() > until {
            return None;
        }
    }
    Some(used.iter().zip(mounted).map(|(u, m)| *u || m).collect())
}

/// Frees what the finished session left (the module's documentation has the list and the reasons) and, when the volume of the engine's home is
/// still below the mark of `rule`, measures what stays there: a walk every report would wait for otherwise. `env` is the engine's environment that reaches the report's commands. Blocking: the caller runs it on a blocking thread.
pub fn free(
    agent_data: &Path,
    home: &Path,
    env: &BTreeMap<String, String>,
    engine: &EngineProcesses,
    rule: &DiskRule,
) -> Freed {
    let mut out = Freed::default();
    let found: Vec<Candidate> = candidates(
        agent_data,
        home,
        env.get("npm_config_cache").map(String::as_str),
    )
    .into_iter()
    .filter(Candidate::holds_something)
    .collect();
    let paths: Vec<PathBuf> = found.iter().map(Candidate::path).collect();
    let used = worked_in(Path::new("/proc"), &paths, engine);
    for (i, c) in found.iter().enumerate() {
        let path = &paths[i];
        // The commands get an npm cache of the report's own in place of the one the engine's variable names.
        let named = env.iter().any(|(k, v)| {
            k != "npm_config_cache" && v.contains(path.display().to_string().as_str())
        });
        let why = match &used {
            _ if named => Some("a setting of the report's commands names it"),
            None => Some("whether a process works in it could not be read"),
            Some(used) if used[i] => Some("a process still works in it"),
            Some(_) => None,
        };
        let mut left = |why| {
            let held = sizes(vec![(c.name.to_string(), path.clone())]).pop();
            out.left.extend(held.map(|held| (held, why)));
        };
        if let Some(why) = why {
            left(why);
            continue;
        }
        let bytes = c.remove();
        if c.holds_something() {
            left("a part of it could not be removed");
        }
        match out.freed.iter_mut().find(|f| f.name == c.name) {
            Some(f) => f.bytes = f.bytes.saturating_add(bytes),
            None => out.freed.push(Held {
                name: c.name.to_string(),
                bytes,
                cut: false,
            }),
        }
    }
    if rule.probe.read(home).is_some_and(|v| v.below(rule.low_mb)) {
        (out.home, out.home_unmeasured) = sizes_within(entries_of(home, "~/"), WALKS_TIME);
    }
    out
}

/// How the name of the report's work folder starts; a new ULID follows.
pub const REPORT_FOLDER: &str = "report-";

/// Removes the folder `dir` of a report with everything in it. A tool can leave folders nobody may write to (Go's module cache has mode 0555),
/// where the first removal stops: the folders are made writable and it is tried again. `Err` says what stays and why. Blocking.
pub fn remove_report_folder(dir: &Path) -> Result<(), String> {
    let remove = || match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    if remove().is_ok() {
        return Ok(());
    }
    make_folders_writable(dir);
    remove().map_err(|e| {
        let held = sizes(vec![(dir.display().to_string(), dir.to_path_buf())]).pop();
        let what = held.map_or_else(|| dir.display().to_string(), |h| h.words());
        format!("direct report room: {what} stays: {e}")
    })
}

/// The work folders that a report of this run left in `run_folder`, the run's folder on the workspace volume, when a crash ended it (issue 1346):
/// the volume can outlive the session. Only a folder of exactly such a name is one; a link or a file is none.
pub fn left_report_folders(run_folder: &Path) -> Vec<PathBuf> {
    let ours = |name: &std::ffi::OsStr| {
        let id = name.to_str().and_then(|n| n.strip_prefix(REPORT_FOLDER));
        id.is_some_and(|id| {
            id.len() == 26
                && id
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        })
    };
    std::fs::read_dir(run_folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| ours(&e.file_name()) && e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect()
}

/// How many folders the words about little room name.
const LARGEST: usize = 5;
/// The longest text of a notice the run screen shows whole (`ham_core::notice::NOTICE_MAX_CHARS`).
const NOTICE_CHARS: usize = 160;
/// The container runtime's store (`images/worker-python/ham-containers`).
const CONTAINER_STORE: &str = "/var/lib/ham-containers";

/// What the report says when a volume is below its mark before its first command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LittleRoom {
    /// The volume with its figures and the five largest folders on it.
    pub words: String,
    /// [`LittleRoom::words`] as the line of the log and of the first step.
    pub line: String,
    /// The two notices of the run: the volume, and as many of the folders as a notice holds.
    pub notices: [String; 2],
}

/// The folders that may hold the room, with their names: the entries of the run's folder and of the engine's home, the report's checkout, the
/// work tree's folder `workspace`, the shared scratch folders and the container runtime's store.
fn may_hold(agent_data: &Path, work: &Path, workspace: &Path) -> Vec<(String, PathBuf)> {
    let mut out = vec![
        ("the report's checkout".to_string(), work.join("checkout")),
        (
            "the work tree's folder".to_string(),
            workspace.to_path_buf(),
        ),
        (
            "the container store".to_string(),
            PathBuf::from(CONTAINER_STORE),
        ),
    ];
    out.extend(
        crate::sandbox::SHARED_TMP
            .iter()
            .map(|d| (d.to_string(), PathBuf::from(d))),
    );
    out.extend(entries_of(&agent_data.join("home"), "~/"));
    out.extend(
        entries_of(agent_data, "")
            .into_iter()
            .filter(|(name, path)| name != "home" && path != work),
    );
    out
}

/// The words about little room when the volume of the report's work folder `work` or of the commands' temp folder `tmp` is below its mark
/// before the first command; `None` when both have room. Blocking, bounded by [`WALKS_TIME`].
pub fn little_room(
    rule: &DiskRule,
    agent_data: &Path,
    work: &Path,
    tmp: &Path,
    workspace: &Path,
) -> Option<LittleRoom> {
    little_room_within(rule, agent_data, work, tmp, workspace, WALKS_TIME)
}

/// [`little_room`] with `time` for the walks of its folders (test hook: a test gives a time that is over).
#[doc(hidden)]
pub fn little_room_within(
    rule: &DiskRule,
    agent_data: &Path,
    work: &Path,
    tmp: &Path,
    workspace: &Path,
    time: Duration,
) -> Option<LittleRoom> {
    let (path, name, volume) = [
        (work, "the report's volume"),
        (tmp, "the temp folder's volume"),
    ]
    .into_iter()
    .filter_map(|(path, name)| Some((path, name, rule.probe.read(path)?)))
    .find(|(_, _, v)| v.below(rule.low_mb))?;
    let figures = format!("{} on {name}", volume.figures());
    let device = std::fs::metadata(path).ok()?.dev();
    let folders = may_hold(agent_data, work, workspace)
        .into_iter()
        .filter(|(_, p)| {
            std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && m.dev() == device)
        })
        .collect();
    let (mut largest, unmeasured) = sizes_within(folders, time);
    largest.truncate(LARGEST);
    let words: Vec<String> = largest.iter().map(Held::words).collect();
    // The notice names as many of them as it holds with the words about the rest.
    let second = (0..=words.len())
        .rev()
        .map(|n| {
            let more = match words.len() - n {
                0 => String::new(),
                left => format!(" and {left} more"),
            };
            let named = match format!("{}{more}", words[..n].join(", ")) {
                none if none.is_empty() && unmeasured == 0 => "none could be read".to_string(),
                named => with_unmeasured(named, unmeasured),
            };
            format!("Largest folders beside the test report: {named}.")
        })
        .find(|text| text.chars().count() <= NOTICE_CHARS)
        .unwrap_or_default();
    let room = if volume.empty() {
        "has no room left"
    } else {
        "is short of room"
    };
    let words = format!(
        "{figures}, which {room}; the largest folders: {}",
        with_unmeasured(words.join(", "), unmeasured)
    );
    Some(LittleRoom {
        line: format!("{DISK_PREFIX}before the first command {words}"),
        words,
        notices: [
            format!("Little room for the test report: {figures}. Its commands run anyway."),
            second,
        ],
    })
}
