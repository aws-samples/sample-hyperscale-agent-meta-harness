//! The worktree: restored from a local path or a git bundle
//! into `<root>/<run>/<agent>/repo` on branch `harness/<run>/<agent>`; the profiles' hidden paths
//! are moved aside for the turn; the turn is committed and bundled.

use crate::checked_write::{FileCalls, Host};
use crate::leave_out::{
    CommitIgnore, Ignored, IndexEntry, Scan, Scanned, flagged, fresh_name, index_entries,
    scan_entries,
};
use harness_protocol::bundle_header::is_object_id;
use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, fchmod, fstat, openat, statat};
use rustix::io::Errno;
use std::collections::{BTreeSet, HashMap};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use tokio::process::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    /// `<workspace root>/<run>/<agent>`: the repo, hidden-path stash and turn bundles.
    pub root: PathBuf,
    pub repo: PathBuf,
    pub branch: String,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WsError {
    #[error("workspace I/O: {0}")]
    Io(String),
    #[error("git: {0}")]
    Git(String),
    #[error("hidden path {0:?} must be a relative path inside the repository")]
    Hidden(String),
    /// The checkout is no longer the repository the run started with: `.git` moved or redirected, or a settings file that does not read as it
    /// did. No git call of agentd's runs in it ([`check_git_dir`], [`GitState`]).
    #[error("the repository is not the one the run started with: {0}")]
    Untrusted(String),
    /// The session's storage refused the data of a write agentd made itself: errno 28 at the create, the write, the sync, the close or
    /// the rename, or at a removal or a folder the write of the git settings makes before them.
    /// The file the write was for stands as it stood, and nothing says that the repository changed.
    #[error("the session's storage refused the write of {file} ({step}: {text})")]
    StorageRefused {
        /// The file, as a path below the checkout: `.git/config`, `.git/info/attributes` or `.git/info/exclude`.
        file: String,
        /// The step that was refused (`crate::checked_write::replace`, or `crate::checked_write::BEFORE_STEPS`).
        step: &'static str,
        /// The system's words.
        text: String,
    },
}

fn io(e: std::io::Error) -> WsError {
    WsError::Io(e.to_string())
}

/// Files a test run generates that are never a role's work.
/// Listed in every
/// worktree's `.git/info/exclude`, so the turn commit never tracks them. A file the repository already tracks stays tracked.
pub const GENERATED: &[&str] = &["__pycache__/", "*.py[cod]"];

/// The build folder of cargo (and of Maven and Gradle): a Rust run in a repository with no.gitignore would otherwise commit gigabytes.
/// It is listed beside [`GENERATED`] unless the user turned the default off.
pub const BUILD_OUTPUT: &str = "target/";

/// Issue 1345: the folder an install step writes its packages to, at any depth. A test command that runs `npm ci` in a repository with no
/// .gitignore otherwise gave the end commit and every copy of the work thousands of package files.
pub const INSTALL_OUTPUT: &str = "node_modules/";

/// Issue 1345: the build folder at the root of the checkout (a coverage report, a Gradle build). Listed only when the commit the session
/// starts on tracks no file under `build/` ([`exclude_install_output`], which each session's set-up runs): a project that commits files
/// there keeps its folder as it is.
pub const ROOT_BUILD: &str = "/build/";

/// What [`exclude_install_output`] listed in `.git/info/exclude`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstallOutput {
    /// [`ROOT_BUILD`] is listed: the head tracks no file under `build/`.
    pub root_build: bool,
}

impl InstallOutput {
    /// The line of the worker's log that says what set-up listed.
    pub fn log_line(self) -> String {
        if self.root_build {
            format!(
                "direct worktree: listed {INSTALL_OUTPUT} and {ROOT_BUILD} in .git/info/exclude"
            )
        } else {
            format!(
                "direct worktree: listed {INSTALL_OUTPUT} in .git/info/exclude; {ROOT_BUILD} is not listed because the head tracks \
                 files under build/"
            )
        }
    }
}

/// The bytes of `.git/info/exclude` with each of `entries` that no line equals yet added at its end, one line each, or `None` when every
/// entry is listed already. A last line without its line end gets one first. The file's own bytes are kept as they are, also when they
/// are not UTF-8 text.
fn with_entries(current: &[u8], entries: &[&str]) -> Option<Vec<u8>> {
    let listed = |entry: &str| {
        current
            .split(|b| *b == b'\n')
            .any(|l| l.strip_suffix(b"\r").unwrap_or(l) == entry.as_bytes())
    };
    let missing: Vec<&str> =
        entries
            .iter()
            .copied()
            .filter(|entry| !listed(entry))
            .fold(Vec::new(), |mut v, entry| {
                if !v.contains(&entry) {
                    v.push(entry);
                }
                v
            });
    if missing.is_empty() {
        return None;
    }
    let mut bytes = current.to_vec();
    if !bytes.is_empty() && !bytes.ends_with(b"\n") {
        bytes.push(b'\n');
    }
    for entry in missing {
        bytes.extend_from_slice(entry.as_bytes());
        bytes.push(b'\n');
    }
    Some(bytes)
}

/// Lists [`GENERATED`] and [`BUILD_OUTPUT`] in the worktree's `.git/info/exclude` (creating `.git/info` when the clone
/// has none), one line each however often it runs.
pub fn exclude_generated(wt: &Worktree) -> Result<(), WsError> {
    exclude_generated_with(wt, true)
}

/// [`exclude_generated`], with the build folder `target/` listed only when `build_output` is true: `false`
/// leaves it to the repository's own ignore files. Run setup calls it before the engine starts.
pub fn exclude_generated_with(wt: &Worktree, build_output: bool) -> Result<(), WsError> {
    exclude_generated_with_calls(wt, build_output, &Host)
}

/// [`exclude_generated_with`] with the file calls of its write given, so that a test can answer one as the session's storage did.
///
/// The entries that are missing are written in one checked write (issue 1025, `crate::checked_write::replace`): the file's text with
/// them added goes to a new file beside it, which is synced, closed with the close read, and renamed over it. A write the session's
/// storage refuses is [`WsError::StorageRefused`] for `.git/info/exclude`, and the file then stands as it stood: no refusal leaves it
/// empty or without the lines it had. Nothing is written when every entry is listed. A name at `exclude` that is not a plain file (a
/// link) is read as an empty file and replaced, never followed.
pub fn exclude_generated_with_calls(
    wt: &Worktree,
    build_output: bool,
    calls: &dyn FileCalls,
) -> Result<(), WsError> {
    std::fs::create_dir_all(wt.repo.join(".git/info")).map_err(io)?;
    let mut entries: Vec<&str> = GENERATED.to_vec();
    if build_output {
        entries.push(BUILD_OUTPUT);
    }
    let path = wt.repo.join(".git/info/exclude");
    let current = match std::fs::symlink_metadata(&path) {
        Ok(m) if m.file_type().is_file() => read_opt(&path)?.unwrap_or_default(),
        Ok(_) => Vec::new(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(io(e)),
    };
    match with_entries(&current, &entries) {
        Some(bytes) => put_file(calls, &path, "info/exclude", &bytes),
        None => Ok(()),
    }
}

/// Issue 1345: lists [`INSTALL_OUTPUT`], and [`ROOT_BUILD`] when the head tracks no file under `build/`, in the worktree's
/// `.git/info/exclude`, so that neither the end commit (`git add -A`) nor a copy of the work (`direct::snapshot` copies the file before
/// each of its own `add -A`) takes in untracked install or build output. Run setup calls it right after [`exclude_generated_with`]; the
/// entries are independent of `run.exclude_target_dir`. A project keeps a folder with a `.gitignore` line `!node_modules/` or
/// `!/build/`: git reads a `.gitignore` before this file. A file a commit tracks stays tracked.
pub async fn exclude_install_output(wt: &Worktree) -> Result<InstallOutput, WsError> {
    exclude_install_output_with_calls(wt, &Host).await
}

/// [`exclude_install_output`] with the file calls of its write given. One `git ls-tree` of the head reads whether it tracks anything under
/// `build/`; a head that names no commit yet tracks nothing. The entries that are missing are written in one checked write of their own
/// (issue 1025), so a refusal of the session's storage leaves the file as [`exclude_generated_with`] left it and is
/// [`WsError::StorageRefused`] for `.git/info/exclude`.
pub async fn exclude_install_output_with_calls(
    wt: &Worktree,
    calls: &dyn FileCalls,
) -> Result<InstallOutput, WsError> {
    check_git_dir(&wt.repo)?;
    // One read of the head: a head that names no commit yet (`ls-tree` fails) tracks nothing.
    let head_tracks_build = git(
        &wt.repo,
        &["ls-tree", "--name-only", "HEAD", "--", "build/"],
    )
    .await
    .is_ok_and(|out| !out.is_empty());
    let listed = InstallOutput {
        root_build: !head_tracks_build,
    };
    let mut entries = vec![INSTALL_OUTPUT];
    if listed.root_build {
        entries.push(ROOT_BUILD);
    }
    std::fs::create_dir_all(wt.repo.join(".git/info")).map_err(io)?;
    let path = wt.repo.join(".git/info/exclude");
    let current = match std::fs::symlink_metadata(&path) {
        Ok(m) if m.file_type().is_file() => read_opt(&path)?.unwrap_or_default(),
        Ok(_) => Vec::new(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(io(e)),
    };
    if let Some(bytes) = with_entries(&current, &entries) {
        put_file(calls, &path, "info/exclude", &bytes)?;
    }
    Ok(listed)
}

fn layout(workspace_root: &Path, run: &str, agent: &str) -> Worktree {
    let root = workspace_root.join(run).join(agent);
    Worktree {
        repo: root.join("repo"),
        branch: format!("harness/{run}/{agent}"),
        root,
    }
}

/// Settings on every agentd git call: the engine may have written hooks or a hooksPath, an
/// fsmonitor command or system and global config, none of which may run when agentd commits.
/// `core.fileMode=true` whatever `.git/config` says: the turn commit records the exec bit a file has.
/// No signing program (`commit.gpgSign`), no global attributes file and no `ext::` transport is used either, so a setting for one of them in a
/// configuration file that slipped past [`GitState`] has nothing to start.
pub(crate) const GIT_GUARDS: &[&str] = &[
    "-c",
    "safe.directory=*",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.fileMode=true",
    "-c",
    "core.attributesFile=/dev/null",
    "-c",
    "commit.gpgSign=false",
    "-c",
    "tag.gpgSign=false",
    "-c",
    "protocol.ext.allow=never",
];

/// The variables of agentd's own environment that a git call keeps: where to find the programs git starts, the language and time zone of its
/// messages, and the temp folder it was given. Nothing else of agentd's environment reaches a git call, so no `AWS_*` or `AGENTD_*` value,
/// credential variable or `GIT_*` setting of the process can be read by a program a repository setting starts.
pub(crate) fn passes_to_git(name: &str) -> bool {
    matches!(name, "PATH" | "LANG" | "LANGUAGE" | "TZ" | "TMPDIR") || name.starts_with("LC_")
}

/// A git call in `dir` with agentd's guards and a cleaned environment: no system or global configuration, no prompt, and only the variables of
/// [`passes_to_git`]. The caller adds the author and, for a private repository, `GIT_DIR` and the like.
fn git_command(dir: &Path, args: &[&str]) -> Command {
    git_command_of(dir, args)
}

/// [`git_command`] for arguments of any kind, a path that is no UTF-8 text among them.
fn git_command_of<S: AsRef<std::ffi::OsStr>>(dir: &Path, args: &[S]) -> Command {
    let mut cmd = Command::new("git");
    guarded_args(&mut cmd, args);
    clean_git_env(&mut cmd);
    cmd.current_dir(dir);
    cmd
}

/// [`GIT_GUARDS`] and the call's own arguments. Issue 1549: a call that lists differences names a submodule whose commit moved whatever
/// `.gitmodules` says (`ignore = all` hides it, and git lets no `-c` setting for all submodules outrank that file). `status` is left as it is:
/// it names a staged move by itself, and with the option it would also name an edit inside a submodule, which no commit can take.
fn guarded_args<S: AsRef<std::ffi::OsStr>>(cmd: &mut Command, args: &[S]) {
    let lists = args.first().is_some_and(|a| {
        ["diff", "diff-index", "diff-tree"]
            .iter()
            .any(|n| a.as_ref() == *n)
    });
    let (name, rest) = args.split_at(usize::from(lists));
    cmd.args(GIT_GUARDS)
        .args(name)
        .args(lists.then_some("--ignore-submodules=none"))
        .args(rest);
}

/// The environment of every agentd git call: only the variables of [`passes_to_git`], no system or global configuration, no prompt.
fn clean_git_env(cmd: &mut Command) {
    cmd.env_clear();
    for (name, value) in std::env::vars_os() {
        if name.to_str().is_some_and(passes_to_git) {
            cmd.env(name, value);
        }
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0");
}

/// [`git_command`] for a call that is started outside `dir`: the process starts in `/`, and git itself changes to `dir` (`-C`).
/// Starting a process in a directory waits until the new process has changed to it, and in a work tree whose file system stopped answering
/// that wait cannot be ended; a git that hangs in its own change of directory is ended with its process group. A `dir` that is no
/// absolute path is started in as before.
fn git_command_outside(dir: &Path, args: &[&str]) -> Command {
    if !dir.is_absolute() {
        return git_command(dir, args);
    }
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir);
    guarded_args(&mut cmd, args);
    clean_git_env(&mut cmd);
    cmd.current_dir("/");
    cmd
}

async fn git(dir: &Path, args: &[&str]) -> Result<String, WsError> {
    git_bytes(dir, args)
        .await
        .map(|b| String::from_utf8_lossy(&b).trim().to_string())
}

/// Who the engine's work is committed as.
pub const AGENT_AUTHOR: (&str, &str) = ("ham agent", "agent@harness.invalid");

/// Who the harness's own commits are made as, so a
/// reader of the history can tell them from the engine's.
pub const HARNESS_AUTHOR: (&str, &str) = ("ham harness", "harness@harness.invalid");

async fn git_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>, WsError> {
    git_bytes_as(dir, args, AGENT_AUTHOR).await
}

async fn git_bytes_as(dir: &Path, args: &[&str], who: (&str, &str)) -> Result<Vec<u8>, WsError> {
    let out = git_command(dir, args)
        .env("GIT_AUTHOR_NAME", who.0)
        .env("GIT_AUTHOR_EMAIL", who.1)
        .env("GIT_COMMITTER_NAME", who.0)
        .env("GIT_COMMITTER_EMAIL", who.1)
        .output()
        .await
        .map_err(|e| WsError::Git(format!("git {}: {e}", args.first().unwrap_or(&""))))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(WsError::Git(format!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            err.trim()
        )));
    }
    Ok(out.stdout)
}

