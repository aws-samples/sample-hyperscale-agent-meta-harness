//! Module `toolchains` (issue 1188): the toolchains a repository names in its committed `.ham/toolchains`, fetched from the stage's
//! toolchain store, checked and unpacked before the engine starts. The store is filled by an operator (`scripts/toolchain-store.sh`);
//! a worker reads it without credentials through the stage's S3 gateway endpoint (`AGENTD_TOOLCHAIN_STORE`), so no credential enters
//! the session and the egress allowlist does not change.
//!
//! What `on_startup` does (an `Err` ends the run `stopped_setup_failed`, "did not start", before any model call):
//!
//! 1. [`request::read_at`] reads `.ham/toolchains` as a git blob at the run's original base commit (`StartupCtx::run_base`), never from
//!    the work tree. No such path, or a file with no digest: nothing happens (no folder, no variable, no event, no log line).
//! 2. No store (`AGENTD_TOOLCHAIN_STORE` unset or blank): the run ends with a sentence that names the count and what to do.
//! 3. The home's `.hamh-toolchains` is opened through directory handles with no link followed. A folder or a `<sha256>` tree that the
//!    root-owned record of this run ([`PUBLISHED`], under agent data) does not name is refused; a tree it names is kept as it is
//!    and nothing is written into it. A folder that is not there is made after its record (naming no
//!    tree) is written, also when the record named trees that are gone with it.
//! 4. For each other digest, in file order: the record ([`record::Record`]) by an unsigned GET ([`fetch`]); the room on the home's file
//!    system; the archive into a root-owned 0700 folder under agent data, hashed as it arrives, its size and SHA-256 compared with the
//!    digest before any unpack; the unpack ([`unpack::unpack_file`]) in the blocking pool with a stop flag, into a root-owned 0700
//!    staging folder on the same file system; the owner change to the engine's user ([`unpack::give_tree_counted`]) when there is one, in
//!    the same watched job ([`run_watched`]); the downloaded file removed in the blocking pool; the record that names the tree written; the
//!    rename into `.hamh-toolchains/<sha256>` with `RENAME_NOREPLACE` between directory handles.
//! 5. The engine gets `HAMH_TOOLCHAINS_DIR`, `INDEX.md` in it, and its `PATH` (the launch's search path) followed by every bin directory
//!    in file order; one `turn.progress` event of kind `toolchains` and one log line. No record text other than the checked name and bin
//!    paths reaches the engine. The clean-checkout report and the tool server's commands keep their own `PATH` and environment.
//!
//! Time: the module is not cut at the shared startup limit ([`DirectHook::startup_limit`]); it bounds itself by progress: a transfer or an
//! unpack that moves no byte for [`Settings::stall`] ends with a sentence that names the toolchain and the seconds. The unpack's job counts
//! every decoded byte, every byte a hard link's copy writes, every symlink resolution step, every symlink made, every directory finished and
//! every path of the owner walk, and looks at the stop flag in each of those loops. After the flag the setup waits at most [`STOP_WAIT`] for
//! the job: it removes the staging tree only when the job has ended, and otherwise leaves it for the next setup's own folder.

pub mod fetch;
pub mod record;
pub mod request;
pub mod unpack;

use crate::BoxFuture;
use crate::direct::hooks::{DirectHook, HookEnv, StartupCtx};
use fetch::GetError;
use harness_protocol::direct::DIRECT_TURN;
use harness_protocol::envelope::EventType;
use record::Record;
use serde_json::json;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use unpack::Counts;

