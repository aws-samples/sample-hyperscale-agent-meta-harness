//! Issue 1345: install and build output stays out of the harness's end commit and out of the copies of the work.
//!
//! A run whose test command installs packages writes `node_modules/`, and its coverage run writes `build/`. In a repository with no ignore
//! rule for them, the end commit (`git add -A`) and every copy of the work took them in: a copy delivered after a lost session held 13175
//! changed files, nearly all under `node_modules`. Run setup now lists `node_modules/` (at any depth) and the root build folder `/build/`
//! in the checkout's `.git/info/exclude` beside `target/`, and `/build/` only when the head tracks no file under `build/`. The end commit
//! and every copy read that file. A `.gitignore` line `!node_modules/` or `!/build/` brings the folder back, because git reads a
//! `.gitignore` before the exclude file. A file a commit tracks stays in every copy, also one the engine committed under a listed folder
//! after the session started.
//!
//! The tests run the worker's own set-up (the driver in process against the fake AWS and the fake engine) and then use the checkout it
//! left, as a session would.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::snapshot::Snapshotter;
use agentd::workspace::{Worktree, commit_turn};
use common::{git, scratch};
use direct_support::{Direct, Opts, RUN, checkout_of_copy_bytes};
use harness_protocol::direct::s3 as keys;
use std::path::{Path, PathBuf};

/// The line the worker logs at set-up when it listed both entries.
const LISTED_BOTH: &str = "direct worktree: listed node_modules/ and /build/ in .git/info/exclude";
/// The line the worker logs at set-up when the head tracks files under `build/`.
const LISTED_ONE: &str = "direct worktree: listed node_modules/ in .git/info/exclude; /build/ is not listed because the head \
                          tracks files under build/";

/// What an install step and a coverage run leave: `node_modules/` at the root and below it, a report under the root `build/`.
const INSTALL_OUTPUT: [&str; 3] = [
    "node_modules/left-pad/index.js",
    "web/node_modules/tiny/index.js",
    "build/coverage/index.html",
];

/// A run of the worker on a repository with `repo_files` committed, whose engine ends at once: the checkout as set-up left it.
async fn set_up(repo_files: Vec<(&'static str, &'static str)>) -> Direct {
    let d = Direct::start(Opts {
        scenario: "end_turn_done",
        repo_files,
        ..Opts::default()
    })
    .await;
    d.invoke().await;
    d.wait_healthy().await;
    d
}

/// The checkout of the run as a [`Worktree`].
fn worktree(d: &Direct) -> Worktree {
    let repo = d.worktree();
    Worktree {
        root: repo.parent().unwrap().to_path_buf(),
        repo,
        branch: format!("harness/{RUN}/direct"),
    }
}