/// Runs git in `dir` with agentd's guards, the harness as author, and `envs` added: the snapshot repository's `GIT_DIR`,
/// `GIT_WORK_TREE` and `GIT_INDEX_FILE` (`direct::snapshot`). The output is trimmed.
pub(crate) async fn git_with_env(
    dir: &Path,
    args: &[&str],
    envs: &[(&str, &Path)],
) -> Result<String, WsError> {
    harness_git(git_command(dir, args), args, envs).await
}

/// [`git_with_env`] started outside `dir` ([`git_command_outside`]): the git calls of the copies of the work that no look of the copy task
/// bounds (the copy of the end), so a work tree that stopped answering cannot hold the caller in the start of a process.
pub(crate) async fn git_with_env_outside(
    dir: &Path,
    args: &[&str],
    envs: &[(&str, &Path)],
) -> Result<String, WsError> {
    harness_git(git_command_outside(dir, args), args, envs).await
}

/// [`git_with_env_outside`] whose whole output comes back as bytes, untrimmed: the listing of a tree with its NUL separators, the
/// bytes of a blob.
pub(crate) async fn git_bytes_with_env(
    dir: &Path,
    args: &[&str],
    envs: &[(&str, &Path)],
) -> Result<Vec<u8>, WsError> {
    let mut cmd = git_command_outside(dir, args);
    cmd.env("GIT_AUTHOR_NAME", HARNESS_AUTHOR.0)
        .env("GIT_AUTHOR_EMAIL", HARNESS_AUTHOR.1)
        .env("GIT_COMMITTER_NAME", HARNESS_AUTHOR.0)
        .env("GIT_COMMITTER_EMAIL", HARNESS_AUTHOR.1);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = output_in_own_group(cmd, args).await?;
    if !out.status.success() {
        return Err(WsError::Git(format!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(out.stdout)
}

/// Ends the process group of a git call when the call is dropped before git has ended. `kill_on_drop` ends the one process agentd
/// started; a git that started a helper of its own (`git bundle create` starts `git pack-objects`) left that helper running when the
/// copy task was aborted or the copy of the end was given up, and on a large repository it packed on for seconds beside the end of the
/// session. [`Self::disarm`] is called once git has ended, so a group id that the system gives out again is never signalled.
struct KillGroup(Option<rustix::process::Pid>);

impl KillGroup {
    /// Guards the group of `child`, which was started in a process group of its own (`process_group(0)`).
    fn of(child: &tokio::process::Child) -> Self {
        Self(
            child
                .id()
                .and_then(|pid| i32::try_from(pid).ok())
                .and_then(rustix::process::Pid::from_raw),
        )
    }

    /// The group, while the guard is armed.
    fn group(&self) -> Option<rustix::process::Pid> {
        self.0
    }

    /// git has ended: nothing is left to end.
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for KillGroup {
    fn drop(&mut self) {
        if let Some(group) = self.0.take() {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
    }
}

/// Runs `cmd`, a git call, in a process group of its own and returns its whole output. When the call is dropped before git has ended
/// (the copy task was aborted, the copy of the end was given up), git and every helper it started are ended ([`KillGroup`]).
pub(crate) async fn output_in_own_group(
    mut cmd: Command,
    args: &[&str],
) -> Result<std::process::Output, WsError> {
    let what = args.first().copied().unwrap_or("");
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        // An aborted snapshot must not leave its git behind.
        .kill_on_drop(true);
    let child = cmd
        .spawn()
        .map_err(|e| WsError::Git(format!("git {what}: {e}")))?;
    let mut guard = KillGroup::of(&child);
    let out = child
        .wait_with_output()
        .await
        .map_err(|e| WsError::Git(format!("git {what}: {e}")));
    if out.is_ok() {
        guard.disarm();
    }
    out
}

/// How long [`output_in_own_group_until`] waits, once it ended a call, for the call's process to be reaped and for the other processes of its
/// group to be gone (review of issue 1494).
const GROUP_GONE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// [`output_in_own_group`] that `stop` ends too (review of issue 1494: the cancel of the clean-checkout test report). When `stop` comes first,
/// the call and every helper it started (a clone from a bundle starts `git index-pack --fix-thin --stdin`) are killed with their group
/// ([`KillGroup`]), the call's process is reaped, and the answer is `Ok(None)` once no process of the group is alive, or after
/// [`GROUP_GONE_WAIT`]: a caller that then removes the folder the call wrote finds no writer of the group left. A call that ended first gives
/// its output, as [`output_in_own_group`] does.
pub(crate) async fn output_in_own_group_until(
    mut cmd: Command,
    args: &[&str],
    stop: impl std::future::Future<Output = ()>,
) -> Result<Option<std::process::Output>, WsError> {
    let what = args.first().copied().unwrap_or("");
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let child = cmd
        .spawn()
        .map_err(|e| WsError::Git(format!("git {what}: {e}")))?;
    let mut guard = KillGroup::of(&child);
    let out = child.wait_with_output();
    tokio::pin!(out);
    tokio::pin!(stop);
    tokio::select! {
        biased;
        r = &mut out => {
            let r = r.map_err(|e| WsError::Git(format!("git {what}: {e}")));
            if r.is_ok() {
                guard.disarm();
            }
            return r.map(Some);
        }
        () = &mut stop => {}
    }
    let group = guard.group();
    // The drop kills the whole group.
    drop(guard);
    let until = tokio::time::Instant::now() + GROUP_GONE_WAIT;
    let _ = tokio::time::timeout_at(until, &mut out).await;
    if let Some(g) = group {
        while group_has_a_live_process(g.as_raw_nonzero().get())
            && tokio::time::Instant::now() < until
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
    Ok(None)
}

/// Whether a process of the group `group` is alive: one whose `/proc/<pid>/stat` names that group and whose state is not a zombie's.
fn group_has_a_live_process(group: i32) -> bool {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return false;
    };
    dir.filter_map(Result::ok)
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .any(|pid| {
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                return false;
            };
            // `pid (comm) state ppid pgrp ...`: the name is cut at its last `)`.
            let Some((_, rest)) = stat.rsplit_once(") ") else {
                return false;
            };
            let mut fields = rest.split_whitespace();
            let state = fields.next();
            let pgrp = fields.nth(1).and_then(|g| g.parse::<i32>().ok());
            !matches!(state, Some("Z" | "X")) && pgrp == Some(group)
        })
}

async fn harness_git(
    mut cmd: Command,
    args: &[&str],
    envs: &[(&str, &Path)],
) -> Result<String, WsError> {
    cmd.env("GIT_AUTHOR_NAME", HARNESS_AUTHOR.0)
        .env("GIT_AUTHOR_EMAIL", HARNESS_AUTHOR.1)
        .env("GIT_COMMITTER_NAME", HARNESS_AUTHOR.0)
        .env("GIT_COMMITTER_EMAIL", HARNESS_AUTHOR.1);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = output_in_own_group(cmd, args).await?;
    if !out.status.success() {
        return Err(WsError::Git(format!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// How long a git that was given up has to end once its group was told to ([`git_with_env_until`]).
pub(crate) const GIT_END_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

/// [`git_with_env`] for a caller that may give the call up. git runs in a process group of its own. When
/// the time to give up comes before git has ended, the group is ended and git is waited for, at most [`GIT_END_LIMIT`], before this returns:
/// the caller never goes on while a git it started still writes to the repository, and a git that waits on a file system that does not
/// answer is not waited for without a limit. The process is started outside `dir` ([`git_command_outside`]), so the start itself never
/// waits on the work tree.
pub(crate) async fn git_with_env_until(
    dir: &Path,
    args: &[&str],
    envs: &[(&str, &Path)],
    give_up: &crate::direct::snapshot::GiveUp,
) -> Result<String, WsError> {
    git_with_env_until_input(dir, args, envs, None, give_up).await
}

/// [`git_with_env_until`] with `input` written to git's standard input, which is closed after it (the commits a
/// `git pack-objects --revs` packs). The same process group, the same give-up, and the same end of the whole group when the call is
/// dropped before git has ended.
pub(crate) async fn git_with_env_until_input(
    dir: &Path,
    args: &[&str],
    envs: &[(&str, &Path)],
    input: Option<&[u8]>,
    give_up: &crate::direct::snapshot::GiveUp,
) -> Result<String, WsError> {
    let input = match input {
        Some(bytes) => GitInput::Bytes(bytes),
        None => GitInput::None,
    };
    git_until_ended_by(
        dir,
        args,
        envs,
        input,
        give_up,
        rustix::process::Signal::KILL,
    )
    .await
}

/// Test hook: [`git_with_env_until`] whose group and process are ended with `end` in place of `SIGKILL` once the call is
/// given up. A stand-in git that ignores `end` stays after its group was ended, so a test reaches the words of a git that was still
/// there after [`GIT_END_LIMIT`] with a real process; every agentd call ends git with `SIGKILL`.
#[doc(hidden)]
pub async fn git_until_ended_by_for_tests(
    dir: &Path,
    args: &[&str],
    envs: &[(&str, &Path)],
    give_up: &crate::direct::snapshot::GiveUp,
    end: rustix::process::Signal,
) -> Result<String, WsError> {
    git_until_ended_by(dir, args, envs, GitInput::None, give_up, end).await
}

/// [`git_with_env_until_input`] with the signal that ends git once the call is given up.
async fn git_until_ended_by(
    dir: &Path,
    args: &[&str],
    envs: &[(&str, &Path)],
    input: GitInput<'_>,
    give_up: &crate::direct::snapshot::GiveUp,
    end: rustix::process::Signal,
) -> Result<String, WsError> {
    let what = args.first().copied().unwrap_or("");
    match git_fed_until_ended_by(dir, args, envs, input, give_up, end).await? {
        GitEnd::Done(out) => Ok(out),
        GitEnd::Refused(text) => Err(WsError::Git(format!("git {what}: {text}"))),
        GitEnd::GivenUp { gone } => Err(WsError::Git(format!(
            "git {what}: given up before it had ended{}",
            if gone {
                ""
            } else {
                "; the process was still there 2 s after it was ended"
            }
        ))),
    }
}

/// What the standard input of a git call is ([`git_fed_until`]).
pub(crate) enum GitInput<'a> {
    /// Nothing: the null device.
    None,
    /// Bytes agentd holds, written into a pipe that is closed after them (the commits a `git pack-objects --revs` packs, the
    /// pack names a `git pack-objects --stdin-packs` reads).
    Bytes(&'a [u8]),
    /// A file agentd opened, handed to git as it is, read from the position the file stands at: the bundle of a look from the
    /// byte after its header (`git index-pack --stdin`). Nothing of the file passes through agentd's memory, and no pipe can fill.
    File(std::fs::File),
}

/// How a git call that may be given up ended ([`git_fed_until`]). A caller that must tell a git that refused from a
/// git that ran out of time reads it here; [`git_with_env_until_input`] makes one error of both, as it always did.
pub(crate) enum GitEnd {
    /// git ended with 0: its output, trimmed.
    Done(String),
    /// git ended with another exit status: what it wrote to its standard error, trimmed.
    Refused(String),
    /// The time to give up came before git had ended: its group was ended. `gone` says whether the process was gone within
    /// [`GIT_END_LIMIT`].
    GivenUp { gone: bool },
}

/// One git call with agentd's guards and the harness as author, in a process group of its own, that ends when `give_up`
/// says so and whose whole group is ended when the call is dropped before git has ended ([`KillGroup`]); its standard input is
/// `input`. The process is started outside `dir` ([`git_command_outside`]). An error is a git that could not be started or
/// waited for; every way git itself can end is a [`GitEnd`].
pub(crate) async fn git_fed_until(
    dir: &Path,
    args: &[&str],
    envs: &[(&str, &Path)],
    input: GitInput<'_>,
    give_up: &crate::direct::snapshot::GiveUp,
) -> Result<GitEnd, WsError> {
    git_fed_until_ended_by(
        dir,
        args,
        envs,
        input,
        give_up,
        rustix::process::Signal::KILL,
    )
    .await
}

/// [`git_fed_until`] with the signal that ends the group and git once the call is given up: `SIGKILL` for every agentd call, another
/// one only through [`git_until_ended_by_for_tests`].
async fn git_fed_until_ended_by(
    dir: &Path,
    args: &[&str],
    envs: &[(&str, &Path)],
    input: GitInput<'_>,
    give_up: &crate::direct::snapshot::GiveUp,
    end: rustix::process::Signal,
) -> Result<GitEnd, WsError> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let what = args.first().copied().unwrap_or("");
    let mut cmd = git_command_outside(dir, args);
    let (fed, input) = match input {
        GitInput::None => (std::process::Stdio::null(), None),
        GitInput::Bytes(bytes) => (std::process::Stdio::piped(), Some(bytes)),
        GitInput::File(file) => (std::process::Stdio::from(file), None),
    };
    cmd.env("GIT_AUTHOR_NAME", HARNESS_AUTHOR.0)
        .env("GIT_AUTHOR_EMAIL", HARNESS_AUTHOR.1)
        .env("GIT_COMMITTER_NAME", HARNESS_AUTHOR.0)
        .env("GIT_COMMITTER_EMAIL", HARNESS_AUTHOR.1)
        .stdin(fed)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| WsError::Git(format!("git {what}: {e}")))?;
    // Armed from here on, so a look whose future is dropped (the copy task was aborted) ends the whole group too.
    let mut guard = KillGroup::of(&child);
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let mut stdin = child.stdin.take();
    let ended = {
        let run = async {
            let mut out = Vec::new();
            let mut err = Vec::new();
            let read_out = async {
                if let Some(pipe) = stdout.as_mut() {
                    let _ = pipe.read_to_end(&mut out).await;
                }
            };
            let read_err = async {
                if let Some(pipe) = stderr.as_mut() {
                    let _ = pipe.read_to_end(&mut err).await;
                }
            };
            let write_in = async {
                if let (Some(bytes), Some(mut pipe)) = (input, stdin.take()) {
                    let _ = pipe.write_all(bytes).await;
                    let _ = pipe.shutdown().await;
                }
            };
            let ((), (), (), status) = tokio::join!(write_in, read_out, read_err, child.wait());
            (status, out, err)
        };
        give_up.run(run).await
    };
    let Some((status, out, err)) = ended else {
        // The whole group: git starts helpers of its own.
        if let Some(group) = guard.group() {
            let _ = rustix::process::kill_process_group(group, end);
        }
        if end == rustix::process::Signal::KILL {
            let _ = child.start_kill();
        } else if let Some(pid) = guard.group() {
            // The group's id is git's process id (`process_group(0)`).
            let _ = rustix::process::kill_process(pid, end);
        }
        let gone = tokio::time::timeout(GIT_END_LIMIT, child.wait())
            .await
            .is_ok();
        if gone {
            // git was waited for: its group id may be given out again.
            guard.disarm();
        }
        return Ok(GitEnd::GivenUp { gone });
    };
    let status = status.map_err(|e| WsError::Git(format!("git {what}: {e}")))?;
    // git has ended and was waited for.
    guard.disarm();
    if !status.success() {
        return Ok(GitEnd::Refused(
            String::from_utf8_lossy(&err).trim().to_string(),
        ));
    }
    Ok(GitEnd::Done(
        String::from_utf8_lossy(&out).trim().to_string(),
    ))
}

/// One git call of agentd's own plumbing (the DOX starter commit, `direct::dox`): the guards and the cleaned environment of every agentd git call, the
/// harness as author and committer, `vars` (text values such as a commit date) and, when given, a private index file in place of the repository's.
/// The whole output comes back, the exit status included: the caller decides what a non-zero exit means.
pub(crate) async fn git_plumbing(
    dir: &Path,
    args: &[&str],
    vars: &[(&str, &str)],
    index: Option<&Path>,
) -> Result<std::process::Output, WsError> {
    git_plumbing_os(dir, args, vars, index).await
}

/// [`git_plumbing`] whose arguments may be paths that are no UTF-8 text (the message file of `commit-tree -F` in the run's private
/// folder, whatever that folder's name is).
pub(crate) async fn git_plumbing_os<S: AsRef<std::ffi::OsStr>>(
    dir: &Path,
    args: &[S],
    vars: &[(&str, &str)],
    index: Option<&Path>,
) -> Result<std::process::Output, WsError> {
    let mut cmd = git_command_of(dir, args);
    cmd.env("GIT_AUTHOR_NAME", HARNESS_AUTHOR.0)
        .env("GIT_AUTHOR_EMAIL", HARNESS_AUTHOR.1)
        .env("GIT_COMMITTER_NAME", HARNESS_AUTHOR.0)
        .env("GIT_COMMITTER_EMAIL", HARNESS_AUTHOR.1)
        .kill_on_drop(true);
    for (k, v) in vars {
        cmd.env(k, v);
    }
    if let Some(index) = index {
        cmd.env("GIT_INDEX_FILE", index);
    }
    cmd.output().await.map_err(|e| {
        let what = args
            .first()
            .map(|a| a.as_ref().to_string_lossy().into_owned())
            .unwrap_or_default();
        WsError::Git(format!("git {what}: {e}"))
    })
}

/// [`git_plumbing`] with the file `input` as the standard input of the call. The
/// file is opened by agentd and handed to git as an open file: no shell and no pipe that could fill.
pub(crate) async fn git_plumbing_fed(
    dir: &Path,
    args: &[&str],
    vars: &[(&str, &str)],
    input: &Path,
) -> Result<std::process::Output, WsError> {
    let what = args.first().copied().unwrap_or("");
    let file = std::fs::File::open(input)
        .map_err(|e| WsError::Git(format!("git {what}: the input cannot be read: {e}")))?;
    let mut cmd = git_command(dir, args);
    cmd.env("GIT_AUTHOR_NAME", HARNESS_AUTHOR.0)
        .env("GIT_AUTHOR_EMAIL", HARNESS_AUTHOR.1)
        .env("GIT_COMMITTER_NAME", HARNESS_AUTHOR.0)
        .env("GIT_COMMITTER_EMAIL", HARNESS_AUTHOR.1)
        .stdin(std::process::Stdio::from(file))
        .kill_on_drop(true);
    for (k, v) in vars {
        cmd.env(k, v);
    }
    cmd.output()
        .await
        .map_err(|e| WsError::Git(format!("git {what}: {e}")))
}

/// Names that make git read its configuration, objects or refs from another directory when they sit inside `.git`. A linked worktree has them
/// in its own folder under `.git/worktrees/`, never in `.git` itself, so a clone's `.git` has none of them.
const REDIRECTS: &[&str] = &["commondir", "gitdir"];

/// What `<repo>/.git` is, said as the reason it cannot be trusted; `None` when it is the repository's own plain directory with no redirect in it.
///
/// The engine owns the checkout for the whole run. Git reads its configuration from wherever `.git` points: `.git` can be replaced by a file
/// that names a directory of the engine's (`gitdir: <path>`), and a `commondir` file inside `.git` names another one. In both the configuration
/// is the engine's, and a clean filter it defines in it is a program agentd's `git add -A` starts, outside the engine's sandbox and with
/// agentd's rights. [`GitState`] cannot help there: the files it puts back are not the ones git reads.
pub fn git_dir_problem(repo: &Path) -> Option<String> {
    let git_dir = repo.join(".git");
    let meta = match std::fs::symlink_metadata(&git_dir) {
        Ok(m) => m,
        Err(e) => return Some(format!(".git cannot be read: {e}")),
    };
    let ft = meta.file_type();
    if ft.is_symlink() {
        return Some(".git is a link, not the repository's own directory".to_string());
    }
    if !ft.is_dir() {
        return Some(
            ".git is a file naming another directory, not the repository's own directory"
                .to_string(),
        );
    }
    for name in REDIRECTS {
        if std::fs::symlink_metadata(git_dir.join(name)).is_ok() {
            return Some(format!(
                ".git holds a {name} file that names another directory"
            ));
        }
    }
    None
}

/// [`git_dir_problem`] as an error: the check before any agentd git call on the engine's repository.
pub fn check_git_dir(repo: &Path) -> Result<(), WsError> {
    match git_dir_problem(repo) {
        Some(why) => Err(WsError::Untrusted(why)),
        None => Ok(()),
    }
}

/// `git rev-parse --show-toplevel` of the worktree: the directory the engine's session starts in.
pub async fn toplevel(wt: &Worktree) -> Result<String, WsError> {
    check_git_dir(&wt.repo)?;
    git(&wt.repo, &["rev-parse", "--show-toplevel"]).await
}

fn copy_tree(src: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let (from, to) = (entry.path(), dest.join(entry.file_name()));
        let ft = entry.file_type()?;
        if ft.is_dir() {
            copy_tree(&from, &to)?;
        } else if ft.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(&from)?, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Copies `src` into the worktree, reusing a worktree the session already has (fast path).
pub async fn prepare_local(
    workspace_root: &Path,
    run: &str,
    agent: &str,
    src: &Path,
) -> Result<Worktree, WsError> {
    let wt = layout(workspace_root, run, agent);
    if wt.repo.join(".git").exists() {
        return Ok(wt);
    }
    copy_tree(src, &wt.repo).map_err(io)?;
    if !wt.repo.join(".git").exists() {
        git(&wt.repo, &["init", "-q", "-b", "main"]).await?;
        git(&wt.repo, &["add", "-A"]).await?;
        git(
            &wt.repo,
            &["commit", "-q", "--allow-empty", "-m", "harness: base"],
        )
        .await?;
    }
    git(&wt.repo, &["checkout", "-q", "-B", &wt.branch]).await?;
    Ok(wt)
}

/// Gives the worktree's repository a local identity, the one the engine's work is committed as ([`AGENT_AUTHOR`]), so that `git commit`
/// in the engine's shell works with no author or committer variable; the engine's home gets the same identity as its global one
/// ([`write_global_identity`]). Idempotent; it leaves every other setting alone.
/// The harness's own commits keep [`HARNESS_AUTHOR`] through the environment, which outranks this configuration.
pub async fn set_repo_identity(wt: &Worktree) -> Result<(), WsError> {
    check_git_dir(&wt.repo)?;
    git(&wt.repo, &["config", "user.name", AGENT_AUTHOR.0]).await?;
    git(&wt.repo, &["config", "user.email", AGENT_AUTHOR.1]).await?;
    Ok(())
}

/// What [`write_global_identity`] did with `<home>/.gitconfig`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlobalIdentity {
    /// The file was made, with [`AGENT_AUTHOR`].
    Written,
    /// Something was at the path already (the file of an earlier invocation of the run, one the engine changed, a directory or a link): it
    /// is left as it is.
    Kept,
}

/// The engine's global git configuration: [`AGENT_AUTHOR`] and nothing else.
fn global_identity_text() -> String {
    format!(
        "# The identity the engine's work is committed as. A repository's own user.name and user.email outrank it.\n[user]\n\tname = {}\n\temail = {}\n",
        AGENT_AUTHOR.0, AGENT_AUTHOR.1
    )
}

/// Gives the engine the run's agent identity ([`AGENT_AUTHOR`]) as its global git identity: `<home>/.gitconfig`, the file git reads for
/// `--global` when `HOME` is the engine's home, so `git config --global user.name` in the engine's shell answers it and a repository the
/// engine makes commits as the agent. An engine that finds no global identity can copy one, such as the newest commit's author, which can
/// be the harness's own. No author or committer variable and no `GIT_CONFIG_GLOBAL` is set: a repository's own `user.name` (a test
/// fixture's) and a fixture home that a test names in `HOME` keep precedence. The engine's home is the run's and outlives an invocation,
/// so the file is made only when nothing is at the path ([`FileCalls::create`]: `O_EXCL` and `O_NOFOLLOW`, so no link is followed), and
/// what is there is kept. A file whose write or close was refused is taken away again, so a later invocation never keeps half of it.
pub fn write_global_identity(
    calls: &dyn FileCalls,
    home: &Path,
) -> std::io::Result<GlobalIdentity> {
    let path = home.join(".gitconfig");
    let mut file = match calls.create(&path, 0o644) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Ok(GlobalIdentity::Kept);
        }
        Err(e) => return Err(e),
    };
    let written = calls.write(&mut file, global_identity_text().as_bytes());
    let closed = calls.close(file);
    if let Err(e) = written.and(closed) {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(GlobalIdentity::Written)
}

/// One folder of [`crate::engine::launch::git_safe_directories`] as a value of git's configuration syntax: in double quotes, with `\` and
/// `"` escaped as git reads them. `None` for a folder whose name holds a control character, such as a line break: git's syntax has no
/// plain form for it, so it is left out of the file.
pub fn gitconfig_value(value: &str) -> Option<String> {
    if value.chars().any(char::is_control) {
        return None;
    }
    Some(format!(
        "\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

/// The engine's global git configuration (issue 1214): [`AGENT_AUTHOR`] as in [`global_identity_text`], then a `[safe]` section with one
/// `directory` line for each of `safe` that git's syntax can hold ([`gitconfig_value`]), in their order.
fn engine_gitconfig_text(safe: &[String]) -> String {
    let mut text = global_identity_text();
    let values: Vec<String> = safe.iter().filter_map(|v| gitconfig_value(v)).collect();
    if !values.is_empty() {
        text.push_str(
            "# The run's own folders, where git works whoever the folders belong to. A command that names its own HOME or GIT_CONFIG_GLOBAL reads none of them.\n[safe]\n",
        );
        for v in values {
            text.push_str(&format!("\tdirectory = {v}\n"));
        }
    }
    text
}

/// Gives the engine's home its global git configuration: the agent identity of [`write_global_identity`] and, in the same file, the run's
/// safe folders for git (`safe`, the values of [`crate::engine::launch::git_safe_directories`]) as a `[safe]` section (issue 1214). git
/// reads `<home>/.gitconfig` for both engines, so no `GIT_` variable is added to the engine's environment: simple-git 4.1 and newer refuse
/// a task whose `.env()` carries one. The rules of [`write_global_identity`] hold: the file is made only when nothing is at the path
/// ([`FileCalls::create`]: `O_EXCL` and `O_NOFOLLOW`, mode 0644), what is there is kept as it is and never read ([`GlobalIdentity::Kept`]:
/// git then takes the safe folders from that file as it stands), a refused write or close takes the half file away again, and a missing
/// home is an error. The clean-checkout report's home keeps [`write_global_identity`], the identity alone.
pub fn write_engine_gitconfig(
    calls: &dyn FileCalls,
    home: &Path,
    safe: &[String],
) -> std::io::Result<GlobalIdentity> {
    let path = home.join(".gitconfig");
    let mut file = match calls.create(&path, 0o644) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Ok(GlobalIdentity::Kept);
        }
        Err(e) => return Err(e),
    };
    let written = calls.write(&mut file, engine_gitconfig_text(safe).as_bytes());
    let closed = calls.close(file);
    if let Err(e) = written.and(closed) {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(GlobalIdentity::Written)
}

/// Clones a git bundle into the worktree, reusing one the session already has.
pub async fn prepare_from_bundle(
    workspace_root: &Path,
    run: &str,
    agent: &str,
    bundle: &Path,
) -> Result<Worktree, WsError> {
    prepare_from_bundle_state(workspace_root, run, agent, bundle, None)
        .await
        .map(|(wt, _)| wt)
}

/// Whether an earlier invocation of the run left its checkout on this machine. [`prepare_from_bundle_state`] then returns that
/// checkout as it is and restores nothing, whatever bundle it is given.
pub fn checkout_left(workspace_root: &Path, run: &str, agent: &str) -> bool {
    layout(workspace_root, run, agent)
        .repo
        .join(".git")
        .exists()
}

/// The folder every restore is made in, beside the place of the checkout.
/// It holds a repository only while a restore is being made, or after one failed or was cut.
const RESTORE_STAGE: &str = "repo.restoring";

/// The steps of a restore that takes no base, in `stage`: the clone of `bundle` without a checkout and the checkout of its
/// HEAD on `branch`, or of its first ref when the bundle has no HEAD. The tree is written once, as in [`restore_above_base`].
async fn restore_alone(
    root: &Path,
    stage: &Path,
    branch: &str,
    bundle: &Path,
) -> Result<(), WsError> {
    let (bundle_arg, stage_arg) = (bundle.display().to_string(), stage.display().to_string());
    git(
        root,
        &["clone", "-q", "--no-checkout", &bundle_arg, &stage_arg],
    )
    .await?;
    // A bundle without HEAD clones to an unborn HEAD; start from its first ref instead.
    let head = match git(stage, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).await {
        Ok(sha) => sha,
        Err(_) => {
            let heads = git(stage, &["bundle", "list-heads", &bundle_arg]).await?;
            heads
                .split_whitespace()
                .next()
                .ok_or_else(|| WsError::Git("bundle has no refs".into()))?
                .to_string()
        }
    };
    git(stage, &["checkout", "-q", "-B", branch, &head]).await?;
    Ok(())
}

/// Issue 905: the check of a restored tree before it is moved into place: every file the index of `stage` tracks must have been written
/// whole. A checkout that cannot create a file (a name longer than the file system takes) or cannot finish writing one (a full disk,
/// errno 28; a file-size limit) says so on its error output, leaves what it wrote, keeps the file's index entry with empty stat data and
/// still ends with exit 0, and `git status` then reads the tree as clean. git fills an entry's stat data only after a complete write, so
/// an entry whose ctime is `0:0` and whose inode is 0 (`git ls-files --debug -z`) is a file not written whole; a tracked file that is not
/// in the tree (`git ls-files --deleted -z`) fails the check too. The error names the first such file in the index's order. A file
/// written whole that reads as modified (a line-ending rule of the repository makes a freshly written file do so) has its stat data and
/// is no failure.
async fn check_restored_tree(stage: &Path) -> Result<(), WsError> {
    let missing = git_bytes(stage, &["ls-files", "--deleted", "-z"]).await?;
    let missing: std::collections::HashSet<&[u8]> = missing
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .collect();
    let listed = git_bytes(stage, &["ls-files", "--debug", "-z"]).await?;
    let entries = unwritten_entries(&listed)?;
    // `--deleted` lists only entries of the index, so every missing file is among `entries`.
    let mut bad = entries
        .iter()
        .filter(|(path, unwritten)| *unwritten || missing.contains(path))
        .map(|(path, _)| *path);
    match bad.next() {
        None => Ok(()),
        Some(first) => Err(WsError::Git(format!(
            "the checkout did not finish writing {}, which the commit holds ({} file(s) not written whole)",
            String::from_utf8_lossy(first),
            1 + bad.count()
        ))),
    }
}

/// The entries of `git ls-files --debug -z` in the index's order: each path, and whether git left its stat data empty (ctime `0:0` and
/// inode 0: a file the checkout did not write whole). Each path ends with a NUL and is followed by five lines of stat data (ctime, mtime,
/// dev and ino, uid and gid, size and flags), each ending with a newline; the next path starts right after them. `None` when the output
/// does not read that way.
fn stat_written(listed: &[u8]) -> Option<Vec<(&[u8], bool)>> {
    let mut entries = Vec::new();
    let mut rest = listed;
    while !rest.is_empty() {
        let end = rest.iter().position(|b| *b == 0)?;
        let path = &rest[..end];
        rest = &rest[end + 1..];
        let mut stat_end = 0;
        for _ in 0..5 {
            stat_end += rest[stat_end..].iter().position(|b| *b == b'\n')? + 1;
        }
        let stat = std::str::from_utf8(&rest[..stat_end]).ok()?;
        rest = &rest[stat_end..];
        let field = |name: &str| {
            stat.split(['\n', '\t'])
                .find_map(|part| part.trim().strip_prefix(name))
                .map(str::trim)
        };
        let unwritten = field("ctime:")? == "0:0" && field("ino:")? == "0";
        entries.push((path, unwritten));
    }
    Some(entries)
}

/// [`stat_written`] of the output of `git ls-files --debug -z`, or the error of an index that does not read that way: the check then
/// fails closed, so a git whose layout of that output changed refuses every restore and never passes a tree cut short.
fn unwritten_entries(listed: &[u8]) -> Result<Vec<(&[u8], bool)>, WsError> {
    stat_written(listed).ok_or_else(|| {
        WsError::Git("ls-files --debug: the index of the restored tree cannot be read".into())
    })
}

/// Test hook: [`unwritten_entries`] of a recorded `git ls-files --debug -z` listing, each path with whether git left its stat
/// data empty, so a test pins the layout the check reads and its rule. The product never calls it.
#[doc(hidden)]
pub fn unwritten_entries_for_tests(listed: &[u8]) -> Result<Vec<(Vec<u8>, bool)>, WsError> {
    unwritten_entries(listed).map(|e| e.into_iter().map(|(p, u)| (p.to_vec(), u)).collect())
}

/// Test hook: [`check_restored_tree`] of a repository a test made, so a test reaches each half of the check alone. The
/// product never calls it.
#[doc(hidden)]
pub async fn check_restored_tree_for_tests(stage: &Path) -> Result<(), WsError> {
    check_restored_tree(stage).await
}

/// Makes a restore in [`RESTORE_STAGE`] and moves it to the place of the checkout only when it is whole: what a
/// restore that failed or was cut left there is removed first (no engine has run in it: an engine starts only after the rename), the
/// steps of the restore run in the stage, [`check_restored_tree`] checks the tree, and only then is the stage renamed to `wt.repo`. A
/// step, the check or the rename that fails removes the stage again and leaves the place of the checkout as it was.
async fn restore_staged(wt: &Worktree, bundle: &Path, base: Option<&Path>) -> Result<(), WsError> {
    let stage = wt.root.join(RESTORE_STAGE);
    remove(&stage).map_err(io)?;
    let made = async {
        match base {
            Some(base) => restore_above_base(&wt.root, &stage, &wt.branch, bundle, base).await?,
            None => restore_alone(&wt.root, &stage, &wt.branch, bundle).await?,
        }
        check_restored_tree(&stage).await
    }
    .await;
    if let Err(e) = made {
        // The space is given back at once; when that fails the next invocation removes it before it clones.
        let _ = remove(&stage);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&stage, &wt.repo) {
        let _ = remove(&stage);
        return Err(WsError::Io(format!(
            "the restored repository could not be moved to {}: {e}",
            wt.repo.display()
        )));
    }
    Ok(())
}

/// The three steps of a restore that takes the base first, in `stage`: the clone of `base` without a checkout, the fetch of every
/// ref of `bundle` under `refs/restore/`, and the checkout of the bundle's first ref on `branch`.
async fn restore_above_base(
    root: &Path,
    stage: &Path,
    branch: &str,
    bundle: &Path,
    base: &Path,
) -> Result<(), WsError> {
    let (base_arg, bundle_arg, stage_arg) = (
        base.display().to_string(),
        bundle.display().to_string(),
        stage.display().to_string(),
    );
    git(
        root,
        &["clone", "-q", "--no-checkout", &base_arg, &stage_arg],
    )
    .await?;
    git(
        stage,
        &[
            "fetch",
            "-q",
            "--no-tags",
            &bundle_arg,
            "+refs/*:refs/restore/*",
        ],
    )
    .await?;
    let heads = git(stage, &["bundle", "list-heads", &bundle_arg]).await?;
    let head = heads
        .split_whitespace()
        .next()
        .ok_or_else(|| WsError::Git("bundle has no refs".into()))?
        .to_string();
    git(stage, &["checkout", "-q", "-B", branch, &head]).await?;
    Ok(())
}

/// [`prepare_from_bundle`], and whether this call made the checkout: `false` is a checkout an earlier invocation of the run left, which the engine
/// has worked in since.
///
/// With `base`, `bundle` is a copy of the work that holds what the run changed and needs what the bundle the run started from
/// holds. The base is cloned first, without a checkout; the copy is fetched into it, every ref it names under `refs/restore/` (so the
/// commit to check out is there whatever the copy calls it; nothing reads those refs afterwards); and the first ref of the copy is
/// checked out on the harness branch, so the tree is written once. git itself checks that the base holds what the copy needs.
///
/// That restore is all or nothing. Its three steps are made in a folder beside the place of the checkout ([`RESTORE_STAGE`]), which
/// is renamed into place after the checkout. A step that fails, and a machine that is ended between two steps, leaves no repository
/// where the next invocation looks for the checkout of an earlier one: a clone of the base alone stands at the base's head and has
/// no file in its tree, and it would be returned as the work. The next invocation removes what was left and restores again.
///
/// Issue 905: the restore without `base` (the run's own start bundle, or a copy that needs no start bundle) is made the same way,
/// all or nothing ([`restore_staged`]): the bundle is cloned without a checkout in the stage, its HEAD (or first ref) is checked out on
/// the harness branch, and both restores move the stage into place only after [`check_restored_tree`] found every tracked file in the
/// tree written whole (a write the checkout began and could not finish, a full disk or a file-size limit, fails it too). On a failure
/// the place of the checkout is unchanged and the error names the first file that was not written whole, or else the step that failed.
pub async fn prepare_from_bundle_state(
    workspace_root: &Path,
    run: &str,
    agent: &str,
    bundle: &Path,
    base: Option<&Path>,
) -> Result<(Worktree, bool), WsError> {
    let wt = layout(workspace_root, run, agent);
    if checkout_left(workspace_root, run, agent) {
        // A checkout of an earlier invocation of the run: the engine has had it since, and it must still be the repository's own directory.
        check_git_dir(&wt.repo)?;
        return Ok((wt, false));
    }
    std::fs::create_dir_all(&wt.root).map_err(io)?;
    restore_staged(&wt, bundle, base).await?;
    Ok((wt, true))
}

/// Paths moved out of the repository for one turn.
#[derive(Debug, Default)]
pub struct Hidden {
    names: Vec<String>,
    /// `(relative path, original, stash)` of every path that existed and was moved aside.
    moved: Vec<(String, PathBuf, PathBuf)>,
}

impl Hidden {
    /// Issue 1354: the hidden paths of the turn, as [`hide_paths`] took them: what sets them aside again after they were put back.
    pub fn names(&self) -> BTreeSet<String> {
        self.names.iter().cloned().collect()
    }

    /// The hidden paths that existed at launch and were moved aside, sorted.
    pub fn quarantined(&self) -> Vec<String> {
        let mut v: Vec<String> = self.moved.iter().map(|(n, _, _)| n.clone()).collect();
        v.sort();
        v
    }
}

/// A profile's hidden path: a relative path, or a directory written as `<dir>/**`. Any other glob
/// is refused, so a pattern can never silently match nothing.
fn hidden_path(p: &str) -> Result<String, WsError> {
    let path = p.strip_suffix("/**").unwrap_or(p);
    if path.contains(['*', '?', '[', ']']) {
        return Err(WsError::Hidden(p.to_string()));
    }
    check_relative(path).map_err(|_| WsError::Hidden(p.to_string()))?;
    Ok(path.to_string())
}

fn check_relative(p: &str) -> Result<(), WsError> {
    let path = Path::new(p);
    if p.is_empty()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(WsError::Hidden(p.to_string()));
    }
    Ok(())
}

/// The hidden paths of each worktree's current turn, by repository path, as [`hide_paths`] last
/// moved them aside. It lives in agentd's memory, which the engine user cannot write (the stash and
/// the worktree root are the engine's during the turn), so [`apply_staged_exec`] can leave a
/// restored hidden file exactly as it was.
static HIDDEN_NAMES: LazyLock<Mutex<HashMap<PathBuf, Vec<String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn hidden_names(repo: &Path) -> Vec<String> {
    HIDDEN_NAMES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(repo)
        .cloned()
        .unwrap_or_default()
}

/// Moves every existing hidden path to `<root>/hidden/` so the engine cannot load it.
pub fn hide_paths(wt: &Worktree, paths: &BTreeSet<String>) -> Result<Hidden, WsError> {
    let paths: BTreeSet<String> = paths
        .iter()
        .map(|p| hidden_path(p))
        .collect::<Result<_, _>>()?;
    HIDDEN_NAMES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(wt.repo.clone(), paths.iter().cloned().collect());
    let stash = wt.root.join("hidden");
    let mut hidden = Hidden::default();
    for p in &paths {
        hidden.names.push(p.clone());
        let src = wt.repo.join(p);
        if std::fs::symlink_metadata(&src).is_ok() {
            let dest = stash.join(p);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(io)?;
            }
            std::fs::rename(&src, &dest).map_err(io)?;
            hidden.moved.push((p.clone(), src, dest));
        }
    }
    Ok(hidden)
}

fn remove(p: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
        Ok(_) => std::fs::remove_file(p),
        Err(_) => Ok(()),
    }
}

/// Drops whatever the engine wrote at hidden paths and puts the originals back.
pub fn restore_hidden(wt: &Worktree, hidden: Hidden) -> Result<(), WsError> {
    for name in &hidden.names {
        remove(&wt.repo.join(name)).map_err(io)?;
    }
    for (_, original, stashed) in hidden.moved {
        if let Some(parent) = original.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        std::fs::rename(&stashed, &original).map_err(io)?;
    }
    let _ = std::fs::remove_dir_all(wt.root.join("hidden"));
    Ok(())
}

/// Who a turn's work is, for the trailers of agentd's `harness: turn N` commit ([`commit_turn_as`]):
/// the turn's role (`TurnSpec.role`), its agent (`InvocationRequest.agent_id`) and, when the turn names
/// one, its task. The commit's subject and author stay `harness: turn N` and [`AGENT_AUTHOR`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnAuthor<'a> {
    pub role: &'a str,
    pub agent: &'a str,
    pub task: Option<&'a str>,
}

/// A trailer value agentd writes: 1 to 128 characters of `[A-Za-z0-9._:/@+-]`. Anything else (a
/// newline that would start a forged trailer, a control character, a space) is left out, never
/// rewritten.
fn trailer_value(v: &str) -> Option<&str> {
    let ok = !v.is_empty()
        && v.len() <= 128
        && v.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._:/@+-".contains(&c));
    ok.then_some(v)
}

/// The message of a turn commit: `harness: turn <n>`, and with an author a blank line and the trailers
/// `Ham-Role`, `Ham-Agent`, `Ham-Turn` and `Ham-Task` (each valid value; no task unless the turn names one).
pub fn turn_message(turn: u32, by: Option<&TurnAuthor<'_>>) -> String {
    let mut m = format!("harness: turn {turn}");
    if let Some(b) = by {
        let mut trailers: Vec<String> = Vec::new();
        if let Some(r) = trailer_value(b.role) {
            trailers.push(format!("Ham-Role: {r}"));
        }
        if let Some(a) = trailer_value(b.agent) {
            trailers.push(format!("Ham-Agent: {a}"));
        }
        trailers.push(format!("Ham-Turn: {turn}"));
        if let Some(t) = b.task.and_then(trailer_value) {
            trailers.push(format!("Ham-Task: {t}"));
        }
        m.push_str("\n\n");
        m.push_str(&trailers.join("\n"));
    }
    m
}

/// Commits every change as `harness: turn <n>`; with no change it returns HEAD unchanged.
pub async fn commit_turn(wt: &Worktree, turn: u32) -> Result<String, WsError> {
    commit_turn_with(wt, turn, None, None, None, None)
        .await
        .map(|(sha, _, _)| sha)
}

/// [`commit_turn`], with the trailers that name who the turn's work is ([`turn_message`]), so a reader of
/// the history (an evaluator, the role record) can tell which role wrote it even when the role cannot run
/// git itself. A turn whose work the engine already committed, or that changed nothing, makes no commit.
pub async fn commit_turn_as(
    wt: &Worktree,
    turn: u32,
    by: &TurnAuthor<'_>,
) -> Result<String, WsError> {
    commit_turn_with(wt, turn, Some(by), None, None, None)
        .await
        .map(|(sha, _, _)| sha)
}

/// [`commit_turn_as`] with the scan of issue 1148 ([`crate::leave_out`]): an untracked file the engine never added to git that the secret
/// scan flags is left out of the commit and stays in the work tree. `None` is [`commit_turn_as`]. The end of a session calls
/// [`commit_turn_as_ignoring`], which also leaves out the files that match `.hamignore` (issue 1456).
pub async fn commit_turn_as_scanned(
    wt: &Worktree,
    turn: u32,
    by: &TurnAuthor<'_>,
    scan: Option<&Scan>,
) -> Result<(String, Scanned), WsError> {
    commit_turn_with(wt, turn, Some(by), None, scan, None)
        .await
        .map(|(sha, found, _)| (sha, found))
}

/// Issue 1456: [`commit_turn_as_scanned`] that also leaves out each untracked file the engine never added to git that matches the base's
/// `.hamignore` (`ignore`), through the same path: the file stays in the work tree, untracked, and the scanner never reads it. Returns the
/// head, the scan's own result and what `.hamignore` did; [`crate::leave_out::left_out_of`] makes the one value of both. `ignore` `None` is
/// [`commit_turn_as_scanned`].
pub async fn commit_turn_as_ignoring(
    wt: &Worktree,
    turn: u32,
    by: &TurnAuthor<'_>,
    scan: Option<&Scan>,
    ignore: Option<&CommitIgnore<'_>>,
) -> Result<(String, Scanned, Ignored), WsError> {
    commit_turn_with(wt, turn, Some(by), None, scan, ignore).await
}

/// [`commit_turn_as`] for the end of a run: the repository's own settings are compared with `state` (the bytes of the start of the run) right
/// before the call that applies clean filters (`git add -A`) and right before the commit, in addition to the check of `.git` that every
/// commit makes. The first difference is an error and nothing is committed.
pub async fn commit_turn_verified(
    wt: &Worktree,
    turn: u32,
    by: &TurnAuthor<'_>,
    state: &GitState,
) -> Result<String, WsError> {
    commit_turn_with(wt, turn, Some(by), Some(state), None, None)
        .await
        .map(|(sha, _, _)| sha)
}

/// [`commit_turn_verified`] with the scan of issue 1148 ([`commit_turn_as_scanned`]).
pub async fn commit_turn_verified_scanned(
    wt: &Worktree,
    turn: u32,
    by: &TurnAuthor<'_>,
    state: &GitState,
    scan: Option<&Scan>,
) -> Result<(String, Scanned), WsError> {
    commit_turn_with(wt, turn, Some(by), Some(state), scan, None)
        .await
        .map(|(sha, found, _)| (sha, found))
}

/// Issue 1456: [`commit_turn_verified_scanned`] with the `.hamignore` of the base ([`commit_turn_as_ignoring`]).
pub async fn commit_turn_verified_ignoring(
    wt: &Worktree,
    turn: u32,
    by: &TurnAuthor<'_>,
    state: &GitState,
    scan: Option<&Scan>,
    ignore: Option<&CommitIgnore<'_>>,
) -> Result<(String, Scanned, Ignored), WsError> {
    commit_turn_with(wt, turn, Some(by), Some(state), scan, ignore).await
}

async fn commit_turn_with(
    wt: &Worktree,
    turn: u32,
    by: Option<&TurnAuthor<'_>>,
    state: Option<&GitState>,
    scan: Option<&Scan>,
    ignore: Option<&CommitIgnore<'_>>,
) -> Result<(String, Scanned, Ignored), WsError> {
    // Every step below that runs git starts from a repository that is still its own: the walk of the index can take a while on a large tree.
    let ready = || -> Result<(), WsError> {
        match state {
            Some(s) => s.verify(wt),
            None => check_git_dir(&wt.repo),
        }
    };
    ready()?;
    apply_staged_exec(wt).await?;
    ready()?;
    // Issue 1148: the untracked files `add -A` is about to stage, read before it with the same ignore rules.
    let untracked = match (scan, ignore) {
        (None, None) => None,
        _ => Some(untracked_names(&wt.repo).await.map_err(|e| e.to_string())),
    };
    // Issue 1456: the untracked files that match the base's `.hamignore`, read before `add -A` too.
    let matched = match (ignore, &untracked) {
        (Some(ig), Some(Ok(names))) if !names.is_empty() => {
            matched_names(&wt.repo, names, ig).await.map(Some)
        }
        (Some(_), Some(Err(e))) => Err(format!("the untracked files were not listed: {e}")),
        _ => Ok(None),
    };
    git(&wt.repo, &["add", "-A"]).await?;
    let mut left_by_pattern: BTreeSet<Vec<u8>> = BTreeSet::new();
    let mut ignored = match matched {
        Ok(Some((names, _))) if names.is_empty() => Ignored::Nothing,
        Ok(Some((names, entries))) => {
            ready()?;
            let scratch = ignore.map_or(wt.root.as_path(), |ig| ig.scratch);
            match take_matched_out(wt, &names, scratch, &ready).await? {
                Ok(()) => {
                    let files = names
                        .iter()
                        .map(|n| String::from_utf8_lossy(n).into_owned())
                        .collect();
                    left_by_pattern = names;
                    Ignored::LeftOut { files, entries }
                }
                Err(why) => Ignored::NotApplied(why),
            }
        }
        Ok(None) => Ignored::Nothing,
        Err(why) => Ignored::NotApplied(why),
    };
    // The scanner reads only the untracked files the patterns did not leave out.
    let scanned = match (scan, untracked) {
        (Some(scan), Some(Ok(names))) => {
            let rest: BTreeSet<Vec<u8>> = names.difference(&left_by_pattern).cloned().collect();
            if rest.is_empty() {
                Scanned::Nothing
            } else {
                ready()?;
                let (found, staged_again) = leave_flagged_out(wt, &rest, scan, &ready).await?;
                // The scan's own index check failed and its `add -A` staged the matched files again: the commit holds every file.
                if staged_again && matches!(ignored, Ignored::LeftOut { .. }) {
                    ignored = Ignored::NotApplied(
                        "the index check of the secret scan failed and every file was staged again"
                            .to_string(),
                    );
                }
                found
            }
        }
        (Some(_), Some(Err(e))) => {
            Scanned::NotRun(format!("the untracked files were not listed: {e}"))
        }
        _ => Scanned::Nothing,
    };
    // A file left out is untracked again, and `git status` would show it: only a change of what is tracked asks for a commit.
    let left_out =
        matches!(scanned, Scanned::LeftOut { .. }) || matches!(ignored, Ignored::LeftOut { .. });
    let status: &[&str] = if left_out {
        &["status", "--porcelain", "--untracked-files=no"]
    } else {
        &["status", "--porcelain"]
    };
    if !git(&wt.repo, status).await?.is_empty() {
        ready()?;
        git(&wt.repo, &["commit", "-q", "-m", &turn_message(turn, by)]).await?;
    }
    Ok((
        git(&wt.repo, &["rev-parse", "HEAD"]).await?,
        scanned,
        ignored,
    ))
}

/// Issue 1456: the names among `untracked` that `.hamignore` matches, in git's order, and the entries that name them for the log. git
/// matches the patterns: they are written to a fresh file in agentd's data directory and git lists the files that are not tracked and that
/// those patterns alone ignore (`--others --ignored --directory --exclude-from`, without the repository's own ignore files, so a negation in
/// a `.gitignore` cannot keep a file the patterns match; [`hamignore_listing`]); a name of `untracked` that this list holds, or that lies
/// under a folder `dir/` it holds (each `/` prefix is one look-up), matched. A record of the run ([`crate::direct::records::is_record`]),
/// a name that is no UTF-8 text and an embedded repository (a name ending in `/`) stay in the commit. `Err` says why the patterns were not
/// applied; nothing is staged yet then.
async fn matched_names(
    repo: &Path,
    untracked: &BTreeSet<Vec<u8>>,
    ignore: &CommitIgnore<'_>,
) -> Result<(BTreeSet<Vec<u8>>, Vec<String>), String> {
    let listed = hamignore_listing(repo, ignore.patterns, ignore.scratch).await?;
    // A folder whose every untracked path the patterns ignore comes back as one `name/` entry (`--directory`), never read: an untracked
    // name matched when git listed it as a file or listed one of its folders.
    let (ignored_folders, ignored_files): (BTreeSet<Vec<u8>>, BTreeSet<Vec<u8>>) =
        names_of(&listed)
            .into_iter()
            .partition(|e| e.ends_with(b"/"));
    let under_a_folder = |name: &[u8]| {
        name.iter()
            .enumerate()
            .filter(|(_, b)| **b == b'/')
            .any(|(i, _)| ignored_folders.contains(&name[..=i]))
    };
    let matched: BTreeSet<Vec<u8>> = untracked
        .iter()
        .filter(|n| ignored_files.contains(*n) || under_a_folder(n))
        .filter(|n| !n.ends_with(b"/"))
        .filter(|n| {
            std::str::from_utf8(n)
                .is_ok_and(|name| !crate::direct::records::is_record(name, ignore.records))
        })
        .cloned()
        .collect();
    if matched.is_empty() {
        return Ok((matched, Vec::new()));
    }
    let folders = git_bytes(
        repo,
        &[
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--directory",
        ],
    )
    .await
    .map_err(|e| format!("the untracked folders were not listed: {e}"))?;
    let mut entries = Vec::new();
    for entry in folders.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        // The names that start with `entry` are one run of the sorted set from `entry` on, so each entry reads only its own names: the
        // cost grows with the number of folders and files, not with their product.
        let under: Vec<&Vec<u8>> = untracked
            .range(entry.to_vec()..)
            .take_while(|n| n.starts_with(entry))
            .collect();
        let left: Vec<&Vec<u8>> = under
            .iter()
            .copied()
            .filter(|n| matched.contains(*n))
            .collect();
        if entry.ends_with(b"/") && !left.is_empty() && left.len() == under.len() {
            entries.push(String::from_utf8_lossy(entry).into_owned());
        } else if entry.ends_with(b"/") {
            entries.extend(left.iter().map(|n| String::from_utf8_lossy(n).into_owned()));
        } else if matched.contains(entry) {
            entries.push(String::from_utf8_lossy(entry).into_owned());
        }
    }
    Ok((matched, entries))
}

/// Issue 1456: the NUL list git prints for the untracked paths that the patterns `patterns` alone ignore in `repo` ([`matched_names`]
/// reads it): `ls-files --others --ignored --directory --exclude-from=<file>`. With `--directory` a folder that git does not need to read
/// comes back as one `name/` entry, so a folder `.git/info/exclude` hides (`target/`, `node_modules/`) that the patterns match is listed
/// once and never walked, however many files it holds (the review of issue 1456). The patterns go to a fresh file in `scratch` (agentd's
/// data directory), removed afterwards. A test hook too: a test reads what the listing printed. `Err` says why nothing was listed.
pub async fn hamignore_listing(
    repo: &Path,
    patterns: &[u8],
    scratch: &Path,
) -> Result<Vec<u8>, String> {
    std::fs::create_dir_all(scratch).map_err(|e| format!("agentd's data directory: {e}"))?;
    let file = scratch.join(fresh_name("hamignore"));
    std::fs::write(&file, patterns)
        .map_err(|e| format!("the patterns of .hamignore could not be written: {e}"))?;
    let listed = match file.to_str() {
        Some(path) => {
            let from = format!("--exclude-from={path}");
            git_bytes(
                repo,
                &[
                    "ls-files",
                    "-z",
                    "--others",
                    "--ignored",
                    "--directory",
                    &from,
                ],
            )
            .await
            .map_err(|e| format!("the untracked files were not listed with .hamignore: {e}"))
        }
        None => Err("agentd's data directory has a name that is not UTF-8".to_string()),
    };
    let _ = std::fs::remove_file(&file);
    listed
}

/// The names of a NUL list of git.
fn names_of(raw: &[u8]) -> BTreeSet<Vec<u8>> {
    raw.split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

/// Issue 1456: takes the files `.hamignore` matched out of the index that `add -A` just staged ([`take_out_of_index`]). `Err` says why they
/// stay in the commit: the index was not read (nothing changed), or it did not lose exactly them (every file was staged again).
async fn take_matched_out(
    wt: &Worktree,
    names: &BTreeSet<Vec<u8>>,
    scratch: &Path,
    ready: &impl Fn() -> Result<(), WsError>,
) -> Result<Result<(), String>, WsError> {
    let staged = match git_bytes(&wt.repo, &["ls-files", "-s", "-z"]).await {
        Ok(raw) => index_entries(&raw),
        Err(e) => return Ok(Err(format!("the index was not read: {e}"))),
    };
    let names: Vec<Vec<u8>> = names.iter().cloned().collect();
    Ok(
        match take_out_of_index(wt, staged, &names, scratch, ready).await? {
            TakenOut::Done => Ok(()),
            TakenOut::NotWritten(e) | TakenOut::StagedAgain(e) => Err(e),
        },
    )
}

/// Issue 1148: the untracked, not ignored files of the work tree (`ls-files --others --exclude-standard`): what `add -A` adds that the
/// engine never added to git.
async fn untracked_names(repo: &Path) -> Result<BTreeSet<Vec<u8>>, WsError> {
    let raw = git_bytes(repo, &["ls-files", "-z", "--others", "--exclude-standard"]).await?;
    Ok(raw
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(<[u8]>::to_vec)
        .collect())
}

/// The list of names [`leave_flagged_out`] hands to `git rm --cached`, in agentd's own data directory.
const LEFT_OUT_LIST: &str = "left-out.list";

/// Issue 1148: scans the entries `add -A` just staged for the untracked files `untracked` ([`crate::leave_out::scan_entries`]) and takes
/// each flagged file out of the index again (`git rm --cached` with literal names), so it stays in the work tree and out of the commit. The
/// index must then hold exactly what it held less those entries; otherwise everything is staged again and the commit holds every file. Any
/// failure of the scan leaves the staging as it was ([`Scanned::NotRun`]); only a repository whose settings changed is an error. The
/// second value is `true` when everything was staged again (issue 1456: the files `.hamignore` left out are then in the commit too).
async fn leave_flagged_out(
    wt: &Worktree,
    untracked: &BTreeSet<Vec<u8>>,
    scan: &Scan,
    ready: &impl Fn() -> Result<(), WsError>,
) -> Result<(Scanned, bool), WsError> {
    if scan.limit.is_zero() {
        return Ok((
            Scanned::NotRun("the scan was given no time".to_string()),
            false,
        ));
    }
    let staged = match git_bytes(&wt.repo, &["ls-files", "-s", "-z"]).await {
        Ok(raw) => index_entries(&raw),
        Err(e) => {
            return Ok((
                Scanned::NotRun(format!("the index was not read: {e}")),
                false,
            ));
        }
    };
    let entries: Vec<IndexEntry> = staged
        .iter()
        .filter(|e| e.is_blob() && untracked.contains(&e.path))
        .cloned()
        .collect();
    if entries.is_empty() {
        return Ok((Scanned::Nothing, false));
    }
    let head = git(&wt.repo, &["rev-parse", "--verify", "-q", "HEAD^{commit}"])
        .await
        .ok();
    let findings = match scan_entries(&wt.repo, head.as_deref(), &entries, scan).await {
        Ok(f) => f,
        Err(e) => return Ok((Scanned::NotRun(e), false)),
    };
    let (names, rules) = flagged(&entries, &findings);
    if names.is_empty() && !findings.is_empty() {
        let n = findings.len();
        return Ok((
            Scanned::NotRun(format!(
                "the scanner flagged {n} {} whose file could not be matched to a staged name, so every file stays in the commit",
                if n == 1 { "finding" } else { "findings" }
            )),
            false,
        ));
    }
    if names.is_empty() {
        return Ok((
            Scanned::Clean {
                files: entries.len(),
            },
            false,
        ));
    }
    Ok(
        match take_out_of_index(wt, staged, &names, &scan.scratch, ready).await? {
            TakenOut::Done => (
                Scanned::LeftOut {
                    files: names
                        .iter()
                        .map(|n| String::from_utf8_lossy(n).into_owned())
                        .collect(),
                    rules,
                },
                false,
            ),
            TakenOut::NotWritten(e) => (Scanned::NotRun(e), false),
            TakenOut::StagedAgain(e) => (Scanned::NotRun(e), true),
        },
    )
}

/// What [`take_out_of_index`] did.
enum TakenOut {
    /// The index lost exactly the names.
    Done,
    /// The list of names could not be written: nothing changed.
    NotWritten(String),
    /// The index did not lose exactly the names, and everything was staged again (`add -A`).
    StagedAgain(String),
}

/// Issues 1148 and 1456: takes `names` out of the index `staged` (as `git ls-files -s -z` read it) with `git rm --cached` and literal names
/// (a NUL list in `scratch`, agentd's data directory), so the files stay in the work tree, untracked. The index must then hold exactly
/// `staged` less those names; otherwise everything is staged again. Only a repository whose settings changed is an error.
async fn take_out_of_index(
    wt: &Worktree,
    staged: Vec<IndexEntry>,
    names: &[Vec<u8>],
    scratch: &Path,
    ready: &impl Fn() -> Result<(), WsError>,
) -> Result<TakenOut, WsError> {
    let mut list = Vec::new();
    for n in names {
        list.extend_from_slice(n);
        list.push(0);
    }
    let file = scratch.join(LEFT_OUT_LIST);
    if let Err(e) = std::fs::write(&file, &list) {
        return Ok(TakenOut::NotWritten(format!(
            "the list of files to leave out: {e}"
        )));
    }
    let from = format!("--pathspec-from-file={}", file.display());
    ready()?;
    let removed = git_plumbing(
        &wt.repo,
        &[
            "rm",
            "--cached",
            "-q",
            "--ignore-unmatch",
            &from,
            "--pathspec-file-nul",
        ],
        &[("GIT_LITERAL_PATHSPECS", "1")],
        None,
    )
    .await;
    let _ = std::fs::remove_file(&file);
    let after = git_bytes(&wt.repo, &["ls-files", "-s", "-z"])
        .await
        .map(|raw| index_entries(&raw));
    let expected = index_less(staged, names);
    let removed_ok = removed.as_ref().is_ok_and(|o| o.status.success());
    if !removed_ok || after.as_ref().ok() != Some(&expected) {
        ready()?;
        let back = git(&wt.repo, &["add", "-A"]).await;
        return Ok(TakenOut::StagedAgain(format!(
            "the index did not lose exactly the files to leave out, so every file was staged again{}",
            back.err()
                .map(|e| format!("; staging again failed: {e}"))
                .unwrap_or_default()
        )));
    }
    Ok(TakenOut::Done)
}

/// Issues 1148 and 1456: the index [`take_out_of_index`] expects after `git rm --cached` of `names`: the entries of `staged` in their
/// order, less each entry whose path is one of `names`. The names are put in a set once, so the cost grows with the number of entries and
/// names, not with their product (the review of issue 1456: thousands of matched files go through it). A test hook too.
pub fn index_less(staged: Vec<IndexEntry>, names: &[Vec<u8>]) -> Vec<IndexEntry> {
    let names: std::collections::HashSet<&[u8]> = names.iter().map(Vec::as_slice).collect();
    staged
        .into_iter()
        .filter(|e| !names.contains(e.path.as_slice()))
        .collect()
}

/// What [`commit_missed_edits`] found when it compared the work tree with HEAD by content (issue 1119).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MissedEdits {
    /// The commit that holds the edits, when there were any: one commit of its own on top of the turn commit.
    pub commit: Option<String>,
    /// The files whose content differs from HEAD although the engine's index showed no change: committed in `commit`.
    pub committed: Vec<String>,
    /// The paths left as HEAD holds them: a file HEAD has and the work tree lacks, whose removal the index did not show (an entry behind
    /// the skip-worktree or the assume-unchanged bit).
    pub left: Vec<String>,
}

/// The private index of [`commit_missed_edits`], in agentd's own data directory.
const BY_CONTENT_INDEX: &str = "by-content.index";
/// The entries [`commit_missed_edits`] hands to `update-index --index-info`, in the same directory.
const BY_CONTENT_ENTRIES: &str = "by-content.entries";

/// The paragraph of [`by_content_message`] that leads the list of files.
pub const BY_CONTENT_LEAD: &str = "The engine's git index showed no change to these files; their content differs from the commit before:";

/// The message of the commit of [`commit_missed_edits`]: the subject of the turn commit (`harness: turn <n>`), a paragraph that names each
/// file on a line of its own, and the trailers of [`turn_message`]. A name is escaped (`str::escape_debug`): a line break, a control
/// character, a quote or a backslash in it cannot start a line, a paragraph or a trailer of its own.
pub fn by_content_message(turn: u32, by: &TurnAuthor<'_>, files: &[String]) -> String {
    let message = turn_message(turn, Some(by));
    let (subject, trailers) = message.split_once("\n\n").unwrap_or((message.as_str(), ""));
    let mut m = format!("{subject}\n\n{BY_CONTENT_LEAD}\n");
    for file in files {
        m.push_str("- ");
        m.push_str(&file.escape_debug().to_string());
        m.push('\n');
    }
    if !trailers.is_empty() {
        m.push('\n');
        m.push_str(trailers);
    }
    m
}

/// One entry of `git diff-index --raw -z`: the new mode and object of a path, and its status letter.
struct Difference {
    mode: String,
    object: String,
    status: u8,
    path: Vec<u8>,
}

/// The entries of `git diff-index --raw -z --no-renames` (`:<old mode> <new mode> <old object> <new object> <status>` NUL `<path>` NUL).
fn raw_differences(raw: &[u8]) -> Result<Vec<Difference>, WsError> {
    let bad = || WsError::Git("git diff-index: an entry that is not of the raw form".into());
    let mut found = Vec::new();
    let mut parts = raw.split(|b| *b == 0);
    while let Some(head) = parts.next() {
        if head.is_empty() {
            continue;
        }
        let path = parts.next().filter(|p| !p.is_empty()).ok_or_else(bad)?;
        let head = std::str::from_utf8(head).map_err(|_| bad())?;
        let fields: Vec<&str> = head.strip_prefix(':').ok_or_else(bad)?.split(' ').collect();
        let [_, mode, _, object, status] = fields[..] else {
            return Err(bad());
        };
        found.push(Difference {
            mode: mode.to_string(),
            object: object.to_string(),
            status: status.bytes().next().ok_or_else(bad)?,
            path: path.to_vec(),
        });
    }
    Ok(found)
}

/// One git call of [`commit_missed_edits`] with agentd's guards, in the private index `index` when one is given: its output, or the error
/// that names the command and what git wrote to its standard error.
async fn by_content_git(
    repo: &Path,
    args: &[&str],
    index: Option<&Path>,
) -> Result<Vec<u8>, WsError> {
    let out = git_plumbing(repo, args, &[], index).await?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(WsError::Git(format!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// The paths whose content in the work tree differs from `head`, read in the private index `index`: `read-tree` gives entries without
/// stat data, so `add -A` hashes every file again whatever the engine's index holds, and `diff-index --cached` names the differences.
async fn by_content_differences(
    repo: &Path,
    head: &str,
    index: &Path,
) -> Result<Vec<Difference>, WsError> {
    let _ = std::fs::remove_file(index);
    by_content_git(repo, &["read-tree", head], Some(index)).await?;
    by_content_git(repo, &["add", "-A"], Some(index)).await?;
    let raw = by_content_git(
        repo,
        &[
            "diff-index",
            "--cached",
            "--raw",
            "-z",
            "--no-renames",
            head,
        ],
        Some(index),
    )
    .await?;
    raw_differences(&raw)
}

/// Issue 1119: commits each file whose content differs from HEAD although the engine's index showed no change, in a commit of its own.
///
/// The turn commit ([`commit_turn_as`]) stages with `git add -A` on the engine's own index, and that index decides by its cached stat
/// data and its bits whether a file changed: an entry behind the assume-unchanged or the skip-worktree bit is not read, and an entry
/// whose size and time still match a file edited in place reads as clean. Here the tree is read again in an index of agentd's own under
/// `scratch`, agentd's root-owned data directory ([`by_content_differences`]). A file, a link or a submodule's commit (issue 1549) that
/// differs or is new is copied into the engine's index with `update-index --index-info`: a new entry, so no bit and no stat data of the
/// old one stays. The staged set is then checked to be exactly those paths (otherwise the index is put back to HEAD's tree and nothing is
/// committed), and they are committed as [`AGENT_AUTHOR`] with [`by_content_message`]. A path HEAD has that the tree lacks is not
/// removed: it is named in [`MissedEdits::left`]. With `state` the repository's settings are compared with it before the reading that
/// applies clean filters and before the commit, as the turn commit does. A repository with no commit has nothing to compare with.
pub async fn commit_missed_edits(
    wt: &Worktree,
    turn: u32,
    by: &TurnAuthor<'_>,
    state: Option<&GitState>,
    scratch: &Path,
) -> Result<MissedEdits, WsError> {
    commit_missed_edits_except(wt, turn, by, state, scratch, &BTreeSet::new()).await
}

/// [`commit_missed_edits`] that never commits a path of `except`: the files the turn commit left out (issue 1148, [`commit_turn_as_scanned`]),
/// which the reading by content would otherwise find as new.
pub async fn commit_missed_edits_except(
    wt: &Worktree,
    turn: u32,
    by: &TurnAuthor<'_>,
    state: Option<&GitState>,
    scratch: &Path,
    except: &BTreeSet<Vec<u8>>,
) -> Result<MissedEdits, WsError> {
    let ready = || -> Result<(), WsError> {
        match state {
            Some(s) => s.verify(wt),
            None => check_git_dir(&wt.repo),
        }
    };
    ready()?;
    let Ok(head) = git(&wt.repo, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).await else {
        return Ok(MissedEdits::default());
    };
    std::fs::create_dir_all(scratch).map_err(io)?;
    let index = scratch.join(BY_CONTENT_INDEX);
    let read = by_content_differences(&wt.repo, &head, &index).await;
    let _ = std::fs::remove_file(&index);
    let read = read?;
    let shown = |p: &[u8]| String::from_utf8_lossy(p).into_owned();
    let (take, left): (Vec<&Difference>, Vec<&Difference>) = read
        .iter()
        .filter(|d| !except.contains(&d.path))
        .partition(|d| {
            matches!(d.status, b'M' | b'T' | b'A')
                && matches!(d.mode.as_str(), "100644" | "100755" | "120000" | "160000")
                && is_object_id(&d.object)
        });
    let mut found = MissedEdits {
        commit: None,
        committed: Vec::new(),
        left: left.iter().map(|d| shown(&d.path)).collect(),
    };
    if take.is_empty() {
        return Ok(found);
    }
    found.committed = take.iter().map(|d| shown(&d.path)).collect();
    let mut entries = Vec::new();
    for d in &take {
        entries.extend_from_slice(format!("{} {}\t", d.mode, d.object).as_bytes());
        entries.extend_from_slice(&d.path);
        entries.push(0);
    }
    let list = scratch.join(BY_CONTENT_ENTRIES);
    let _ = std::fs::remove_file(&list);
    std::fs::write(&list, &entries).map_err(io)?;
    let fed = git_plumbing_fed(
        &wt.repo,
        &["update-index", "-z", "--index-info"],
        &[],
        &list,
    )
    .await;
    let _ = std::fs::remove_file(&list);
    let fed = fed?;
    if !fed.status.success() {
        return Err(WsError::Git(format!(
            "git update-index: {}",
            String::from_utf8_lossy(&fed.stderr).trim()
        )));
    }
    let staged = git_bytes(
        &wt.repo,
        &[
            "diff-index",
            "--cached",
            "--name-only",
            "-z",
            "--no-renames",
            &head,
        ],
    )
    .await?;
    let staged: BTreeSet<&[u8]> = staged
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .collect();
    let wanted: BTreeSet<&[u8]> = take.iter().map(|d| d.path.as_slice()).collect();
    if staged != wanted {
        let back = git(&wt.repo, &["read-tree", &head]).await;
        return Err(WsError::Git(format!(
            "the index held other changes once the edits were staged, so nothing was committed{}",
            back.err()
                .map(|e| format!("; the index was not put back: {e}"))
                .unwrap_or_default()
        )));
    }
    ready()?;
    git(
        &wt.repo,
        &[
            "commit",
            "-q",
            "-m",
            &by_content_message(turn, by, &found.committed),
        ],
    )
    .await?;
    found.commit = Some(git(&wt.repo, &["rev-parse", "HEAD"]).await?);
    Ok(found)
}

/// The engine user of each worktree under the uid split, by repository path, as [`set_engine_uid`] last
/// recorded it. Like [`HIDDEN_NAMES`] it lives in agentd's memory, which the engine user cannot write.
static ENGINE_UIDS: LazyLock<Mutex<HashMap<PathBuf, u32>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Records that the engine user `uid` owns the worktree for its turns: turn setup gives it the worktree root
/// (the uid split, `engine::chown_tree`). [`apply_staged_exec`] then changes the mode only of a file `uid`
/// owns, a change the engine user could make itself. Without a split nothing is recorded, and every file of
/// the worktree is agentd's own.
pub fn set_engine_uid(wt: &Worktree, uid: u32) {
    ENGINE_UIDS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(wt.repo.clone(), uid);
}

fn engine_uid(repo: &Path) -> Option<u32> {
    ENGINE_UIDS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(repo)
        .copied()
}

/// An error a staged entry's walk expects when the engine renamed, removed or replaced a name (missing, a
/// symlink under `O_NOFOLLOW`, not a directory, unreadable): the entry is left alone. Any other error fails.
fn renamed_away(e: Errno) -> bool {
    matches!(
        e,
        Errno::NOENT
            | Errno::LOOP
            | Errno::NOTDIR
            | Errno::ISDIR
            | Errno::ACCESS
            | Errno::PERM
            | Errno::NXIO
            | Errno::NAMETOOLONG
    )
}

fn walk_error(rel: &str, e: Errno) -> WsError {
    WsError::Io(format!("{rel}: {e}"))
}

/// The regular file at `rel` (a repository-relative index path), opened from the handle `repo`: each
/// directory relative to the one before with `O_NOFOLLOW`, then the file with `O_NOFOLLOW`. No symlink is
/// followed, and a name the engine swaps after a step cannot redirect the handle that step returned.
/// `None` when a component is empty, `.`, `..` or `.git`, or the walk meets a name that
/// is missing, a symlink, not a directory, or (the last) not a regular file.
fn open_staged(repo: &OwnedFd, rel: &[u8], shown: &str) -> Result<Option<OwnedFd>, WsError> {
    let parts: Vec<&[u8]> = rel.split(|c| *c == b'/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == b"." || *p == b".." || p.eq_ignore_ascii_case(b".git"))
    {
        return Ok(None);
    }
    let Some((name, dirs)) = parts.split_last() else {
        return Ok(None);
    };
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut cur = repo.try_clone().map_err(io)?;
    for d in dirs {
        cur = match openat(
            &cur,
            std::ffi::OsStr::from_bytes(d),
            dir_flags,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(e) if renamed_away(e) => return Ok(None),
            Err(e) => return Err(walk_error(shown, e)),
        };
    }
    let name = std::ffi::OsStr::from_bytes(name);
    // Only a regular file is opened (no FIFO or device open runs); the handle's own `fstat` decides.
    match statat(&cur, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) if FileType::from_raw_mode(st.st_mode) == FileType::RegularFile => {}
        Ok(_) => return Ok(None),
        Err(e) if renamed_away(e) => return Ok(None),
        Err(e) => return Err(walk_error(shown, e)),
    }
    let file_flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    match openat(&cur, name, file_flags, Mode::empty()) {
        Ok(fd) => Ok(Some(fd)),
        Err(e) if renamed_away(e) => Ok(None),
        Err(e) => Err(walk_error(shown, e)),
    }
}

/// Gives the exec bit on disk to every regular file the index stages as `100755` (stage 0) whose file
/// lacks it, and returns those paths, sorted. The engine's editor writes files 0644, so an agent marks a file executable in the index (`git update-index
/// --chmod=+x`, or a commit of its own); `git add -A` would put the disk mode back (`mode change 100755 => 100644 mvnw` on
/// every turn). A path is therefore
/// committed executable when its file or its index entry is. It only adds: a 0755 file the index marks
/// `100644` stays as it is.
///
/// agentd runs as root and engine-user processes can outlive the engine, so every check is made on the
/// handle that is changed ([`open_staged`], then `fstat` and `fchmod` on that handle): a regular file with
/// one link (a second name shares the inode), without the user exec bit and, under the uid split, owned by
/// the engine user ([`set_engine_uid`]). Symlinks, gitlinks, missing files, paths through a symlinked
/// directory or `.git`, and the hidden paths [`hide_paths`] moved aside this turn are left alone; set-ID
/// bits are cleared. A name the engine renames or replaces during the walk leaves its entry alone (the
/// helper does not touch the disk for it).
pub async fn apply_staged_exec(wt: &Worktree) -> Result<Vec<String>, WsError> {
    check_git_dir(&wt.repo)?;
    let raw = git_bytes(&wt.repo, &["ls-files", "-s", "-z"]).await?;
    let hidden = hidden_names(&wt.repo);
    let owner = engine_uid(&wt.repo);
    let repo = openat(
        CWD,
        wt.repo.as_path(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| WsError::Io(format!("{}: {e}", wt.repo.display())))?;
    let mut changed = Vec::new();
    for rec in raw.split(|c| *c == 0).filter(|r| !r.is_empty()) {
        // `<mode> <object> <stage>\t<path>`
        let Some(tab) = rec.iter().position(|c| *c == b'\t') else {
            continue;
        };
        let meta = String::from_utf8_lossy(&rec[..tab]);
        let fields: Vec<&str> = meta.split(' ').collect();
        if fields.len() != 3 || fields[0] != "100755" || fields[2] != "0" {
            continue;
        }
        let rel = &rec[tab + 1..];
        let shown = String::from_utf8_lossy(rel).into_owned();
        if hidden
            .iter()
            .any(|h| shown == *h || shown.starts_with(&format!("{h}/")))
        {
            continue;
        }
        let Some(fd) = open_staged(&repo, rel, &shown)? else {
            continue;
        };
        let st = fstat(&fd).map_err(|e| walk_error(&shown, e))?;
        let mode = st.st_mode;
        if FileType::from_raw_mode(mode) != FileType::RegularFile
            || st.st_nlink != 1
            || mode & 0o100 != 0
            || owner.is_some_and(|uid| st.st_uid != uid)
        {
            continue;
        }
        fchmod(&fd, Mode::from_raw_mode((mode & 0o777) | 0o111))
            .map_err(|e| walk_error(&shown, e))?;
        changed.push(shown);
    }
    changed.sort();
    Ok(changed)
}

/// The paths that differ between `base` and HEAD (renames split, added and deleted alike).
pub async fn changed_between(wt: &Worktree, base: &str) -> Result<BTreeSet<String>, WsError> {
    check_git_dir(&wt.repo)?;
    let raw = git_bytes(
        &wt.repo,
        &[
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            base,
            "HEAD",
        ],
    )
    .await?;
    Ok(nul_list(&raw).collect())
}

/// Writes a bundle of the harness branch.
pub async fn write_bundle(wt: &Worktree, out: &Path) -> Result<(), WsError> {
    check_git_dir(&wt.repo)?;
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
    }
    let out_arg = out.display().to_string();
    git(&wt.repo, &["bundle", "create", "-q", &out_arg, &wt.branch])
        .await
        .map(|_| ())
}

/// Where [`write_bundle_at`] found the run's branch, and what the bundle names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BundledHead {
    /// The branch stood at the head (or no head was given): the bundle is the branch's, as [`write_bundle`] writes it.
    OnBranch,
    /// The branch stood below the head (or was gone) and now stands at the head in the checkout; `from` is the commit it stood at.
    Moved { from: Option<String> },
    /// The branch could not be moved to the head (`why`): the checkout's branch keeps `kept`, and the bundle, written from agentd's own
    /// repository, names the run's branch at the head. A `kept` commit that the head does not hold is in the bundle too, under
    /// [`KEPT_REF_PREFIX`] and the branch's name.
    Named { kept: Option<String>, why: String },
}

/// The reflog words of [`write_bundle_at`]'s move of the run's branch.
const BUNDLE_REASON: &str = "harness: the run's branch at the head of the end";

/// The prefix of the ref under which a bundle that [`write_bundle_at`] wrote keeps the commit the run's branch stood at, when the head
/// does not hold it (`refs/harness-kept/<branch>`).
pub const KEPT_REF_PREFIX: &str = "refs/harness-kept/";

/// The private repository of [`write_bundle_at`], in agentd's own data directory; it exists only while such a bundle is written.
const BUNDLE_REPO: &str = "bundle-of-head.git";

/// Issue 1230: writes a bundle whose run's branch is at `head`, the head the summary names. `None` is [`write_bundle`].
///
/// The end sequence commits on HEAD and bundled the branch by its name. HEAD is put back on the branch first ([`reattach_head`]), but
/// when that step fails (its `update-ref` refused by a lock file of the branch's ref, or a reflog that cannot be written) the end commit
/// was made where HEAD stood, and a bundle of the branch held the run's base and none of the work: the delivery found the head in no ref.
///
/// So the branch is read here. At `head`, the bundle is the branch's. Below it (`head` descends from it) or gone, the branch is moved
/// forward to `head` with a compare-and-swap `update-ref` and bundled. When that move fails, or `head` does not hold the branch's commit,
/// the checkout's branch is left as it is and the bundle comes from a private repository in `scratch` (agentd's own data directory) that
/// reads the checkout's objects through `alternates` and names `refs/heads/<branch>` at `head`, first, and, when `head` does not hold the
/// branch's commit, [`KEPT_REF_PREFIX`]`<branch>` at that commit. No ref of the checkout is reset and no commit is dropped.
pub async fn write_bundle_at(
    wt: &Worktree,
    head: Option<&str>,
    out: &Path,
    scratch: &Path,
) -> Result<BundledHead, WsError> {
    let Some(head) = head else {
        write_bundle(wt, out).await?;
        return Ok(BundledHead::OnBranch);
    };
    if !is_object_id(head) {
        return Err(WsError::Git("bundle: not a full commit id".to_string()));
    }
    check_git_dir(&wt.repo)?;
    let branch = format!("refs/heads/{}", wt.branch);
    let tip = git(
        &wt.repo,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("{branch}^{{commit}}"),
        ],
    )
    .await
    .ok();
    if tip.as_deref() == Some(head) {
        write_bundle(wt, out).await?;
        return Ok(BundledHead::OnBranch);
    }
    let holds_tip = match &tip {
        None => true,
        Some(t) => git(&wt.repo, &["merge-base", "--is-ancestor", t, head])
            .await
            .is_ok(),
    };
    let why = if holds_tip {
        let mut args = vec!["update-ref", "-m", BUNDLE_REASON, branch.as_str(), head];
        if let Some(t) = &tip {
            args.push(t);
        }
        match git(&wt.repo, &args).await {
            Ok(_) => {
                write_bundle(wt, out).await?;
                return Ok(BundledHead::Moved { from: tip });
            }
            Err(e) => e.to_string(),
        }
    } else {
        "the head does not hold the branch's commit".to_string()
    };
    let kept_ref = (!holds_tip).then(|| format!("{KEPT_REF_PREFIX}{}", wt.branch));
    let bare = scratch.join(BUNDLE_REPO);
    let kept = kept_ref.as_deref().zip(tip.as_deref());
    let written = bundle_named(wt, &bare, &branch, head, kept, out).await;
    let _ = remove(&bare);
    written?;
    Ok(BundledHead::Named { kept: tip, why })
}

/// The bundle of [`write_bundle_at`] from the private repository `bare`: `branch` at `head` and, when given, the kept ref at its commit.
/// The repository reads the checkout's objects through `alternates`, so nothing is copied, and git's calls in it carry agentd's guards.
async fn bundle_named(
    wt: &Worktree,
    bare: &Path,
    branch: &str,
    head: &str,
    kept: Option<(&str, &str)>,
    out: &Path,
) -> Result<(), WsError> {
    let scratch = bare.parent().unwrap_or(Path::new("/"));
    std::fs::create_dir_all(scratch).map_err(io)?;
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
    }
    remove(bare).map_err(io)?;
    let bare_text = bare.to_str().ok_or_else(|| {
        WsError::Io("agentd's data directory has a name that is not UTF-8".to_string())
    })?;
    let out_arg = out.display().to_string();
    plumbing_ok(scratch, &["init", "-q", "--bare", bare_text], &[]).await?;
    std::fs::write(
        bare.join("objects/info/alternates"),
        format!("{}\n", wt.repo.join(".git/objects").display()),
    )
    .map_err(io)?;
    let vars = [("GIT_DIR", bare_text)];
    plumbing_ok(scratch, &["update-ref", branch, head], &vars).await?;
    let mut create = vec!["bundle", "create", "-q", out_arg.as_str(), branch];
    if let Some((name, commit)) = kept {
        plumbing_ok(scratch, &["update-ref", name, commit], &vars).await?;
        create.push(name);
    }
    plumbing_ok(scratch, &create, &vars).await
}

/// [`git_plumbing`] whose non-zero exit is an error with git's words.
async fn plumbing_ok(dir: &Path, args: &[&str], vars: &[(&str, &str)]) -> Result<(), WsError> {
    let done = git_plumbing(dir, args, vars, None).await?;
    if done.status.success() {
        Ok(())
    } else {
        Err(WsError::Git(format!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&done.stderr).trim()
        )))
    }
}