/// The variable that names the folder for the engine.
pub const ENV_DIR: &str = "HAMH_TOOLCHAINS_DIR";
/// The folder in the run's home.
pub const DIR_NAME: &str = ".hamh-toolchains";
/// The variable of agentd's own environment that names the store (blank means unset).
pub const STORE_VAR: &str = "AGENTD_TOOLCHAIN_STORE";
/// The record of what agentd published for this run, under agent data, root-owned 0600: the record lines of the kept trees.
pub const PUBLISHED: &str = "toolchains-published.jsonl";
/// The root-owned 0700 folder under agent data where an archive is unpacked before its rename.
pub const STAGE_DIR: &str = "toolchains-stage";
/// The root-owned 0700 folder under agent data where an archive is downloaded.
pub const FILES_DIR: &str = "toolchains-files";
/// The index file in the folder.
pub const INDEX_MD: &str = "INDEX.md";
/// The default no-progress limit of a transfer and an unpack.
pub const STALL: Duration = Duration::from_secs(60);
/// How long the watch waits for the unpack's job after it set the stop flag. Every pass of the job looks at the flag at its next block,
/// step, symlink, directory or path, so a job that is still running after this long is stuck in one call of the file system: the setup then
/// answers the stall and leaves the staging tree in place (nothing is renamed or recorded), and the next setup's own folder empties it.
pub const STOP_WAIT: Duration = Duration::from_secs(10);

const MIB: u64 = 1024 * 1024;

/// The URL of the record of `sha` in the store at `store`.
pub fn record_url(store: &str, sha: &str) -> String {
    format!("{}/archives/{sha}.json", store.trim_end_matches('/'))
}

/// The URL of the archive of `sha` in the store at `store`.
pub fn archive_url(store: &str, sha: &str) -> String {
    format!("{}/archives/{sha}.tar.zst", store.trim_end_matches('/'))
}

/// How many unpacks this process began: a refused archive never reaches the extractor.
pub fn unpacks_started() -> u64 {
    unpack::STARTED.load(Ordering::SeqCst)
}

/// The module's settings: read from agentd's environment ([`Settings::from_env`]); a test gives them as a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// The store's URL (`AGENTD_TOOLCHAIN_STORE`); blank is unset.
    pub store: Option<String>,
    /// The stage's name (`HAMH_STAGE`), for the operator's command in a sentence.
    pub stage: Option<String>,
    /// The no-progress limit of a transfer and an unpack.
    pub stall: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            store: None,
            stage: None,
            stall: STALL,
        }
    }
}

impl Settings {
    pub fn from_lookup(get: &dyn Fn(&str) -> Option<String>) -> Self {
        Self {
            store: get(STORE_VAR),
            stage: get("HAMH_STAGE"),
            stall: STALL,
        }
    }

    pub fn from_env() -> Self {
        Self::from_lookup(&|k| std::env::var(k).ok())
    }

    fn store_url(&self) -> Option<&str> {
        self.store
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    fn stage_word(&self) -> &str {
        self.stage
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("<stage>")
    }
}

/// The module, always registered: it acts only when the repository names toolchains.
pub fn hook(_env: &HookEnv) -> Option<Arc<dyn DirectHook>> {
    Some(Arc::new(ToolchainsHook::new(Settings::from_env())))
}

/// The module.
#[derive(Debug)]
pub struct ToolchainsHook {
    settings: Settings,
}

impl ToolchainsHook {
    pub fn new(settings: Settings) -> Self {
        Self { settings }
    }
}

impl DirectHook for ToolchainsHook {
    fn name(&self) -> &'static str {
        "toolchains"
    }

    /// No cap of the size of a toolchain: the module ends itself when a transfer or an unpack moves no byte for [`Settings::stall`], and
    /// the run's own guard (its deadline and `SETUP_GUARD`) still bounds the setup.
    fn startup_limit(&self, _shared: Duration) -> Duration {
        Duration::MAX
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { setup(&self.settings, ctx).await })
    }
}

/// One toolchain ready for the engine.
struct Ready {
    record: Record,
    root: PathBuf,
}

fn sha12(sha: &str) -> &str {
    &sha[..12]
}

