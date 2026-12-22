//! Issue 1428: a session whose root volume refuses writes keeps its work.
//!
//! Two runs on a test stage met root-volume write failures while the microVM still showed free space: `os error 30` from the copies
//! (`direct turn snapshot failed: snapshot: Read-only file system (os error 30)`), from `summary.json` and from the end bundle, and a
//! machine report with `Buffer I/O error on device loop0`. Each run delivered only its last saved copy. These tests hold what agentd
//! does about it:
//!
//! * an end file that agentd's own write meets with an I/O error (`EIO`, 5) takes issue 1406's two ways around the root volume;
//! * a copy whose private repository on the root volume refuses a write is made again at once in `<workspace root>/<run>/copies.git`
//!   on the checkout's mount, and the copies stay there for the rest of the session;
//! * each disk stop's machine report is stored in the stage's bucket as `disk-stop-<n>.txt`, also when agentd's audit folder on the
//!   root volume refuses it.
//!
//! A test cannot mount a file system, so the root volume refuses in real ways a test can make: a folder without its write bit
//! (`Permission denied`, os error 13), and a link to a pseudo-terminal that is still locked (`Input/output error`, os error 5), as the
//! `RootRefuses` and `RootFull` rigs of `i1406_end_record_on_full_root.rs` do.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::direct::Deps;
use agentd::direct::end_files::{SummaryFile, refused_by_storage};
use agentd::direct::hooks::{DirectHook, FirstPromptAsk, Hooks};
use direct_support::{Direct, Opts, RUN, sha};
use harness_protocol::direct::{DirectOutcome, DirectSummary, s3 as keys};
use std::io::Read as _;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Whether this test runs as root, and so is skipped: as root a folder without its write bit refuses nothing.
fn skipped_as_root(why: &str) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let root = std::fs::metadata("/proc/self")
        .map(|m| m.uid())
        .unwrap_or(1)
        == 0;
    if root {
        eprintln!("SKIPPED: running as root, {why}");
    }
    root
}

// ---- an end file that meets EIO (issue 1428, part 2) --------------------------------------------------------------------------

/// A pseudo-terminal whose other side is still locked: every open of its path answers `Input/output error` (os error 5), the errno
/// of a root volume whose device fails. The pair lives while the value does.
struct LockedTerminal {
    _master: std::fs::File,
    path: PathBuf,
}

impl LockedTerminal {
    fn open() -> Self {
        let master = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY)
            .open("/dev/ptmx")
            .expect("the machine has /dev/ptmx");
        let mut info = String::new();
        std::fs::File::open(format!("/proc/self/fdinfo/{}", master.as_raw_fd()))
            .unwrap()
            .read_to_string(&mut info)
            .unwrap();
        let index = info
            .lines()
            .find_map(|l| l.strip_prefix("tty-index:"))
            .map(str::trim)
            .expect("the kernel names the terminal's number")
            .to_string();
        Self {
            _master: master,
            path: PathBuf::from(format!("/dev/pts/{index}")),
        }
    }
}

#[test]
fn i1428_refused_by_storage_takes_eio_and_not_an_unrelated_errno() {
    for errno in [
        libc::EIO,
        libc::ENOSPC,
        libc::EDQUOT,
        libc::EROFS,
        libc::EACCES,
        libc::EPERM,
    ] {
        assert!(
            refused_by_storage(&std::io::Error::from_raw_os_error(errno)),
            "errno {errno}"
        );
    }
    for errno in [libc::ENOENT, libc::EISDIR, libc::ENOTDIR, libc::EEXIST, 50] {
        assert!(
            !refused_by_storage(&std::io::Error::from_raw_os_error(errno)),
            "errno {errno}"
        );
    }
    assert!(!refused_by_storage(&std::io::Error::other(
        "Input/output error"
    )));
}

/// The summary's write meets EIO on a real path: it is made in memory, and the root volume's error is named beside it.
#[test]
fn i1428_a_summary_write_that_meets_eio_takes_the_memory_file() {
    let terminal = LockedTerminal::open();
    let dir = common::scratch("i1428-eio-summary");
    let path = dir.join("summary.json");
    std::os::unix::fs::symlink(&terminal.path, &path).unwrap();
    let direct = std::fs::write(&path, b"{}").unwrap_err();
    assert_eq!(direct.raw_os_error(), Some(libc::EIO), "the rig: {direct}");
    let (file, refused) = SummaryFile::write(&path, b"{\"runId\":\"r\"}").expect("a memory file");
    assert!(matches!(file, SummaryFile::Memory(_)), "{file:?}");
    assert_eq!(refused.and_then(|e| e.raw_os_error()), Some(libc::EIO));
    assert_eq!(std::fs::read(file.path()).unwrap(), b"{\"runId\":\"r\"}");
}

/// A module that puts a link to a locked pseudo-terminal where each end file of the session goes on the root volume, when the first
/// prompt goes out: every write of such a file answers `Input/output error` (os error 5), as on a root volume whose device fails.
struct RootFails {
    agent_data: PathBuf,
    terminal: Arc<LockedTerminal>,
}

impl DirectHook for RootFails {
    fn name(&self) -> &'static str {
        "root-fails"
    }

    fn on_first_prompt<'a>(
        &'a self,
        _ask: &'a FirstPromptAsk<'a>,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let turn = self.agent_data.join("turns/1");
            std::fs::create_dir_all(&turn).unwrap();
            for name in ["summary.json", "bundle"] {
                std::os::unix::fs::symlink(&self.terminal.path, turn.join(name)).unwrap();
            }
            None
        })
    }
}

/// The bound of the run of the EIO rig: the run's time limit and 90 s. A bound of this test, no limit of the product.
const EIO_BOUND_EXTRA_S: u64 = 90;

/// The options of a disk stop: the engine answers -32603 and the low mark is far above any real disk.
fn disk_stop_opts() -> Opts {
    Opts {
        scenario: "rpc_error",
        edit_cfg: Some(Box::new(|c| {
            c.direct.disk_low_mb = agentd::direct::disk::MAX_MB;
        })),
        ..Opts::default()
    }
}

/// The bundle of a session's end on the checkout's mount (`<workspace root>/<run>/end.bundle`).
fn checkout_bundle(d: &Direct) -> PathBuf {
    d.app.cfg.workspace_root.join(RUN).join("end.bundle")
}

/// The end files of a disk stop meet `Input/output error` on the root volume: the summary is stored from memory and the bundle from
/// `<workspace root>/<run>/end.bundle`, both with their records in turn-complete; the log names each refused end file once with its
/// path, the summary's line with the errno.
#[tokio::test(flavor = "multi_thread")]
async fn i1428_end_files_that_meet_eio_are_stored_from_outside_the_root_volume() {
    if skipped_as_root("the rigs of this file refuse nothing to root") {
        return;
    }
    let terminal = Arc::new(LockedTerminal::open());
    let d = Direct::start(disk_stop_opts()).await;
    let agent_data = d.agent_data();
    let deps = Deps {
        hooks: Some(Hooks::new(vec![Arc::new(RootFails {
            agent_data: agent_data.clone(),
            terminal: terminal.clone(),
        }) as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let bound = std::time::Duration::from_secs(u64::from(d.req.timeout_s) + EIO_BOUND_EXTRA_S);
    tokio::time::timeout(
        bound,
        agentd::direct::run_with(&d.app, d.req.clone(), &deps),
    )
    .await
    .expect("the run ends");
    // Issue 1428, the review of the move: the rig took effect, so the run above met EIO at the end files and nothing else. A run
    // whose code takes no EIO for a refusal of the storage fails below at the record of the summary, every time.
    for name in ["summary.json", "bundle"] {
        let link = agent_data.join("turns/1").join(name);
        assert_eq!(
            std::fs::read_link(&link).ok().as_deref(),
            Some(terminal.path.as_path()),
            "TRIGGER PRESENT: {name} on the root volume is the rig's link to a locked terminal"
        );
        let refused = std::fs::OpenOptions::new()
            .write(true)
            .open(&link)
            .unwrap_err();
        assert_eq!(
            refused.raw_os_error(),
            Some(libc::EIO),
            "TRIGGER PRESENT: {name} answers EIO: {refused}"
        );
    }
    let complete = d.aws.complete();
    assert_eq!(complete.len(), 1);
    let pins = complete[0].output_pins.clone().unwrap_or_default();
    let summary = d.aws.get(&keys::summary_key(RUN));
    let bundle = d.aws.get(&keys::bundle_key(RUN));
    assert!(
        pins.summary.is_some() && pins.bundle.is_some() && summary.is_some() && bundle.is_some(),
        "turn-complete carries no record of the end files: {:?}\n{:?}",
        complete[0],
        d.log.lines()
    );
    assert_eq!(pins.summary.unwrap().sha256, sha(&summary.clone().unwrap()));
    assert_eq!(pins.bundle.unwrap().sha256, sha(&bundle.unwrap()));
    let s: DirectSummary = serde_json::from_slice(&summary.unwrap()).unwrap();
    s.validate().unwrap();
    assert_eq!(s.outcome, DirectOutcome::StoppedOther, "{s:?}");
    let lines = d.log.lines();
    for (what, name) in [("summary", "summary.json"), ("bundle", "bundle")] {
        let named: Vec<&String> = lines
            .iter()
            .filter(|l| l.starts_with(&format!("direct turn {what} not written: ")))
            .collect();
        assert_eq!(named.len(), 1, "{what}: {lines:?}");
        let path = agent_data.join("turns/1").join(name);
        assert!(
            named[0].contains(&path.display().to_string()),
            "{what}: {}",
            named[0]
        );
    }
    assert!(
        lines.iter().any(
            |l| l.starts_with("direct turn summary not written: ") && l.contains("os error 5")
        ),
        "{lines:?}"
    );
    assert!(
        !checkout_bundle(&d).exists(),
        "the bundle on the checkout's mount is removed once it is stored"
    );
}

// ---- the copies leave the root volume (issue 1428, part 1) --------------------------------------------------------------------

/// The private repository of the copies on the root volume (`<agent_data>/snapshot.git`).
fn root_copies(d: &Direct) -> PathBuf {
    d.agent_data().join("snapshot.git")
}

/// The private repository the copies move to on the checkout's mount (`<workspace root>/<run>/copies.git`).
fn moved_copies(d: &Direct) -> PathBuf {
    d.app.cfg.workspace_root.join(RUN).join("copies.git")
}

/// Takes the write bit off the object folders of a private repository: from then on git refuses every new object there (`insufficient
/// permission for adding an object to repository database`), as a root volume that refuses writes does. The index and its lock stay
/// writable, so the refusal is the object store's alone.
fn refuse_objects(git_dir: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let objects = git_dir.join("objects");
    for entry in walk(&objects) {
        if entry.is_dir() {
            std::fs::set_permissions(&entry, std::fs::Permissions::from_mode(0o500)).unwrap();
        }
    }
}

/// Gives the object folders of a private repository their write bit back, so the scratch folder can be cleared.
fn allow_objects(git_dir: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    for entry in walk(&git_dir.join("objects")) {
        if entry.is_dir() {
            let _ = std::fs::set_permissions(&entry, std::fs::Permissions::from_mode(0o700));
        }
    }
}

/// `dir` and every folder and file below it, parents first.
fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![dir.to_path_buf()];
    let mut i = 0;
    while i < out.len() {
        if let Ok(entries) = std::fs::read_dir(&out[i]) {
            for e in entries.flatten() {
                out.push(e.path());
            }
        }
        i += 1;
    }
    out
}

/// A module that makes the root volume's private repository of the copies refuse new objects when the first prompt goes out, and
/// writes a file whose bytes the work repository's objects do not hold, so the next copy must write an object.
struct CopiesRefused {
    git_dir: PathBuf,
    worktree: PathBuf,
}

impl DirectHook for CopiesRefused {
    fn name(&self) -> &'static str {
        "copies-refused"
    }

    fn on_first_prompt<'a>(
        &'a self,
        _ask: &'a FirstPromptAsk<'a>,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            std::fs::write(
                self.worktree.join("refused.txt"),
                "bytes no object store of the run holds yet\n",
            )
            .unwrap();
            refuse_objects(&self.git_dir);
            None
        })
    }
}