/// HEAD of the worktree: the base a turn's changes are measured from.
pub async fn head(wt: &Worktree) -> Result<String, WsError> {
    check_git_dir(&wt.repo)?;
    git(&wt.repo, &["rev-parse", "HEAD"]).await
}

/// Where the end of a run found HEAD, as [`reattach_head`] answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeadPlace {
    /// HEAD named the run's branch, as the run left it: nothing was changed.
    OnBranch,
    /// HEAD was elsewhere and now names the run's branch again.
    Moved {
        /// Where HEAD was: `a detached HEAD` or `branch <name>`.
        left_on: String,
        /// The commit HEAD was at.
        at: String,
        /// The commit of the run's branch after the step.
        branch_at: String,
        /// True when the branch was moved forward to `at` (the commit HEAD was at descends from the branch, or the branch was gone);
        /// false when the branch kept its commit and `at` is in no ref of the run's branch.
        carried: bool,
    },
}

/// The words of the reflog entries [`reattach_head`] writes.
const REATTACH_REASON: &str = "harness: HEAD back on the run's branch";

/// Issue 879: puts HEAD back on the run's branch before the end of a run commits and bundles it.
///
/// The bundle holds the run's branch ([`write_bundle_at`], issue 1230) and the end commit is made on HEAD ([`commit_turn_as`]). An engine that left HEAD
/// detached (`git --work-tree=<scratch> checkout <base> --` in the main checkout moves HEAD to `<base>`, detached, and sets the index to
/// that tree, while the files stay as they were) or on another branch made the end commit move only HEAD: the head the summary names was
/// in no ref of the bundle, and the delivery refused the run.
///
/// HEAD is made to name the run's branch again. When the commit HEAD was at descends from the branch's commit (or the branch is gone),
/// the branch is moved forward to it first, so commits the engine made away from the branch stay in its history. Otherwise the branch
/// keeps its commit, which holds the engine's earlier commits; HEAD's commit is named in the answer, and the index is set to the branch's
/// tree (`read-tree`), so a file the engine committed does not read as never added to git. The work tree is not touched: the end commit
/// then stages and records the tree the engine left, on top of the branch.
pub async fn reattach_head(wt: &Worktree) -> Result<HeadPlace, WsError> {
    check_git_dir(&wt.repo)?;
    let branch = format!("refs/heads/{}", wt.branch);
    // `symbolic-ref -q` exits 1 on a detached HEAD.
    let named = git(&wt.repo, &["symbolic-ref", "-q", "HEAD"]).await.ok();
    if named.as_deref() == Some(branch.as_str()) {
        return Ok(HeadPlace::OnBranch);
    }
    let at = git(&wt.repo, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).await?;
    let tip = git(
        &wt.repo,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("{branch}^{{commit}}"),
        ],
    )
    .await
    .ok();
    let carried = match &tip {
        None => true,
        Some(t) => {
            *t == at
                || git(&wt.repo, &["merge-base", "--is-ancestor", t, &at])
                    .await
                    .is_ok()
        }
    };
    if carried {
        let mut args = vec![
            "update-ref",
            "-m",
            REATTACH_REASON,
            branch.as_str(),
            at.as_str(),
        ];
        // A compare-and-swap on the commit read above.
        if let Some(t) = &tip {
            args.push(t);
        }
        git(&wt.repo, &args).await?;
    } else if let Some(t) = &tip {
        // The index holds the tree of the commit HEAD was at (the move set it so). On the branch, a file the engine committed would
        // then read as never added to git, and the end commit's scan of such files (issue 1148) could leave it out of the commit. The
        // index takes the branch's tree; `read-tree` writes no file of the work tree and runs no filter.
        git(&wt.repo, &["read-tree", t]).await?;
    }
    git(
        &wt.repo,
        &["symbolic-ref", "-m", REATTACH_REASON, "HEAD", &branch],
    )
    .await?;
    let branch_at = git(&wt.repo, &["rev-parse", "HEAD"]).await?;
    Ok(HeadPlace::Moved {
        left_on: match named {
            Some(r) => format!(
                "branch {}",
                r.strip_prefix("refs/heads/").unwrap_or(r.as_str())
            ),
            None => "a detached HEAD".to_string(),
        },
        at,
        branch_at,
        carried,
    })
}

