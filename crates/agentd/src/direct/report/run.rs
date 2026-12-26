//! The clean checkout and the commands run in it.
//!
//! `checkout` makes a fresh clone of the delivered bundle at the delivered head: no state of the engine's work tree reaches it (no
//! ignored file, no untracked file, no cache). `run_step` reads one command first: words become an argument
//! vector with no shell, shell syntax goes to `sh -c` after `sh -n` has read it to the end, and a command that cannot be read is not run. It
//! then runs the command as the unprivileged test user, in its own
//! process group, with a clean environment (a fresh `HOME` that holds the run's agent as its global git identity, a fresh `TMPDIR`, the
//! package-source variables of the run and nothing else of the
//! engine's), no input, a time limit, and a bounded reader of both output streams ([`super::parse::OutputScan`]). When the step ends,
//! by itself or at its limit, its whole process group is stopped, so a background process cannot hold the report open. A process that
//! starts its own session leaves the group; the microVM that ends the run is the last boundary for it.
//!
//! Nothing a step prints is trusted: the counts come only from the scanned stream, never from a file the step wrote, and the command and
//! the tail are redacted before they are kept.

use crate::checked_write::{FileCalls, Host};
use crate::direct::report::cancel::{Cancel, STOPPED_BY_CANCEL};
use crate::direct::report::command::{self, Parsed, Shorthand, UNREADABLE};
use crate::direct::report::parse::{OutputScan, last_bytes};
use crate::direct::report::part::{AGAIN_PREFIX, NEW_CHECKOUT_PREFIX};
use crate::direct::report::plan::{PlannedStep, first_words, pytest_words, uses_container_tools};
use crate::direct::report::volumes::{DiskState, Place, Watched};
use crate::engine::{LaunchSpec, command_argv, resolve_program};
use harness_core::refusal::redact;
use harness_protocol::direct::{
    IN_PLACE_PREFIX, LEFT_OUT_PREFIX, LoggedRun, MAX_PLAN_LINE_COMMAND_CHARS, NEEDS_PREFIX,
    NO_STAND_IN_PREFIX, NOT_AS_WRITTEN, NOT_RUN_MARK, NOT_RUN_PREFIX, PLAN_NOTE_COMMAND,
    PLAN_NOTE_PREFIX, RAN_IN_PREFIX, STAND_IN_PREFIX, TestCommandSource, TestStep, TestStepRole,
    plan_note_line, skipped_for_setup_reason,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// Issue 590: what the base leg of the report ([`super::base`]) adds to the steps it runs, set for its task only ([`STEP_WATCH`]): each
/// command at the lowest CPU and I/O priority, its output handed to the watch (the base leg keeps its head and tail), and its process in the set the process readers of
/// the run leave out (`base::LegPids`). A step of the end report runs with none.
pub trait StepWatch: Send + Sync {
    /// The argument vector to start in place of `argv` (the command behind the priority programs).
    fn wrap(&self, argv: Vec<String>, path: &[PathBuf]) -> Vec<String>;
    /// The step of `command` started as process `pid` (`None`: the system named no pid).
    fn started(&self, command: &str, pid: Option<u32>);
    /// Bytes the step printed, in the order they came.
    fn output(&self, bytes: &[u8]);
    /// The step ended or was stopped; its process group is gone.
    fn ended(&self, pid: Option<u32>);
}

tokio::task_local! {
    /// Issue 590: the watch of the base leg's steps ([`StepWatch`]); unset for every other task.
    pub static STEP_WATCH: std::sync::Arc<dyn StepWatch>;
}

/// How long the pipes are read after a step's process group was stopped.
const DRAIN: Duration = Duration::from_millis(500);
/// How long the shell has to read a command to its end ([`shell_reads`]).
const READ_LIMIT: Duration = Duration::from_secs(10);

/// What every step of one report shares.
#[derive(Clone, Debug)]
pub struct RunEnv {
    /// A directory the test user cannot write: `home/` and `tmp/` of the steps are made under it.
    pub work: PathBuf,
    /// `(uid, gid)` of the test user; `None` runs the steps as agentd's own user.
    pub run_as: Option<(u32, u32)>,
    /// The Landlock sandbox the steps start in, with `work` as its writable folder; `None` in the `uid` mode.
    pub sandbox: Option<crate::sandbox::Sandbox>,
    /// Directories searched for programs; also the steps' `PATH`.
    pub path: Vec<PathBuf>,
    /// The engine's environment; only the package-source variables are passed on.
    pub engine_env: BTreeMap<String, String>,
    /// The engine's home directory: a Maven settings file there is copied.
    pub engine_home: Option<PathBuf>,
    /// The cargo `config.toml` the package proxy gave this run (crates.io replaced by the proxy's registry; no secret). The steps get a file
    /// with this text, never a file the engine wrote; `None` when the run had no proxy.
    pub cargo_config: Option<String>,
    /// The steps' `TMPDIR` when the report made a short folder for it ([`make_scratch`], issue 1294); `None` is `<work>/tmp`. The folder is short so
    /// that a Unix socket a test makes there fits the 107 bytes of `sun_path`.
    pub tmp: Option<PathBuf>,
}

impl RunEnv {
    /// The folder the steps get as `TMPDIR`: the short folder of the report, or `tmp` in its work folder.
    pub fn step_tmp(&self) -> PathBuf {
        self.tmp.clone().unwrap_or_else(|| self.work.join("tmp"))
    }

    /// The commands' own npm cache (issue 1346): `npm-cache` in the work folder, made with the steps' `HOME` and emptied after every command.
    pub fn npm_cache(&self) -> PathBuf {
        self.work.join(crate::direct::report::room::NPM_CACHE_DIR)
    }

    /// The steps' search list (issue 1475): `<home>/.local/bin` (where `npm install -g` puts programs under the prefix [`step_env`] gives,
    /// and where `pip install --user`, `uv tool install` and `pipx` put theirs) and then [`RunEnv::path`]. The folder comes first, so a tool a
    /// setup line installs is the one the later lines run. Program lookup, the child's `PATH` and the reading of a missing program use this
    /// one list; the shell syntax check keeps [`RunEnv::path`].
    pub fn step_path(&self, home: &Path) -> Vec<PathBuf> {
        std::iter::once(home.join(".local/bin"))
            .chain(self.path.iter().cloned())
            .collect()
    }

    /// The session started a container runtime: the engine's environment names its endpoint.
    pub fn has_container_runtime(&self) -> bool {
        self.engine_env.contains_key("DOCKER_HOST")
    }
}

/// Why a step was not run when the session has no container runtime.
pub const NO_RUNTIME: &str = "the session has no container runtime";
/// Why a step is marked not run when the session started a runtime and the command still found none to talk to.
pub const RUNTIME_DOWN: &str = "the session's container runtime did not answer";
/// The start of the reason of a step that failed while a volume was full; the figures follow in brackets, then the output's
/// own line about it after `: `.
pub const OUT_OF_DISK: &str = harness_protocol::direct::OUT_OF_DISK_REASON;
/// The same for a volume that was below its mark and still had room: the disk may not be the cause, so the exit code stands in front of the
/// figures (issue 1346).
pub const SHORT_OF_DISK: &str = harness_protocol::direct::SHORT_OF_DISK_REASON;
/// The same for a command whose own words alone say so, with its exit code too: no volume it writes to was below its mark (issue 1346).
pub const MAY_BE_OUT_OF_DISK: &str = harness_protocol::direct::MAY_BE_OUT_OF_DISK_REASON;
/// The start of the name a `NEEDS:` line gives a full disk (issue 1346): a test command whose runner reported failed tests keeps its exit code
/// and its counts, and the summary's sentence and details print the name beside them.
pub use harness_protocol::direct::ROOM_NEED;
/// The reason of a step that was not started because an earlier one filled the disk: on a volume that is still full its result would say nothing.
pub const SKIPPED_FOR_DISK: &str = harness_protocol::direct::SKIPPED_FOR_DISK_REASON;

/// The reason of a test command the harness guessed from the manifests of the tree, stopped after `after_s` seconds while its output still
/// showed build work. The words are written once, in [`harness_protocol::direct::guess_still_building_reason`], whose reader
/// the summary's sentence uses to add the minutes of `run.report_command_minutes`.
pub fn guess_still_building_reason(after_s: u32) -> String {
    harness_protocol::direct::guess_still_building_reason(after_s)
}

/// The reason of a whole-workspace `cargo test` the harness guessed from the manifests of a Cargo workspace of two or more members, listed
/// as not run and never started. It names the
/// way to run a command, and leaves the word for the tree to the plan note on the next line, which names it and its members. The summary
/// keeps 120 characters of a reason; this one has 113.
pub const GUESS_WORKSPACE_NOT_RUN: &str = "no test command is named and this guess builds every member; name one in .ham/test-command or with --test-command";

/// Whether a variable of the engine's environment reaches the steps. The report gets the environment of the engine's own session where it points
/// at services of the session: the package tools' settings (the loopback package proxy; `MAVEN_ARGS` is replaced by [`step_env`] with the step's
/// own copy of the settings file) and the four variables of the container runtime. Nothing that carries a credential or the engine's own
/// configuration: no `AWS_*`, no engine settings.
pub fn passes_to_steps(name: &str) -> bool {
    name.starts_with("PIP_")
        || name.starts_with("UV_")
        || name.starts_with("npm_config_")
        || name.starts_with("pnpm_config_")
        || name.starts_with("TESTCONTAINERS_")
        || matches!(
            name,
            "GOPROXY"
                | "GOSUMDB"
                | "GOFLAGS"
                | "GOTOOLCHAIN"
                | "MVNW_REPOURL"
                | "MAVEN_ARGS"
                // Cargo: the build switches. The steps' `CARGO_HOME` is theirs, made from the proxy's text in [`step_env`]; the engine's
                // own is never passed.
                | "CARGO_BUILD_JOBS"
                | "CARGO_PROFILE_DEV_DEBUG"
                | "CARGO_PROFILE_TEST_DEBUG"
                | "CARGO_INCREMENTAL"
                | "CARGO_NET_GIT_FETCH_WITH_CLI"
                | "RUST_BACKTRACE"
                | "CONTAINER_HOST"
                | "DOCKER_HOST"
                | "PYTHONDONTWRITEBYTECODE"
                // The folder of the files the user attached to the run (issue 1208): a setup line or a test of `.ham/test-command` reads a
                // seed or a fixture from it as the engine did. The folder is read-only and outside the checkout.
                | crate::direct::attachments::ENV_DIR
                // The variables of the local servers the report started itself: `report::services` puts them in the steps' environment,
                // and only the ones the repository's own files read by name.
                | "DATABASE_URL"
                | "BROKER_URL"
                | "BROKER_PASSWORD"
        )
}

/// The text of the lifecycle log at the run's base commit `base` in the clean checkout at `checkout` (issue 1231), for [`super::plan::plan_for_run`]:
/// the log of the path the checkout's records name, as the base commit holds it; an empty text when the base holds no regular file there. `None` when the
/// run has no base or the checkout cannot read it, and then every row of the log is read.
pub async fn base_log(checkout: &Path, base: Option<&str>) -> Option<String> {
    base_log_until(checkout, base, &Cancel::never())
        .await
        .flatten()
}

/// [`base_log`] that the run's cancel ends (review of issue 1494): `None` when it came first, once its git and every helper of it are gone;
/// else `Some` of what [`base_log`] gives.
pub(crate) async fn base_log_until(
    checkout: &Path,
    base: Option<&str>,
    cancel: &Cancel,
) -> Option<Option<String>> {
    let Some(base) = base.filter(|b| is_head(b)) else {
        return Some(None);
    };
    let Some(rel) = crate::direct::records::Records::read(checkout).log() else {
        return Some(None);
    };
    // A commit the checkout's history has not got is no base: `ls-tree` fails. Only a regular file of the base is its log, as only a regular
    // file of the tree is read ([`super::plan`]); a link or a folder is none.
    let entry = match git_until(Some(checkout), &["ls-tree", "-z", base, "--", &rel], cancel).await
    {
        Ok(Some(entry)) => entry,
        Ok(None) => return None,
        Err(_) => return Some(None),
    };
    let blob = match entry.split_whitespace().collect::<Vec<_>>()[..] {
        ["100644" | "100755", "blob", id, ..] => id.to_string(),
        _ => return Some(Some(String::new())),
    };
    match git_out_until(Some(checkout), &["cat-file", "blob", &blob], cancel).await {
        Ok(Some(out)) => Some(Some(String::from_utf8_lossy(&out).into_owned())),
        Ok(None) => None,
        Err(_) => Some(None),
    }
}

/// The commit whose lifecycle log [`base_log`] reads (issue 1231): the commit that took an earlier request's records out of the work tree
/// (`StartupCtx::earlier_records_commit`) when the clean checkout's head has it in its history, since the log this run writes starts there;
/// else the run's base (`StartupCtx::run_base`).
pub async fn log_base(
    checkout: &Path,
    run_base: Option<&str>,
    earlier_records_commit: Option<&str>,
) -> Option<String> {
    log_base_until(checkout, run_base, earlier_records_commit, &Cancel::never())
        .await
        .flatten()
}

/// [`log_base`] that the run's cancel ends (review of issue 1494): `None` when it came first, once its git is gone; else `Some` of what
/// [`log_base`] gives.
pub(crate) async fn log_base_until(
    checkout: &Path,
    run_base: Option<&str>,
    earlier_records_commit: Option<&str>,
    cancel: &Cancel,
) -> Option<Option<String>> {
    if let Some(records) = earlier_records_commit.filter(|c| is_head(c)) {
        let ancestor = ["merge-base", "--is-ancestor", records, "HEAD"];
        match git_until(Some(checkout), &ancestor, cancel).await {
            Ok(Some(_)) => return Some(Some(records.to_string())),
            Ok(None) => return None,
            Err(_) => {}
        }
    }
    Some(run_base.map(str::to_string))
}

fn is_head(head: &str) -> bool {
    head.len() == 40 && head.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

async fn git(dir: Option<&Path>, args: &[&str]) -> Result<String, String> {
    let out = git_out(dir, args).await?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

/// What `git` printed, as it printed it.
async fn git_out(dir: Option<&Path>, args: &[&str]) -> Result<Vec<u8>, String> {
    match git_out_until(dir, args, &Cancel::never()).await? {
        Some(out) => Ok(out),
        None => Err(format!("git {}: stopped", args.first().unwrap_or(&""))),
    }
}

/// [`git`] that the run's cancel ends: `Ok(None)` when it came first.
async fn git_until(
    dir: Option<&Path>,
    args: &[&str],
    cancel: &Cancel,
) -> Result<Option<String>, String> {
    Ok(git_out_until(dir, args, cancel)
        .await?
        .map(|out| String::from_utf8_lossy(&out).trim().to_string()))
}

/// What `git` printed, as it printed it; `Ok(None)` when the run's cancel came first (review of issue 1494). git runs in a process group of
/// its own (`workspace::output_in_own_group_until`): at the cancel the group goes, a helper git started with it (a clone from a bundle starts
/// `git index-pack --fix-thin --stdin`), and the answer comes once no process of the group is alive, within a bound of a few seconds, so a
/// caller that removes the folder the call wrote finds no writer of the call left.
async fn git_out_until(
    dir: Option<&Path>,
    args: &[&str],
    cancel: &Cancel,
) -> Result<Option<Vec<u8>>, String> {
    let mut cmd = Command::new("git");
    cmd.args([
        "-c",
        "safe.directory=*",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "advice.detachedHead=false",
    ])
    .args(args)
    .env("GIT_CONFIG_NOSYSTEM", "1")
    .env("GIT_CONFIG_GLOBAL", "/dev/null")
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("GIT_LFS_SKIP_SMUDGE", "1");
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    let what = args.first().unwrap_or(&"");
    let Some(out) = crate::workspace::output_in_own_group_until(cmd, args, cancel.raised())
        .await
        .map_err(|e| match e {
            crate::workspace::WsError::Git(text) => text,
            other => format!("git {what}: {other}"),
        })?
    else {
        return Ok(None);
    };
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        // Hidden before the cut: behind it, a part of a value would match no form (issue 1346).
        let first: String = redact(err.trim()).chars().take(200).collect();
        return Err(format!("git {what}: {first}"));
    }
    Ok(Some(out.stdout))
}

/// Clones `bundle` into `dest` (which must not exist) and checks out `head`, detached.
pub async fn checkout(bundle: &Path, head: &str, dest: &Path) -> Result<(), String> {
    match checkout_until(bundle, head, dest, &Cancel::never()).await? {
        Some(()) => Ok(()),
        None => Err("the clean checkout was stopped".into()),
    }
}

/// [`checkout`] that the run's cancel ends (review of issue 1494): `Ok(None)` when it came first, once the git that ran and every helper it
/// started are gone ([`git_out_until`]).
pub(crate) async fn checkout_until(
    bundle: &Path,
    head: &str,
    dest: &Path,
    cancel: &Cancel,
) -> Result<Option<()>, String> {
    if !is_head(head) {
        return Err("the delivered head is not a commit id".into());
    }
    let bundle_arg = bundle.display().to_string();
    let dest_arg = dest.display().to_string();
    let clone = [
        "clone",
        "-q",
        "--no-checkout",
        "--no-hardlinks",
        &bundle_arg,
        &dest_arg,
    ];
    if git_until(None, &clone, cancel).await?.is_none() {
        return Ok(None);
    }
    let detach = ["checkout", "-q", "--detach", head];
    if git_until(Some(dest), &detach, cancel).await?.is_none() {
        return Ok(None);
    }
    let Some(now) = git_until(Some(dest), &["rev-parse", "HEAD"], cancel).await? else {
        return Ok(None);
    };
    if now != head {
        return Err("the checkout is not at the delivered head".into());
    }
    Ok(Some(()))
}

/// Issue 590: a fresh repository at `dest` (which must not exist) holding the one commit `head` of the local repository `repo` and its tree,
/// checked out detached: the base leg's clean checkout. Only that commit's objects are fetched (`--depth 1`), so the repository's history and
/// the work tree's files stay where they are; git runs with no hook, no system or global config and no file monitor.
pub async fn checkout_commit(repo: &Path, head: &str, dest: &Path) -> Result<(), String> {
    if !is_head(head) {
        return Err("the base is not a commit id".into());
    }
    let dest_arg = dest.display().to_string();
    git(None, &["init", "-q", &dest_arg]).await?;
    let source = format!("file://{}", repo.display());
    git(
        Some(dest),
        &[
            "-c",
            "protocol.version=2",
            "fetch",
            "-q",
            "--depth",
            "1",
            "--no-tags",
            &source,
            head,
        ],
    )
    .await?;
    git(Some(dest), &["checkout", "-q", "--detach", head]).await?;
    let now = git(Some(dest), &["rev-parse", "HEAD"]).await?;
    if now != head {
        return Err("the checkout is not at the base commit".into());
    }
    Ok(())
}

/// Stops every process of the group `pid` leads. The wait for the `kill` program has the bound of [`Cancel::within`] once the run's cancel
/// is up (issue 1494); the program goes on past it.
async fn kill_group_of(pid: u32, cancel: &Cancel) {
    let group = format!("-{pid}");
    let mut kill = Command::new("kill");
    kill.args(["-KILL", "--", &group]);
    let _ = cancel.within(kill.status()).await;
}

fn step_env(env: &RunEnv, home: &Path, tmp: &Path) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = [
        ("HOME", home.display().to_string()),
        ("TMPDIR", tmp.display().to_string()),
        ("LANG", "C.UTF-8".to_string()),
        ("TERM", "dumb".to_string()),
        ("CI", "1".to_string()),
        // Every engine process gets this (`emit.rs`) and the worker image sets it: no credential comes from instance metadata
        // (invariant 2). Set here after the engine's variables are filtered, so nothing in the engine's environment turns it back on.
        ("AWS_EC2_METADATA_DISABLED", "true".to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    for (k, v) in &env.engine_env {
        if passes_to_steps(k) {
            out.insert(k.clone(), v.clone());
        }
    }
    // npm (issue 1346): the commands' own cache in the report's work folder, set after the engine's variables so that it wins over a cache the
    // engine's session named; it is emptied after every command ([`empty_npm_cache`]).
    out.insert(
        "npm_config_cache".to_string(),
        env.npm_cache().display().to_string(),
    );
    // npm (issue 1475): a global install goes to `<home>/.local`, which the steps may write; its `bin` is first on their `PATH`
    // ([`RunEnv::step_path`]). npm's default is the image's read-only Node folder (exit 243). A line's own `npm_config_prefix=` wins.
    out.insert(
        "npm_config_prefix".to_string(),
        home.join(".local").display().to_string(),
    );
    // In a sandbox the step runs as agentd's own user: its home and temp folder are named for the JVM and for Gradle (see `sandbox::tool_env`).
    if env.sandbox.is_some() {
        let names = crate::sandbox::tool_env(&out, home, tmp);
        out.extend(names);
    }
    // Maven: Java's `user.home` is the password database's, not `$HOME`, so a settings file in the step's home is not read. The engine's session
    // names its file through `MAVEN_ARGS` (Maven 3.9 reads it, the wrapper's Maven too); the step names its own copy the same way, and only when
    // the copy exists. The engine's value would name a file of the engine's home.
    let copy = home.join(".m2/settings.xml");
    if env.engine_env.contains_key("MAVEN_ARGS") && copy.is_file() {
        out.insert(
            "MAVEN_ARGS".to_string(),
            format!("--settings {}", copy.display()),
        );
    } else {
        out.remove("MAVEN_ARGS");
    }
    // Cargo: the step's own `.cargo/config.toml`, made from the text the package proxy gave the run (the source replacement, no secret), is
    // its `CARGO_HOME`. A file the engine wrote could name a compiler wrapper or a test runner, so the engine's is never read.
    if env.cargo_config.is_some() && home.join(".cargo/config.toml").is_file() {
        out.insert(
            "CARGO_HOME".to_string(),
            home.join(".cargo").display().to_string(),
        );
    } else {
        out.remove("CARGO_HOME");
    }
    out
}

/// Why `command` cannot run in this session, decided before it starts: it starts a container tool and the session has no container runtime.
fn not_run_before(env: &RunEnv, command: &str) -> Option<&'static str> {
    (!env.has_container_runtime() && uses_container_tools(command)).then_some(NO_RUNTIME)
}

/// The program a command starts: the first word of its first segment that is not a `cd`, after any leading `NAME=value` assignments. `cargo` for
/// `cargo test`, `CI=1 cargo test` and `cd api && cargo test`; the program of a later segment (`true && cargo test`) does not count, because
/// the earlier part ran.
fn leading_program(command: &str) -> Option<String> {
    first_words(command)
        .into_iter()
        .map(|w| w[0].to_string())
        .find(|program| program.as_str() != "cd")
}

/// Whether the shell's "not found" line explains the exit code of the step: the step exited 127, did not time out, and the program the output
/// says is missing is the program the command starts. A repository script that runs a missing tool inside (the command starts `sh`), a file of
/// the repository, and any other exit code are results of the repository's own commands and stay as they are.
fn program_missing_here<'a>(
    command: &str,
    exit_code: Option<i32>,
    timed_out: bool,
    named: Option<&'a str>,
) -> Option<&'a str> {
    let program = named?;
    (!timed_out && exit_code == Some(127) && leading_program(command).as_deref() == Some(program))
        .then_some(program)
}