/// The bound of a run of these tests: the run's time limit and 90 s. A bound of these tests, no limit of the product.
const RUN_BOUND_EXTRA_S: u64 = 90;

/// Runs `d` with the modules `hooks`, bounded.
async fn run_with_hooks(d: &Direct, hooks: Vec<Arc<dyn DirectHook>>) {
    let deps = Deps {
        hooks: Some(Hooks::new(hooks)),
        ..Deps::default()
    };
    let bound = std::time::Duration::from_secs(u64::from(d.req.timeout_s) + RUN_BOUND_EXTRA_S);
    tokio::time::timeout(
        bound,
        agentd::direct::run_with(&d.app, d.req.clone(), &deps),
    )
    .await
    .expect("the run ends");
}

/// The records of the copies the bucket holds, oldest first.
fn copy_records(d: &Direct) -> Vec<serde_json::Value> {
    d.aws
        .versions_of(&keys::snapshot_json_key(RUN))
        .iter()
        .map(|(_, b)| serde_json::from_slice(b).unwrap())
        .collect()
}

/// The lines of the worker's log that say the copies moved.
fn move_lines(d: &Direct) -> Vec<String> {
    d.log
        .lines()
        .into_iter()
        .filter(|l| l.starts_with("direct turn copies moved to the checkout's mount: "))
        .collect()
}

/// A run whose engine edits two files and is then silent, with a copy timer of 300 ms: the looks of the timer copy the work while the
/// engine is silent.
fn copies_opts(silence_s: &str) -> Opts {
    Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_SILENCE_S", silence_s.into())],
        edit_cfg: Some(Box::new(|c| {
            c.direct.snapshot_interval = Some(std::time::Duration::from_millis(300));
            c.direct.snapshot_floor = Some(std::time::Duration::from_millis(50));
        })),
        ..Opts::default()
    }
}

/// A copy whose private repository on the root volume refuses new objects is made again at once in `copies.git` on the checkout's
/// mount and stored under the next number, and the copies stay there: every later copy is made there, no copy fails for the move, and
/// the move is logged once, after the first copy there is stored.
#[tokio::test(flavor = "multi_thread")]
async fn i1428_a_copy_refused_by_the_root_private_repository_is_stored_from_copies_git_in_the_same_look()
 {
    if skipped_as_root("a folder without its write bit refuses nothing to root") {
        return;
    }
    let d = Direct::start(copies_opts("3")).await;
    let root = root_copies(&d);
    run_with_hooks(
        &d,
        vec![Arc::new(CopiesRefused {
            git_dir: root.clone(),
            worktree: d.worktree(),
        }) as Arc<dyn DirectHook>],
    )
    .await;
    allow_objects(&root);
    let s = d.summary();
    let records = copy_records(&d);
    assert!(
        !records.is_empty() && s.snapshots.count >= 2,
        "the copies while the engine worked and the copy of the end are stored: {:?} {records:?}\n{:?}",
        s.snapshots,
        d.log.lines()
    );
    assert_eq!(
        s.snapshots.failures,
        0,
        "no copy fails: the refused one is made again at once: {:?}\n{:?}",
        s.snapshots,
        d.log.lines()
    );
    let counts: Vec<u64> = records
        .iter()
        .map(|r| r["count"].as_u64().unwrap())
        .collect();
    let want: Vec<u64> = (1..=counts.len() as u64).collect();
    assert_eq!(counts, want, "the numbering goes on with no gap");
    assert_eq!(records.last().unwrap()["final"], true);
    assert_eq!(move_lines(&d).len(), 1, "{:?}", d.log.lines());
    assert!(
        moved_copies(&d).join("snapshot.bundle").is_file(),
        "the copies are made in copies.git"
    );
    assert!(
        !d.log
            .lines()
            .iter()
            .any(|l| l.starts_with("direct turn snapshot failed: ")),
        "{:?}",
        d.log.lines()
    );
    // The copy of the end holds the file written after the root's repository refused new objects.
    let clone =
        direct_support::checkout_of_copy(&d.aws, &d.dir, &keys::snapshot_bundle_key(RUN), "moved");
    assert_eq!(
        std::fs::read_to_string(clone.join("refused.txt")).unwrap(),
        "bytes no object store of the run holds yet\n"
    );
    // The checkout's walk counts the moved repository against the stop mark: it is inside the run's folder there.
    assert!(moved_copies(&d).starts_with(d.app.cfg.workspace_root.join(RUN)));
    // No look after the move tried the root again: every staging there rewrites its copy of the ignore rules first, and the last
    // such write is older than the moved repository.
    let modified = |p: PathBuf| std::fs::metadata(p).unwrap().modified().unwrap();
    assert!(
        modified(root.join("info/exclude")) <= modified(moved_copies(&d).join("HEAD")),
        "a look after the move staged in the root's repository again"
    );
}

/// A module that makes the root volume's private repository refuse the copy of the end, after the engine is gone and before that copy:
/// the ref of the copies becomes a link to a locked pseudo-terminal, so `git update-ref` meets `Input/output error` (os error 5), the
/// errno of a root volume whose device fails. The refusal is first met by the copy of the end; the work tree gets a file of its own.
struct RefusedAtTheEnd {
    git_dir: PathBuf,
    worktree: PathBuf,
    terminal: Arc<LockedTerminal>,
}

impl DirectHook for RefusedAtTheEnd {
    fn name(&self) -> &'static str {
        "refused-at-the-end"
    }

    fn on_shutdown<'a>(
        &'a self,
        _end: &'a agentd::direct::hooks::Shutdown<'a>,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            std::fs::write(
                self.worktree.join("late.txt"),
                "written as the session ends\n",
            )
            .unwrap();
            let r = self.git_dir.join("refs/heads/snapshot");
            let _ = std::fs::remove_file(&r);
            std::os::unix::fs::symlink(&self.terminal.path, &r).unwrap();
        })
    }
}

/// A refusal first met by the copy of the end moves it: the copy of the end is stored from copies.git, and it holds the work.
#[tokio::test(flavor = "multi_thread")]
async fn i1428_a_refusal_first_met_at_the_final_copy_is_stored() {
    if skipped_as_root("a folder without its write bit refuses nothing to root") {
        return;
    }
    let d = Direct::start(Opts {
        snapshot_every_s: Some(0),
        ..Opts::default()
    })
    .await;
    let root = root_copies(&d);
    run_with_hooks(
        &d,
        vec![Arc::new(RefusedAtTheEnd {
            git_dir: root.clone(),
            worktree: d.worktree(),
            terminal: Arc::new(LockedTerminal::open()),
        }) as Arc<dyn DirectHook>],
    )
    .await;
    let _ = std::fs::remove_file(root.join("refs/heads/snapshot"));
    let s = d.summary();
    let records = copy_records(&d);
    assert_eq!(
        records.len(),
        1,
        "the copy of the end is stored: {:?}\n{:?}",
        s.snapshots,
        d.log.lines()
    );
    assert_eq!(records[0]["final"], true);
    assert_eq!(s.snapshots.failures, 0, "{:?}", d.log.lines());
    assert_eq!(move_lines(&d).len(), 1, "{:?}", d.log.lines());
    let clone =
        direct_support::checkout_of_copy(&d.aws, &d.dir, &keys::snapshot_bundle_key(RUN), "end");
    assert_eq!(
        std::fs::read_to_string(clone.join("late.txt")).unwrap(),
        "written as the session ends\n"
    );
    assert!(
        std::fs::read_to_string(clone.join("src/calc.py"))
            .unwrap()
            .contains("percent_change"),
        "the engine's edit"
    );
}

/// A module that, when the first prompt goes out, makes the root volume's private repository refuse new objects, and changes the work
/// tree in four ways: a tracked file changed, a tracked file deleted, an untracked file, and a tracked file that an ignore rule now
/// matches (it stays tracked, so the copy keeps it).
struct FourChanges {
    git_dir: PathBuf,
    worktree: PathBuf,
}