/// The words of an answer of the store that is not the body.
fn store_words(e: &GetError, sha: &str, what: &str, stage: &str) -> String {
    let check = format!("ask the operator to run scripts/toolchain-store.sh check --stage {stage}");
    match e {
        // S3 throttles with a 503.
        GetError::Status(429 | 503) => format!(
            "the {what} of the toolchain {} was not read; {}",
            sha12(sha),
            harness_core::throttle::asked_to_slow_down("the toolchain store")
        ),
        GetError::Status(s) => format!(
            "the toolchain store answered {s} for the {what} of {}; {check}",
            sha12(sha)
        ),
        GetError::Stalled(secs) => format!(
            "the {what} of the toolchain {} moved no byte for {secs} s; start the run again, or {check}",
            sha12(sha)
        ),
        GetError::TooLong(n) => format!(
            "the {what} of the toolchain {} holds more than {n} bytes; {check}",
            sha12(sha)
        ),
        GetError::Transport(t) => format!(
            "the toolchain store could not be reached for the {what} of {} ({t}); {check}",
            sha12(sha)
        ),
        GetError::Url(u) if u.contains(['?', '#']) => format!(
            "the toolchain store's address holds a query or a fragment (? or #), which would move the path of the {what}; {check}"
        ),
        GetError::Url(_) => format!("the toolchain store's address is not an https URL; {check}"),
        GetError::File(t) => format!(
            "the archive of the toolchain {} could not be written ({t})",
            sha12(sha)
        ),
    }
}

/// Makes the root-owned 0700 folder `name` under agent data, empties it of what a cut run left, and returns its handle.
fn own_folder(agent_data: &Path, name: &str) -> Result<(PathBuf, OwnedFd), String> {
    use std::os::unix::fs::DirBuilderExt;
    let path = agent_data.join(name);
    match std::fs::symlink_metadata(&path) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => {
            return Err(format!(
                "toolchains: {} is not agentd's folder",
                path.display()
            ));
        }
        Err(_) => std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|e| format!("toolchains: {} cannot be made: {e}", path.display()))?,
    }
    let fd = unpack::open_dir(&path)
        .map_err(|e| format!("toolchains: {} cannot be opened: {e}", path.display()))?;
    rustix::fs::fchmod(&fd, rustix::fs::Mode::from_raw_mode(0o700))
        .map_err(|e| format!("toolchains: {e}"))?;
    for e in std::fs::read_dir(&path)
        .map_err(|e| format!("toolchains: {e}"))?
        .flatten()
    {
        unpack::remove(&e.path());
    }
    Ok((path, fd))
}

/// What the record of this run says agentd published: `None` when agentd made no `.hamh-toolchains` for this run, else the record lines of
/// the kept trees (empty when it made the folder and published nothing yet). The file is read without following a link.
fn published(agent_data: &Path) -> Option<Vec<Record>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let mut text = String::new();
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(agent_data.join(PUBLISHED))
        .ok()?
        .take(1 << 20)
        .read_to_string(&mut text)
        .ok()?;
    Some(
        text.lines()
            .filter_map(|l| {
                let sha = serde_json::from_str::<serde_json::Value>(l).ok()?["sha256"]
                    .as_str()?
                    .to_string();
                Record::parse(format!("{l}\n").as_bytes(), &sha).ok()
            })
            .collect(),
    )
}

fn write_published(agent_data: &Path, all: &[Record]) -> Result<(), String> {
    let text: String = all.iter().map(Record::line).collect();
    let target = agent_data.join(PUBLISHED);
    let beside = agent_data.join(format!("{PUBLISHED}.new"));
    let _ = std::fs::remove_file(&beside);
    crate::checked_write::replace(
        &crate::checked_write::Host,
        &beside,
        &target,
        0o600,
        text.as_bytes(),
    )
    .map_err(|(step, e)| {
        format!("toolchains: the record of what was published could not be written ({step}: {e})")
    })
}