/// The word of a pytest command that explains its exit code as a usage error of the runner and not as a result of the tests: pytest
/// exited 4 (not at its limit) and said it found no file or directory for a word, that word is one of the command's own path words
/// ([`pytest_words`]), and nothing of that name (the part before `::`) is in the clean checkout, which agentd looks at itself. The output only
/// names the word: a repository that prints the line for a path it has stays a failure. The word is cut to 60 characters, with a backtick of its
/// own as an apostrophe; a value in it is hidden before the cut.
fn not_as_written_here(
    command: &str,
    cwd: &Path,
    exit_code: Option<i32>,
    timed_out: bool,
    missing: Option<&str>,
) -> Option<String> {
    let word = missing?;
    if timed_out || exit_code != Some(4) {
        return None;
    }
    let path = word.split("::").next().unwrap_or(word);
    let named = pytest_words(command)?.iter().any(|w| w == word);
    (named && !path.is_empty() && !cwd.join(path).exists()).then(|| {
        redact(word)
            .chars()
            .take(60)
            .map(|c| if c == '`' { '\'' } else { c })
            .collect()
    })
}

/// The volumes a command writes to (issue 1346), each with its words: the report's own first, then the checkout, the commands' temp folder and
/// the shared scratch folders. [`Watched::start`] keeps each volume once.
fn places(env: &RunEnv, cwd: &Path) -> Vec<Place> {
    let place = |name: &str, path: PathBuf, shared| Place {
        name: name.to_string(),
        path,
        shared,
    };
    let mut out = vec![
        place("the report's volume", env.work.clone(), false),
        place("the checkout's volume", cwd.to_path_buf(), false),
        place("the temp folder's volume", env.step_tmp(), false),
    ];
    let shared = crate::sandbox::SHARED_TMP.iter();
    out.extend(shared.map(|dir| place(&format!("the volume of {dir}"), PathBuf::from(dir), true)));
    out
}