impl DirectHook for FourChanges {
    fn name(&self) -> &'static str {
        "four-changes"
    }

    fn on_first_prompt<'a>(
        &'a self,
        _ask: &'a FirstPromptAsk<'a>,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let wt = &self.worktree;
            std::fs::write(wt.join("changed.txt"), "changed while the root refused\n").unwrap();
            std::fs::remove_file(wt.join("tracked_gone.txt")).unwrap();
            std::fs::write(
                wt.join("untracked.txt"),
                "untracked while the root refused\n",
            )
            .unwrap();
            std::fs::write(wt.join(".git/info/exclude"), "now_ignored.txt\n").unwrap();
            refuse_objects(&self.git_dir);
            None
        })
    }
}

/// The bundle of a copy made in copies.git restores through a later session's real restore path (`prepare_from_bundle_state`, with the
/// run's base when the copy needs it) after both earlier object stores are out of reach, and gives the work tree: the changed, the
/// deleted, the untracked and the tracked-now-ignored file.
#[tokio::test(flavor = "multi_thread")]
async fn i1428_a_moved_copy_restores_in_a_later_session_without_either_earlier_store() {
    if skipped_as_root("a folder without its write bit refuses nothing to root") {
        return;
    }
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_SILENCE_S", "3".into())],
        repo_files: vec![
            ("changed.txt", "as at the base\n"),
            ("tracked_gone.txt", "tracked at the base\n"),
            ("now_ignored.txt", "tracked at the base, ignored later\n"),
        ],
        edit_cfg: Some(Box::new(|c| {
            c.direct.snapshot_interval = Some(std::time::Duration::from_millis(300));
            c.direct.snapshot_floor = Some(std::time::Duration::from_millis(50));
        })),
        ..Opts::default()
    })
    .await;
    let root = root_copies(&d);
    run_with_hooks(
        &d,
        vec![Arc::new(FourChanges {
            git_dir: root.clone(),
            worktree: d.worktree(),
        }) as Arc<dyn DirectHook>],
    )
    .await;
    allow_objects(&root);
    assert_eq!(move_lines(&d).len(), 1, "{:?}", d.log.lines());
    // The first copy of copies.git, made while the engine worked: the oldest version stored after the move.
    let versions = d.aws.versions_of(&keys::snapshot_bundle_key(RUN));
    assert!(!versions.is_empty(), "{:?}", d.log.lines());
    let copy = versions.first().unwrap().1.clone();
    // Both earlier object stores are out of reach: the work repository and the root volume's private repository are gone.
    std::fs::rename(d.worktree(), d.dir.join("work-gone")).unwrap();
    std::fs::rename(&root, d.dir.join("root-copies-gone")).unwrap();
    let later = common::scratch("i1428-later-session");
    let bundle = later.join("copy.bundle");
    std::fs::write(&bundle, &copy).unwrap();
    let base = direct_support::needs_the_base(&copy).then(|| {
        let b = later.join("base.bundle");
        std::fs::write(&b, d.aws.get(&keys::repo_bundle_key(RUN)).unwrap()).unwrap();
        b
    });
    let (wt, fresh) = agentd::workspace::prepare_from_bundle_state(
        &later.join("workspace"),
        RUN,
        "direct",
        &bundle,
        base.as_deref(),
    )
    .await
    .expect("the moved copy restores");
    assert!(fresh);
    let repo = &wt.repo;
    // Issue 1428, the review of the move: the first copy made in copies.git stands on the engine's head (here the run's base, which
    // the base bundle holds), so it restores with the base, as every copy does, and a later slice can start from it.
    assert_eq!(
        common::git(repo, &["rev-list", "--parents", "-n", "1", "HEAD"])
            .split_whitespace()
            .count(),
        2,
        "the first copy in copies.git has one parent"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("changed.txt")).unwrap(),
        "changed while the root refused\n"
    );
    assert!(!repo.join("tracked_gone.txt").exists(), "the deleted file");
    assert_eq!(
        std::fs::read_to_string(repo.join("untracked.txt")).unwrap(),
        "untracked while the root refused\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("now_ignored.txt")).unwrap(),
        "tracked at the base, ignored later\n",
        "a file tracked at the base that an ignore rule now matches is kept"
    );
}

/// Issue 1428, the review of the move: the first copy made in copies.git stands on the engine's head, as every later copy there does,
/// so a later slice that the service starts from it (run-session falls back to the newest copy when a session left no end) passes
/// `slice::check_restored`: the run's base is behind the restored head. A copy with no parent failed that check and ended the slice's
/// setup, and its bundle held the whole tree on the checkout's mount.
#[tokio::test(flavor = "multi_thread")]
async fn i1428fix_a_slice_restores_from_the_first_moved_copy() {
    if skipped_as_root("a folder without its write bit refuses nothing to root") {
        return;
    }
    let d = Direct::start(copies_opts("3")).await;
    let root = root_copies(&d);
    run_with_hooks(
        &d,
        vec![Arc::new(CopiesRefused {
            git_dir: root.clone(),
            worktree: d.worktree(),
        }) as Arc<dyn DirectHook>],
    )
    .await;
    allow_objects(&root);
    assert_eq!(move_lines(&d).len(), 1, "{:?}", d.log.lines());
    // The first copy of copies.git, made while the engine worked: the oldest version stored after the move, and its record.
    let versions = d.aws.versions_of(&keys::snapshot_bundle_key(RUN));
    let records = copy_records(&d);
    assert!(
        !versions.is_empty() && records.len() == versions.len(),
        "{records:?}\n{:?}",
        d.log.lines()
    );
    let copy = versions.first().unwrap().1.clone();
    let head = records[0]["headSha"].as_str().unwrap().to_string();
    let later = common::scratch("i1428fix-slice");
    let bundle = later.join("copy.bundle");
    std::fs::write(&bundle, &copy).unwrap();
    let base_bundle = later.join("base.bundle");
    std::fs::write(
        &base_bundle,
        d.aws.get(&keys::repo_bundle_key(RUN)).unwrap(),
    )
    .unwrap();
    let base_sha = common::git(
        &later,
        &["bundle", "list-heads", base_bundle.to_str().unwrap()],
    )
    .split_whitespace()
    .next()
    .unwrap()
    .to_string();
    // Both earlier object stores are out of reach, as in a later session on a new machine.
    std::fs::rename(d.worktree(), d.dir.join("work-gone")).unwrap();
    std::fs::rename(&root, d.dir.join("root-copies-gone")).unwrap();
    let base = direct_support::needs_the_base(&copy).then_some(base_bundle.as_path());
    let (wt, fresh) = agentd::workspace::prepare_from_bundle_state(
        &later.join("workspace"),
        RUN,
        "direct",
        &bundle,
        base,
    )
    .await
    .expect("the first moved copy restores");
    assert!(fresh);
    let restored = agentd::direct::slice::Restored {
        turn: 2,
        base_sha,
        restore_head: head,
        sessions_before: 1,
        brief: None,
        read_back_from: None,
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only: false,
    };
    agentd::direct::slice::check_restored(&wt.repo, &restored)
        .await
        .expect("a slice restores from the first copy made in copies.git");
    assert!(
        direct_support::needs_the_base(&copy),
        "the first moved copy stands on what the base holds: its bundle leaves the base out"
    );
    assert_eq!(
        std::fs::read_to_string(wt.repo.join("refused.txt")).unwrap(),
        "bytes no object store of the run holds yet\n"
    );
}

/// A module that, when the first prompt goes out, writes a file of the work and puts a link to `/dev/full` where the root volume's
/// private repository keeps its copy of the ignore rules (`info/exclude`), which each staging writes first: from then on that write
/// answers `No space left on device` (os error 28), as a full root volume does.
struct ExcludeFull {
    git_dir: PathBuf,
    worktree: PathBuf,
}

impl DirectHook for ExcludeFull {
    fn name(&self) -> &'static str {
        "exclude-full"
    }

    fn on_first_prompt<'a>(
        &'a self,
        _ask: &'a FirstPromptAsk<'a>,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            std::fs::write(
                self.worktree.join("full.txt"),
                "written when the root volume was full\n",
            )
            .unwrap();
            let exclude = self.git_dir.join("info/exclude");
            let _ = std::fs::remove_file(&exclude);
            std::os::unix::fs::symlink("/dev/full", &exclude).unwrap();
            None
        })
    }
}

/// Issue 1428, the review of the move: a copy whose private repository on the root volume refused it for want of room moves the copies
/// and is made again there, and the root volume is still looked at (issue 1129): the look and its notice are the one sign that the
/// root volume, which also holds the engine's temp folder, refused a write.
#[tokio::test(flavor = "multi_thread")]
async fn i1428fix_a_move_for_want_of_room_still_has_the_root_volume_looked_at() {
    let d = Direct::start(copies_opts("3")).await;
    let root = root_copies(&d);
    run_with_hooks(
        &d,
        vec![Arc::new(ExcludeFull {
            git_dir: root.clone(),
            worktree: d.worktree(),
        }) as Arc<dyn DirectHook>],
    )
    .await;
    let _ = std::fs::remove_file(root.join("info/exclude"));
    let lines = d.log.lines();
    let moved = move_lines(&d);
    assert!(
        moved.len() == 1 && moved[0].contains("No space left on device"),
        "TRIGGER PRESENT: the copies moved after the root's repository had no room: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.starts_with(
            "direct turn storage: after a copy of the work failed with no space left on device, the root volume, which holds the copies and the session's temp folder, "
        )),
        "the copy that failed for want of room had the root volume looked at, also after the move: {lines:?}"
    );
}

// ---- only a refusal of the private repository's own writes moves the copies (issue 1428, the review of the move) -----------------