/// The home's `.hamh-toolchains`, opened without following a link: when it is not there, the record of this run is written (naming no tree)
/// and then the folder is made, also when the record names trees that are gone with it (`true` in the answer); refused when it is there and
/// no record of this run names it, or when it is not a folder.
fn open_folder(
    home: &Path,
    agent_data: &Path,
    kept: Option<&[Record]>,
) -> Result<(OwnedFd, OwnedFd, bool), String> {
    use rustix::fs::{AtFlags, FileType, Mode};
    let mut made_again = false;
    let refuse = |why: &str| {
        Err(format!(
            "toolchains: {} in the run's home {why}; agentd did not publish it and leaves it alone: start the run on a fresh machine",
            DIR_NAME
        ))
    };
    let home_fd = unpack::open_dir(home)
        .map_err(|e| format!("toolchains: the run's home cannot be opened: {e}"))?;
    match rustix::fs::statat(&home_fd, DIR_NAME, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) if FileType::from_raw_mode(st.st_mode) != FileType::Directory => {
            return refuse("is not a folder");
        }
        Ok(_) if kept.is_none() => return refuse("is already there"),
        Ok(_) => {}
        Err(rustix::io::Errno::NOENT) => {
            // The record first, then the folder: an agentd killed between the two leaves a record that names a folder that is not there,
            // which the next setup makes, never a folder that no record names, which every later setup on this machine would refuse. A
            // folder that is gone while the record names trees in it is made again, empty, and its record with it.
            write_published(agent_data, &[])?;
            rustix::fs::mkdirat(&home_fd, DIR_NAME, Mode::from_raw_mode(0o755))
                .map_err(|e| format!("toolchains: {DIR_NAME} cannot be made: {e}"))?;
            made_again = kept.is_some_and(|k| !k.is_empty());
        }
        Err(e) => return Err(format!("toolchains: {DIR_NAME} cannot be read: {e}")),
    }
    let dir = unpack::open_dir_at(&home_fd, DIR_NAME)
        .map_err(|e| format!("toolchains: {DIR_NAME} cannot be opened: {e}"))?;
    Ok((home_fd, dir, made_again))
}

/// Whether `name` is there below `dir` (no link followed).
fn exists_at(dir: impl AsFd, name: &str) -> bool {
    rustix::fs::statat(dir, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW).is_ok()
}

/// A watched job that moved nothing for the no-progress limit: the seconds of the limit, and whether the job ended within [`STOP_WAIT`]
/// after the flag (when it did not, it may still write its staging tree).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stalled {
    pub secs: u64,
    pub ended: bool,
}

/// Runs `job` in the blocking pool with a stop flag and a progress counter, and waits for it while the counter grows: every step of the job
/// reports there (the decoded bytes, the copies of hard links, the resolve steps, the symlinks, the directories and the paths of the owner
/// walk). A stretch of `stall` with no progress sets the flag, waits until the job has ended or [`STOP_WAIT`] has passed, and answers
/// `Err(<seconds>)`. `Ok(Err(..))`: the job panicked. A drop of the returned future (the setup was cut) sets the flag too, so no job is
/// left running.
pub async fn run_watched<T: Send + 'static>(
    job: impl FnOnce(&AtomicBool, &AtomicU64) -> T + Send + 'static,
    stall: Duration,
) -> Result<Result<T, String>, u64> {
    run_watched_within(job, stall, STOP_WAIT)
        .await
        .map_err(|s| s.secs)
}

/// [`run_watched`] with the wait after the flag given: [`Stalled::ended`] says whether the job ended within `wait`, so the caller removes
/// the staging tree only then.
pub async fn run_watched_within<T: Send + 'static>(
    job: impl FnOnce(&AtomicBool, &AtomicU64) -> T + Send + 'static,
    stall: Duration,
    wait: Duration,
) -> Result<Result<T, String>, Stalled> {
    let stop = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(AtomicU64::new(0));
    let _guard = StopOnDrop(stop.clone());
    let (s2, p2) = (stop.clone(), progress.clone());
    let mut handle = tokio::task::spawn_blocking(move || job(&s2, &p2));
    let mut last = progress.load(Ordering::Relaxed);
    let mut since = Instant::now();
    let tick = stall
        .min(Duration::from_millis(200))
        .max(Duration::from_millis(10));
    loop {
        tokio::select! {
            v = &mut handle => return Ok(v.map_err(|e| e.to_string())),
            () = tokio::time::sleep(tick) => {
                let now = progress.load(Ordering::Relaxed);
                if now != last {
                    last = now;
                    since = Instant::now();
                } else if since.elapsed() >= stall {
                    stop.store(true, Ordering::SeqCst);
                    // The job looks at the flag at its next block, step or path; until it has ended, its tree is still being written.
                    let ended = tokio::time::timeout(wait, &mut handle).await.is_ok();
                    return Err(Stalled { secs: stall.as_secs(), ended });
                }
            }
        }
    }
}