/// Writes on `step`, a command that failed, how the disk stood (issue 1346; `disk` from [`Watched::failed`], `line` the output's own line about a
/// full disk, `room` the line with the folders). A test command whose runner reported failed tests stays a command that ran, with its exit code
/// and its counts, and gets a `NEEDS:` line that names the volume, the bytes and the inodes. Any other failed command is not run, with the same
/// figures in its reason, because what it did is no result of the repository; its exit code and the runner's counts stay on the step.
fn note_disk(
    step: &mut TestStep,
    disk: &DiskState,
    line: Option<&str>,
    room: Option<&str>,
    cap: usize,
) {
    if step.role == TestStepRole::Test && step.counts.is_some_and(|c| c.failed > 0) {
        let how = match disk.low {
            Some(low) if low.empty => format!("it was full {}", low.when),
            Some(low) => format!("it was short of room {}", low.when),
            None => "it may have been full, by the command's words alone".to_string(),
        };
        let before = disk.before.map_or_else(
            || "the volume could not be read before it".to_string(),
            |b| {
                let inodes = match b.inodes {
                    0 => String::new(),
                    _ => format!(" and {} inodes", b.free_inodes),
                };
                format!("before it {} MiB{inodes} were free", b.free >> 20)
            },
        );
        let need = format!("{ROOM_NEED} ({how}, with {}): {before}", disk.words());
        // The `DISK:` line goes in first, within what the `NEEDS:` line in front of it leaves.
        if let Some(room) = room {
            let used = NEEDS_PREFIX.len() + need.len() + 1;
            set_disk_line(step, room, cap.saturating_sub(used));
        }
        set_needs(step, &[need], cap);
    } else {
        // On a volume that still had room, a short one or one of them all, the failure may be the repository's own (a compile error), so the
        // reason has the exit code.
        let code = step
            .exit_code
            .map_or_else(String::new, |c| format!("exit {c}; "));
        let (what, code) = match disk.low {
            Some(low) if low.empty => (OUT_OF_DISK, ""),
            Some(_) => (SHORT_OF_DISK, code.as_str()),
            None => (MAY_BE_OUT_OF_DISK, code.as_str()),
        };
        let line = line.map_or_else(String::new, |l| format!(": {}", redact(l)));
        let counts = step.counts;
        mark_not_run(step, &format!("{what} ({code}{}){line}", disk.words()), cap);
        step.counts = counts;
        if let Some(room) = room {
            set_disk_line(step, room, cap);
        }
    }
}

/// Puts one `NEEDS:` line for each of `needs` (`<name>: <why>`) at the head of the output of `step`, in place of the ones that are there.
pub fn set_needs(step: &mut TestStep, needs: &[String], cap: usize) {
    let lines: Vec<String> = needs.iter().map(|n| format!("{NEEDS_PREFIX}{n}")).collect();
    crate::direct::report::services::put_head_line(step, NEEDS_PREFIX, &lines.join("\n"), cap);
}

/// `tail` without the lines about a full disk in the form of agentd's own that the command printed where the summary reads them (issue 1346):
/// among the lines at its head that start like a plan note or a need. Every other line stays as it is.
fn without_made_up_disk(tail: &str) -> String {
    let heads = tail
        .lines()
        .take_while(|l| l.starts_with(PLAN_NOTE_PREFIX) || l.starts_with(NEEDS_PREFIX))
        .count();
    let made_up = |l: &str| {
        l.strip_prefix(NEEDS_PREFIX)
            .is_some_and(|n| n.starts_with(ROOM_NEED))
    };
    let (head, rest) = split_lines(tail, heads);
    let kept: String = head.split_inclusive('\n').filter(|l| !made_up(l)).collect();
    format!("{kept}{rest}")
}

/// The `NEEDS:` lines of `step` as [`set_needs`] takes them.
pub fn needs_of(step: &TestStep) -> Vec<String> {
    step.needs()
        .iter()
        .map(|(name, why)| format!("{name}: {why}"))
        .collect()
}

/// What the `NEEDS:` line or the reason of `step` says of a full disk (issue 1346): `it was full ..., with <figures>` or `it ran out, with
/// <figures>`. `None` for a step that names none.
pub fn disk_words(step: &TestStep) -> Option<String> {
    if step.is_not_run() {
        let reason = step.not_run_reason()?;
        let (how, rest) = [
            (OUT_OF_DISK, "it ran out"),
            (SHORT_OF_DISK, "it ran short"),
            (MAY_BE_OUT_OF_DISK, "it may have run out"),
        ]
        .into_iter()
        .find_map(|(start, how)| Some((how, reason.strip_prefix(start)?)))?;
        let (figures, _) = rest.strip_prefix(" (")?.split_once(')')?;
        // The exit code in front of them is no figure of the volume; the step's own line has it.
        let figures = figures
            .strip_prefix("exit ")
            .and_then(|f| f.split_once("; "))
            .map_or(figures, |(_, f)| f);
        return Some(format!("{how}, with {figures}"));
    }
    step.needs().iter().find_map(|(name, _)| {
        let words = name.strip_prefix(ROOM_NEED)?.strip_prefix(" (")?;
        Some(words.strip_suffix(')')?.to_string())
    })
}

/// The lines of agentd's own on `step` that the summary reads a full disk from (issue 1346): the reason of a step that is not run for it, or its
/// `NEEDS:` lines about it. Empty for any other step.
pub fn disk_head(step: &TestStep) -> String {
    if names_disk(step) {
        return step.output_tail.lines().next().unwrap_or("").to_string();
    }
    let needs: Vec<String> = needs_of(step)
        .into_iter()
        .filter(|n| n.starts_with(ROOM_NEED))
        .map(|n| format!("{NEEDS_PREFIX}{n}"))
        .collect();
    needs.join("\n")
}

/// Makes the summary's sentence name a full disk that a command behind or in front of the first failure met (issue 1346). The sentence speaks of
/// the first command that failed: when that is a test command that names no full disk itself, it gets a `NEEDS:` line that names the other command
/// and its figures. No result is changed: a command that ran and failed on a full disk stays one that ran, with its exit code and its counts, also
/// behind a failed setup and in a report that ran out of time, where the summary gives it a sentence of its own.
pub fn tell_full_disks(done: &mut [TestStep], cap: usize) {
    let Some(first) = done
        .iter()
        .position(|s| !s.is_not_run() && (s.timed_out || s.exit_code != Some(0)))
    else {
        return;
    };
    let (earlier, rest) = done.split_at_mut(first);
    let Some((first, later)) = rest.split_first_mut() else {
        return;
    };
    if first.role != TestStepRole::Test || first.timed_out || disk_words(first).is_some() {
        return;
    }
    let sides = [("earlier", &*earlier), ("later", &*later)];
    let Some((side, other, words)) = sides.iter().find_map(|(side, steps)| {
        let mut named = steps.iter();
        named.find_map(|s| disk_words(s).map(|w| (side, s, w)))
    }) else {
        return;
    };
    // Issue 1500: the sentence says that a full disk stopped the report when a command was skipped for it; the command that is not run for it
    // has the figures in its own reason.
    let skipped = |s: &TestStep| s.is_not_run() && s.not_run_reason() == Some(SKIPPED_FOR_DISK);
    if other.is_not_run() && later.iter().any(skipped) {
        return;
    }
    let command = other.command.as_str();
    let command = harness_protocol::direct::command_in_a_need(command);
    let mut needs = needs_of(first);
    needs.push(format!(
        "{ROOM_NEED} for the {side} command `{command}` ({words}): its own line says more"
    ));
    set_needs(first, &needs, cap);
}

/// Puts `line`, what the report says of its room before the first command (issue 1346), behind every head line agentd wrote on the first step
/// and in front of the command's output, which gives way from its front within `cap` bytes.
pub fn set_room_line(step: &mut TestStep, line: &str, cap: usize) {
    let tail = std::mem::take(&mut step.output_tail);
    let (at, own_disk) = {
        let read = TestStep {
            output_tail: tail.clone(),
            ..step.clone()
        };
        let heads = usize::from(read.is_not_run() && tail.starts_with(NOT_RUN_PREFIX));
        let more = tail
            .lines()
            .skip(heads)
            .take_while(|l| is_head_line(l) || l.starts_with(RAN_IN_PREFIX))
            .count();
        let (_, block) = runtime_block_span(&read);
        (heads + more + block, disk_line_index(&read))
    };
    let (head, rest) = split_lines(&tail, own_disk.map_or(at, |i| i + 1));
    let mut head = head.to_string();
    if !head.is_empty() && !head.ends_with('\n') {
        head.push('\n');
    }
    head.push_str(line);
    head.push('\n');
    let (kept, cut) = last_bytes(rest, cap.saturating_sub(head.len()));
    step.output_tail = format!("{head}{kept}");
    step.output_truncated |= cut;
}

/// The room of the report's volume when a command may have run out of disk (issue 1346): `statvfs` of the work folder and a bounded walk of each
/// folder of the run on that volume, read on a blocking thread before the commands' npm cache is emptied. The engine's temp folder is the one
/// the driver makes beside its home ([`crate::direct::report::room::engine_tmp_of`]).
async fn measure_room(env: &RunEnv, cwd: &Path) -> crate::direct::report::room::Room {
    use crate::direct::report::room::{ROOM_WALK, engine_tmp_of, measure};
    let mut folders: Vec<(&'static str, PathBuf)> = vec![
        ("the checkout", cwd.to_path_buf()),
        ("the commands' home", env.work.join("home")),
        ("the commands' npm cache", env.npm_cache()),
        ("the commands' temp folder", env.step_tmp()),
    ];
    if let Some(home) = &env.engine_home {
        folders.push(("the engine's home", home.clone()));
        if let Some(tmp) = engine_tmp_of(home) {
            folders.push(("the engine's temp folder", tmp));
        }
    }
    let work = env.work.clone();
    let probe = crate::direct::report::volumes::rule().probe;
    let unread = crate::direct::report::room::Room {
        volume: None,
        folders: Vec::new(),
    };
    tokio::task::spawn_blocking(move || measure(probe.as_ref(), &work, &folders, ROOM_WALK))
        .await
        .unwrap_or(unread)
}

/// Puts the line of [`crate::direct::report::room::disk_line`] after the `NOT RUN:` line of a step that ran out of disk (issue 1346); the output
/// gives way from the front within `cap` bytes, and a line of that form the command printed at that place is removed. The head lines agentd
/// writes later on the same step keep it ([`keeping_disk_line`]).
fn set_disk_line(step: &mut TestStep, line: &str, cap: usize) {
    crate::direct::report::services::put_head_line(
        step,
        crate::direct::report::room::DISK_PREFIX,
        line,
        cap,
    );
}

/// Runs `write`, a writer of agentd's head lines, on `step` so that the `DISK:` line of a step that ran out of disk ([`set_disk_line`]) stays
/// whole (issue 1346; tests `crates/agentd/tests/d1346fix_disk_line.rs`). Each writer keeps its own head lines and lets the output give way
/// from the front, so without this the `DISK:` line, which none of them knows, was the first line cut from a full tail. The writer is given
/// only agentd's head: the `NOT RUN:` line and the head lines in front of the `DISK:` line. What it makes of them goes first, then the
/// `DISK:` line, then the command's output, which gives way from its front so the whole stays within `cap` bytes; a step within `cap` that
/// the writer leaves as it is stays byte for byte. The command's output stays behind the `DISK:` line, where no reader of agentd's head
/// lines looks, so a line of their form that a command printed is never moved in front of it. Any other step, and a line of that form the
/// command printed, is left to `write`.
pub fn keeping_disk_line(
    step: &mut TestStep,
    cap: usize,
    write: impl FnOnce(&mut TestStep, usize),
) {
    let Some(at) = disk_line_index(step) else {
        write(step, cap);
        return;
    };
    let original = std::mem::take(&mut step.output_tail);
    let parts: Vec<&str> = original.split('\n').collect();
    let head: String = parts[..at].iter().map(|l| format!("{l}\n")).collect();
    let line = parts[at];
    let rest = parts[at + 1..].join("\n");
    step.output_tail = head;
    write(step, cap.saturating_sub(line.len() + 1));
    let written = std::mem::take(&mut step.output_tail);
    let written = match written.strip_suffix('\n').unwrap_or(&written) {
        "" => String::new(),
        text => format!("{text}\n"),
    };
    // A `DISK:` line that ends the output has no newline behind it; it gets none.
    if parts.len() == at + 1 {
        step.output_tail = format!("{written}{line}");
        return;
    }
    let used = written.len() + line.len() + 1;
    let (kept, cut) = last_bytes(&rest, cap.saturating_sub(used));
    step.output_tail = format!("{written}{line}\n{kept}");
    step.output_truncated |= cut;
}