/// Issue 1428, the review of the move: a step that writes the private repository tags a refusal of that write, and passes by git's
/// lines about a read of a file of the work tree that met an I/O error, whatever words they hold.
#[test]
fn i1428fix_a_refused_own_write_is_told_from_a_work_tree_read() {
    use agentd::direct::snapshot::refused_own_write;
    let git_dir = Path::new("/var/lib/agentd/r/direct/snapshot.git");
    for yes in [
        "snapshot: git: git add: error: insufficient permission for adding an object to repository database /var/lib/agentd/r/direct/snapshot.git/objects\nfatal: adding files failed",
        "snapshot: git: git update-ref: fatal: update_ref failed for ref 'refs/heads/snapshot': cannot lock ref 'refs/heads/snapshot': unable to resolve reference 'refs/heads/snapshot': Input/output error",
        "snapshot: Read-only file system (os error 30)",
        "snapshot: git: git write-tree: error: unable to write new index file: No space left on device",
        "snapshot: git: git add: error: open(\"/var/lib/agentd/r/direct/snapshot.git/objects/ab/tmp_obj_X\"): Input/output error",
    ] {
        assert!(refused_own_write(git_dir, yes), "{yes}");
    }
    for no in [
        "snapshot: git: git add: error: read error while indexing eio.txt: Input/output error\nerror: eio.txt: failed to insert into database\nerror: unable to index file 'eio.txt'\nfatal: adding files failed",
        "snapshot: git: git add: error: open(\"src/data.bin\"): Input/output error",
        "snapshot: git: git add: error: lstat(\"src/data.bin\"): Input/output error",
        "snapshot: git: git add: error: readlink(\"src/link\"): Input/output error",
        // Issue 1428, the review of the fixes: git 2.47.3's words for an EIO on the stat of a work-tree file.
        "snapshot: git: git add: fatal: unable to stat 'src/data.bin': Input/output error",
        "snapshot: git: git add: fatal: could not stat 'src/data.bin': Input/output error",
        "snapshot: git: git add: error: could not stat file 'src/data.bin': Input/output error",
        "snapshot: Permission denied (os error 13)",
        "snapshot: the work tree did not answer; its ignore rules was not read",
    ] {
        assert!(!refused_own_write(git_dir, no), "{no}");
    }
}

/// The variable that tells the second process that the stand-in git of [`read_eio_git`] leads its search path.
const READ_EIO_VAR: &str = "I1428_READ_EIO_STAND_IN";

/// The git of this machine's search path, before a stand-in leads it.
fn real_git() -> PathBuf {
    std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join("git"))
                .find(|git| git.is_file() && !git.starts_with(std::env::temp_dir()))
        })
        .expect("git on the search path")
}

/// A `git` whose `add` of a private repository of the copies (`snapshot.git`, `copies.git`) fails as git fails when the read of a
/// file of the work tree meets an I/O error, once the work tree holds `eio.txt`: git's own words on its error output and exit 128.
/// Every other call is the real git. A test cannot make the read of a file fail with EIO without a device of its own.
fn read_eio_git(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\n\
         case \"$GIT_DIR\" in\n\
         */snapshot.git|*/copies.git)\n\
         if [ -e \"$GIT_WORK_TREE/eio.txt\" ]; then\n\
         for a in \"$@\"; do\n\
         if [ \"$a\" = add ]; then\n\
         echo \"error: read error while indexing eio.txt: Input/output error\" >&2\n\
         echo \"error: eio.txt: failed to insert into database\" >&2\n\
         echo \"error: unable to index file 'eio.txt'\" >&2\n\
         echo \"fatal: adding files failed\" >&2\n\
         exit 128\n\
         fi\n\
         done\n\
         fi;;\n\
         esac\n\
         exec '{}' \"$@\"\n",
        real_git().display()
    );
    let path = bin.join("git");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

/// In the first process the stand-in is made and the test starts itself once more with it first on the search path, waits for that
/// process and wants it to have passed; the answer is then `false`. In the second process the answer is `true`, and the test goes on.
fn second_process(test: &str) -> bool {
    if std::env::var_os(READ_EIO_VAR).is_some() {
        return true;
    }
    let dir = common::scratch("i1428-read-eio-git");
    let bin = read_eio_git(&dir);
    let search = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env("PATH", search)
        .env(READ_EIO_VAR, "1")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("test result: ok. 1 passed"),
        "{test}, in the process whose search path leads with the stand-in git:\n{text}"
    );
    print!("{}", String::from_utf8_lossy(&out.stdout));
    false
}

/// A module that puts `eio.txt` into the work tree when the first prompt goes out: from then on the stand-in git fails every staging
/// of the copies with git's words of a read error of that file. The file goes again when the session ends, before the copy of the end.
struct ReadFails {
    worktree: PathBuf,
}

impl DirectHook for ReadFails {
    fn name(&self) -> &'static str {
        "read-fails"
    }

    fn on_first_prompt<'a>(
        &'a self,
        _ask: &'a FirstPromptAsk<'a>,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            std::fs::write(self.worktree.join("eio.txt"), "a file git cannot read\n").unwrap();
            None
        })
    }

    /// The file goes before the copy of the end, which is then made where the copies are.
    fn on_shutdown<'a>(
        &'a self,
        _end: &'a agentd::direct::hooks::Shutdown<'a>,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let _ = std::fs::remove_file(self.worktree.join("eio.txt"));
        })
    }
}

/// Issue 1428, the review of the move: a copy that failed because git could not read a file of the work tree (`read error while
/// indexing ...: Input/output error`) does not move the copies, although its text names an I/O error: no write of the private
/// repository was refused. The copies stay on the root volume, no repository is made on the checkout's mount, and the copy of the end
/// is stored from the root volume.
#[test]
fn i1428fix_a_work_tree_read_error_with_eio_leaves_the_copies_where_they_are() {
    if !second_process(
        "i1428_copies_off_root::i1428fix_a_work_tree_read_error_with_eio_leaves_the_copies_where_they_are",
    ) {
        return;
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let d = Direct::start(copies_opts("2")).await;
        run_with_hooks(
            &d,
            vec![Arc::new(ReadFails {
                worktree: d.worktree(),
            }) as Arc<dyn DirectHook>],
        )
        .await;
        let lines = d.log.lines();
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("direct turn snapshot failed: ")
                    && l.contains("read error while indexing eio.txt")
                    && l.contains("Input/output error")),
            "TRIGGER PRESENT: a copy failed on a read of the work tree with EIO: {lines:?}"
        );
        assert_eq!(move_lines(&d), Vec::<String>::new(), "{lines:?}");
        assert!(
            !moved_copies(&d).exists(),
            "no repository is made on the checkout's mount: {lines:?}"
        );
        assert!(
            root_copies(&d).join("snapshot.bundle").is_file(),
            "the copies are still made on the root volume: {lines:?}"
        );
        let records = copy_records(&d);
        assert_eq!(
            records.last().map(|r| r["final"].clone()),
            Some(serde_json::json!(true)),
            "the copy of the end is stored: {records:?}\n{lines:?}"
        );
    });
}

/// The variable that tells the second process of [`i1428fix_each_step_that_writes_the_private_repository_names_its_refusal`] the
/// folder of its stand-in git: `bin/git`, and `ctl/`, where a file named for a git command makes that command fail.
const STEPS_VAR: &str = "I1428_STEPS_STAND_IN";

/// A `git` that fails a command of a private repository of the copies (`snapshot.git`, `copies.git`) while `<dir>/ctl/<command>`
/// exists: it prints that file's text on its error output and exits 128, and when `<dir>/ctl/<command>.once` exists too it removes
/// both first, so only that one call fails. With `<dir>/ctl/<command>.root` the command fails in `snapshot.git` only.
/// `<dir>/ctl/add-whole` fails only an `add` into the index of a copy of the whole tree
/// (`index-whole`). Every other call is the real git. The control folder is written into the script, because agentd gives git a
/// cleaned environment.
fn steps_git(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let (bin, ctl) = (dir.join("bin"), dir.join("ctl"));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&ctl).unwrap();
    let ctl = ctl.display().to_string();
    let script = format!(
        "#!/bin/sh\n\
         case \"$GIT_DIR\" in\n\
         */snapshot.git|*/copies.git)\n\
         case \"$GIT_INDEX_FILE\" in */index-whole)\n\
         for a in \"$@\"; do\n\
         if [ \"$a\" = add ] && [ -f '{ctl}'/add-whole ]; then cat '{ctl}'/add-whole >&2; echo >&2; exit 128; fi\n\
         done;;\n\
         esac\n\
         for a in \"$@\"; do\n\
         case \"$a\" in */*|'') continue;; esac\n\
         if [ -f '{ctl}'/\"$a\" ]; then\n\
         case \"$GIT_DIR\" in */copies.git) if [ -f '{ctl}'/\"$a\".root ]; then continue; fi;; esac\n\
         msg=$(cat '{ctl}'/\"$a\")\n\
         if [ -f '{ctl}'/\"$a\".once ]; then rm -f '{ctl}'/\"$a\" '{ctl}'/\"$a\".once; fi\n\
         printf '%s\\n' \"$msg\" >&2\n\
         exit 128\n\
         fi\n\
         done;;\n\
         esac\n\
         exec '{}' \"$@\"\n",
        real_git().display()
    );
    let path = bin.join("git");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

/// [`second_process`] for the stand-in of [`steps_git`]: in the second process the answer is the stand-in's folder.
fn steps_second_process(test: &str) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(STEPS_VAR) {
        return Some(PathBuf::from(dir));
    }
    let dir = common::scratch("i1428-steps-git");
    let bin = steps_git(&dir);
    let search = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env("PATH", search)
        .env(STEPS_VAR, &dir)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("test result: ok. 1 passed"),
        "{test}, in the process whose search path leads with the stand-in git:\n{text}"
    );
    print!("{}", String::from_utf8_lossy(&out.stdout));
    None
}

/// Makes the stand-in fail `command` with `text`, every time or (`once`) at its next call only.
fn fail_step(dir: &Path, command: &str, text: &str, once: bool) {
    std::fs::write(dir.join("ctl").join(command), text).unwrap();
    if once {
        std::fs::write(dir.join("ctl").join(format!("{command}.once")), "").unwrap();
    }
}