/// The message of commit `sha` (`git show -s --format=%B`), which must be a full commit id: a name, a revision expression or an option is
/// refused before git is run. The message is the engine's text. The worker reads the flow a run declared from the messages of a range;
/// this read of one commit is what the tests of that call compare it with.
pub async fn commit_message(wt: &Worktree, sha: &str) -> Result<String, WsError> {
    if !is_object_id(sha) {
        return Err(WsError::Git("show: not a full commit id".to_string()));
    }
    check_git_dir(&wt.repo)?;
    git(&wt.repo, &["show", "-s", "--no-patch", "--format=%B", sha]).await
}

/// The messages of the commits that `head` has and `base` has not, newest first (`git rev-list --date-order <base>..<head>`): no commit
/// comes before one that descends from it, and commits that are not in line with each other come by their commit time. Both names must
/// be full commit ids, as for [`commit_message`], and each message is the text that function gives for its commit. It is one git call
/// whatever the number of commits, and it has no count: the list ends where the commits of the range end. The call names the output's
/// encoding (`--encoding=UTF-8`), so the repository's own `i18n.logOutputEncoding` does not change what is read; other state of the
/// repository, such as a replace ref, can. agentd puts the repository's configuration back before it reads the flow. The messages are the
/// engine's text; they are read for the flow the run declared and nothing else.
pub async fn commit_messages_between(
    wt: &Worktree,
    base: &str,
    head: &str,
) -> Result<Vec<String>, WsError> {
    if !is_object_id(base) || !is_object_id(head) {
        return Err(WsError::Git("rev-list: not a full commit id".to_string()));
    }
    check_git_dir(&wt.repo)?;
    let range = format!("{base}..{head}");
    // A record of the output is `commit <id>`, a line end, a NUL, the message, a NUL and a line end. Git writes no commit whose message
    // holds a NUL, so of the pieces between the NULs every second one is a message, the first of them behind the first NUL.
    let raw = git_bytes(
        &wt.repo,
        &[
            "rev-list",
            "--date-order",
            "--encoding=UTF-8",
            "--format=%x00%B%x00",
            &range,
        ],
    )
    .await?;
    Ok(raw
        .split(|b| *b == 0)
        .skip(1)
        .step_by(2)
        .map(|m| String::from_utf8_lossy(m).trim().to_string())
        .collect())
}