/// Where agentd's `DISK:` line is among the lines of the output of `step` (split at each newline): behind the `NOT RUN:` line and agentd's
/// other head lines of a step that ran out of disk. `None` for any other step and for a step with no such line there.
fn disk_line_index(step: &TestStep) -> Option<usize> {
    let named = |l: &str| {
        l.strip_prefix(NEEDS_PREFIX)
            .is_some_and(|n| n.starts_with(ROOM_NEED))
    };
    if !names_disk(step)
        && !step.timed_out
        && !step
            .output_tail
            .lines()
            .take_while(|l| is_head_line(l))
            .any(named)
    {
        return None;
    }
    let mut lines = step
        .output_tail
        .split('\n')
        .enumerate()
        .skip(usize::from(step.is_not_run()));
    lines
        .find(|(_, l)| !(is_head_line(l) || l.starts_with(RAN_IN_PREFIX)))
        .filter(|(_, l)| l.starts_with(crate::direct::report::room::DISK_PREFIX))
        .map(|(i, _)| i)
}

/// Whether `step` is not run and its reason names the disk ([`OUT_OF_DISK`], [`SHORT_OF_DISK`], [`MAY_BE_OUT_OF_DISK`]).
fn names_disk(step: &TestStep) -> bool {
    let starts = [OUT_OF_DISK, SHORT_OF_DISK, MAY_BE_OUT_OF_DISK];
    step.is_not_run()
        && step
            .not_run_reason()
            .is_some_and(|r| starts.iter().any(|start| r.starts_with(start)))
}

/// Whether the tests of `step` failed while a volume was full ([`note_disk`]), not on one that was only short of room (issue 1346).
pub fn failed_on_a_full_disk(step: &TestStep) -> bool {
    !step.is_not_run() && disk_words(step).is_some_and(|w| w.starts_with("it was full"))
}

/// Whether the tests of `step` failed while a volume was full or below its mark, not by the command's words alone (issue 1346).
pub fn failed_without_room(step: &TestStep) -> bool {
    !step.is_not_run() && disk_words(step).is_some_and(|w| w.starts_with("it was "))
}

/// Whether `step` is not run because a volume was full ([`OUT_OF_DISK`]).
pub fn ran_out_of_disk(step: &TestStep) -> bool {
    step.is_not_run()
        && step
            .not_run_reason()
            .is_some_and(|r| r.starts_with(OUT_OF_DISK))
}

/// Puts the plan note on a `cargo test` step the harness chose from the manifest: with `Some(members)`, the line
/// [`plan_note_line`] at the head of the step's output, after the `NOT RUN:` line when agentd wrote one, so the reason stays the first line; the
/// output gives way to it from the front, within `cap` bytes. The runtime block of a step not run for want of a runtime stays whole and
/// goes behind the note, because the note is read from the line after the reason. A line that starts like the note and was printed by the
/// repository at that place is removed either way, so only agentd's line is ever read. Any other step is left as it is.
pub fn set_plan_note(step: &mut TestStep, members: Option<u32>, cap: usize) {
    keeping_disk_line(step, cap, |step, cap| plan_note_into(step, members, cap));
}

/// The work of [`set_plan_note`] on a step whose `DISK:` line, if any, is out.
fn plan_note_into(step: &mut TestStep, members: Option<u32>, cap: usize) {
    if step.role != TestStepRole::Test
        || step.source != TestCommandSource::Detected
        || step.command != PLAN_NOTE_COMMAND
    {
        return;
    }
    let (skip, block_lines) = runtime_block_span(step);
    let tail = step.output_tail.clone();
    let (head, after_head) = if step.is_not_run() && tail.starts_with(NOT_RUN_PREFIX) {
        match tail.split_once('\n') {
            Some((first, rest)) => (format!("{first}\n"), rest),
            None => (format!("{tail}\n"), ""),
        }
    } else {
        (String::new(), tail.as_str())
    };
    // The head lines agentd wrote before the block, the block, and the output.
    let (before, after_before) = split_lines(after_head, skip);
    let (block, rest) = split_lines(after_before, block_lines);
    // A block that ends the tail has no newline after its last line; what is written behind it must not be glued to it.
    let mut block = block.to_string();
    if !block.is_empty() && !block.ends_with('\n') {
        block.push('\n');
    }
    let strip = |mut text: &'_ str| {
        while text.starts_with(PLAN_NOTE_PREFIX) {
            text = text.split_once('\n').map_or("", |(_, after)| after);
        }
        text.to_string()
    };
    let before_kept = strip(before);
    // Without a block the output follows the reason, and a note the repository printed there is removed. With one, the output starts behind the
    // block, where nothing reads a note.
    let kept = if block_lines == 0 {
        strip(rest)
    } else {
        rest.to_string()
    };
    let Some(members) = members else {
        if before_kept.len() != before.len() || kept.len() != rest.len() {
            step.output_tail = format!("{head}{before_kept}{block}{kept}");
        }
        return;
    };
    let line = format!("{}\n", plan_note_line(members));
    let fixed = head.len() + line.len() + before_kept.len();
    let shown = block_that_fits(&block, fixed, kept.len(), cap);
    let (output, cut) = last_bytes(&kept, cap.saturating_sub(fixed + shown.len()));
    step.output_tail = format!("{head}{line}{before_kept}{shown}{output}");
    step.output_truncated |= cut || shown.len() < block.len();
}

/// The start of the head line agentd writes on the first step of a report for a whole-suite command of the lifecycle log that the
/// plan did not run again: ``PLAN NOTE: not run again `<command>`; logged exit <code>, <n> failed; passed later as
/// `<command>` ``. The log's own row says the last run of the command did not pass, and a later row ran the same suite and passed.
/// [`not_again_line`] is the whole line. It starts like the plan note ([`PLAN_NOTE_PREFIX`]) and stands behind the lines of
/// [`IN_PLACE_PREFIX`] and [`LEFT_OUT_PREFIX`], so the summary's reading of those lines ends in front of it and a reader that does not
/// know it passes over it. The summary reads it as well: the prefix is the protocol's.
pub use harness_protocol::direct::NOT_AGAIN_PREFIX;
/// The most commands a report names in lines of [`NOT_AGAIN_PREFIX`]; a last line counts the others ([`not_again_more_line`]).
pub const MAX_NOT_AGAIN_LINES: usize = 8;

/// The line agentd writes for `command`, a whole-suite command of the lifecycle log that the plan did not run again: the
/// command, what the log said of its last run (`exit <code>, <n> failed`, `exit <code>` when the log counted no failed test) and
/// `passed_as`, the later command of the log that ran the same suite and passed. Each command stands in backticks, cut to
/// [`MAX_PLAN_LINE_COMMAND_CHARS`] characters, a backtick of its own as an apostrophe and without control characters.
pub fn not_again_line(command: &str, logged: &LoggedRun, passed_as: &str) -> String {
    let quoted = |text: &str| -> String {
        text.chars()
            .filter(|c| !c.is_control())
            .take(MAX_PLAN_LINE_COMMAND_CHARS)
            .map(|c| if c == '`' { '\'' } else { c })
            .collect()
    };
    let recorded = match (logged.exit_code, logged.failed.filter(|n| *n > 0)) {
        (Some(code), Some(failed)) => format!("exit {code}, {failed} failed"),
        (Some(code), None) => format!("exit {code}"),
        (None, Some(failed)) => format!("{failed} failed"),
        (None, None) => "a failed run".to_string(),
    };
    format!(
        "{NOT_AGAIN_PREFIX}`{}`; logged {recorded}; passed later as `{}`",
        quoted(command),
        quoted(passed_as)
    )
}

/// The line behind [`MAX_NOT_AGAIN_LINES`] lines of [`not_again_line`]: the number of the other commands the plan did not run again.
pub fn not_again_more_line(more: usize) -> String {
    format!("{NOT_AGAIN_PREFIX}{more} more")
}

/// Whether `line` is one of the lines about the plan that agentd writes at the head of a step's output.
fn is_plan_line(line: &str) -> bool {
    line.starts_with(IN_PLACE_PREFIX)
        || line.starts_with(LEFT_OUT_PREFIX)
        || line.starts_with(NOT_AGAIN_PREFIX)
}

/// Puts `lines`, the lines about the plan that this step carries, at the head of its output: after
/// the `NOT RUN:` line and the note of a Cargo workspace, in front of the other head lines and of the runtime block, which stay whole. A line
/// of one of these forms that the repository printed at that place is removed first, also from a step that carries none, so only agentd's lines are
/// ever read there. The output gives way from its front, so the whole stays within `cap` bytes and the end of the output stays; a line of
/// one of these forms that the cut brings to the head of what is left goes too, because it would stand right behind agentd's lines. A step with
/// no such line and none to write is left as it is, byte for byte.
pub fn set_plan_lines(step: &mut TestStep, lines: &[String], cap: usize) {
    keeping_disk_line(step, cap, |step, cap| plan_lines_into(step, lines, cap));
}

/// The work of [`set_plan_lines`] on a step whose `DISK:` line, if any, is out.
fn plan_lines_into(step: &mut TestStep, lines: &[String], cap: usize) {
    let mut at = 0;
    if step.is_not_run() && step.output_tail.starts_with(NOT_RUN_PREFIX) {
        at += 1;
    }
    if step.plan_note_members().is_some() {
        at += 1;
    }
    let tail = std::mem::take(&mut step.output_tail);
    let mut all: Vec<&str> = tail.lines().collect();
    let at = at.min(all.len());
    let before = all.len();
    while all.get(at).is_some_and(|l| is_plan_line(l)) {
        all.remove(at);
    }
    if lines.is_empty() && all.len() == before {
        step.output_tail = tail;
        return;
    }
    // The lines that stay whole: agentd's own up to the place, the new ones, then the head lines and the runtime block that follow.
    let keep = all[at..]
        .iter()
        .take_while(|l| is_head_line(l) || l.starts_with(RUNTIME_PREFIX))
        .count();
    let fixed: Vec<&str> = all[..at]
        .iter()
        .copied()
        .chain(lines.iter().map(String::as_str))
        .chain(all[at..at + keep].iter().copied())
        .collect();
    let used: usize = fixed.iter().map(|l| l.len() + 1).sum();
    let (output, cut) = last_bytes(&all[at + keep..].join("\n"), cap.saturating_sub(used));
    // The cut may end right in front of a line of either form that the repository printed further down: that line would now follow
    // agentd's own, where the summary reads.
    let mut output = output.as_str();
    while output.lines().next().is_some_and(is_plan_line) {
        output = output.split_once('\n').map_or("", |(_, rest)| rest);
    }
    let head = fixed.join("\n");
    step.output_tail = match (head.is_empty(), output.is_empty()) {
        (_, true) => head,
        (true, false) => output.to_string(),
        (false, false) => format!("{head}\n{output}"),
    };
    step.output_truncated |= cut;
}

/// The first `n` lines of `s`, each with its newline, and the rest.
fn split_lines(s: &str, n: usize) -> (&str, &str) {
    let end = s.split_inclusive('\n').take(n).map(str::len).sum();
    s.split_at(end)
}