/// [`fail_step`] for the root volume's private repository alone (`<dir>/ctl/<command>.root`): the same command in `copies.git` goes to
/// the real git.
fn fail_root_step(dir: &Path, command: &str, text: &str, once: bool) {
    fail_step(dir, command, text, once);
    std::fs::write(dir.join("ctl").join(format!("{command}.root")), "").unwrap();
}

/// Lets every command of the stand-in through again.
fn clear_steps(dir: &Path) {
    for entry in std::fs::read_dir(dir.join("ctl")).unwrap().flatten() {
        std::fs::remove_file(entry.path()).unwrap();
    }
}

/// Issue 1428, the review of the move: each step of a copy that writes the private repository names the part whose write the storage
/// refused (`Snapshotter::take_refused_write`), in a look and in the copy of the end: the staging as the objects when git names the
/// object store and as the index otherwise, `write-tree` as the index, `commit-tree` as the objects, `update-ref` as the refs and the
/// bundle as the bundle. A read error of a work-tree file names none. A refusal that a step met and then got past in the same copy
/// (the staging tried again, the whole tree after a `write-tree` that failed) names none either, so a later step of that copy that
/// fails for another reason does not move the copies.
#[test]
fn i1428fix_each_step_that_writes_the_private_repository_names_its_refusal() {
    let Some(dir) = steps_second_process(
        "i1428_copies_off_root::i1428fix_each_step_that_writes_the_private_repository_names_its_refusal",
    ) else {
        return;
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(steps_name_their_refusal(&dir));
}

async fn steps_name_their_refusal(dir: &Path) {
    use agentd::direct::snapshot::PrivateWrite;
    let l = crate::b860_thin_support::lab("i1428fix-steps");
    let mut copies = crate::b860_thin_support::thin(&l, "data").await;
    let gd = l.dir.join("data/snapshot.git").display().to_string();
    let objects = format!(
        "error: insufficient permission for adding an object to repository database {gd}/objects\nfatal: adding files failed"
    );
    let index = format!("fatal: Unable to create '{gd}/index.lock': No space left on device");
    let new_index = "error: unable to write new index file: No space left on device".to_string();
    let ref_lock = format!(
        "fatal: cannot lock ref 'refs/heads/snapshot': Unable to create '{gd}/refs/heads/snapshot.lock': File exists."
    );
    let mut round = 0u32;
    let mut change = || {
        round += 1;
        std::fs::write(l.repo.join("work.txt"), format!("round {round}\n")).unwrap();
    };
    let refused = [
        ("add", objects, PrivateWrite::Objects),
        ("add", index.clone(), PrivateWrite::Index),
        ("write-tree", new_index.clone(), PrivateWrite::Index),
        (
            "commit-tree",
            "error: unable to write loose object file: Read-only file system".to_string(),
            PrivateWrite::Objects,
        ),
        (
            "update-ref",
            "fatal: cannot lock ref 'refs/heads/snapshot': unable to resolve reference 'refs/heads/snapshot': Input/output error"
                .to_string(),
            PrivateWrite::Refs,
        ),
        (
            "bundle",
            format!("error: unable to create '{gd}/snapshot.bundle.lock': No space left on device"),
            PrivateWrite::Bundle,
        ),
    ];
    for (command, text, part) in &refused {
        change();
        fail_step(dir, command, text, false);
        let made = copies.snapshot_until(&give_up()).await;
        let e = made.as_ref().unwrap_err();
        assert_eq!(
            copies.take_refused_write(e),
            Some(*part),
            "look, {command}: {made:?}"
        );
        clear_steps(dir);
    }
    for (command, text, part) in refused.iter().skip(3) {
        change();
        fail_step(dir, command, text, false);
        let made = copies.final_copy(None).await;
        let e = made.as_ref().unwrap_err();
        assert_eq!(
            copies.take_refused_write(e),
            Some(*part),
            "copy of the end, {command}: {made:?}"
        );
        clear_steps(dir);
    }
    // A read error of a file of the work tree.
    change();
    let read =
        "error: read error while indexing work.txt: Input/output error\nfatal: adding files failed";
    fail_step(dir, "add", read, false);
    let made = copies.snapshot_until(&give_up()).await;
    let e = made.as_ref().unwrap_err();
    assert_eq!(
        copies.take_refused_write(e),
        None,
        "a read of the work tree: {made:?}"
    );
    clear_steps(dir);
    // A refusal the copy got past, then a ref that another git holds: the copy fails and names no refusal.
    for (command, text) in [("add", index.clone()), ("write-tree", new_index)] {
        change();
        fail_step(dir, command, &text, true);
        fail_step(dir, "update-ref", &ref_lock, false);
        let made = copies.snapshot_until(&give_up()).await;
        let e = made.as_ref().unwrap_err();
        assert_eq!(
            copies.take_refused_write(e),
            None,
            "{command} refused once, then taken: {made:?}"
        );
        clear_steps(dir);
    }
    // The tree cannot be written from the index the worker keeps (its entries name objects no store holds any more), and the copy
    // of the whole tree that takes its place is refused: the whole tree's refusal names the index.
    change();
    fail_step(
        dir,
        "write-tree",
        "fatal: git-write-tree: error building trees",
        false,
    );
    fail_step(dir, "add-whole", &index, false);
    let made = copies.snapshot_until(&give_up()).await;
    let e = made.as_ref().unwrap_err();
    assert_eq!(
        copies.take_refused_write(e),
        Some(PrivateWrite::Index),
        "the whole tree after a write-tree that failed: {made:?}"
    );
    clear_steps(dir);
    // The work's `.git` is gone: no parent can be read, and the copy is the whole tree with no parent. Its staging in an index of its
    // own names the index, its commit the objects, whichever way the copy reaches the whole tree (a tree the index the worker keeps
    // can or cannot write).
    std::fs::rename(l.repo.join(".git"), l.dir.join("git-gone")).unwrap();
    for (command, text, part) in [
        ("add-whole", index, PrivateWrite::Index),
        (
            "commit-tree",
            "error: unable to write loose object file: Read-only file system".to_string(),
            PrivateWrite::Objects,
        ),
    ] {
        change();
        fail_step(dir, command, &text, false);
        let made = copies.snapshot_until(&give_up()).await;
        let e = made.as_ref().unwrap_err();
        assert_eq!(
            copies.take_refused_write(e),
            Some(part),
            "whole tree, {command}: {made:?}"
        );
        clear_steps(dir);
    }
    // With every step let through, the look stores a copy again.
    change();
    copies
        .snapshot_until(&give_up())
        .await
        .unwrap()
        .expect("a copy");
    assert_eq!(copies.take_refused_write(""), None);
}

// ---- every refusal of the copy in progress is tagged (issue 1428, the review of the fixes) ------------------------------------------

/// Issue 1428, the review of the fixes: a staging refusal that a copy got past (the staging tried again, the copy stored) hides no
/// refusal of a later copy: the next copy's `commit-tree` is refused with other words, `take_refused_write` names the objects, and the
/// copies move off the root volume, where the copy made again is stored.
#[test]
fn i1428fixfix_a_refusal_got_past_does_not_hide_a_later_one() {
    let Some(dir) = steps_second_process(
        "i1428_copies_off_root::i1428fixfix_a_refusal_got_past_does_not_hide_a_later_one",
    ) else {
        return;
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        use agentd::direct::snapshot::PrivateWrite;
        let l = crate::b860_thin_support::lab("i1428fixfix-got-past");
        let mut copies = crate::b860_thin_support::thin(&l, "data").await;
        let gd = l.dir.join("data/snapshot.git");
        let index = format!(
            "fatal: Unable to create '{}/index.lock': No space left on device",
            gd.display()
        );
        std::fs::write(l.repo.join("work.txt"), "round 1\n").unwrap();
        fail_root_step(&dir, "add", &index, true);
        let stored = copies.snapshot_until(&give_up()).await;
        assert!(
            matches!(stored, Ok(Some(_))),
            "the staging was refused once and staged again: the copy is stored: {stored:?}"
        );
        clear_steps(&dir);
        std::fs::write(l.repo.join("work.txt"), "round 2\n").unwrap();
        fail_root_step(
            &dir,
            "commit-tree",
            "error: unable to write loose object file: No space left on device",
            false,
        );
        let made = copies.snapshot_until(&give_up()).await;
        let e = made.as_ref().unwrap_err();
        assert_eq!(
            copies.take_refused_write(e),
            Some(PrivateWrite::Objects),
            "the next copy's refusal moves the copies: {made:?}"
        );
        let moved = l.dir.join("workspace-run").join("copies.git");
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        copies.move_to(moved.clone()).await.unwrap();
        let again = look(&mut copies).await;
        assert_eq!(again.bundle, moved.join("snapshot.bundle"));
        assert_eq!(copies.git_dir(), moved.as_path());
    });
}

/// A module that, when the first prompt goes out, writes a file of the work and makes the stand-in git refuse the root volume's private
/// repository twice in the next copy: its staging once (`index.lock`, no space left), then its `commit-tree` with other words (a read-only
/// file system) every time. `copies.git` is let through.
struct GotPastThenRefused {
    steps: PathBuf,
    git_dir: PathBuf,
    worktree: PathBuf,
}

impl DirectHook for GotPastThenRefused {
    fn name(&self) -> &'static str {
        "got-past-then-refused"
    }

    fn on_first_prompt<'a>(
        &'a self,
        _ask: &'a FirstPromptAsk<'a>,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            std::fs::write(
                self.worktree.join("got_past.txt"),
                "written before the root refused twice\n",
            )
            .unwrap();
            let index = format!(
                "fatal: Unable to create '{}/index.lock': No space left on device",
                self.git_dir.display()
            );
            fail_root_step(&self.steps, "add", &index, true);
            fail_root_step(
                &self.steps,
                "commit-tree",
                "error: unable to write loose object file: Read-only file system",
                false,
            );
            None
        })
    }
}