/// The repository's local config and info/attributes as the turn found them. The engine can
/// rewrite both (a clean filter in `.git/config` runs on `git add`); `restore` puts them back
/// before agentd's own git calls and checks that it did, and `verify` compares them with these bytes again.
///
/// Each file is put back with a checked write: written beside itself, synced, its close
/// checked, then renamed over the file. The session's storage can refuse the data of a write with errno 28 at the sync or the close
/// while the write call works; such a write is [`WsError::StorageRefused`] and leaves the file as it stood.
///
/// Neither call follows a link: the engine can replace a file or `.git/info` by a link to a file of agentd's, and agentd writes as the
/// user that owns it. `.git` itself must be the repository's own plain directory ([`git_dir_problem`]); a redirect there is an error,
/// never something to repair, because the configuration git would read is not in the files this holds.
#[derive(Clone, Debug)]
pub struct GitState {
    config: Option<Vec<u8>>,
    attributes: Option<Vec<u8>>,
}

/// The bytes of a regular file read without following a link at the last name; `None` when it is not there. A link, a directory or a device
/// in its place is an error: it is not what the start of the run found.
fn read_opt(p: &Path) -> Result<Option<Vec<u8>>, WsError> {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.file_type().is_file() => {}
        Ok(_) => {
            return Err(WsError::Untrusted(format!(
                "{} is not a plain file",
                p.file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
            )));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(e)),
    }
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(p)
        .map_err(io)?;
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut f, &mut bytes).map_err(io)?;
    Ok(Some(bytes))
}