/// Whether `line` is one that agentd writes at the head of a step's output, after the reason: the plan note, a `NEEDS:` line, a stand-in sentence,
/// and the lines of a report that goes on in a later session ([`AGAIN_PREFIX`], [`NEW_CHECKOUT_PREFIX`], issue 1339).
fn is_head_line(line: &str) -> bool {
    line.starts_with(PLAN_NOTE_PREFIX)
        || line.starts_with(NEEDS_PREFIX)
        || line.starts_with(STAND_IN_PREFIX)
        || line.starts_with(NO_STAND_IN_PREFIX)
        || line.starts_with(AGAIN_PREFIX)
        || line.starts_with(NEW_CHECKOUT_PREFIX)
}

/// Puts `line`, which starts with `prefix` ([`AGAIN_PREFIX`] or [`NEW_CHECKOUT_PREFIX`], issue 1339), behind the `NOT RUN:` line, the plan
/// lines and the `NEEDS:` lines of `step`: a reader of the needs ends at the first line of another form. The runtime block, the `DISK:` line
/// and the output follow; the output gives way from its front within `cap` bytes. A line of that form that the command printed at that place
/// is removed first.
pub fn set_session_line(step: &mut TestStep, prefix: &str, line: &str, cap: usize) {
    keeping_disk_line(step, cap, |step, cap| {
        let tail = std::mem::take(&mut step.output_tail);
        let own = usize::from(step.is_not_run() && tail.starts_with(NOT_RUN_PREFIX));
        let more = tail.lines().skip(own);
        let more =
            more.take_while(|l| l.starts_with(PLAN_NOTE_PREFIX) || l.starts_with(NEEDS_PREFIX));
        let (head, rest) = split_lines(&tail, own + more.count());
        let made_up = rest.lines().take_while(|l| l.starts_with(prefix)).count();
        let (_, rest) = split_lines(rest, made_up);
        let mut head = head.to_string();
        if !head.is_empty() && !head.ends_with('\n') {
            head.push('\n');
        }
        // What agentd wrote behind this place stays whole too.
        let behind = rest
            .lines()
            .take_while(|l| is_head_line(l) || l.starts_with(RUNTIME_PREFIX))
            .count();
        let (kept, output) = split_lines(rest, behind);
        head.push_str(&format!("{line}\n{kept}"));
        let (output, cut) = last_bytes(output, cap.saturating_sub(head.len()));
        step.output_tail = format!("{head}{output}");
        step.output_truncated |= cut;
    });
}

/// Adds `words` to the line of `step` that says it ran again in a later session ([`AGAIN_PREFIX`], issue 1339), or writes that line, behind every
/// other line of agentd on a step whose report is finished: the readers of those lines end at the first line of another form. The output gives
/// way from its front within `cap` bytes.
pub fn add_to_again_line(step: &mut TestStep, words: &str, cap: usize) {
    let tail = std::mem::take(&mut step.output_tail);
    let heads = tail
        .lines()
        .take_while(|l| {
            [
                PLAN_NOTE_PREFIX,
                NEEDS_PREFIX,
                STAND_IN_PREFIX,
                NO_STAND_IN_PREFIX,
                RAN_IN_PREFIX,
            ]
            .iter()
            .any(|p| l.starts_with(p))
        })
        .count();
    let (head, rest) = split_lines(&tail, heads);
    let mut head = head.to_string();
    if !head.is_empty() && !head.ends_with('\n') {
        head.push('\n');
    }
    let rest = match rest.strip_prefix(AGAIN_PREFIX) {
        Some(said) => {
            let (said, rest) = said.split_once('\n').unwrap_or((said, ""));
            head.push_str(&format!("{AGAIN_PREFIX}{said}; {words}\n"));
            rest
        }
        None => {
            head.push_str(&format!("{AGAIN_PREFIX}{words}\n"));
            rest
        }
    };
    let (output, cut) = last_bytes(rest, cap.saturating_sub(head.len()));
    step.output_tail = format!("{head}{output}");
    step.output_truncated |= cut;
}

/// Writes `line` ([`harness_protocol::direct::ran_in_line`], issue 1294) at the head of the output of `step`, the first step of a report: behind the
/// `NOT RUN:` line and every other head line agentd wrote (the plan lines, `NEEDS:`, `STAND-IN:`, `NO STAND-IN:`), in front of the command's own output,
/// which stays as it was, byte for byte. A line of that form the command printed at that place is removed first, also when there is none to write, so
/// the output of a command cannot say where the report ran; the output gives way from its front when the whole would pass `cap`. A step with no such
/// line and none to write is left as it is.
pub fn set_ran_in_line(step: &mut TestStep, line: Option<&str>, cap: usize) {
    keeping_disk_line(step, cap, |step, cap| ran_in_line_into(step, line, cap));
}

/// The work of [`set_ran_in_line`] on a step whose `DISK:` line, if any, is out.
fn ran_in_line_into(step: &mut TestStep, line: Option<&str>, cap: usize) {
    let tail = std::mem::take(&mut step.output_tail);
    let parts: Vec<&str> = tail.split_inclusive('\n').collect();
    let mut at = usize::from(
        step.is_not_run() && parts.first().is_some_and(|l| l.starts_with(NOT_RUN_PREFIX)),
    );
    while parts.get(at).is_some_and(|l| {
        l.starts_with(PLAN_NOTE_PREFIX)
            || l.starts_with(NEEDS_PREFIX)
            || l.starts_with(STAND_IN_PREFIX)
            || l.starts_with(NO_STAND_IN_PREFIX)
    }) {
        at += 1;
    }
    let mut end = at;
    while parts.get(end).is_some_and(|l| l.starts_with(RAN_IN_PREFIX)) {
        end += 1;
    }
    if line.is_none() && end == at {
        step.output_tail = tail;
        return;
    }
    let head: String = parts[..at].concat();
    let rest: String = parts[end..].concat();
    let written = line.map(|l| format!("{l}\n")).unwrap_or_default();
    let (rest, cut) = last_bytes(&rest, cap.saturating_sub(head.len() + written.len()));
    // A cut may bring a line of this form that the command printed further down right behind agentd's lines.
    let mut rest = rest.as_str();
    while rest
        .lines()
        .next()
        .is_some_and(|l| l.starts_with(RAN_IN_PREFIX))
    {
        rest = rest.split_once('\n').map_or("", |(_, after)| after);
    }
    step.output_tail = format!("{head}{written}{rest}");
    step.output_truncated |= cut;
}

/// Where the runtime block is in the output of `step`, as `(skip, lines)`: the number of head lines (the plan note and the like) between
/// the `NOT RUN:` line and the block, and the number of lines of the block, which are the lines behind [`RUNTIME_PREFIX`]. Only a step that was
/// not run for want of a container runtime ([`NO_RUNTIME`], [`RUNTIME_DOWN`]) has a block: a line of that shape in the output of any other step is
/// output, and `(0, 0)` says there is none.
pub fn runtime_block_span(step: &TestStep) -> (usize, usize) {
    if !step.is_not_run() || !matches!(step.not_run_reason(), Some(NO_RUNTIME | RUNTIME_DOWN)) {
        return (0, 0);
    }
    let after: Vec<&str> = step.output_tail.lines().skip(1).collect();
    let skip = after.iter().take_while(|l| is_head_line(l)).count();
    let lines = after[skip..]
        .iter()
        .take_while(|l| l.starts_with(RUNTIME_PREFIX))
        .count();
    if lines == 0 { (0, 0) } else { (skip, lines) }
}

/// The leading whole lines of `block` (each ends in a newline) that may stay when `other` more bytes of head are written beside them and the end
/// of the output, `end` bytes long, is cut from its front to fit `cap`: the end keeps `min(end, TAIL_FLOOR)` bytes, and the block gives up its last
/// lines to let it. A head line written before the block (the plan note, a `NEEDS:` line) makes the block lose lines, never a part of one.
pub fn block_that_fits(block: &str, other: usize, end: usize, cap: usize) -> &str {
    let floor = end.min(TAIL_FLOOR);
    let mut keep = block.len();
    while keep > 0 && cap.saturating_sub(other + keep) < floor {
        keep = block[..keep - 1].rfind('\n').map_or(0, |i| i + 1);
    }
    &block[..keep]
}

/// The first word of each line [`add_runtime_block`] puts after the `NOT RUN:` line.
pub const RUNTIME_PREFIX: &str = "RUNTIME: ";
/// The most bytes of the socket line of the runtime block.
pub const RUNTIME_SOCKET_LINE_BYTES: usize = 240;
/// How long the connect to the runtime's socket is given.
const SOCKET_PROBE: Duration = Duration::from_secs(2);
/// What the end of a step's output keeps at least, beside the reason and the runtime block, so that the block never takes the whole tail.
const TAIL_FLOOR: usize = 1024;

/// What the session's Docker socket does when agentd connects to it: `None` when the engine's environment names no `unix://` socket. The
/// connect ends at once or after two seconds at most, and sends nothing, so the front that listens there sees a connection that closes.
/// Run after a step that found no runtime, it tells a socket file that nobody listens behind (`connection refused`, what a stopped front leaves)
/// from a socket that answers and a runtime the repository's own configuration did not find.
pub async fn runtime_socket_state(engine_env: &BTreeMap<String, String>) -> Option<String> {
    let path = engine_env.get("DOCKER_HOST")?.strip_prefix("unix://")?;
    if path.is_empty() {
        return None;
    }
    let what = match tokio::time::timeout(SOCKET_PROBE, tokio::net::UnixStream::connect(path)).await
    {
        Err(_) => "did not accept a connection within 2 s".to_string(),
        Ok(Ok(_)) => "accepts connections".to_string(),
        Ok(Err(e)) => socket_error_words(&e),
    };
    let line = format!("socket {path}: {what}");
    Some(first_chars(&redact(&line), RUNTIME_SOCKET_LINE_BYTES))
}

/// How a failed connect to the runtime's socket reads in the runtime block.
pub fn socket_error_words(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "does not exist".to_string(),
        std::io::ErrorKind::ConnectionRefused => {
            "connection refused (nothing is listening on it)".to_string()
        }
        std::io::ErrorKind::PermissionDenied => "permission denied".to_string(),
        _ => e.to_string(),
    }
}