/// Issue 1428, the review of the fixes: within one copy, a staging refusal the copy got past and then a refusal of its `commit-tree`
/// move the copies at once: the copy is made again in copies.git, no copy fails, and the move line names the objects.
#[test]
fn i1428fixfix_a_refusal_got_past_in_the_same_copy_does_not_hide_a_later_one() {
    let Some(dir) = steps_second_process(
        "i1428_copies_off_root::i1428fixfix_a_refusal_got_past_in_the_same_copy_does_not_hide_a_later_one",
    ) else {
        return;
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let d = Direct::start(copies_opts("3")).await;
        run_with_hooks(
            &d,
            vec![Arc::new(GotPastThenRefused {
                steps: dir.clone(),
                git_dir: root_copies(&d),
                worktree: d.worktree(),
            }) as Arc<dyn DirectHook>],
        )
        .await;
        let lines = d.log.lines();
        let moved = move_lines(&d);
        assert!(
            moved.len() == 1 && moved[0].contains("(objects: "),
            "one move, for the refused objects: {moved:?}\n{lines:?}"
        );
        let s = d.summary();
        assert_eq!(
            s.snapshots.failures, 0,
            "no copy fails: the refused one is made again at once: {:?}\n{lines:?}",
            s.snapshots
        );
        let records = copy_records(&d);
        assert_eq!(
            records.last().map(|r| r["final"].clone()),
            Some(serde_json::json!(true)),
            "{records:?}"
        );
        assert!(moved_copies(&d).join("snapshot.bundle").is_file());
        let clone = direct_support::checkout_of_copy(
            &d.aws,
            &d.dir,
            &keys::snapshot_bundle_key(RUN),
            "got-past",
        );
        assert_eq!(
            std::fs::read_to_string(clone.join("got_past.txt")).unwrap(),
            "written before the root refused twice\n"
        );
    });
}

/// Issue 1428, the review of the fixes: a copy whose staging fails because git could not stat a file of the work tree (git 2.47.3's
/// `unable to stat '<path>'`, `could not stat '<path>'` and `could not stat file '<path>'`, each with `Input/output error`) names no
/// refused write, so it moves nothing; the copy made after it, with every step let through, is stored where the copies were.
#[test]
fn i1428fixfix_a_stat_error_of_a_work_tree_file_names_no_refused_write() {
    let Some(dir) = steps_second_process(
        "i1428_copies_off_root::i1428fixfix_a_stat_error_of_a_work_tree_file_names_no_refused_write",
    ) else {
        return;
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let l = crate::b860_thin_support::lab("i1428fixfix-stat");
        let mut copies = crate::b860_thin_support::thin(&l, "data").await;
        let root = copies.git_dir().to_path_buf();
        for (round, text) in [
            "fatal: unable to stat 'work.txt': Input/output error",
            "fatal: could not stat 'work.txt': Input/output error",
            "error: could not stat file 'work.txt': Input/output error\nfatal: adding files failed",
        ]
        .into_iter()
        .enumerate()
        {
            std::fs::write(l.repo.join("work.txt"), format!("round {round}\n")).unwrap();
            fail_step(&dir, "add", text, false);
            fail_step(&dir, "add-whole", text, false);
            let made = copies.snapshot_until(&give_up()).await;
            let e = made.as_ref().unwrap_err();
            assert_eq!(copies.take_refused_write(e), None, "{text}: {made:?}");
            clear_steps(&dir);
        }
        look(&mut copies).await;
        assert_eq!(copies.git_dir(), root.as_path());
    });
}

// ---- the copy of the end and its fallback (issue 1428, the review of the fixes) ------------------------------------------------------

/// A module that, at the first seal of the check hold, makes the next `update-ref` of the root volume's private repository fail once for
/// want of room and puts a file where the moved repository would be made: the copy of the end that the hold's candidate makes meets the
/// refusal while the storage watch still runs, its move fails, and the copy of the tree after it is stored on the root volume.
struct EndRefusedNowhereToMove {
    steps: PathBuf,
    git_dir: PathBuf,
    moved: PathBuf,
    armed: std::sync::atomic::AtomicBool,
}

impl DirectHook for EndRefusedNowhereToMove {
    fn name(&self) -> &'static str {
        "end-refused-nowhere-to-move"
    }

    fn on_seal_before_hold<'a>(
        &'a self,
        _end: &'a agentd::direct::hooks::TurnEnd<'a>,
    ) -> BoxFuture<'a, agentd::direct::hooks::TurnVote> {
        Box::pin(async move {
            if !self.armed.swap(true, std::sync::atomic::Ordering::SeqCst) {
                let text = format!(
                    "fatal: cannot lock ref 'refs/heads/snapshot': Unable to create '{}/refs/heads/snapshot.lock': No space left on device",
                    self.git_dir.display()
                );
                fail_root_step(&self.steps, "update-ref", &text, true);
                std::fs::create_dir_all(self.moved.parent().unwrap()).unwrap();
                std::fs::write(&self.moved, "a file where the folder would be\n").unwrap();
            }
            agentd::direct::hooks::TurnVote::Done
        })
    }
}

/// Issue 1428, the review of the fixes: a copy of the end whose refusal names no space left has the root volume looked at (issue 1129)
/// also when the move fails and the copy of the tree after it is stored: the move asks for the look, whatever comes of it.
#[test]
fn i1428fixfix_a_move_that_fails_still_has_the_root_volume_looked_at() {
    let Some(dir) = steps_second_process(
        "i1428_copies_off_root::i1428fixfix_a_move_that_fails_still_has_the_root_volume_looked_at",
    ) else {
        return;
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let d = Direct::start(Opts {
            snapshot_every_s: Some(0),
            check_wait_s: Some(2),
            request_extra: Some(serde_json::json!({"checkWaitS": 2})),
            edit_cfg: Some(Box::new(|c| c.direct.input_margin = std::time::Duration::ZERO)),
            ..Opts::default()
        })
        .await;
        run_with_hooks(
            &d,
            vec![Arc::new(EndRefusedNowhereToMove {
                steps: dir.clone(),
                git_dir: root_copies(&d),
                moved: moved_copies(&d),
                armed: std::sync::atomic::AtomicBool::new(false),
            }) as Arc<dyn DirectHook>],
        )
        .await;
        let lines = d.log.lines();
        assert!(
            lines.iter().any(|l| l
                .starts_with("direct turn final copy of the head failed, copying the tree: ")
                && l.contains("No space left on device")
                && l.contains("the copies could not move")),
            "TRIGGER PRESENT: the copy of the end met the refusal and its move failed: {lines:?}"
        );
        assert_eq!(move_lines(&d), Vec::<String>::new(), "{lines:?}");
        assert!(
            lines.iter().any(|l| l.starts_with(
                "direct turn storage: after a copy of the work failed with no space left on device, the root volume, which holds the copies and the session's temp folder, "
            )),
            "the refusal for want of room had the root volume looked at, though the move failed: {lines:?}"
        );
    });
}

/// A module that, as the session ends, makes the copy of the end's read of the head in the root volume's private repository fail once with
/// no refusal (`rev-parse`, a bad object) and that repository refuse every `commit-tree` (a read-only file system): the copy of the tree
/// that follows the head's is refused. `copies.git` is let through.
struct HeadFailsFallbackRefused {
    steps: PathBuf,
    worktree: PathBuf,
}

impl DirectHook for HeadFailsFallbackRefused {
    fn name(&self) -> &'static str {
        "head-fails-fallback-refused"
    }

    fn on_shutdown<'a>(
        &'a self,
        _end: &'a agentd::direct::hooks::Shutdown<'a>,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            std::fs::write(
                self.worktree.join("late.txt"),
                "written as the session ends\n",
            )
            .unwrap();
            fail_root_step(&self.steps, "rev-parse", "fatal: bad object", true);
            fail_root_step(
                &self.steps,
                "commit-tree",
                "error: unable to write loose object file: Read-only file system",
                false,
            );
        })
    }
}

/// Issue 1428, the review of the fixes: the copy of the tree that the copy of the end makes after the copy of the head failed for another
/// reason can make the move too: its refusal moves the copies, it is made again in copies.git, and the copy of the end is stored from there
/// at the first try.
#[test]
fn i1428fixfix_a_refused_fallback_of_the_end_copy_moves_the_copies() {
    let Some(dir) = steps_second_process(
        "i1428_copies_off_root::i1428fixfix_a_refused_fallback_of_the_end_copy_moves_the_copies",
    ) else {
        return;
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let d = Direct::start(Opts {
            snapshot_every_s: Some(0),
            ..Opts::default()
        })
        .await;
        run_with_hooks(
            &d,
            vec![Arc::new(HeadFailsFallbackRefused {
                steps: dir.clone(),
                worktree: d.worktree(),
            }) as Arc<dyn DirectHook>],
        )
        .await;
        let lines = d.log.lines();
        assert!(
            lines.iter().any(|l| l
                .starts_with("direct turn final copy of the head failed, copying the tree: ")
                && l.contains("bad object")),
            "TRIGGER PRESENT: the copy of the head failed with no refusal: {lines:?}"
        );
        let moved = move_lines(&d);
        assert!(
            moved.len() == 1 && moved[0].contains("(objects: "),
            "the fallback's refusal moved the copies: {moved:?}\n{lines:?}"
        );
        let s = d.summary();
        assert_eq!(s.snapshots.failures, 0, "{:?}\n{lines:?}", s.snapshots);
        let records = copy_records(&d);
        assert_eq!(records.len(), 1, "{records:?}\n{lines:?}");
        assert_eq!(records[0]["final"], true);
        assert!(
            moved_copies(&d).join("snapshot.bundle").is_file(),
            "the copy of the end is made in copies.git"
        );
        let clone = direct_support::checkout_of_copy(
            &d.aws,
            &d.dir,
            &keys::snapshot_bundle_key(RUN),
            "end",
        );
        assert_eq!(
            std::fs::read_to_string(clone.join("late.txt")).unwrap(),
            "written as the session ends\n"
        );
    });
}

// ---- the moved repository itself (issue 1428, part 1) -------------------------------------------------------------------------