/// Takes the entry at `p` away without following it: a link goes, not what it names; a directory goes with what it holds (links inside it are
/// removed, not followed). Nothing there is nothing to do. Errno 28 is the storage's refusal of the write of `file`.
fn remove_entry(calls: &dyn FileCalls, p: &Path, file: &str) -> Result<(), WsError> {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.file_type().is_dir() => calls
            .remove_dir_all(p)
            .map_err(|e| before_failed(file, "remove", e)),
        Ok(_) => calls
            .remove_file(p)
            .map_err(|e| before_failed(file, "remove", e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io(e)),
    }
}

/// A call before the five steps of the write of `file` (`step`: `crate::checked_write::BEFORE_STEPS`) that failed: errno 28 is the
/// storage's refusal, repeated like a refused write; any other error is what it was.
fn before_failed(file: &str, step: &'static str, e: std::io::Error) -> WsError {
    if crate::checked_write::refused_before(step, e.raw_os_error()) {
        WsError::StorageRefused {
            file: file.to_string(),
            step,
            text: e.to_string(),
        }
    } else {
        io(e)
    }
}

/// What follows a settings file's name in the name its new bytes are written to before they are renamed over it.
pub const NEW_SUFFIX: &str = ".agentd-new";

/// The name beside `p` that its new bytes are written to.
fn beside(p: &Path) -> PathBuf {
    let mut name = p
        .file_name()
        .map_or_else(std::ffi::OsString::new, std::ffi::OsStr::to_os_string);
    name.push(NEW_SUFFIX);
    p.with_file_name(name)
}