/// Stops the job in the blocking pool when the setup ends early (a drop of the setup's future, an error): no extractor is left running.
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Runs `f` in the blocking pool and waits for it: a removal of a large tree or of what a cut run left never holds a thread of the runtime.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| format!("toolchains: a step in the blocking pool ended: {e}"))
}

/// The free bytes of the file system that holds `dir`.
fn free_bytes(dir: &Path) -> Result<u64, String> {
    let s = rustix::fs::statvfs(dir).map_err(|e| {
        format!("toolchains: the free space of the session's disk cannot be read: {e}")
    })?;
    Ok(s.f_bavail.saturating_mul(s.f_frsize))
}

/// The room rule: free space covers the toolchains already unpacked in this setup, the archive, its unpacked bytes and the low mark.
fn room_for(sha: &str, done: u64, r: &Record, free: u64, low_mb: u64) -> Result<(), String> {
    let need = low_mb.checked_mul(MIB).and_then(|keep| {
        done.checked_add(r.bytes)?
            .checked_add(r.unpacked_bytes)?
            .checked_add(keep)
    });
    if need.is_some_and(|n| n <= free) {
        return Ok(());
    }
    Err(format!(
        "the toolchain {} needs {} bytes for its archive and {} bytes unpacked, beside {done} bytes of toolchains already unpacked, and the \
         session's disk has {free} bytes free, of which {low_mb} MiB stay free for the run; start the run with --compute instances for a larger disk",
        sha12(sha),
        r.bytes,
        r.unpacked_bytes
    ))
}

async fn setup(s: &Settings, ctx: &mut StartupCtx<'_>) -> Result<(), String> {
    let Some(base) = ctx.run_base.clone().or_else(|| ctx.found_head.clone()) else {
        return Ok(());
    };
    let digests = request::read_at(ctx.repo, &base).await?;
    if digests.is_empty() {
        return Ok(());
    }
    let Some(store) = s.store_url().map(str::to_string) else {
        return Err(format!(
            "the repository's .ham/toolchains names {} toolchain(s) and this stage has no toolchain store; update the stage (./setup.sh --update) or remove the file",
            digests.len()
        ));
    };
    let began = Instant::now();
    let stage_word = s.stage_word().to_string();
    let agent_data = ctx.env.agent_data.clone();
    let kept = published(&agent_data);
    let (_home_fd, folder, made_again) = open_folder(ctx.home, &agent_data, kept.as_deref())?;
    let kept_records = if made_again {
        Vec::new()
    } else {
        kept.unwrap_or_default()
    };
    let dir = ctx.home.join(DIR_NAME);
    // A tree the record does not name is refused; the record's trees for this list are kept.
    for d in &digests {
        if exists_at(&folder, d) && !kept_records.iter().any(|r| &r.sha256 == d) {
            return Err(format!(
                "toolchains: {DIR_NAME}/{} in the run's home is already there and agentd did not publish it; start the run on a fresh machine",
                sha12(d)
            ));
        }
    }
    // What a cut run left there is removed in the blocking pool: a staging tree can hold a whole toolchain.
    let ad = agent_data.clone();
    let (files_dir, stage_dir) = blocking(move || -> Result<(PathBuf, PathBuf), String> {
        Ok((own_folder(&ad, FILES_DIR)?.0, own_folder(&ad, STAGE_DIR)?.0))
    })
    .await??;
    let client = fetch::Store::new(s.stall);
    let mut ready: Vec<Ready> = Vec::new();
    let mut all_published = kept_records.clone();
    let mut done_unpacked = 0u64;
    for d in &digests {
        if let Some(r) = kept_records.iter().find(|r| &r.sha256 == d)
            && exists_at(&folder, d)
        {
            ready.push(Ready {
                record: r.clone(),
                root: dir.join(d),
            });
            continue;
        }
        let r = fetch_record(&client, &store, d, &stage_word).await?;
        room_for(
            d,
            done_unpacked,
            &r,
            free_bytes(ctx.home)?,
            ctx.env.cfg.direct.disk_low_mb,
        )?;
        let file = files_dir.join(format!("{d}.tar.zst"));
        let staged = stage_dir.join(d);
        let got = unpack_one(
            &client,
            &store,
            &r,
            &file,
            &staged,
            ctx.engine_uid,
            s.stall,
            &stage_word,
        )
        .await;
        // The unpack's job has ended here (the watch waits for it), so nothing removed below is still being written, unless it did not end
        // within the bounded wait after a stall: then the staging tree and the file stay for the next setup's own folder.
        let job_running = matches!(&got, Err(f) if f.job_running);
        let got = got.map_err(|f| f.words);
        if !job_running {
            let f2 = file.clone();
            blocking(move || unpack::remove(&f2)).await?;
        }
        // The record first, then the rename: an agentd killed between the two leaves a record that names a tree that is not there, which
        // the next setup fetches again, never a tree that no record names, which every later setup on this machine would refuse.
        let before = all_published.clone();
        all_published.retain(|k| k.sha256 != r.sha256);
        all_published.push(r.clone());
        let published_now = got.and_then(|()| {
            write_published(&agent_data, &all_published)?;
            publish(&stage_dir, &folder, d).inspect_err(|_| {
                let _ = write_published(&agent_data, &before);
            })
        });
        if let Err(e) = published_now {
            if !job_running {
                let st = staged.clone();
                blocking(move || unpack::remove(&st)).await?;
            }
            return Err(e);
        }
        done_unpacked = done_unpacked.saturating_add(r.unpacked_bytes);
        ready.push(Ready {
            record: r,
            root: dir.join(d),
        });
    }
    give_to_engine(ctx, &dir, &folder, &ready, began)
}