/// Issue 1428, the review of the fixes: the refusals a copy got past are kept until the next copy starts, and the next copy, a look or
/// the copy of the end, starts with none: a refusal of an earlier copy is no refusal of this one. Asked through
/// `Snapshotter::take_refused_write` with the very error the earlier staging met.
#[test]
fn i1428fixfix_a_refusal_of_an_earlier_copy_is_no_refusal_of_the_next() {
    let Some(dir) = steps_second_process(
        "i1428_copies_off_root::i1428fixfix_a_refusal_of_an_earlier_copy_is_no_refusal_of_the_next",
    ) else {
        return;
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        use agentd::direct::snapshot::PrivateWrite;
        let l = crate::b860_thin_support::lab("i1428fixfix-earlier");
        let mut copies = crate::b860_thin_support::thin(&l, "data").await;
        let index = format!(
            "fatal: Unable to create '{}/index.lock': No space left on device",
            l.dir.join("data/snapshot.git").display()
        );
        let met = format!("snapshot: git: git add: {index}");
        let mut round = 0u32;
        let mut change = || {
            round += 1;
            std::fs::write(l.repo.join("work.txt"), format!("round {round}\n")).unwrap();
        };
        // A look whose staging was refused once and staged again: the copy is stored, and the refusal is kept until the next copy.
        change();
        fail_root_step(&dir, "add", &index, true);
        look(&mut copies).await;
        assert_eq!(
            copies.take_refused_write(&met),
            Some(PrivateWrite::Index),
            "a look"
        );
        // The same from the copy of the end.
        change();
        fail_root_step(&dir, "add", &index, true);
        copies.final_copy(None).await.unwrap();
        assert_eq!(
            copies.take_refused_write(&met),
            Some(PrivateWrite::Index),
            "a copy of the end"
        );
        // A look got past it, then the copy of the end starts: it holds no refusal of the look.
        change();
        fail_root_step(&dir, "add", &index, true);
        look(&mut copies).await;
        copies.final_copy(None).await.unwrap();
        assert_eq!(
            copies.take_refused_write(&met),
            None,
            "the copy of the end starts with no refusal of the look before it"
        );
        // The copy of the end got past it, then a look starts: it holds no refusal of that copy.
        change();
        fail_root_step(&dir, "add", &index, true);
        copies.final_copy(None).await.unwrap();
        change();
        look(&mut copies).await;
        assert_eq!(
            copies.take_refused_write(&met),
            None,
            "a look starts with no refusal of the copy before it"
        );
        clear_steps(&dir);
    });
}

/// The names in the folder `dir`, sorted; none when the folder is not there.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// Forty commits of the engine on top of the base, so a keep has something to pack, and a changed tree.
fn engine_commits(repo: &Path, from: u32, n: u32) -> String {
    std::fs::create_dir_all(repo.join("run")).unwrap();
    for round in from..from + n {
        std::fs::write(
            repo.join(format!("run/file{round:04}.txt")),
            format!("round {round}\n"),
        )
        .unwrap();
        common::git(repo, &["add", "run"]);
        common::git(repo, &["commit", "-q", "-m", &format!("round {round}")]);
    }
    common::git(repo, &["rev-parse", "HEAD"])
}

fn give_up() -> agentd::direct::snapshot::GiveUp {
    agentd::direct::snapshot::GiveUp::at(Some(
        tokio::time::Instant::now() + std::time::Duration::from_secs(300),
    ))
}

async fn look(
    copies: &mut agentd::direct::snapshot::Snapshotter,
) -> agentd::direct::snapshot::SnapshotMade {
    copies
        .snapshot_until(&give_up())
        .await
        .unwrap()
        .expect("the tree changed, so the look makes a copy")
}

/// The repository that copies move to keeps no pack: two looks of one head that keep a pack on the root's repository keep none there,
/// and nothing stands under `copies.git/kept`. Every copy there, the first one too, builds on the engine's head, which the alternate
/// reads.
#[tokio::test]
async fn i1428_the_moved_repository_keeps_no_pack_and_a_later_copy_builds_on_it() {
    use agentd::direct::snapshot::Keep;
    let l = crate::b860_thin_support::lab("i1428-moved-keep");
    let mut copies = crate::b860_thin_support::thin(&l, "data").await;
    let head = engine_commits(&l.repo, 0, 40);
    // On the root's repository the second look of one head keeps a pack: the look that would keep one.
    std::fs::write(l.repo.join("work.txt"), "round 1\n").unwrap();
    look(&mut copies).await;
    std::fs::write(l.repo.join("work.txt"), "round 2\n").unwrap();
    look(&mut copies).await;
    let kept = copies.keep_commits(&give_up()).await;
    assert!(
        matches!(kept, Keep::Kept { bytes } if bytes > 0),
        "TRIGGER PRESENT: the root's repository keeps a pack after two looks of one head: {kept:?}"
    );
    let moved = l.dir.join("workspace-run").join("copies.git");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    copies.move_to(moved.clone()).await.unwrap();
    assert!(copies.is_moved());
    assert_eq!(copies.git_dir(), moved.as_path());
    assert_eq!(copies.kept_bytes(), 0, "the moved copies read no kept pack");
    // The first copy there: made whatever changed, on the engine's head.
    let first = look(&mut copies).await;
    let parents = |commit: &str| {
        common::git(
            &l.dir,
            &[
                "--git-dir",
                moved.to_str().unwrap(),
                "rev-list",
                "--parents",
                "-n",
                "1",
                commit,
            ],
        )
        .split_whitespace()
        .skip(1)
        .map(str::to_string)
        .collect::<Vec<_>>()
    };
    // Issue 1428, the review of the move: the first copy made in copies.git stands on the engine's head, as later copies there do.
    assert_eq!(
        parents(&first.commit),
        vec![head.clone()],
        "the first copy there stands on the engine's head"
    );
    assert_eq!(first.bundle, moved.join("snapshot.bundle"));
    // Two more looks of the same head: no pack is kept there.
    for round in 3..=4 {
        std::fs::write(l.repo.join("work.txt"), format!("round {round}\n")).unwrap();
        let later = look(&mut copies).await;
        assert_eq!(
            parents(&later.commit),
            vec![head.clone()],
            "a later copy there stands on the engine's head"
        );
        assert_eq!(
            copies.keep_commits(&give_up()).await,
            Keep::NotDue,
            "round {round}"
        );
    }
    assert_eq!(
        names(&moved.join("kept")),
        Vec::<String>::new(),
        "nothing under copies.git/kept"
    );
    // A move asked again changes nothing.
    copies.move_to(l.dir.join("elsewhere.git")).await.unwrap();
    assert_eq!(copies.git_dir(), moved.as_path());
    assert!(!l.dir.join("elsewhere.git").exists());
}