fn first_chars(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Puts the runtime block after the `NOT RUN:` line of a step that was not run for want of a runtime: a line for the socket and the lines
/// of the output that concern the runtime, taken from the whole output, redacted, each behind [`RUNTIME_PREFIX`]; then the end of the output,
/// which gives way from the front, so the whole stays within `cap` bytes (the wire bound of a step's tail) and the end keeps at least
/// [`TAIL_FLOOR`] of them. A step that was not marked not run is left as it is.
pub fn add_runtime_block(step: &mut TestStep, socket: Option<&str>, lines: &[String], cap: usize) {
    if !step.is_not_run() || !step.output_tail.starts_with(NOT_RUN_PREFIX) {
        return;
    }
    let tail = std::mem::take(&mut step.output_tail);
    let (reason, rest) = match tail.split_once('\n') {
        Some((first, rest)) => (first.to_string(), rest.to_string()),
        None => (tail, String::new()),
    };
    let budget = cap.saturating_sub(reason.len() + 1 + TAIL_FLOOR);
    let mut block: Vec<String> = Vec::new();
    let mut used = 0usize;
    let socket_line = socket.map(str::to_string);
    for text in socket_line.iter().chain(lines.iter()) {
        let line = format!("{RUNTIME_PREFIX}{}", redact(text));
        if used + line.len() + 1 > budget {
            break;
        }
        used += line.len() + 1;
        block.push(line);
    }
    let mut head = reason;
    for line in &block {
        head.push('\n');
        head.push_str(line);
    }
    let room = cap.saturating_sub(head.len() + 1);
    let (kept, cut) = last_bytes(&rest, room);
    step.output_tail = if kept.is_empty() {
        head
    } else {
        format!("{head}\n{kept}")
    };
    step.output_truncated |= cut;
}

/// Marks a step that ran and failed for want of a container runtime, or of the program it starts, or because its runner refused the command as
/// written, as not run: the reason first, then what it printed (the end of it, so the whole stays within `cap` bytes). The exit code stays
/// as the attempt gave it; the counts go, they measure nothing.
pub fn mark_not_run(result: &mut TestStep, reason: &str, cap: usize) {
    let head = format!("{NOT_RUN_PREFIX}{reason}\n");
    let room = cap.saturating_sub(head.len());
    let tail = &result.output_tail;
    let mut start = tail.len().saturating_sub(room);
    while !tail.is_char_boundary(start) {
        start += 1;
    }
    result.output_tail = format!("{head}{}", &tail[start..]);
    result.output_truncated |= start > 0;
    result.counts = None;
    result.counts_from = Some(NOT_RUN_MARK.to_string());
}

/// A small file of the engine's home (`dir/file`: the Maven mirror settings; a mirror of the package source, no secret) copied into the
/// steps' home. Only a regular file that is inside that home once its links are resolved: the engine owns the
/// home and could point the directory anywhere.
fn copy_home_file(env: &RunEnv, home: &Path, dir: &str, file: &str) {
    let Some(src_home) = &env.engine_home else {
        return;
    };
    let (Ok(real), Ok(root)) = (
        src_home.join(dir).join(file).canonicalize(),
        src_home.canonicalize(),
    ) else {
        return;
    };
    let Ok(meta) = std::fs::metadata(&real) else {
        return;
    };
    if !real.starts_with(&root) || !meta.is_file() || meta.len() > 64 * 1024 {
        return;
    }
    let dest_dir = home.join(dir);
    if std::fs::create_dir_all(&dest_dir).is_ok() {
        let _ = std::fs::copy(&real, dest_dir.join(file));
    }
}

/// The steps' `HOME` and `TMPDIR`, made once per report and given to the test user. The `HOME` holds the run's agent as its global git
/// identity, the Maven settings of the engine's home and the package proxy's cargo configuration. `calls` writes the identity file: the host's
/// calls ([`crate::checked_write::Host`]) in every report; a test answers one of them as the storage was seen to.
async fn prepare_dirs(
    calls: &dyn FileCalls,
    env: &RunEnv,
    home: &Path,
    tmp: &Path,
    cancel: &Cancel,
) {
    if home.exists() {
        return;
    }
    let _ = std::fs::create_dir_all(home);
    let _ = std::fs::create_dir_all(tmp);
    let npm_cache = env.npm_cache();
    let _ = std::fs::create_dir_all(&npm_cache);
    // git: the identity the engine's home has ([`crate::workspace::write_global_identity`]), so a test that makes a repository and
    // commits in it commits as the agent here as in the engine's session. The text is the harness's: the engine's `.gitconfig` is never
    // read, since a file the engine wrote could name hooks or an include. A repository's own identity outranks it, a command that names
    // its own `GIT_CONFIG_GLOBAL` or `HOME` goes without it, and a refused write leaves the steps without it, as for the other files here
    // (`tests/b1060_report_git_identity.rs`).
    let _ = crate::workspace::write_global_identity(calls, home);
    copy_home_file(env, home, ".m2", "settings.xml");
    // Cargo: the proxy's text, written by agentd into a directory it made; nothing of the engine's is read.
    if let Some(text) = &env.cargo_config {
        let dir = home.join(".cargo");
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(dir.join("config.toml"), text);
        }
    }
    if let Some(owner) = env.run_as {
        // Issue 1494: the cancel ends the change of the owner. No command and no service starts after it, so none meets a folder it cannot
        // write.
        for dir in [home, tmp, &npm_cache] {
            if cancel.is_up() {
                break;
            }
            super::chown_until(dir, owner, cancel).await;
        }
    }
}

/// Empties the commands' npm cache after a command, whatever its exit (issue 1346): the report keeps only what an install put in the checkout,
/// and a later command that needs a package downloads it again from the registry it is given (the package proxy when the run has one). The
/// folder stays; nothing in it is followed.
async fn empty_npm_cache(env: &RunEnv) {
    let dir = env.npm_cache();
    let _ = tokio::task::spawn_blocking(move || crate::direct::prune::empty_folder(&dir)).await;
}

/// [`empty_npm_cache`] after a command, whatever the run's cancel does (review of issue 1494): the removal always starts, and the wait for it
/// has the bound of [`Cancel::within`] once the cancel came. The removal runs on a blocking thread that starts no process and goes on alone
/// past the bound.
async fn empty_npm_cache_until(env: &RunEnv, cancel: &Cancel) {
    let _ = cancel.within(empty_npm_cache(env)).await;
}

/// What a step starts once its command is read: the program with its words, and the variables its `NAME=value` prefixes add.
struct Launch {
    argv: Vec<String>,
    env: Vec<(String, String)>,
}

/// Whether the shell reads `command` to its end: [`shell_check`] within [`READ_LIMIT`].
async fn shell_reads(env: &RunEnv, command: &str, cwd: &Path) -> Result<(), String> {
    shell_check(env, command, cwd, READ_LIMIT).await
}

/// What a check says when its shell could not be started.
const CHECK_NOT_STARTED: &str = "could not start the shell syntax check";

/// Whether the shell reads `command` to its end within `limit` (`sh -n`: parse, run nothing). `Ok` only when the shell ends with 0. A syntax
/// error says no with the shell's words: dash and newer bash end with exit code 2, bash 4.2 with 1, and say why on standard error; the text is
/// the first line the shell printed. Every other outcome is a check that was not made, and the text says which: a shell that cannot be
/// started, a check that does not end within `limit`, and an end with another code, by a signal, or with 1 or 2 and no words. The step is then
/// not run, as a command that cannot be read is not.
pub async fn shell_check(
    env: &RunEnv,
    command: &str,
    cwd: &Path,
    limit: Duration,
) -> Result<(), String> {
    // Parsing runs nothing, so it runs as the harness's own user: a change of user that fails (exit 1 from the launcher) is no syntax error.
    let spec = LaunchSpec {
        argv: vec!["sh".into(), "-n".into(), "-c".into(), command.to_string()],
        env: BTreeMap::new(),
        cwd: cwd.to_path_buf(),
        path: env.path.clone(),
        stderr_log: PathBuf::new(),
        run_as: None,
        sandbox: None,
    };
    let started = command_argv(&spec).ok().and_then(|argv| {
        Command::new(&argv[0])
            .args(&argv[1..])
            .env_clear()
            .env("PATH", std::env::join_paths(&spec.path).ok()?)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .ok()
    });
    let Some(child) = started else {
        return Err(CHECK_NOT_STARTED.to_string());
    };
    let Ok(ended) = tokio::time::timeout(limit, child.wait_with_output()).await else {
        return Err(format!(
            "the shell syntax check timed out after {}",
            limit_words(limit)
        ));
    };
    // A wait that fails has no code and no words, as an end by a signal.
    let (code, stderr) = ended.map_or((None, Vec::new()), |out| (out.status.code(), out.stderr));
    if code == Some(0) {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&stderr);
    match text.lines().map(str::trim).find(|l| !l.is_empty()) {
        Some(first) if matches!(code, Some(1 | 2)) => {
            Err(redact(first).chars().take(200).collect())
        }
        _ => Err(match code {
            Some(c) => format!("the shell syntax check gave no answer (exit {c})"),
            None => "the shell syntax check gave no answer".to_string(),
        }),
    }
}

/// `limit` in words: whole seconds (`10 s`), or milliseconds below one second.
fn limit_words(limit: Duration) -> String {
    match limit.as_secs() {
        0 => format!("{} ms", limit.as_millis()),
        secs => format!("{secs} s"),
    }
}

/// Reads `command` (the module `command`). Words run as an argument vector when their program is a file the test user may run and the kernel can
/// start (a binary, or a script with an interpreter line). Everything else goes to `sh -c`, once the shell itself has read it to the end: shell
/// syntax, a word the shell owns (`exit`, `echo`, `if`), a script with no interpreter line (the shell runs it as a shell script) and a program the
/// session lacks, so that the shell's own words ("not found", exit 127) reach the NOT RUN reading of a missing program. The shell runs the line
/// behind [`command::KEEP_FIRST_FAILURE`] (issue 1241): a list joined by `;` or a line break whose earlier command failed ends with that
/// command's exit code, not with the 0 of its last one; a failure inside a file the line sources is the file's and does not count; `&&`, `||` and pipes give what the shell gives. A line that ends with its own literal `exit 0` keeps 0, and a kept code that replaces the shell's 0 is named on one line of standard error (issue 1492). This holds for every source of a step
/// (the file sent with the run, `.ham/test-command` with its `setup:` lines, a row of the log, a check of the goal card) and for [`capture`],
/// whose helper counts only when it ends with 0. `sh -n` reads the line as written. `Err` is the detail of a command that cannot be read.
async fn read_command(env: &RunEnv, text: &str, cwd: &Path) -> Result<Launch, String> {
    if let Parsed::Plain {
        env: prefixes,
        mut argv,
    } = command::classify(text).map_err(|e| e.0)?
        && let Some(file) = command::find_program_as(
            &argv[0],
            &env.step_path(&env.work.join("home")),
            cwd,
            env.run_as,
        )
        && command::runs_directly(&file)
    {
        // The file that was found is the file that starts, whatever the launcher's search would pick and wherever it starts the program from.
        argv[0] = file.display().to_string();
        return Ok(Launch {
            argv,
            env: prefixes,
        });
    }
    shell_reads(env, text, cwd).await?;
    Ok(Launch {
        argv: vec![
            "sh".into(),
            "-c".into(),
            command::keeping_first_failure(text),
        ],
        env: Vec::new(),
    })
}

/// Whether a finished step ends the run of steps because a setup did not give the tests what they need: a setup that failed or hit its limit,
/// one whose command could not be read and one whose process could not be started (issue 1484; the tests after an install that did not happen
/// would fail for want of it: a red result the repository did not earn). A setup that was not run for want of a service or of a program did not
/// fail, and the tests go on.
pub fn setup_stops_the_run(step: &TestStep) -> bool {
    step.role == TestStepRole::Setup
        && if step.is_not_run() {
            // A setup on a full disk failed too (issue 1346): what it did not install is missing whatever filled the disk.
            step.not_run_reason() == Some(UNREADABLE) || could_not_start(step) || names_disk(step)
        } else {
            step.timed_out || step.exit_code != Some(0)
        }
}

/// Why the steps behind `setup`, a setup step that ended the run of steps ([`setup_stops_the_run`]), were not started: `skipped: the
/// setup step `npm ci` failed`, also for a setup whose process could not be started (issue 1484), or `could not be read` for a setup whose
/// command could not be read. The command is the step's own, redacted when it was recorded, cut to 120 characters, with a backtick of its own
/// as an apostrophe.
pub fn skipped_for_setup(setup: &TestStep) -> String {
    // The words are the protocol's: the summary reads the setup back out of them. agentd's own not-run mark is read first, so a setup that
    // ran and printed the words of an unreadable command is still a setup that failed (review of issue 1484).
    let unreadable = setup.is_not_run() && setup.not_run_reason() == Some(UNREADABLE);
    skipped_for_setup_reason(&setup.command, !unreadable)
}

/// The detail line of a step whose command is a record file's shorthand (issue 1371): `Some` for a step of the run log or the goal card whose
/// command holds text inside `$( )` or backquotes, or a placeholder in angle brackets ([`command::record_shorthand`]). It starts with
/// [`NOT_AS_WRITTEN`] and says which kind it is and from which file. The project's own statement (`.ham/test-command`), the test command
/// file sent with the run and the commands the report chose from the manifests are not read by this rule (`None`): they run as before.
pub fn as_written_detail(step: &PlannedStep) -> Option<String> {
    let file = match step.source {
        TestCommandSource::LifecycleLog => "the run log LOG.md",
        TestCommandSource::GoalCard => "the goal card GOAL.md",
        TestCommandSource::TestCommandFile | TestCommandSource::Detected => return None,
    };
    let what = match command::record_shorthand(&step.command)? {
        Shorthand::Substitution => "text inside $( ) or backquotes",
        Shorthand::Placeholder => "a placeholder in angle brackets",
    };
    // The Tests line shows the reason and this line within 120 characters: the line stays within 92 so the file is named in full.
    Some(format!("{NOT_AS_WRITTEN}: {what}, from {file}"))
}

/// A step whose command could not be read: marked not run with [`UNREADABLE`] and the detail on the second line. It has no exit code, no counts
/// and no time, so nothing of it reads as a result of the suite.
fn unreadable(step: &PlannedStep, command: &str, detail: &str) -> TestStep {
    let mut result = TestStep::not_run(step.role, step.source, command, UNREADABLE, step.logged);
    result.output_tail = redact(&format!("{NOT_RUN_PREFIX}{UNREADABLE}\n{detail}"));
    result
}

/// How the not-run reason of a step starts when its process could not be started (issue 1484): `the command could not be started: <cause>`,
/// the cause from [`start_failure_cause`].
pub const COULD_NOT_START: &str = "the command could not be started";