fn write(repo: &Path, rel: &str, text: &str) {
    let path = repo.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn exclude_lines(repo: &Path) -> Vec<String> {
    std::fs::read_to_string(repo.join(".git/info/exclude"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// The files of the commit `commit` in `repo`.
fn files_of(repo: &Path, commit: &str) -> Vec<String> {
    git(repo, &["ls-tree", "-r", "--name-only", commit])
        .lines()
        .map(str::to_string)
        .collect()
}

/// A copies repository of its own for the checkout at `repo`, whose session starts on its head.
async fn copies_of(repo: &Path, label: &str) -> (PathBuf, Snapshotter) {
    let dir = scratch(label);
    let data = dir.join("agent-data");
    std::fs::create_dir_all(&data).unwrap();
    let head = git(repo, &["rev-parse", "HEAD"]);
    let snap = Snapshotter::new(&data, repo, &head).await.unwrap();
    (dir, snap)
}

/// The files of the copy whose bundle is `bundle`, and the clone they were read from.
fn files_of_copy(dir: &Path, bundle: &Path, name: &str) -> (Vec<String>, PathBuf) {
    let clone = dir.join(name);
    git(
        dir,
        &[
            "clone",
            "-q",
            "-b",
            "snapshot",
            bundle.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    (files_of(&clone, "HEAD"), clone)
}

/// The paths among `files` that are install or build output: under a `node_modules` folder or under the root `build/`.
fn install_output_in(files: &[String]) -> Vec<&String> {
    files
        .iter()
        .filter(|f| {
            f.starts_with("node_modules/")
                || f.contains("/node_modules/")
                || f.starts_with("build/")
        })
        .collect()
}

/// The run itself: install output the engine's commands leave beside its edits reaches neither the end commit nor any copy the run
/// stored, a `build/` folder below the root stays the project's own, and the worker's log says what set-up listed.
#[tokio::test(flavor = "multi_thread")]
async fn i1345_a_run_delivers_no_install_or_build_output_and_its_copies_hold_none() {
    let d = Direct::start(Opts {
        engine_env: vec![("WRAP_INSTALL_OUTPUT", "1".into())],
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    d.wait_healthy().await;
    assert!(
        d.agent_data().join("home/install-output-seen").exists(),
        "TRIGGER ABSENT: the install output was not written"
    );
    for rel in INSTALL_OUTPUT {
        assert!(d.worktree().join(rel).is_file(), "{rel} stays in place");
    }
    let head = resp.last_commit_sha.expect("the run made its end commit");
    let files = files_of(&d.worktree(), &head);
    assert_eq!(
        install_output_in(&files),
        Vec::<&String>::new(),
        "TRIGGER PRESENT: the end commit took in install and build output"
    );
    assert!(files.contains(&"src/calc.py".to_string()), "{files:?}");
    assert!(
        files.contains(&"docs/build/notes.md".to_string()),
        "a build folder below the root is the project's own: {files:?}"
    );
    let copies = d.aws.versions_of(&keys::snapshot_bundle_key(RUN));
    assert!(!copies.is_empty(), "the run stored a copy");
    for (n, (_, bytes)) in copies.iter().enumerate() {
        let clone = checkout_of_copy_bytes(&d.aws, &d.dir, bytes, &format!("i1345-copy-{n}"));
        let copied = files_of(&clone, "HEAD");
        assert_eq!(
            install_output_in(&copied),
            Vec::<&String>::new(),
            "TRIGGER PRESENT: copy {n} of the run took in install and build output"
        );
        assert!(
            copied.contains(&"docs/build/notes.md".to_string()),
            "{copied:?}"
        );
    }
    let log = d.log.lines();
    assert!(
        log.iter().any(|l| l == LISTED_BOTH),
        "the worker's log says what set-up listed: {log:?}"
    );
}

/// On the checkout set-up left: the copy and the end commit of untracked install and build output beside a source edit hold the edit
/// and none of the output.
#[tokio::test(flavor = "multi_thread")]
async fn i1345_untracked_install_and_build_output_stay_out_of_the_end_commit_and_a_copy() {
    let d = set_up(Vec::new()).await;
    let wt = worktree(&d);
    let base = git(&wt.repo, &["rev-parse", "HEAD"]);
    let (dir, mut snap) = copies_of(&wt.repo, "i1345-untracked").await;
    for rel in INSTALL_OUTPUT {
        write(&wt.repo, rel, "generated\n");
    }
    write(
        &wt.repo,
        "src/extra.py",
        "def sub(a, b):\n    return a - b\n",
    );
    let made = snap.snapshot().await.unwrap().expect("the tree changed");
    let (copied, _) = files_of_copy(&dir, &made.bundle, "copy");
    assert_eq!(
        install_output_in(&copied),
        Vec::<&String>::new(),
        "TRIGGER PRESENT: the copy took in install and build output"
    );
    assert!(copied.contains(&"src/extra.py".to_string()), "{copied:?}");
    let end = commit_turn(&wt, 1).await.unwrap();
    assert_eq!(
        git(&wt.repo, &["diff", "--name-only", &base, &end]),
        "src/extra.py",
        "TRIGGER PRESENT: the end commit took in more than the source edit"
    );
    for rel in INSTALL_OUTPUT {
        assert!(wt.repo.join(rel).is_file(), "{rel} stays in place");
    }
}

/// A project that commits files under `build/` keeps its folder: set-up lists `node_modules/` and not `/build/`, the log says why, and a
/// new file under `build/` reaches the end commit.
#[tokio::test(flavor = "multi_thread")]
async fn i1345_build_is_not_listed_when_the_head_tracks_a_file_under_it() {
    let d = set_up(vec![("build/keep.txt", "a file the project keeps\n")]).await;
    let wt = worktree(&d);
    let lines = exclude_lines(&wt.repo);
    assert!(
        lines.iter().any(|l| l == "node_modules/"),
        "TRIGGER PRESENT: set-up did not list node_modules/: {lines:?}"
    );
    assert!(!lines.iter().any(|l| l == "/build/"), "{lines:?}");
    let log = d.log.lines();
    assert!(log.iter().any(|l| l == LISTED_ONE), "{log:?}");
    let base = git(&wt.repo, &["rev-parse", "HEAD"]);
    write(
        &wt.repo,
        "build/new.txt",
        "a new file of the project's build folder\n",
    );
    write(&wt.repo, "node_modules/left-pad/index.js", "generated\n");
    let end = commit_turn(&wt, 1).await.unwrap();
    assert_eq!(
        git(&wt.repo, &["diff", "--name-only", &base, &end]),
        "build/new.txt"
    );
}

/// The engine commits files under the listed folders after the session started (`git add -f`), as a project that vendors a package or
/// keeps a build file does. The copies seed their index with the commit the session started on, so these files are in no index of
/// theirs: a copy on top of the engine's commit must still hold them, with their later edits, and so must the copy of the end.
#[tokio::test(flavor = "multi_thread")]
async fn i1345_a_file_the_engine_committed_under_a_listed_folder_stays_in_a_later_copy() {
    let d = set_up(Vec::new()).await;
    let wt = worktree(&d);
    let (dir, mut snap) = copies_of(&wt.repo, "i1345-committed").await;
    // Listed as set-up lists them on this release (the entries are written here, so that the test asks the copies alone).
    let mut exclude =
        std::fs::read_to_string(wt.repo.join(".git/info/exclude")).unwrap_or_default();
    for entry in ["target/", "node_modules/", "/build/"] {
        if !exclude.lines().any(|l| l == entry) {
            exclude.push_str(entry);
            exclude.push('\n');
        }
    }
    std::fs::write(wt.repo.join(".git/info/exclude"), exclude).unwrap();
    let kept = [
        "node_modules/vendored/lib.js",
        "target/keep.txt",
        "build/out/kept.txt",
    ];
    for rel in kept {
        write(&wt.repo, rel, "committed by the engine\n");
    }
    let mut add = vec!["add", "-f"];
    add.extend(kept);
    git(&wt.repo, &add);
    git(
        &wt.repo,
        &[
            "commit",
            "-q",
            "-m",
            "Vendor a package and keep build files",
        ],
    );
    let head = git(&wt.repo, &["rev-parse", "HEAD"]);
    write(&wt.repo, "notes.txt", "work after the commit\n");
    let first = snap.snapshot().await.unwrap().expect("the tree changed");
    let (copied, _) = files_of_copy(&dir, &first.bundle, "first");
    for rel in kept {
        assert!(
            copied.contains(&rel.to_string()),
            "TRIGGER PRESENT: the copy on top of the engine's commit lacks {rel}, which that commit tracks: {copied:?}"
        );
    }
    // A later edit of such a file is in the next copy.
    write(
        &wt.repo,
        "node_modules/vendored/lib.js",
        "edited after the commit\n",
    );
    let second = snap.snapshot().await.unwrap().expect("the tree changed");
    let (copied, clone) = files_of_copy(&dir, &second.bundle, "second");
    for rel in kept {
        assert!(copied.contains(&rel.to_string()), "{rel}: {copied:?}");
    }
    assert_eq!(
        std::fs::read_to_string(clone.join("node_modules/vendored/lib.js")).unwrap(),
        "edited after the commit\n"
    );
    // Untracked output beside them stays out.
    write(&wt.repo, "node_modules/left-pad/index.js", "generated\n");
    write(&wt.repo, "notes.txt", "more work\n");
    let third = snap.snapshot().await.unwrap().expect("the tree changed");
    let (copied, _) = files_of_copy(&dir, &third.bundle, "third");
    assert!(
        !copied.contains(&"node_modules/left-pad/index.js".to_string()),
        "{copied:?}"
    );
    // The copy of the end of the whole tree on top of the head holds them too.
    let end = snap.final_copy_whole(&head).await.unwrap();
    let (copied, _) = files_of_copy(&dir, &end.bundle, "end");
    for rel in kept {
        assert!(copied.contains(&rel.to_string()), "{rel}: {copied:?}");
    }
}

/// A project keeps its folders with its own `.gitignore`: `!node_modules/` and `!/build/` there bring them back into the copies and the
/// end commit, because git reads a `.gitignore` before `.git/info/exclude`.
#[tokio::test(flavor = "multi_thread")]
async fn i1345_a_gitignore_line_brings_the_folders_back_into_the_end_commit_and_a_copy() {
    let d = set_up(vec![(
        ".gitignore",
        ".fake-acp/\n!node_modules/\n!/build/\n",
    )])
    .await;
    let wt = worktree(&d);
    let lines = exclude_lines(&wt.repo);
    for entry in ["node_modules/", "/build/"] {
        assert!(
            lines.iter().any(|l| l == entry),
            "TRIGGER ABSENT: set-up did not list {entry}: {lines:?}"
        );
    }
    let base = git(&wt.repo, &["rev-parse", "HEAD"]);
    let (dir, mut snap) = copies_of(&wt.repo, "i1345-gitignore").await;
    for rel in INSTALL_OUTPUT {
        write(&wt.repo, rel, "kept by the project\n");
    }
    let made = snap.snapshot().await.unwrap().expect("the tree changed");
    let (copied, _) = files_of_copy(&dir, &made.bundle, "copy");
    for rel in INSTALL_OUTPUT {
        assert!(copied.contains(&rel.to_string()), "{rel}: {copied:?}");
    }
    let end = commit_turn(&wt, 1).await.unwrap();
    let mut changed: Vec<String> = git(&wt.repo, &["diff", "--name-only", &base, &end])
        .lines()
        .map(str::to_string)
        .collect();
    changed.sort();
    let mut expected: Vec<String> = INSTALL_OUTPUT.iter().map(|s| s.to_string()).collect();
    expected.sort();
    assert_eq!(changed, expected);
}

// ---- each path of the copies that keeps a file a commit tracks under a listed folder ----------------------------------------------

/// The checkout of a run with every entry listed and one commit of the engine above the run's base that tracks a file under each listed
/// folder (`git add -f`). Answers the base and the engine's commit.
async fn engine_committed_under_listed_folders(d: &Direct) -> (Worktree, String, String) {
    let wt = worktree(d);
    let lines = exclude_lines(&wt.repo);
    for entry in ["target/", "node_modules/", "/build/"] {
        assert!(
            lines.iter().any(|l| l == entry),
            "set-up listed {entry}: {lines:?}"
        );
    }
    let base = git(&wt.repo, &["rev-parse", "HEAD"]);
    let mut add = vec!["add", "-f"];
    add.extend(KEPT);
    for rel in KEPT {
        write(&wt.repo, rel, "committed by the engine\n");
    }
    git(&wt.repo, &add);
    git(
        &wt.repo,
        &[
            "commit",
            "-q",
            "-m",
            "Vendor a package and keep build files",
        ],
    );
    let head = git(&wt.repo, &["rev-parse", "HEAD"]);
    (wt, base, head)
}

/// Files a commit of the engine tracks under each listed folder.
const KEPT: [&str; 3] = [
    "node_modules/vendored/lib.js",
    "target/keep.txt",
    "build/out/kept.txt",
];

fn holds_kept(copied: &[String], what: &str) {
    for rel in KEPT {
        assert!(
            copied.contains(&rel.to_string()),
            "TRIGGER PRESENT: {what} lacks {rel}, which the commit it stands on tracks: {copied:?}"
        );
    }
}

/// A session that starts on a commit above the run's base (a later session, which restored the copy of an earlier one) has an index
/// seeded with the base. Its first look finds the head where the session started, so only the start can put in what that commit tracks
/// under a listed folder.
#[tokio::test(flavor = "multi_thread")]
async fn i1345_a_session_that_starts_above_the_base_keeps_what_its_commit_tracks_under_a_listed_folder()
 {
    let d = set_up(Vec::new()).await;
    let (wt, base, _) = engine_committed_under_listed_folders(&d).await;
    let dir = scratch("i1345-start");
    let data = dir.join("agent-data");
    std::fs::create_dir_all(&data).unwrap();
    let mut snap = Snapshotter::new(&data, &wt.repo, &base).await.unwrap();
    write(&wt.repo, "notes.txt", "work of the later session\n");
    let made = snap.snapshot().await.unwrap().expect("the tree changed");
    let (copied, _) = files_of_copy(&dir, &made.bundle, "copy");
    holds_kept(
        &copied,
        "the first copy of a session that started above the base",
    );
}

/// The copy of the end of the whole tree, right after the engine's commit and with no look between them.
#[tokio::test(flavor = "multi_thread")]
async fn i1345_the_copy_of_the_end_of_the_whole_tree_keeps_what_a_new_head_tracks_under_a_listed_folder()
 {
    let d = set_up(Vec::new()).await;
    let wt = worktree(&d);
    let (dir, mut snap) = copies_of(&wt.repo, "i1345-end-whole").await;
    let (_, _, head) = engine_committed_under_listed_folders(&d).await;
    write(&wt.repo, "notes.txt", "left out of the end commit\n");
    let end = snap.final_copy_whole(&head).await.unwrap();
    let (copied, _) = files_of_copy(&dir, &end.bundle, "end");
    holds_kept(&copied, "the copy of the end of the whole tree");
    assert!(copied.contains(&"notes.txt".to_string()), "{copied:?}");
}

/// The read of a stopped session's storage: its copy stands on the engine's commit and holds what that commit tracks.
#[tokio::test(flavor = "multi_thread")]
async fn i1345_a_read_back_keeps_what_its_parent_tracks_under_a_listed_folder() {
    let d = set_up(Vec::new()).await;
    let (wt, base, head) = engine_committed_under_listed_folders(&d).await;
    let dir = scratch("i1345-read-back");
    let mut snap = Snapshotter::for_read_back(&dir, &wt.repo, &base)
        .await
        .unwrap();
    let read = snap
        .read_back(&base, 1, &agentd::direct::snapshot::GiveUp::at(None))
        .await
        .unwrap();
    assert_eq!(read.parent.as_deref(), Some(head.as_str()));
    let (copied, _) = files_of_copy(&dir, &read.bundle, "read");
    holds_kept(&copied, "the copy read back from the storage");
}

/// An index of version 4 stores a path as what differs from the path before it, so the folder's name need not stand whole in the
/// index file: the copies ask git all the same.
#[tokio::test(flavor = "multi_thread")]
async fn i1345_a_committed_file_under_a_listed_folder_stays_with_an_index_of_version_4() {
    let d = set_up(Vec::new()).await;
    let wt = worktree(&d);
    let (dir, mut snap) = copies_of(&wt.repo, "i1345-index-4").await;
    git(&wt.repo, &["update-index", "--index-version", "4"]);
    // `node_moda` sorts right before `node_modules/...`, so version 4 stores the second path as the part after `node_mod`.
    write(&wt.repo, "node_moda", "a file of the project\n");
    write(
        &wt.repo,
        "node_modules/vendored/lib.js",
        "committed by the engine\n",
    );
    git(&wt.repo, &["add", "node_moda"]);
    git(&wt.repo, &["add", "-f", "node_modules/vendored/lib.js"]);
    git(&wt.repo, &["commit", "-q", "-m", "Vendor a package"]);
    let index = std::fs::read(wt.repo.join(".git/index")).unwrap();
    assert!(
        !index.windows(13).any(|w| w == b"node_modules/"),
        "TRIGGER ABSENT: the index of version 4 holds the folder's name whole"
    );
    write(&wt.repo, "notes.txt", "work after the commit\n");
    let made = snap.snapshot().await.unwrap().expect("the tree changed");
    let (copied, _) = files_of_copy(&dir, &made.bundle, "copy");
    assert!(
        copied.contains(&"node_modules/vendored/lib.js".to_string()),
        "TRIGGER PRESENT: the copy lacks a file the engine's commit tracks: {copied:?}"
    );
}

/// A file the engine committed under a listed folder stays tracked by the end commit: an edit of it after the commit is in the end commit.
#[tokio::test(flavor = "multi_thread")]
async fn i1345_an_edit_of_a_committed_file_under_a_listed_folder_reaches_the_end_commit() {
    let d = set_up(Vec::new()).await;
    let (wt, _, head) = engine_committed_under_listed_folders(&d).await;
    write(
        &wt.repo,
        "node_modules/vendored/lib.js",
        "edited after the commit\n",
    );
    write(&wt.repo, "node_modules/left-pad/index.js", "generated\n");
    let end = commit_turn(&wt, 1).await.unwrap();
    assert_eq!(
        git(&wt.repo, &["diff", "--name-only", &head, &end]),
        "node_modules/vendored/lib.js"
    );
}

/// The storage as it was seen refusing data (issue 1025): the write call works, no byte arrives, and the close answers errno 28.
#[derive(Debug)]
struct RefusedAtClose;

impl agentd::checked_write::FileCalls for RefusedAtClose {
    fn write(&self, _file: &mut std::fs::File, _bytes: &[u8]) -> std::io::Result<()> {
        Ok(())
    }

    fn close(&self, file: std::fs::File) -> std::io::Result<()> {
        agentd::checked_write::Host.close(file)?;
        Err(std::io::Error::from_raw_os_error(28))
    }
}

/// The write of the new entries is a checked write: a refusal of the storage is said for `.git/info/exclude`, and the file stands as
/// it stood, with the lines the set-up wrote before it.
#[tokio::test(flavor = "multi_thread")]
async fn i1345_a_refusal_of_the_entries_write_is_seen_and_leaves_the_exclude_file_as_it_stood() {
    let dir = scratch("i1345-refused");
    let src = common::python_calc(&dir);
    let wt = agentd::workspace::prepare_local(&dir.join("ws"), "run1345", "direct", &src)
        .await
        .unwrap();
    agentd::workspace::exclude_generated_with(&wt, true).unwrap();
    let before = std::fs::read(wt.repo.join(".git/info/exclude")).unwrap();
    match agentd::workspace::exclude_install_output_with_calls(&wt, &RefusedAtClose).await {
        Err(agentd::workspace::WsError::StorageRefused { file, step, .. }) => {
            assert_eq!(file, ".git/info/exclude");
            assert_eq!(step, "close");
        }
        other => panic!("TRIGGER PRESENT: the refusal at the close was not seen: {other:?}"),
    }
    assert_eq!(
        std::fs::read(wt.repo.join(".git/info/exclude")).unwrap(),
        before,
        "the exclude file stands as it stood"
    );
}

// ---- a failed, split or staged step: every copy keeps what the engine committed or staged under a listed folder -----------------------

/// A failed step is tried again: the step that puts in what a head tracks under a listed folder can fail (here git refuses a path of
/// the head that the work tree holds as a folder). The refused path stays out of that copy and every other file the head tracks is
/// in it; the head is not marked as copied, so the next copy after the cause is gone holds every file the head tracks.
#[tokio::test(flavor = "multi_thread")]
async fn d1345fix_a_failed_step_is_tried_again_and_the_next_copy_holds_what_the_head_tracks() {
    let d = set_up(Vec::new()).await;
    let wt = worktree(&d);
    let (dir, mut snap) = copies_of(&wt.repo, "d1345fix-retry").await;
    let (_, _, head) = engine_committed_under_listed_folders(&d).await;
    // A folder where the head tracks a file: `git update-index` refuses the path, so the step fails.
    let blocked = wt.repo.join("node_modules/vendored/lib.js");
    std::fs::remove_file(&blocked).unwrap();
    std::fs::create_dir_all(&blocked).unwrap();
    std::fs::write(blocked.join("index.js"), "in the way\n").unwrap();
    write(&wt.repo, "notes.txt", "work after the commit\n");
    let first = snap.snapshot().await.unwrap().expect("the tree changed");
    let (copied, _) = files_of_copy(&dir, &first.bundle, "first");
    assert!(
        !copied.contains(&"node_modules/vendored/lib.js".to_string()),
        "TRIGGER ABSENT: the refused path is in the first copy: {copied:?}"
    );
    // One refused path keeps no other file out: the step puts in the rest of what the head tracks.
    for rel in ["target/keep.txt", "build/out/kept.txt"] {
        assert!(
            copied.contains(&rel.to_string()),
            "TRIGGER PRESENT: one refused path kept {rel} out of the first copy: {copied:?}"
        );
    }
    // The cause goes away; the head stays where it is.
    std::fs::remove_dir_all(&blocked).unwrap();
    write(
        &wt.repo,
        "node_modules/vendored/lib.js",
        "committed by the engine\n",
    );
    write(&wt.repo, "notes.txt", "more work\n");
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD"]), head);
    let second = snap.snapshot().await.unwrap().expect("the tree changed");
    let (copied, _) = files_of_copy(&dir, &second.bundle, "second");
    for rel in KEPT {
        assert!(
            copied.contains(&rel.to_string()),
            "TRIGGER PRESENT: the step was not tried again and the next copy on the same head lacks {rel}, which the head tracks: \
             {copied:?}"
        );
    }
}

/// A file the head tracks under a listed folder that leaves the disk and comes back without a git call (a project that commits a file
/// under `node_modules/` and installs its packages again) is in the next copy and in the copy of the end: a step that found the file
/// gone and so left the tree as it was does not keep the step from asking again once it is back.
#[tokio::test(flavor = "multi_thread")]
async fn i1345_a_tracked_file_under_a_listed_folder_that_comes_back_without_git_reaches_the_copy() {
    let d = set_up(Vec::new()).await;
    let wt = worktree(&d);
    let (dir, mut snap) = copies_of(&wt.repo, "i1345-comes-back").await;
    let (_, _, head) = engine_committed_under_listed_folders(&d).await;
    let restored = "node_modules/vendored/lib.js";
    std::fs::remove_file(wt.repo.join(restored)).unwrap();
    // Two looks while the file is gone: the second one finds nothing to put in that the tree lacks.
    for (n, text) in ["work while the package is gone\n", "more work\n"]
        .into_iter()
        .enumerate()
    {
        write(&wt.repo, "notes.txt", text);
        let made = snap.snapshot().await.unwrap().expect("the tree changed");
        let (copied, _) = files_of_copy(&dir, &made.bundle, &format!("gone-{n}"));
        assert!(
            !copied.contains(&restored.to_string()),
            "TRIGGER ABSENT: copy {n} holds a file that is not on the disk: {copied:?}"
        );
    }
    // The install puts the file back; no git call is made and nothing else changes.
    write(&wt.repo, restored, "committed by the engine\n");
    let back = snap.snapshot().await.unwrap().expect(
        "TRIGGER PRESENT: the look after the file came back made no copy, though the head tracks the file",
    );
    let (copied, _) = files_of_copy(&dir, &back.bundle, "back");
    assert!(
        copied.contains(&restored.to_string()),
        "TRIGGER PRESENT: the copy after the file came back lacks {restored}, which the head tracks: {copied:?}"
    );
    let end = snap.final_copy_whole(&head).await.unwrap();
    let (copied, _) = files_of_copy(&dir, &end.bundle, "end");
    holds_kept(&copied, "the copy of the end after the file came back");
}

/// A failed step on a head is tried again by the copy of the end, the copy of the whole tree on that head.
#[tokio::test(flavor = "multi_thread")]
async fn d1345fix_a_failed_step_is_tried_again_by_the_copy_of_the_end() {
    let d = set_up(Vec::new()).await;
    let wt = worktree(&d);
    let (dir, mut snap) = copies_of(&wt.repo, "d1345fix-retry-end").await;
    let (_, _, head) = engine_committed_under_listed_folders(&d).await;
    let blocked = wt.repo.join("node_modules/vendored/lib.js");
    std::fs::remove_file(&blocked).unwrap();
    std::fs::create_dir_all(&blocked).unwrap();
    std::fs::write(blocked.join("index.js"), "in the way\n").unwrap();
    write(&wt.repo, "notes.txt", "work after the commit\n");
    let first = snap.snapshot().await.unwrap().expect("the tree changed");
    let (copied, _) = files_of_copy(&dir, &first.bundle, "first");
    assert!(
        !copied.contains(&"node_modules/vendored/lib.js".to_string()),
        "TRIGGER ABSENT: the step did not fail: {copied:?}"
    );
    std::fs::remove_dir_all(&blocked).unwrap();
    write(
        &wt.repo,
        "node_modules/vendored/lib.js",
        "committed by the engine\n",
    );
    let end = snap.final_copy_whole(&head).await.unwrap();
    let (copied, _) = files_of_copy(&dir, &end.bundle, "end");
    for rel in KEPT {
        assert!(
            copied.contains(&rel.to_string()),
            "TRIGGER PRESENT: the copy of the end lacks {rel}, which its head tracks: {copied:?}"
        );
    }
}

/// A failed step is said once in the worker's log: a run whose step fails says so once, in the style of the other copy lines, however
/// many looks try the step again.
#[tokio::test(flavor = "multi_thread")]
async fn d1345fix_a_failed_step_is_logged_once() {
    // The engine edits files and stays silent for two seconds, and the timer looks every 200 ms: the looks and the copy of the end
    // meet the step.
    let d = Direct::start(Opts {
        engine_env: vec![
            ("WRAP_LISTED_STEP_FAILS", "1".into()),
            ("FAKE_ACP_SILENCE_S", "2".into()),
        ],
        edit_cfg: Some(Box::new(|c| {
            c.direct.snapshot_interval = Some(std::time::Duration::from_millis(200));
        })),
        ..Opts::default()
    })
    .await;
    d.invoke().await;
    d.wait_healthy().await;
    assert!(
        d.agent_data().join("home/listed-step-fails-seen").exists(),
        "TRIGGER ABSENT: the engine did not commit under a listed folder"
    );
    let log = d.log.lines();
    let said: Vec<&String> = log
        .iter()
        .filter(|l| l.starts_with(LISTED_STEP_FAILED))
        .collect();
    assert_eq!(
        said.len(),
        1,
        "TRIGGER PRESENT: the failed step is not said once in the worker's log: {log:?}"
    );
    assert!(said[0].contains("update-index"), "{said:?}");
    let copies = log
        .iter()
        .filter(|l| l.contains("direct turn copy look n="))
        .count();
    assert!(
        copies >= 2,
        "TRIGGER ABSENT: fewer than two copies met the step: {log:?}"
    );
}

/// The start of the line the worker logs when the step that puts in what a head tracks under a listed folder failed.
const LISTED_STEP_FAILED: &str = "direct turn copy of the tracked files under a listed folder failed, tried again at the next copy: ";

/// A committed file under a listed folder stays with a split index: `git update-index --split-index` keeps most entries in
/// `.git/sharedindex.<hash>`, so the folder's name need not be in `.git/index` at all, and the copies ask git all the same.
#[tokio::test(flavor = "multi_thread")]
async fn d1345fix_a_committed_file_under_a_listed_folder_stays_with_a_split_index() {
    let d = set_up(Vec::new()).await;
    let wt = worktree(&d);
    let (dir, mut snap) = copies_of(&wt.repo, "d1345fix-split").await;
    write(
        &wt.repo,
        "node_modules/vendored/lib.js",
        "committed by the engine\n",
    );
    git(&wt.repo, &["add", "-f", "node_modules/vendored/lib.js"]);
    git(&wt.repo, &["commit", "-q", "-m", "Vendor a package"]);
    // Every entry the index holds now goes to the shared index; `.git/index` keeps only what changes after this.
    git(&wt.repo, &["update-index", "--split-index"]);
    let index = std::fs::read(wt.repo.join(".git/index")).unwrap();
    assert!(
        !index.windows(13).any(|w| w == b"node_modules/"),
        "TRIGGER ABSENT: the split index holds the folder's name in .git/index"
    );
    write(&wt.repo, "notes.txt", "work after the commit\n");
    let made = snap.snapshot().await.unwrap().expect("the tree changed");
    let (copied, _) = files_of_copy(&dir, &made.bundle, "copy");
    assert!(
        copied.contains(&"node_modules/vendored/lib.js".to_string()),
        "TRIGGER PRESENT: with a split index the copy lacks a file the engine's commit tracks: {copied:?}"
    );
}

/// A staged file under a listed folder is in every copy: a file the engine staged there with `git add -f` and has not committed is in
/// the end commit, because the engine's index tracks it, so it is in every copy too: beside another edit, on its own, and in the copy
/// of the end of the tree when the session has no head to give it.
#[tokio::test(flavor = "multi_thread")]
async fn d1345fix_a_file_staged_under_a_listed_folder_is_in_every_copy() {
    let d = set_up(Vec::new()).await;
    let wt = worktree(&d);
    let (dir, mut snap) = copies_of(&wt.repo, "d1345fix-staged").await;
    let staged = "node_modules/vendored/staged.js";
    write(&wt.repo, staged, "staged by the engine\n");
    git(&wt.repo, &["add", "-f", staged]);
    write(&wt.repo, "notes.txt", "work beside the staged file\n");
    let first = snap.snapshot().await.unwrap().expect("the tree changed");
    let (copied, _) = files_of_copy(&dir, &first.bundle, "first");
    assert!(
        copied.contains(&staged.to_string()),
        "TRIGGER PRESENT: the copy lacks a file the engine staged with git add -f: {copied:?}"
    );
    // A second staged file and nothing else: the look still makes a copy that holds it.
    let alone = "build/out/staged.txt";
    write(&wt.repo, alone, "staged on its own\n");
    git(&wt.repo, &["add", "-f", alone]);
    let second = snap.snapshot().await.unwrap().expect(
        "TRIGGER PRESENT: a look after a file was staged under a listed folder made no copy",
    );
    let (copied, _) = files_of_copy(&dir, &second.bundle, "second");
    for rel in [staged, alone] {
        assert!(copied.contains(&rel.to_string()), "{rel}: {copied:?}");
    }
    // The copy of the end of the tree with no head, as after an end commit that failed.
    let third = "target/staged.txt";
    write(&wt.repo, third, "staged last\n");
    git(&wt.repo, &["add", "-f", third]);
    let end = snap.final_copy(None).await.unwrap();
    let (copied, _) = files_of_copy(&dir, &end.bundle, "end");
    for rel in [staged, alone, third] {
        assert!(
            copied.contains(&rel.to_string()),
            "TRIGGER PRESENT: the copy of the end lacks {rel}, which the engine staged: {copied:?}"
        );
    }
    // Untracked output beside them stays out.
    assert!(
        !copied.contains(&"node_modules/left-pad/index.js".to_string()),
        "{copied:?}"
    );
}

/// The reading of the index: the walk of an index git wrote reads its extensions as git wrote them. An index of
/// version 2 or 3 without a split has no `link`, also when a path holds those bytes, so a look on it asks no git for a folder it does
/// not name; the same index split has one, so a look asks. Bytes that are no such index are read as a split index: a look asks.
#[test]
fn d1345fix_the_link_extension_is_read_from_the_extensions_of_an_index_git_wrote() {
    use agentd::direct::snapshot::index_may_name_for_tests as ask;
    let dir = scratch("d1345fix-link");
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    for (n, rel) in [
        "a",
        "bb",
        "src/symlink.rs",
        "docs/linked/notes.md",
        "x234567",
    ]
    .iter()
    .enumerate()
    {
        write(&repo, rel, &format!("{n}\n"));
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "files"]);
    let index = repo.join(".git/index");
    for version in ["2", "3"] {
        git(&repo, &["update-index", "--index-version", version]);
        let bytes = std::fs::read(&index).unwrap();
        assert_eq!(
            ask(&bytes, b"node_modules/"),
            (false, false),
            "version {version}: no split, no folder"
        );
    }
    // An entry with the extended flags of version 3 (`--intent-to-add`).
    write(&repo, "intent.txt", "later\n");
    git(&repo, &["add", "-N", "intent.txt"]);
    let bytes = std::fs::read(&index).unwrap();
    assert_eq!(
        bytes[4..8],
        3u32.to_be_bytes(),
        "git wrote version 3 for the flag"
    );
    assert_eq!(ask(&bytes, b"node_modules/"), (false, false));
    git(&repo, &["update-index", "--split-index"]);
    let bytes = std::fs::read(&index).unwrap();
    assert_eq!(
        ask(&bytes, b"node_modules/"),
        (true, true),
        "TRIGGER PRESENT: a split index is not read as one"
    );
    git(&repo, &["update-index", "--no-split-index"]);
    let bytes = std::fs::read(&index).unwrap();
    assert_eq!(ask(&bytes, b"node_modules/"), (false, false));
    assert_eq!(
        ask(&bytes[..bytes.len() - 30], b"x/"),
        (true, true),
        "an index cut short"
    );
    assert_eq!(ask(b"DIRC", b"x/"), (true, true), "a header alone");
    assert_eq!(
        ask(b"not an index at all, but long enough to read", b"x/"),
        (true, true)
    );
}

/// A failed step in the read of a stopped session's storage is said in the worker's log too, once, and the copy is still made.
#[tokio::test(flavor = "multi_thread")]
async fn d1345fix_a_failed_step_in_a_read_back_is_logged() {
    use crate::b854_support::{ATTEMPT, machine_app, stopped_session};
    let s = stopped_session().await;
    let wt = s.d.worktree();
    let mut exclude = std::fs::read_to_string(wt.join(".git/info/exclude")).unwrap_or_default();
    if !exclude.lines().any(|l| l == "node_modules/") {
        exclude.push_str("node_modules/\n");
        std::fs::write(wt.join(".git/info/exclude"), exclude).unwrap();
    }
    write(
        &wt,
        "node_modules/vendored/lib.js",
        "committed by the engine\n",
    );
    git(&wt, &["add", "-f", "node_modules/vendored/lib.js"]);
    git(&wt, &["commit", "-q", "-m", "Vendor a package"]);
    // A folder where the index tracks a file: `git update-index` refuses the path, so the step fails.
    let blocked = wt.join("node_modules/vendored/lib.js");
    std::fs::remove_file(&blocked).unwrap();
    std::fs::create_dir_all(&blocked).unwrap();
    std::fs::write(blocked.join("index.js"), "in the way\n").unwrap();
    let (app, log) = machine_app(&s, "d1345fix-read-back");
    let later = agentd::direct::snapshot::GiveUp::at(Some(
        tokio::time::Instant::now() + std::time::Duration::from_secs(300),
    ));
    let answer = agentd::direct::recover::handle_until(&app, &s.request(ATTEMPT), &later).await;
    let said = log.lines();
    let lines: Vec<&String> = said
        .iter()
        .filter(|l| l.contains("the tracked files under a listed folder were not put in the copy"))
        .collect();
    assert_eq!(
        lines.len(),
        1,
        "TRIGGER PRESENT: the read back does not say that the step failed: {said:?}"
    );
    assert!(lines[0].contains("update-index"), "{lines:?}");
    assert!(
        answer.recovered,
        "the copy is still made: {answer:?}\n{said:?}"
    );
}