/// `bytes` as the plain file at `p` (`<repo>/.git/<name>`), written so that a write the session's storage refuses is seen
/// (`crate::checked_write::replace`). No link is followed: whatever stands at the name beside `p` is taken away first, the new
/// file is made there with `O_EXCL` and `O_NOFOLLOW`, so a name that appeared since is an error and not a write into whatever the name
/// leads to, and the rename replaces a link at `p` itself, never what it names. A directory at `p` goes first, with what it holds,
/// because no file can be renamed over it. The new file belongs to agentd's user, mode 0644, as before.
fn put_file(calls: &dyn FileCalls, p: &Path, name: &str, bytes: &[u8]) -> Result<(), WsError> {
    let new = beside(p);
    let file = format!(".git/{name}");
    remove_entry(calls, &new, &file)?;
    if std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_dir()) {
        remove_entry(calls, p, &file)?;
    }
    crate::checked_write::replace(calls, &new, p, 0o644, bytes).map_err(|failed| {
        if crate::checked_write::refused(&failed) {
            WsError::StorageRefused {
                file,
                step: failed.0,
                text: failed.1.to_string(),
            }
        } else {
            WsError::Io(format!("{}: {}", failed.0, failed.1))
        }
    })
}

/// `<repo>/.git/info` when it is the plain directory it must be, `None` when it is not there; anything else (a link, a file) is an error.
fn info_dir(git_dir: &Path) -> Result<Option<PathBuf>, WsError> {
    let info = git_dir.join("info");
    match std::fs::symlink_metadata(&info) {
        Ok(m) if m.file_type().is_dir() => Ok(Some(info)),
        Ok(_) => Err(WsError::Untrusted(
            ".git/info is not the repository's own directory".to_string(),
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(e)),
    }
}

impl GitState {
    pub fn snapshot(wt: &Worktree) -> Result<Self, WsError> {
        check_git_dir(&wt.repo)?;
        let git_dir = wt.repo.join(".git");
        let attributes = match info_dir(&git_dir)? {
            Some(info) => read_opt(&info.join("attributes"))?,
            None => None,
        };
        Ok(Self {
            config: read_opt(&git_dir.join("config"))?,
            attributes,
        })
    }

    /// Puts both files back, without following a link, and checks that they read as they did at the start. An error leaves the checkout as the
    /// engine left it: the caller does not commit in it. A write the session's storage refused is [`WsError::StorageRefused`]: the same
    /// call made again later can work (`crate::direct::git_settings::put_back` repeats it).
    pub fn restore(&self, wt: &Worktree) -> Result<(), WsError> {
        self.restore_with(wt, &Host)
    }

    /// [`Self::restore`] with the file calls of its writes given, so that a test can answer one as the session's storage did.
    pub fn restore_with(&self, wt: &Worktree, calls: &dyn FileCalls) -> Result<(), WsError> {
        check_git_dir(&wt.repo)?;
        let git_dir = wt.repo.join(".git");
        let config = git_dir.join("config");
        match &self.config {
            Some(bytes) => put_file(calls, &config, "config", bytes)?,
            None => remove_entry(calls, &config, ".git/config")?,
        }
        let info = info_dir(&git_dir)?;
        match (&self.attributes, info) {
            (Some(bytes), Some(info)) => {
                put_file(calls, &info.join("attributes"), "info/attributes", bytes)?;
            }
            (Some(bytes), None) => {
                let info = git_dir.join("info");
                calls
                    .create_dir(&info)
                    .map_err(|e| before_failed(".git/info/attributes", "mkdir", e))?;
                put_file(calls, &info.join("attributes"), "info/attributes", bytes)?;
            }
            (None, Some(info)) => {
                remove_entry(calls, &info.join("attributes"), ".git/info/attributes")?;
            }
            (None, None) => {}
        }
        self.verify(wt)
    }

    /// Whether `.git` is still the repository's own directory and both files hold the bytes of the start of the run. The first difference is the
    /// error.
    pub fn verify(&self, wt: &Worktree) -> Result<(), WsError> {
        check_git_dir(&wt.repo)?;
        let git_dir = wt.repo.join(".git");
        let differs = |name: &str| {
            WsError::Untrusted(format!(".git/{name} is not what the run started with"))
        };
        if read_opt(&git_dir.join("config"))? != self.config {
            return Err(differs("config"));
        }
        let attributes = match info_dir(&git_dir)? {
            Some(info) => read_opt(&info.join("attributes"))?,
            None => None,
        };
        if attributes != self.attributes {
            return Err(differs("info/attributes"));
        }
        Ok(())
    }
}

fn nul_list(b: &[u8]) -> impl Iterator<Item = String> + '_ {
    b.split(|c| *c == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
}