/// The checked record of `sha` from the store.
async fn fetch_record(
    client: &fetch::Store,
    store: &str,
    sha: &str,
    stage: &str,
) -> Result<Record, String> {
    let body = match client
        .get_small(&record_url(store, sha), record::MAX_RECORD_BYTES as u64)
        .await
    {
        Ok(b) => b,
        Err(GetError::Status(404)) => {
            return Err(format!(
                "the toolchain {} that .ham/toolchains names is not in this stage's toolchain store; an operator adds it with \
                 scripts/toolchain-store.sh fill --stage {stage} --archive <file> --name <name>, or remove the line",
                sha12(sha)
            ));
        }
        Err(e) => return Err(store_words(&e, sha, "record", stage)),
    };
    Record::parse(&body, sha).map_err(|why| {
        format!(
            "the store's record for {} is not a record of the contract: {why}; ask the operator to run scripts/toolchain-store.sh check --stage {stage}",
            sha12(sha)
        )
    })
}

/// Downloads, checks, unpacks and gives one toolchain into `staged`. The caller removes `file` and, on an error, `staged`, and renames
/// the tree into the home's folder ([`publish`]) after it wrote the record that names it.
#[allow(clippy::too_many_arguments)]
async fn unpack_one(
    client: &fetch::Store,
    store: &str,
    r: &Record,
    file: &Path,
    staged: &Path,
    owner: Option<(u32, u32)>,
    stall: Duration,
    stage: &str,
) -> Result<(), Failed> {
    let sha = r.sha256.as_str();
    let (bytes, hex) = match client
        .get_file(&archive_url(store, sha), r.bytes, file)
        .await
    {
        Ok(v) => v,
        Err(GetError::Status(404)) => {
            return Err(Failed::removable(format!(
                "the store's record for {} names an archive the store does not hold; ask the operator to run scripts/toolchain-store.sh check --stage {stage}",
                sha12(sha)
            )));
        }
        Err(GetError::TooLong(_)) => return Err(Failed::removable(mismatch(sha, stage))),
        Err(e) => return Err(Failed::removable(store_words(&e, sha, "archive", stage))),
    };
    if bytes != r.bytes || hex != sha {
        return Err(Failed::removable(mismatch(sha, stage)));
    }
    std::fs::create_dir(staged).map_err(|e| {
        Failed::removable(format!(
            "toolchains: the staging folder cannot be made: {e}"
        ))
    })?;
    let want = Counts {
        tar_bytes: r.tar_bytes,
        unpacked_bytes: r.unpacked_bytes,
        members: r.members,
        files: r.files,
    };
    match run_watched_within(
        unpack_job(sha, stage, file, staged, want, owner),
        stall,
        STOP_WAIT,
    )
    .await
    {
        Err(s) => Err(Failed {
            words: unpack_stalled(sha, s.secs, stage),
            job_running: !s.ended,
        }),
        Ok(Err(e)) => Err(Failed::removable(format!(
            "toolchains: the unpack of {} stopped: {e}",
            sha12(sha)
        ))),
        Ok(Ok(got)) => got.map_err(Failed::removable),
    }
}