/// The cause of a start that failed, as the reason of the step names it (issue 1484): for an error of the system the text of its code alone
/// (`No such file or directory (os error 2)`), which never holds a path; for any other error its kind (`invalid input parameter`), never its
/// own message, because the launcher and the sandbox wrapper build errors whose text can name a path of the session.
pub fn start_failure_cause(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(code) => std::io::Error::from_raw_os_error(code).to_string(),
        None => e.kind().to_string(),
    }
}

/// The step of a command the run's cancel stopped while it ran, or before it started (issue 1494): not run with [`STOPPED_BY_CANCEL`], no exit
/// code, no counts, not timed out and no limit.
fn stopped_by_cancel(step: &PlannedStep, command: &str) -> TestStep {
    TestStep::not_run(
        step.role,
        step.source,
        command,
        STOPPED_BY_CANCEL,
        step.logged,
    )
}

/// A step whose process could not be started (issue 1484): marked not run with [`COULD_NOT_START`] and `cause`. It has no exit code, no counts,
/// no time and no limit, so it reads as a step that was never started and nothing of it reads as a result of the suite.
fn not_started(step: &PlannedStep, command: &str, cause: &str) -> TestStep {
    let reason = format!("{COULD_NOT_START}: {cause}");
    let mut result = TestStep::not_run(step.role, step.source, command, &reason, step.logged);
    result.output_tail = redact(&result.output_tail);
    result
}

/// Whether `step` was not run because its process could not be started ([`not_started`]).
fn could_not_start(step: &TestStep) -> bool {
    step.is_not_run()
        && step
            .not_run_reason()
            .and_then(|r| r.strip_prefix(COULD_NOT_START))
            .is_some_and(|r| r.starts_with(": "))
}

/// How util-linux `setpriv` starts the line it prints when its exec of the program failed (`errexec`): `setpriv: failed to execute <program>:
/// <strerror>`. It then exits 127 when the program was not found and 126 otherwise.
const SETPRIV_EXEC_FAILED: &str = "setpriv: failed to execute ";

/// The error code whose text the system gives as `words` (`No such file or directory` is 2), as `strerror` prints it without Rust's
/// `(os error N)`; `None` for words that are no such text.
fn errno_of_words(words: &str) -> Option<i32> {
    (1..=200).find(|&code| {
        std::io::Error::from_raw_os_error(code)
            .to_string()
            .strip_suffix(&format!(" (os error {code})"))
            == Some(words)
    })
}

/// The cause of a step whose launcher started and could not start `program` (review of issue 1484), read from that launcher's own signal and from
/// nothing else: `exit_code` is its code for that case and `output`, the whole captured output of the step, starts with its line for exactly
/// `program`. For `agentd sandbox-exec` (a launch with a sandbox, behind `ham-nobody-exec` on the nobody route, which passes the code and the
/// line through) the code is [`crate::sandbox::NOT_STARTED_EXIT`] and the line [`crate::sandbox::not_started_line`]; for `setpriv` (a launch
/// with a uid split) the line starts with [`SETPRIV_EXEC_FAILED`] and the code is 127 for a program that was not found and 126 otherwise. The
/// cause is the system's text of the error (`No such file or directory (os error 2)`), never a path. Any other code, or the code with any other
/// first line, is the program's own exit: `None`. A launch with neither has no launcher: `None`.
fn launcher_could_not_start(
    spec: &LaunchSpec,
    program: &str,
    exit_code: Option<i32>,
    output: &str,
) -> Option<String> {
    let first = output.lines().next()?;
    if spec.sandbox.is_some() {
        if exit_code != Some(i32::from(crate::sandbox::NOT_STARTED_EXIT)) {
            return None;
        }
        let words = first
            .strip_prefix(crate::sandbox::NOT_STARTED_PREFIX)?
            .strip_prefix(program)?
            .strip_prefix(": ")?;
        let code: i32 = words
            .rsplit_once(" (os error ")?
            .1
            .strip_suffix(')')?
            .parse()
            .ok()?;
        let cause = std::io::Error::from_raw_os_error(code).to_string();
        return (words == cause).then_some(cause);
    }
    spec.run_as?;
    let words = first
        .strip_prefix(SETPRIV_EXEC_FAILED)?
        .strip_prefix(program)?
        .strip_prefix(": ")?;
    let code = errno_of_words(words)?;
    let launcher_code = if code == libc::ENOENT { 127 } else { 126 };
    (exit_code == Some(launcher_code)).then(|| std::io::Error::from_raw_os_error(code).to_string())
}

fn blank(step: &PlannedStep) -> TestStep {
    TestStep {
        role: step.role,
        source: step.source,
        command: redact(&step.command),
        exit_code: None,
        timed_out: false,
        duration_ms: 0,
        limit_s: None,
        counts: None,
        counts_from: None,
        output_tail: String::new(),
        output_truncated: false,
        logged: step.logged,
    }
}

async fn read_some<R: AsyncReadExt + Unpin>(r: &mut Option<R>, buf: &mut [u8]) -> usize {
    match r {
        Some(reader) => reader.read(buf).await.unwrap_or(0),
        None => 0,
    }
}

/// Runs one step in `cwd` for at most `limit`, keeping the last `tail_bytes` of its output.
pub async fn run_step(
    env: &RunEnv,
    step: &PlannedStep,
    cwd: &Path,
    limit: Duration,
    tail_bytes: usize,
) -> TestStep {
    run_step_scanned(env, step, cwd, limit, tail_bytes).await.0
}

/// Runs a helper of the report (`ham-services env`, `ham-services stop`) as the steps run, and returns what it printed to standard output, or `None`
/// when it could not be started, did not end with 0 or did not end in `limit`. Nothing is redacted: the caller reads values that the steps need.
pub async fn capture(env: &RunEnv, command: &str, cwd: &Path, limit: Duration) -> Option<String> {
    capture_until(env, command, cwd, limit, &Cancel::never()).await
}

/// [`capture`] whose wait for the npm cache has a bound once the run's cancel is up ([`empty_npm_cache_until`], issue 1494). The cancel does
/// not end the helper, which stops the servers after one: it has `limit`.
pub(crate) async fn capture_until(
    env: &RunEnv,
    command: &str,
    cwd: &Path,
    limit: Duration,
    cancel: &Cancel,
) -> Option<String> {
    let launch = read_command(env, command, cwd).await.ok()?;
    let home = env.work.join("home");
    let tmp = env.step_tmp();
    prepare_dirs(&Host, env, &home, &tmp, cancel).await;
    let mut vars = step_env(env, &home, &tmp);
    vars.extend(launch.env);
    let spec = LaunchSpec {
        argv: launch.argv,
        env: vars,
        cwd: cwd.to_path_buf(),
        path: env.step_path(&home),
        stderr_log: PathBuf::new(),
        run_as: env.run_as,
        sandbox: env.sandbox.clone(),
    };
    let argv = command_argv(&spec).ok()?;
    let joined = std::env::join_paths(&spec.path).ok()?;
    let child = Command::new(&argv[0])
        .args(&argv[1..])
        .env_clear()
        .env("PATH", joined)
        .envs(&spec.env)
        .current_dir(&spec.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let out = tokio::time::timeout(limit, child.wait_with_output()).await;
    empty_npm_cache_until(env, cancel).await;
    let out = out.ok()?.ok()?;
    out.status.success().then(|| {
        String::from_utf8_lossy(&out.stdout)
            .chars()
            .take(8 * 1024)
            .collect()
    })
}

/// [`run_step`] and the ports of this machine the output said a connection was refused to ([`crate::direct::report::parse::refused_port`]).
pub async fn run_step_scanned(
    env: &RunEnv,
    step: &PlannedStep,
    cwd: &Path,
    limit: Duration,
    tail_bytes: usize,
) -> (TestStep, Vec<u16>) {
    let (step, refused, _) = run_step_files(
        &Host,
        env,
        step,
        cwd,
        limit,
        tail_bytes,
        None,
        &Cancel::never(),
    )
    .await;
    (step, refused)
}

/// [`run_step_scanned_building`] that the run's cancel also stops (issue 1494): a command that runs when the cancel comes is stopped with its
/// whole process group by the same steps as a command at its limit, and its result is a step not run with [`STOPPED_BY_CANCEL`], with no exit
/// code, no counts and not timed out. A command whose result was in when the cancel came keeps it.
pub(crate) async fn run_step_until(
    env: &RunEnv,
    step: &PlannedStep,
    cwd: &Path,
    limit: Duration,
    tail_bytes: usize,
    build_allowance: Option<Duration>,
    cancel: &Cancel,
) -> (TestStep, Vec<u16>, BuildScan) {
    run_step_files(
        &Host,
        env,
        step,
        cwd,
        limit,
        tail_bytes,
        build_allowance,
        cancel,
    )
    .await
}

/// What the scan of a step's whole output stream says about building: whether the command was stopped at its build allowance, and
/// whether every line it printed is build work with no line of a test that began ([`OutputScan::only_building`]), read over the whole stream,
/// so it holds also when the kept tail was cut.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BuildScan {
    /// The command was stopped at the build allowance of [`run_step_scanned_building`].
    pub at_allowance: bool,
    /// The whole stream showed build lines and no line of a test that began.
    pub only_building: bool,
    /// Issue 1346: the command failed on a full disk, and a volume is still full behind it.
    pub disk_still_full: bool,
    /// The command's process was started (review of issue 1494: after a cancel the report stops its servers only when a start of one began).
    pub started: bool,
}

/// [`run_step_scanned`] for a command that is also stopped once it has run for `build_allowance` while every line it printed so far is build
/// work and none a line of a test that began: the report gives a test command it guessed only that
/// long to build when the stage sets an allowance. The last member is what the scan of the whole stream says ([`BuildScan`]); a command
/// stopped at the allowance reads as stopped at its limit. `None` gives the step limit alone.
pub async fn run_step_scanned_building(
    env: &RunEnv,
    step: &PlannedStep,
    cwd: &Path,
    limit: Duration,
    tail_bytes: usize,
    build_allowance: Option<Duration>,
) -> (TestStep, Vec<u16>, BuildScan) {
    run_step_files(
        &Host,
        env,
        step,
        cwd,
        limit,
        tail_bytes,
        build_allowance,
        &Cancel::never(),
    )
    .await
}

/// [`run_step`] with `calls` writing the files of the steps' home (test hook: a test answers one of the calls as the storage was seen to; every
/// report uses the host's calls).
#[doc(hidden)]
pub async fn run_step_with_files(
    calls: &dyn FileCalls,
    env: &RunEnv,
    step: &PlannedStep,
    cwd: &Path,
    limit: Duration,
    tail_bytes: usize,
) -> TestStep {
    run_step_files(
        calls,
        env,
        step,
        cwd,
        limit,
        tail_bytes,
        None,
        &Cancel::never(),
    )
    .await
    .0
}

/// How often a running command is looked at for the build allowance of [`run_step_scanned_building`].
const BUILD_LOOK: Duration = Duration::from_secs(1);