/// The policy launcher's stand-in: it keeps the policy it was given in `$HOME/policy.json` and runs the engine unconfined (the rig of
/// `sandbox_tool_env.rs`, so the policy the driver composed can be read back on a machine without Landlock).
fn stand_in_launcher(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let p = dir.join("launcher.sh");
    std::fs::write(
        &p,
        "#!/bin/sh\nprintf '%s\\n' \"$3\" > \"$HOME/policy.json\"\nshift 4\nexec \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

struct Allow;

impl agentd::sandbox::Preflight for Allow {
    fn check(&self) -> Result<(), agentd::sandbox::SandboxError> {
        Ok(())
    }
}

/// The sandbox policy of a session declares `<workspace root>/<run>/copies.git` private beside `snapshot.git`, so the policy's overlap
/// check keeps every grant of the engine off it from the start of the session. The folder is beside the end bundle in the run's own
/// folder on the checkout's mount, never under the engine's folder.
#[tokio::test(flavor = "multi_thread")]
async fn i1428_the_sandbox_policy_lists_the_moved_copies_as_private() {
    use agentd::sandbox::{Identity, IdentitySetting, Mode, Setting};
    let launcher = stand_in_launcher(&common::scratch("i1428-launcher"));
    let d = Direct::start(Opts {
        edit_cfg: Some(Box::new(move |cfg| {
            cfg.engine_sandbox = Setting::Mode(Mode::Landlock);
            cfg.engine_identity = IdentitySetting::Identity(Identity::Agentd);
            cfg.agentd_exe = launcher;
        })),
        ..Opts::default()
    })
    .await;
    let deps = Deps {
        preflight: Arc::new(Allow),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let policy: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(d.agent_data().join("home/policy.json"))
            .unwrap_or_else(|e| panic!("the launcher was not started: {e}")),
    )
    .unwrap();
    let private: Vec<String> = policy["private"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            g.as_str()
                .or_else(|| g["path"].as_str())
                .unwrap_or("")
                .to_string()
        })
        .collect();
    let moved = moved_copies(&d);
    assert!(
        private.iter().any(|p| Path::new(p) == moved),
        "{} is agentd's own and private: {private:?}",
        moved.display()
    );
    assert!(private.iter().any(|p| Path::new(p) == root_copies(&d)));
    let root = &d.app.cfg.workspace_root;
    assert_eq!(moved, agentd::direct::moved_copies_dir(root, RUN));
    assert_eq!(
        moved.parent(),
        agentd::direct::end_files::checkout_bundle(root, RUN).parent(),
        "beside the end bundle, in the run's own folder"
    );
    assert!(
        !moved.starts_with(root.join(RUN).join("direct")),
        "never under the engine's folder"
    );
}

/// `storage_refusal_text` takes the four word families, their whole-word `os error` codes and git's own text of an object store it
/// may not write, in any case; it refuses a bare `Permission denied`, `os error 50`, `os error 500` and the text of an upload error.
#[test]
fn i1428_storage_refusal_text_takes_the_storage_words_and_nothing_else() {
    use agentd::direct::end_files::storage_refusal_text;
    for yes in [
        "direct turn snapshot failed: snapshot: Read-only file system (os error 30)",
        "snapshot: No space left on device",
        "snapshot: Disk quota exceeded",
        "snapshot: Input/output error",
        "write failed (os error 28)",
        "write failed (os error 122)",
        "write failed (os error 30)",
        "write failed (os error 5)",
        "snapshot: READ-ONLY FILE SYSTEM",
        "error: insufficient permission for adding an object to repository database /var/lib/agentd/r/direct/snapshot.git/objects",
        "bundle: workspace I/O: Read-only file system (os error 30)",
    ] {
        assert!(storage_refusal_text(yes), "{yes}");
    }
    for no in [
        "snapshot: Permission denied (os error 13)",
        "open src/secret.txt: Permission denied",
        "write failed (os error 50)",
        "write failed (os error 500)",
        "write failed (os error 280)",
        "s3 PUT s3://bucket/runs/r/agents/direct/turns/1/snapshot.bundle returned 500 InternalError: We encountered an internal error",
        "not stored within 30 s",
        "snapshot: the work tree did not answer; its ignore rules was not read",
    ] {
        assert!(!storage_refusal_text(no), "{no}");
    }
}

/// A copy that fails with a text that is no refusal of the storage (an upload that fails, a bare `Permission denied`) does not move:
/// the copies stay on the root volume and no move line is logged.
#[tokio::test(flavor = "multi_thread")]
async fn i1428_a_copy_that_fails_without_a_storage_refusal_does_not_move() {
    let d = Direct::start(copies_opts("2")).await;
    d.aws.fail_puts_saying(
        "snapshot.bundle",
        u32::MAX,
        "We encountered an internal error (os error 50) Permission denied",
    );
    run_with_hooks(&d, Vec::new()).await;
    assert!(
        d.log
            .lines()
            .iter()
            .any(|l| l.starts_with("direct turn snapshot failed: ")
                || l.starts_with("direct turn final copy failed: ")),
        "TRIGGER PRESENT: a copy failed: {:?}",
        d.log.lines()
    );
    assert_eq!(move_lines(&d), Vec::<String>::new());
    assert!(
        !moved_copies(&d).exists(),
        "no repository is made on the checkout's mount"
    );
    assert!(root_copies(&d).join("snapshot.bundle").is_file());
}

// ---- each disk stop's machine report reaches the bucket (issue 1428, part 3) --------------------------------------------------

/// The key of the audit copy of disk stop `n` of the run's first session.
fn disk_stop_key(n: u32) -> String {
    format!("{}disk-stop-{n}.txt", keys::turn_prefix_t(RUN, 1))
}

/// A disk stop of a whole run stores the machine report it logs as `disk-stop-1.txt` under the run's audit prefix.
#[tokio::test(flavor = "multi_thread")]
async fn i1428_a_disk_stop_stores_its_machine_report_in_the_bucket() {
    let d = Direct::start(disk_stop_opts()).await;
    run_with_hooks(&d, Vec::new()).await;
    let stored = d.aws.get(&disk_stop_key(1)).unwrap_or_else(|| {
        panic!(
            "no disk-stop-1.txt in the bucket: {:?}\n{:?}",
            d.aws.keys(),
            d.log.lines()
        )
    });
    let text = String::from_utf8(stored).unwrap();
    assert!(text.contains("df /: "), "the machine report: {text}");
    let lines = d.log.lines();
    assert!(
        lines.iter().any(
            |l| l.starts_with("direct turn disk stop 1: the machine reports:")
                && l.ends_with(&text)
        ),
        "the log has the same text: {lines:?}"
    );
    assert_eq!(d.aws.get(&disk_stop_key(2)), None, "one stop, one copy");
}

/// A module that takes the write bit off agentd's audit folder on the root volume when the first prompt goes out, as a root volume
/// that refuses writes does: the audit copies cannot be written there before their upload.
struct AuditRefused {
    dir: PathBuf,
}

impl DirectHook for AuditRefused {
    fn name(&self) -> &'static str {
        "audit-refused"
    }

    fn on_first_prompt<'a>(
        &'a self,
        _ask: &'a FirstPromptAsk<'a>,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::create_dir_all(&self.dir).unwrap();
            std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o500)).unwrap();
            None
        })
    }
}

/// An audit put whose folder on the root volume refuses writes still stores the copy: the same bytes go up from memory, under the same
/// key, through the rig's local stand-in of the bucket.
#[tokio::test(flavor = "multi_thread")]
async fn i1428_an_audit_copy_whose_root_folder_refuses_writes_is_still_stored() {
    if skipped_as_root("a folder without its write bit refuses nothing to root") {
        return;
    }
    let d = Direct::start(disk_stop_opts()).await;
    let audit = d.agent_data().join("audit");
    run_with_hooks(
        &d,
        vec![Arc::new(AuditRefused { dir: audit.clone() }) as Arc<dyn DirectHook>],
    )
    .await;
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&audit, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    assert!(
        !audit.join("disk-stop-1.txt").exists(),
        "TRIGGER PRESENT: the audit folder took the file"
    );
    let stored = d.aws.get(&disk_stop_key(1));
    assert!(
        stored
            .as_ref()
            .is_some_and(|b| String::from_utf8_lossy(b).contains("df /: ")),
        "the copy is stored from memory: {:?}\n{:?}",
        d.aws.keys(),
        d.log.lines()
    );
    assert!(
        !d.log
            .lines()
            .iter()
            .any(|l| l.starts_with("direct turn audit copy disk-stop-1.txt not uploaded")),
        "{:?}",
        d.log.lines()
    );
}

/// A module that makes the root's private repository refuse new objects when the first prompt goes out, and puts a file where the moved
/// repository would be made, so the move itself fails: the copy fails as before, the failure says why the copies could not move, and
/// no move line is logged.
struct NowhereToMove {
    git_dir: PathBuf,
    worktree: PathBuf,
    moved: PathBuf,
}

impl DirectHook for NowhereToMove {
    fn name(&self) -> &'static str {
        "nowhere-to-move"
    }

    fn on_first_prompt<'a>(
        &'a self,
        _ask: &'a FirstPromptAsk<'a>,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            std::fs::write(
                self.worktree.join("refused.txt"),
                "no store holds these bytes\n",
            )
            .unwrap();
            std::fs::write(&self.moved, "a file where the folder would be\n").unwrap();
            refuse_objects(&self.git_dir);
            None
        })
    }
}

/// A move that cannot be made is no move: the copy that met the refusal fails as before and names both errors in the log.
#[tokio::test(flavor = "multi_thread")]
async fn i1428_a_move_that_cannot_be_made_fails_the_copy_as_before() {
    if skipped_as_root("a folder without its write bit refuses nothing to root") {
        return;
    }
    let d = Direct::start(copies_opts("2")).await;
    let root = root_copies(&d);
    run_with_hooks(
        &d,
        vec![Arc::new(NowhereToMove {
            git_dir: root.clone(),
            worktree: d.worktree(),
            moved: moved_copies(&d),
        }) as Arc<dyn DirectHook>],
    )
    .await;
    allow_objects(&root);
    assert_eq!(move_lines(&d), Vec::<String>::new());
    let lines = d.log.lines();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("direct turn snapshot failed: ")
                && l.contains("insufficient permission")
                && l.contains("the copies could not move")),
        "{lines:?}"
    );
    assert!(
        moved_copies(&d).is_file(),
        "the file the test put there stays"
    );
}

/// The copy of the end that issue 1148 makes on top of the end commit (`final_copy_whole`, when the end commit left files out) stands on
/// that commit also when it is the first copy in the moved repository: a later session carries the files it adds only from a copy whose
/// one parent is the head it restored (`slice::carry_into_tree`), so a copy with no parent there would leave those files behind.
#[tokio::test]
async fn i1428_the_whole_end_copy_after_a_move_stands_on_the_end_commit() {
    let l = crate::b860_thin_support::lab("i1428-moved-whole-end");
    let mut copies = crate::b860_thin_support::thin(&l, "data").await;
    let head = engine_commits(&l.repo, 0, 2);
    std::fs::write(
        l.repo.join("left_out.txt"),
        "a file the end commit left out\n",
    )
    .unwrap();
    let moved = l.dir.join("workspace-run").join("copies.git");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    copies.move_to(moved.clone()).await.unwrap();
    let made = copies.final_copy_whole(&head).await.unwrap();
    let parents = common::git(
        &l.dir,
        &[
            "--git-dir",
            moved.to_str().unwrap(),
            "rev-list",
            "--parents",
            "-n",
            "1",
            &made.commit,
        ],
    );
    let ids: Vec<&str> = parents.split_whitespace().collect();
    assert_eq!(
        ids,
        [made.commit.as_str(), head.as_str()],
        "the copy of the end on top of the end commit keeps that commit as its one parent after a move"
    );
    // A later session that restored the head carries the file the copy adds.
    let repo = l.dir.join("later");
    common::git(
        &l.dir,
        &[
            "clone",
            "-q",
            l.repo.to_str().unwrap(),
            repo.to_str().unwrap(),
        ],
    );
    common::git(&repo, &["checkout", "-q", &head]);
    let copy = agentd::direct::slice::bring_copy(&repo, &made.bundle)
        .await
        .unwrap();
    let carried = agentd::direct::slice::carry_into_tree(&repo, &head, &copy)
        .await
        .unwrap();
    assert!(
        matches!(carried, agentd::direct::slice::Carry::Carried { .. }),
        "{carried:?}"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("left_out.txt")).unwrap(),
        "a file the end commit left out\n"
    );
}

/// The walk of the checkout's mount counts the moved repository against the stop mark: a MiB written in `<workspace root>/<run>/copies.git`
/// raises the workspace reading of the session's disk probe by that MiB.
#[tokio::test]
async fn i1428_the_checkout_walk_counts_the_moved_repository() {
    use agentd::direct::disk::{DiskProbe, HostDisk};
    let dir = common::scratch("i1428-walk");
    let (root, workspace) = (dir.join("root"), dir.join("workspace"));
    std::fs::create_dir_all(&root).unwrap();
    let moved = agentd::direct::moved_copies_dir(&workspace, RUN);
    std::fs::create_dir_all(moved.join("objects/pack")).unwrap();
    let probe = HostDisk::new(root, workspace);
    let before = probe.measure().await.workspace_used_mb.unwrap();
    std::fs::write(moved.join("objects/pack/pack-1.pack"), vec![7u8; 3 << 20]).unwrap();
    let after = probe.measure().await.workspace_used_mb.unwrap();
    assert!(after >= before + 3, "{before} MiB, then {after} MiB");
}