/// Why [`unpack_one`] published nothing: the sentence, and whether the unpack's job may still write the staging tree (it did not end within
/// [`STOP_WAIT`] after the flag), so the setup leaves that tree in place.
struct Failed {
    words: String,
    job_running: bool,
}

impl Failed {
    fn removable(words: String) -> Self {
        Self {
            words,
            job_running: false,
        }
    }
}

/// The unpack's one watched job: the unpack of `file` into `staged`, then the owner change to `owner` when there is one. Its error is the
/// sentence of the run: a refusal of the archive names the store's dialect and the check command; an owner change that fails names the
/// owner change.
pub fn unpack_job(
    sha: &str,
    stage: &str,
    file: &Path,
    staged: &Path,
    want: Counts,
    owner: Option<(u32, u32)>,
) -> impl FnOnce(&AtomicBool, &AtomicU64) -> Result<(), String> + Send + 'static {
    let (sha, stage) = (sha.to_string(), stage.to_string());
    let (f, st) = (file.to_path_buf(), staged.to_path_buf());
    move |stop: &AtomicBool, progress: &AtomicU64| {
        unpack::unpack_file(&f, &st, &want, stop, progress).map_err(|why| {
            format!(
                "the toolchain {} is not an archive of the store's dialect: {why}; nothing was published; ask the operator to run \
                 scripts/toolchain-store.sh check --stage {stage}",
                sha12(&sha)
            )
        })?;
        if let Some(o) = owner {
            unpack::give_tree_counted(&st, o, stop, progress).map_err(|why| {
                format!(
                    "the toolchain {} could not be given to the engine's user (uid {}): {why}; nothing was published; the archive \
                     unpacked whole and the owner change failed, so start the run again",
                    sha12(&sha),
                    o.0
                )
            })?;
        }
        Ok(())
    }
}