#[allow(clippy::too_many_arguments)]
async fn run_step_files(
    calls: &dyn FileCalls,
    env: &RunEnv,
    step: &PlannedStep,
    cwd: &Path,
    limit: Duration,
    tail_bytes: usize,
    build_allowance: Option<Duration>,
    cancel: &Cancel,
) -> (TestStep, Vec<u16>, BuildScan) {
    let started = Instant::now();
    let mut result = blank(step);
    // A row of the run log or a check of the goal card whose command is the agent's shorthand is not run, not even read by `sh -n`
    // (issue 1371): its text inside `$( )` would run as a command, and what is left would test something else.
    if let Some(detail) = as_written_detail(step) {
        return (
            unreadable(step, &result.command, &detail),
            Vec::new(),
            BuildScan::default(),
        );
    }
    // A command that starts a container tool in a session without a runtime is not started: it could only fail, and a failure the session
    // caused is not the repository's.
    if let Some(why) = not_run_before(env, &step.command) {
        return (
            TestStep::not_run(step.role, step.source, &result.command, why, step.logged),
            Vec::new(),
            BuildScan::default(),
        );
    }
    // The command is read before anything is made or started: one that cannot be read is not run. The shell that reads it goes when
    // the run's cancel comes first (issue 1494; it is started with `kill_on_drop`).
    let Some(read) = cancel.or(read_command(env, &step.command, cwd)).await else {
        return (
            stopped_by_cancel(step, &result.command),
            Vec::new(),
            BuildScan::default(),
        );
    };
    let launch = match read {
        Ok(l) => l,
        Err(detail) => {
            return (
                unreadable(step, &result.command, &detail),
                Vec::new(),
                BuildScan::default(),
            );
        }
    };
    let home = env.work.join("home");
    let tmp = env.step_tmp();
    prepare_dirs(calls, env, &home, &tmp, cancel).await;
    let mut vars = step_env(env, &home, &tmp);
    vars.extend(launch.env);
    let spec = LaunchSpec {
        argv: launch.argv,
        env: vars,
        cwd: cwd.to_path_buf(),
        path: env.step_path(&home),
        stderr_log: PathBuf::new(),
        run_as: env.run_as,
        sandbox: env.sandbox.clone(),
    };
    let argv = match command_argv(&spec) {
        Ok(a) => a,
        Err(e) => {
            let cause = start_failure_cause(&e);
            return (
                not_started(step, &result.command, &cause),
                Vec::new(),
                BuildScan::default(),
            );
        }
    };
    // The program a launcher is asked to start, as `command_argv` hands it over (review of issue 1484).
    let program = resolve_program(&spec.argv[0], &spec.path)
        .display()
        .to_string();
    let joined = match std::env::join_paths(&spec.path) {
        Ok(j) => j,
        Err(_) => {
            // A `JoinPathsError` is no system error: the cause is fixed words, never its text.
            let cause = "an entry of the search path holds a colon";
            return (
                not_started(step, &result.command, cause),
                Vec::new(),
                BuildScan::default(),
            );
        }
    };
    // Issue 590: a step of the base leg runs behind the priority programs, and its output and process are watched.
    let watch = STEP_WATCH.try_with(std::sync::Arc::clone).ok();
    let argv = match &watch {
        Some(w) => w.wrap(argv, &spec.path),
        None => argv,
    };
    // Issue 1346: the volumes the command writes to are read before it starts, and then until it has ended.
    let volumes = cancel
        .or(Watched::start(
            crate::direct::report::volumes::rule(),
            places(env, cwd),
        ))
        .await;
    // Review of issue 1494: the cancel is looked at once more right before the start, after the shell read the command and the folders were
    // made: a cancel that came in the meantime starts nothing.
    let (false, Some(mut volumes)) = (cancel.is_up(), volumes) else {
        return (
            stopped_by_cancel(step, &result.command),
            Vec::new(),
            BuildScan::default(),
        );
    };
    let mut child = match Command::new(&argv[0])
        .args(&argv[1..])
        .env_clear()
        .env("PATH", joined)
        .envs(&spec.env)
        .current_dir(&spec.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            let cause = start_failure_cause(&e);
            return (
                not_started(step, &result.command, &cause),
                Vec::new(),
                BuildScan::default(),
            );
        }
    };
    let pid = child.id();
    if let Some(w) = &watch {
        w.started(&step.command, pid);
    }
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let mut scan = OutputScan::new(tail_bytes);
    let mut buf_o = vec![0u8; 8192];
    let mut buf_e = vec![0u8; 8192];
    let mut status = None;
    let mut timed_out = false;
    // When the command ended (or was stopped) the pipes are read for a moment more, whoever still holds them.
    let mut drain_until: Option<tokio::time::Instant> = None;
    let sleep = tokio::time::sleep(limit);
    tokio::pin!(sleep);
    // The build allowance: a look every [`BUILD_LOOK`] once it has passed, while the command runs and is not stopped.
    let mut look = tokio::time::interval_at(
        tokio::time::Instant::now() + build_allowance.unwrap_or(limit),
        BUILD_LOOK,
    );
    let mut stopped_building = false;
    // Issue 1494: the run's cancel stopped the command while it ran (not after its own end).
    let mut cancelled = false;
    loop {
        let drain_at = drain_until;
        let drain_over = async move {
            match drain_at {
                Some(t) => tokio::time::sleep_until(t).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            n = read_some(&mut out, &mut buf_o), if out.is_some() => {
                if n == 0 { out = None } else {
                    if let Some(w) = &watch { w.output(&buf_o[..n]); }
                    scan.feed(&buf_o[..n]);
                    if scan.names_full_disk() { volumes.named(); }
                }
            }
            n = read_some(&mut err, &mut buf_e), if err.is_some() => {
                if n == 0 { err = None } else {
                    if let Some(w) = &watch { w.output(&buf_e[..n]); }
                    scan.feed(&buf_e[..n]);
                    if scan.names_full_disk() { volumes.named(); }
                }
            }
            st = child.wait(), if status.is_none() => {
                status = st.ok();
                // The command ended: whatever it left running in its group goes with it, and the pipes close.
                if let Some(p) = pid { kill_group_of(p, cancel).await; }
                drain_until.get_or_insert(tokio::time::Instant::now() + DRAIN);
            }
            () = &mut sleep, if !timed_out && status.is_none() => {
                timed_out = true;
                if let Some(p) = pid { kill_group_of(p, cancel).await; }
                let _ = child.start_kill();
                drain_until.get_or_insert(tokio::time::Instant::now() + DRAIN);
            }
            // Issue 1494: the user's cancel stops the command by the same steps as its limit: the group, the child, the drain, the reap. Review
            // of issue 1494: a command that has ended already, whose end the loop has not seen yet, keeps its exit code: the end is asked for
            // first, and only a command that still runs is stopped.
            () = cancel.raised(), if !timed_out && status.is_none() => {
                if let Ok(Some(st)) = child.try_wait() {
                    status = Some(st);
                    if let Some(p) = pid { kill_group_of(p, cancel).await; }
                    drain_until.get_or_insert(tokio::time::Instant::now() + DRAIN);
                } else {
                    timed_out = true;
                    cancelled = true;
                    if let Some(p) = pid { kill_group_of(p, cancel).await; }
                    let _ = child.start_kill();
                    drain_until.get_or_insert(tokio::time::Instant::now() + DRAIN);
                }
            }
            _ = look.tick(), if build_allowance.is_some() && !timed_out && status.is_none() => {
                if scan.only_building() {
                    timed_out = true;
                    stopped_building = true;
                    if let Some(p) = pid { kill_group_of(p, cancel).await; }
                    let _ = child.start_kill();
                    drain_until.get_or_insert(tokio::time::Instant::now() + DRAIN);
                }
            }
            () = drain_over => break,
        }
        if out.is_none() && err.is_none() && status.is_some() {
            break;
        }
    }
    if status.is_none() {
        // Stopped at its limit: reaped within a moment, as the group is gone.
        status = tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .ok()
            .and_then(Result::ok);
    }
    if let Some(w) = &watch {
        w.ended(pid);
    }
    if cancelled {
        // The command was stopped, not finished: nothing of it reads as a result. The room of the volume is not measured. The npm cache is
        // emptied as after any command, since nothing removes the report's work folder, with a bounded wait ([`empty_npm_cache_until`]).
        empty_npm_cache_until(env, cancel).await;
        return (
            stopped_by_cancel(step, &result.command),
            Vec::new(),
            BuildScan {
                started: true,
                ..BuildScan::default()
            },
        );
    }
    result.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    result.timed_out = timed_out;
    if !timed_out {
        result.exit_code = status.and_then(|s| {
            use std::os::unix::process::ExitStatusExt;
            s.code().or_else(|| s.signal().map(|sig| 128 + sig))
        });
    }
    let only_building = scan.only_building();
    // Hidden before the cut and before agentd's lines take their room (issue 1339): a value that lies across either would leave a part of itself.
    let secrets = crate::direct::report::services::secrets(&env.engine_env);
    let scanned = scan.finish_hiding(&step.command, &secrets);
    // Issue 1346: a command that failed has its volumes read when it ended. The cancel ends the wait.
    let failed = timed_out || result.exit_code.is_some_and(|c| c != 0);
    if failed {
        let _ = cancel.or(volumes.ended()).await;
    }
    // Issue 1346: a command that may have run out of disk has the room measured before its npm cache is emptied, so the line names what filled it.
    // Issue 1494: a cancel ends the wait for the measure of the room (a blocking thread that starts no process); the command's result stands,
    // without the room's line. Review of issue 1494: the npm cache of a command that finished is emptied whenever the cancel comes, with the
    // bounded wait of a command the cancel stopped ([`empty_npm_cache_until`]).
    let room = if scanned.out_of_disk.is_some() || (failed && volumes.short()) {
        cancel.or(measure_room(env, cwd)).await
    } else {
        None
    };
    empty_npm_cache_until(env, cancel).await;
    let disk = if failed {
        cancel
            .or(volumes.failed(scanned.out_of_disk.is_some()))
            .await
            .flatten()
    } else {
        None
    };
    let room = room.map(|r| crate::direct::report::room::disk_line(&r));
    // Review of issue 1484: the launcher of a stage (setpriv, agentd sandbox-exec) started, and the program it could not start failed inside it.
    // Its own code and line, for exactly this program and in an output that was not cut, make the step one that was never started.
    if !timed_out
        && !scanned.truncated
        && let Some(cause) =
            launcher_could_not_start(&spec, &program, result.exit_code, &scanned.tail)
    {
        return (
            not_started(step, &result.command, &cause),
            Vec::new(),
            BuildScan::default(),
        );
    }
    let missing_runtime = scanned.container_runtime_missing;
    let missing_program = scanned.missing_program.clone();
    let out_of_disk = scanned.out_of_disk.clone();
    let pytest_not_found = scanned.pytest_not_found.clone();
    let refused_ports = scanned.refused_ports.clone();
    let runtime_lines = scanned.runtime_lines.clone();
    result.output_tail = redact(&scanned.tail);
    result.output_tail = without_made_up_disk(&result.output_tail);
    result.output_truncated = scanned.truncated;
    if let Some((runner, counts)) = scanned.counts {
        result.counts = Some(counts);
        result.counts_from = Some(runner.to_string());
    }
    // A command that failed and said it found no container runtime to talk to was stopped by the session, not by the repository's code:
    // not red. A command that exited 0, or that did not say so, is judged by its exit code as before.
    if !timed_out && result.exit_code.is_some_and(|c| c != 0) && missing_runtime {
        let why = if env.has_container_runtime() {
            RUNTIME_DOWN
        } else {
            NO_RUNTIME
        };
        mark_not_run(&mut result, why, tail_bytes);
        // The tail of a step holds the end of its output; Testcontainers prints what it tried near the start. The lines about the runtime come from
        // the whole output, with what the runtime's socket does now.
        let socket = runtime_socket_state(&env.engine_env).await;
        add_runtime_block(&mut result, socket.as_deref(), &runtime_lines, tail_bytes);
    } else if let Some(program) = program_missing_here(
        &step.command,
        result.exit_code,
        timed_out,
        missing_program.as_deref(),
    ) {
        // The report's environment has no such program (the direct tool set has no Rust toolchain, for one): a fact about the environment and
        // no test result, so the step says so and the card does not show an exit code as a failure of the repository's tests.
        mark_not_run(
            &mut result,
            &format!("{program} is not installed here"),
            tail_bytes,
        );
    } else if let Some(disk) = disk.as_ref().filter(|_| !timed_out) {
        // A volume was full when the command failed, or the command's own words say so: a fact about the session, so the step says it with the
        // figures and the card does not show a plain failure.
        note_disk(
            &mut result,
            disk,
            out_of_disk.as_deref(),
            room.as_deref(),
            tail_bytes,
        );
    } else if let Some(word) = not_as_written_here(
        &step.command,
        cwd,
        result.exit_code,
        timed_out,
        pytest_not_found.as_deref(),
    ) {
        // The command the log wrote names a path the clean checkout does not have: pytest refused it before any test, so the step is
        // no result of the repository's tests, and the reason says what was missing in plain words.
        mark_not_run(
            &mut result,
            &redact(&format!(
                "{NOT_AS_WRITTEN}: the clean checkout has no file or directory `{word}`"
            )),
            tail_bytes,
        );
    }
    // A command stopped at its limit keeps that reading; the line with the volume and the folders says that the disk was full (issue 1346).
    if timed_out
        && disk.as_ref().is_some_and(|d| d.low.is_some())
        && let Some(room) = &room
    {
        set_disk_line(&mut result, room, tail_bytes);
    }
    (
        result,
        refused_ports,
        BuildScan {
            at_allowance: stopped_building,
            only_building,
            disk_still_full: !timed_out && disk.is_some_and(|d| d.still_empty),
            started: true,
        },
    )
}