/// Renames the staged tree `<stage_dir>/<sha>` into the home's folder. The staging folder and the home's folder are on one file system: the
/// rename between their handles, never over a path that is there.
fn publish(stage_dir: &Path, folder: &OwnedFd, sha: &str) -> Result<(), String> {
    let stage_parent = unpack::open_dir(stage_dir)
        .map_err(|e| format!("toolchains: the staging folder cannot be opened: {e}"))?;
    rustix::fs::renameat_with(
        &stage_parent,
        sha,
        folder,
        sha,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(|e| {
        format!(
            "toolchains: the toolchain {} could not be put in {DIR_NAME}: {e}",
            sha12(sha)
        )
    })
}

fn mismatch(sha: &str, stage: &str) -> String {
    format!(
        "the toolchain {} from the store does not match its SHA-256; nothing was unpacked; ask the operator to run \
         scripts/toolchain-store.sh check --stage {stage}",
        sha12(sha)
    )
}

/// The sentence of an unpack whose job (the decoding, the copies of hard links, the last passes and the owner walk) moved nothing for
/// `secs` seconds (the watch of [`run_watched_within`] in [`unpack_one`]; no test can make a local unpack stall, so the sentence is a
/// function of its own).
pub fn unpack_stalled(sha: &str, secs: u64, stage: &str) -> String {
    format!(
        "the unpack of the toolchain {} moved no byte for {secs} s; nothing was published; start the run again, or ask the operator to run \
         scripts/toolchain-store.sh check --stage {stage}",
        sha12(sha)
    )
}

/// The engine's variables, `INDEX.md`, the event and the log line.
fn give_to_engine(
    ctx: &mut StartupCtx<'_>,
    dir: &Path,
    folder: &OwnedFd,
    ready: &[Ready],
    began: Instant,
) -> Result<(), String> {
    let mut bins: Vec<PathBuf> = Vec::new();
    let mut index = String::from(
        "# Toolchains of this run\n\nThe repository's `.ham/toolchains` names these toolchains; their bin directories are at the end of PATH. \
         agentd fetched each toolchain this invocation placed from the stage's toolchain store, checked its SHA-256 and unpacked it here. \
         A tree kept from an earlier invocation on this machine was not checked again: it is as that invocation left it, and the engine \
         may have changed it since.\n\n\
         | name | sha256 | path | bin |\n| --- | --- | --- | --- |\n",
    );
    for t in ready {
        let b: Vec<PathBuf> = t.record.bin.iter().map(|p| t.root.join(p)).collect();
        let shown: Vec<String> = b.iter().map(|p| format!("`{}`", p.display())).collect();
        index.push_str(&format!(
            "| {} | {} | `{}` | {} |\n",
            t.record.name,
            t.record.sha256,
            t.root.display(),
            shown.join(" ")
        ));
        bins.extend(b);
    }
    write_index(folder, &index)?;
    let path: Vec<PathBuf> = ctx.engine_path().iter().cloned().chain(bins).collect();
    let joined = std::env::join_paths(&path)
        .map_err(|e| format!("toolchains: the engine's PATH cannot be made: {e}"))?;
    ctx.engine_env
        .insert("PATH".into(), joined.to_string_lossy().into_owned());
    ctx.engine_env
        .insert(ENV_DIR.into(), dir.display().to_string());
    let bytes: u64 = ready.iter().map(|t| t.record.bytes).sum();
    let unpacked: u64 = ready.iter().map(|t| t.record.unpacked_bytes).sum();
    let names: Vec<&str> = ready.iter().map(|t| t.record.name.as_str()).collect();
    let sha12s: Vec<&str> = ready.iter().map(|t| sha12(&t.record.sha256)).collect();
    let seconds = (began.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    ctx.env.log.line(&format!(
        "direct toolchains placed: {} toolchain(s), {bytes} bytes, {unpacked} bytes unpacked, {seconds} s: {}",
        ready.len(),
        names.join(", ")
    ));
    ctx.env.rec.record(
        EventType::TurnProgress,
        json!({"turn": DIRECT_TURN, "kind": "toolchains", "count": ready.len(), "bytes": bytes, "unpackedBytes": unpacked,
               "names": names, "sha12s": sha12s, "seconds": seconds}),
    );
    Ok(())
}

/// `INDEX.md` in the folder, written again on every setup through the folder's handle (a new file made with `O_EXCL | O_NOFOLLOW`, synced,
/// then renamed over the old one), so no path of the home is followed. Read-only for everyone (0444).
fn write_index(folder: &OwnedFd, text: &str) -> Result<(), String> {
    use rustix::fs::{Mode, OFlags};
    use std::io::Write;
    let beside = ".INDEX.md.new";
    let fail = |step: &str, e: &dyn std::fmt::Display| {
        format!("toolchains: {INDEX_MD} could not be written ({step}: {e})")
    };
    let _ = rustix::fs::unlinkat(folder, beside, rustix::fs::AtFlags::empty());
    let fd = rustix::fs::openat(
        folder,
        beside,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o444),
    )
    .map_err(|e| fail("create", &e))?;
    let mut f = std::fs::File::from(fd);
    f.write_all(text.as_bytes())
        .map_err(|e| fail("write", &e))?;
    f.sync_all().map_err(|e| fail("sync", &e))?;
    drop(f);
    rustix::fs::renameat(folder, beside, folder, INDEX_MD).map_err(|e| fail("rename", &e))
}
