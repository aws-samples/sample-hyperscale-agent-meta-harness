//! Issue 1456, the review of the `.hamignore` change: the end commit must stay quick whatever the size of the scratch a stopped suite left.
//!
//! Three rulings of the lead are pinned here. The match listing of `.hamignore` reads no folder that `.git/info/exclude` hides: a wholly
//! ignored folder comes back as one `dir/` entry. The files `.hamignore` matched are taken out of the index in time that grows with
//! their number, not with its square. The line that says the files left out are committed after all names them by folder and is cut at
//! the length rule of the issue 1148 record, with the count of the rest. The scratch names are neutral stand-ins.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::b860_support;
#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::records::Records;
use agentd::direct::{Hamignore, hamignore_at_start, put_back_names};
use agentd::leave_out::{CommitIgnore, Ignored, IndexEntry, Scan, Scanned};
use agentd::workspace::{
    TurnAuthor, Worktree, commit_turn_as_ignoring, exclude_generated, exclude_install_output,
    hamignore_listing, index_less, prepare_local,
};
use b860_support::thread_cpu;
use common::{git, python_calc, scratch};
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::MAX_OBSERVATION_CHARS;
use harness_protocol::direct::s3 as keys;
use harness_protocol::runtime::TurnOutcome;
use rustix::fs::inotify;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const AUTHOR: TurnAuthor<'static> = TurnAuthor {
    role: "direct",
    agent: "direct",
    task: None,
};

/// The allow-list of the tests: every root entry is matched, except `src/` and `tests/`.
const ALLOW_LIST: &str = "/*\n!/src/\n!/tests/\n";
/// The deny pattern of the tests: the scratch folders at the root.
const DENY: &str = "/suite-scratch-*/\n";

/// The files a stand-in suite leaves at the root when its clean-up never runs, in git's order.
const SCRATCH: [&str; 3] = [
    "suite-scratch-0001/cache/data.bin",
    "suite-scratch-0001/run.log",
    "suite-scratch-0002/run.log",
];

fn write(repo: &Path, path: &str, text: &str) {
    let p = repo.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// A checkout of the python-calc repository with the entries agentd writes into `.git/info/exclude` for every run (`target/`,
/// `node_modules/` and the others), and agentd's data directory.
async fn checkout(label: &str) -> (Worktree, PathBuf) {
    let d = scratch(label);
    let src = python_calc(&d);
    let wt = prepare_local(&d.join("ws"), "run-hamignore-fix", "a1", &src)
        .await
        .unwrap();
    exclude_generated(&wt).unwrap();
    exclude_install_output(&wt).await.unwrap();
    (wt, d.join("agent-data"))
}

fn ignore<'a>(patterns: &'a str, data: &'a Path, records: &'a Records) -> CommitIgnore<'a> {
    CommitIgnore {
        patterns: patterns.as_bytes(),
        scratch: data,
        records,
    }
}

fn in_head(repo: &Path, path: &str) -> bool {
    !git(repo, &["ls-tree", "-r", "--name-only", "HEAD", "--", path]).is_empty()
}

/// An inotify object that reports each open of the folders `dirs` and of the files in them.
fn watch_opens(dirs: &[PathBuf]) -> OwnedFd {
    let fd = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).unwrap();
    for d in dirs {
        inotify::add_watch(&fd, d.as_path(), inotify::WatchFlags::OPEN).unwrap();
    }
    fd
}

/// How many opens the inotify object `fd` reported since the last call (an overflow of its queue counts as one).
fn opens(fd: &OwnedFd) -> usize {
    let mut buf = [MaybeUninit::uninit(); 8192];
    let mut reader = inotify::Reader::new(fd, &mut buf);
    let mut n = 0;
    loop {
        match reader.next() {
            Ok(_) => n += 1,
            Err(rustix::io::Errno::WOULDBLOCK) => return n,
            Err(e) => panic!("the inotify object could not be read: {e}"),
        }
    }
}

/// Ruling 1, test repository: the build output a Rust run leaves (`target/`, 200 folders of 50 files) and an install (`node_modules/`,
/// 20 folders of 50 files), both hidden by `.git/info/exclude`, beside the scratch of a stopped suite and one new file of the engine.
/// Returns the folders of the build output and the install, which the end commit must never read.
fn the_build_output_and_the_scratch(repo: &Path) -> Vec<PathBuf> {
    let mut watched = Vec::new();
    for d in 0..200 {
        let dir = format!("target/debug/deps/unit-{d:04}");
        for f in 0..50 {
            write(repo, &format!("{dir}/part-{f:02}.o"), "");
        }
        watched.push(repo.join(dir));
    }
    for d in 0..20 {
        let dir = format!("node_modules/pkg-{d:02}");
        for f in 0..50 {
            write(repo, &format!("{dir}/file-{f:02}.js"), "");
        }
        watched.push(repo.join(dir));
    }
    for d in [
        "target",
        "target/debug",
        "target/debug/deps",
        "node_modules",
    ] {
        watched.push(repo.join(d));
    }
    for f in SCRATCH {
        write(repo, f, "scratch\n");
    }
    write(repo, "src/new.py", "def new():\n    return 1\n");
    watched
}

/// Ruling 1: with an allow-list, every root entry `.hamignore` does not allow is matched, `target/` and `node_modules/` too, which
/// `.git/info/exclude` hides. git lists such a folder once and never reads it, so the end commit reads no folder of the build output
/// however many files it holds, and it leaves out the same files as before. The listing names nothing under `target/`. The test prints
/// the time of the end commit on this repository (crates/agentd/AGENTS.md states it).
#[tokio::test]
async fn i1456fix_an_allow_list_never_reads_the_folders_git_info_exclude_hides() {
    let (wt, data) = checkout("i1456fix-target").await;
    let watched = the_build_output_and_the_scratch(&wt.repo);
    let fd = watch_opens(&watched);
    // The watch sees an open, so the count below is not vacuous.
    let _ = std::fs::read_dir(wt.repo.join("target/debug/deps/unit-0000")).unwrap();
    assert!(opens(&fd) >= 1, "the inotify watch saw no open of a folder");
    let listing = hamignore_listing(&wt.repo, ALLOW_LIST.as_bytes(), &data)
        .await
        .unwrap();
    let listed: Vec<String> = listing
        .split(|b| *b == 0)
        .filter(|e| !e.is_empty())
        .map(|e| String::from_utf8_lossy(e).into_owned())
        .collect();
    let read_by_listing = opens(&fd);
    let under_target: Vec<&String> = listed
        .iter()
        .filter(|e| e.starts_with("target/") && e.as_str() != "target/")
        .collect();
    let records = Records::Default;
    let started = Instant::now();
    let (_, _, ignored) = commit_turn_as_ignoring(
        &wt,
        1,
        &AUTHOR,
        None,
        Some(&ignore(ALLOW_LIST, &data, &records)),
    )
    .await
    .unwrap();
    let took = started.elapsed();
    let read_by_commit = opens(&fd);
    println!(
        "I1456FIX-END-COMMIT: 11,000 files under target/ and node_modules/ (hidden by .git/info/exclude), the allow-list .hamignore: the end commit took {} ms; the listing printed {} entries, {} of them under target/; git opened {read_by_listing} (listing) and {read_by_commit} (end commit) of their folders",
        took.as_millis(),
        listed.len(),
        under_target.len()
    );
    assert_eq!(
        ignored,
        Ignored::LeftOut {
            files: SCRATCH.iter().map(|f| (*f).to_string()).collect(),
            entries: vec![
                "suite-scratch-0001/".to_string(),
                "suite-scratch-0002/".to_string(),
            ],
        },
        "the same files are left out as before"
    );
    assert!(
        in_head(&wt.repo, "src/new.py"),
        "the allowed file is committed"
    );
    assert!(
        !in_head(&wt.repo, "target"),
        "the build output is not committed"
    );
    assert_eq!(
        under_target.len(),
        0,
        "the listing names files under target/ one by one: {:?}",
        &under_target[..under_target.len().min(3)]
    );
    assert!(
        listed.iter().any(|e| e == "target/"),
        "the listing names the folder once ({} entries)",
        listed.len()
    );
    assert_eq!(
        (read_by_listing, read_by_commit),
        (0, 0),
        "git read the folders that .git/info/exclude hides (opens under target/ and node_modules/ by the listing, by the end commit)"
    );
}

/// Ruling 2: how many matched files the take-out test removes from the index, beside the engine's own entries.
const MATCHED: usize = 20_000;
const KEPT: usize = 5_000;

/// Ruling 2: the bound of [`index_less`] for [`MATCHED`] names in an index of `MATCHED + KEPT` entries, on the processor clock of the
/// test's own thread (so other tests of a run cannot use it up). Measured on the session's machine in a debug build: the list of names
/// before the fix took 2.5 s, the set 24 ms; the bound is ten times the set and a tenth of the list.
const INDEX_LESS_BOUND: Duration = Duration::from_millis(250);

fn entry(path: &str) -> IndexEntry {
    IndexEntry {
        mode: "100644".to_string(),
        object: "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391".to_string(),
        stage: "0".to_string(),
        path: path.as_bytes().to_vec(),
    }
}

/// Ruling 2: the index the take-out expects is built with a set of the names, so 20,000 matched files cost time in their number, not
/// in its square; and on a small case it equals what the filter over the list of names gave.
#[test]
fn i1456fix_twenty_thousand_matched_files_leave_the_index_within_the_bound() {
    let names: Vec<Vec<u8>> = (0..MATCHED)
        .map(|i| format!("suite-scratch-{:04}/run-{i:05}.log", i / 100).into_bytes())
        .collect();
    let mut staged: Vec<IndexEntry> = (0..KEPT)
        .map(|i| entry(&format!("src/module_{i:04}.py")))
        .chain(names.iter().map(|n| entry(std::str::from_utf8(n).unwrap())))
        .collect();
    staged.sort();
    let started = thread_cpu();
    let left = index_less(staged.clone(), &names);
    let took = thread_cpu() - started;
    println!(
        "I1456FIX-INDEX-LESS: {MATCHED} matched names out of an index of {} entries: {} ms on the clock of the test's thread (bound {} ms)",
        staged.len(),
        took.as_millis(),
        INDEX_LESS_BOUND.as_millis()
    );
    assert_eq!(left.len(), KEPT, "exactly the matched entries are gone");
    assert!(
        left.iter().all(|e| e.path.starts_with(b"src/")),
        "the engine's entries stay"
    );
    assert!(
        took < INDEX_LESS_BOUND,
        "the index less {MATCHED} matched names took {took:?} of the thread's processor time, over {INDEX_LESS_BOUND:?}"
    );
    // A small case: the result is the old one, in the index's order, a repeated name and a name the index lacks included.
    let small: Vec<IndexEntry> = ["a.txt", "b/c.log", "b/d.py", "e.log", "f"]
        .iter()
        .map(|p| entry(p))
        .collect();
    let gone: Vec<Vec<u8>> = ["b/c.log", "e.log", "e.log", "missing.log"]
        .iter()
        .map(|n| n.as_bytes().to_vec())
        .collect();
    let old: Vec<IndexEntry> = small
        .iter()
        .filter(|e| !gone.contains(&e.path))
        .cloned()
        .collect();
    assert_eq!(index_less(small, &gone), old);
}

/// Ruling 2, end to end: an end commit that leaves out 20,000 untracked files `.hamignore` matched leaves exactly them out of the index and
/// commits the rest. It prints how long the whole commit took (most of it in `git rm --cached` of git itself).
#[tokio::test]
async fn i1456fix_an_end_commit_leaves_twenty_thousand_matched_files_out() {
    let (wt, data) = checkout("i1456fix-twenty-thousand").await;
    for d in 0..MATCHED / 100 {
        let dir = wt.repo.join(format!("suite-scratch-{d:04}"));
        std::fs::create_dir_all(&dir).unwrap();
        for f in 0..100 {
            std::fs::write(dir.join(format!("run-{f:03}.log")), "").unwrap();
        }
    }
    write(&wt.repo, "src/new.py", "def new():\n    return 1\n");
    let records = Records::Default;
    let started = Instant::now();
    let (_, _, ignored) = commit_turn_as_ignoring(
        &wt,
        1,
        &AUTHOR,
        None,
        Some(&ignore("/suite-scratch-*/\n", &data, &records)),
    )
    .await
    .unwrap();
    println!(
        "I1456FIX-TWENTY-THOUSAND: the end commit that left out {MATCHED} matched files took {} ms",
        started.elapsed().as_millis()
    );
    let Ignored::LeftOut { files, entries } = &ignored else {
        panic!("the files were not left out: {ignored:?}");
    };
    assert_eq!(files.len(), MATCHED);
    assert_eq!(entries.len(), MATCHED / 100, "one entry per folder");
    assert!(in_head(&wt.repo, "src/new.py"));
    assert!(
        git(&wt.repo, &["ls-files", "--", "suite-scratch-0000"]).is_empty(),
        "no matched file is in the index"
    );
}

/// Ruling 3: the most characters of names the line of the files committed after all gives, the length rule of the issue 1148 record
/// (`MAX_OBSERVATION_CHARS`, 300), before the count of the rest.
const NAMES_ROOM: usize = MAX_OBSERVATION_CHARS;

/// Ruling 3: `n` scratch folders of `per` files each, as git orders them, and the entries of the `.hamignore` line (one per folder).
fn many(n: usize, per: usize) -> (Vec<String>, Vec<String>) {
    let files = (0..n)
        .flat_map(|d| (0..per).map(move |f| format!("suite-scratch-{d:04}/run-{f:03}.log")))
        .collect();
    let entries = (0..n).map(|d| format!("suite-scratch-{d:04}/")).collect();
    (files, entries)
}

/// Ruling 3: with many files the line names them by folder, the same entries as the `.hamignore` line, cut at the length rule of the
/// issue 1148 record with the count of the rest; a short list is named file by file as before.
#[test]
fn i1456fix_the_committed_after_all_line_names_many_files_by_folder_and_is_cut() {
    // The case of the issue in size: 13,700 files in 137 folders.
    let (files, entries) = many(137, 100);
    let names = put_back_names(&files, &entries);
    println!(
        "I1456FIX-PUT-BACK: {} characters: {names}",
        names.chars().count()
    );
    let (shown, rest) = names
        .rsplit_once(" and ")
        .expect("the names end with the count of the rest");
    assert!(
        shown.chars().count() <= NAMES_ROOM,
        "the names take {} characters, over {NAMES_ROOM}",
        shown.chars().count()
    );
    let named: Vec<&str> = shown.split(", ").collect();
    assert!(
        named.iter().all(|e| e.ends_with('/')),
        "named by folder: {named:?}"
    );
    assert_eq!(
        named,
        entries[..named.len()].to_vec(),
        "the entries in order"
    );
    assert_eq!(
        rest,
        format!("{} more entries", entries.len() - named.len())
    );
    // Every entry fits and none is cut: no count.
    let (files, entries) = many(3, 100);
    assert_eq!(
        put_back_names(&files, &entries),
        "suite-scratch-0000/, suite-scratch-0001/, suite-scratch-0002/"
    );
    // A short list is named file by file, as the line always did.
    let (files, entries) = many(1, 3);
    assert_eq!(
        put_back_names(&files, &entries),
        "suite-scratch-0000/run-000.log, suite-scratch-0000/run-001.log, suite-scratch-0000/run-002.log"
    );
    // Flagged files beside the matched ones: each flagged file is one entry after the folders, in the same cut.
    let mut files: Vec<String> = many(50, 10).0;
    files.push("records/sessions/session-0001.json".to_string());
    files.sort();
    let names = put_back_names(&files, &many(50, 10).1);
    assert!(
        names.starts_with("records/sessions/session-0001.json, suite-scratch-0000/"),
        "{names}"
    );
    assert!(names.ends_with(" more entries"), "{names}");
    // One name longer than the rule alone is cut too.
    let long = format!("suite-scratch-0000/{}.log", "x".repeat(400));
    let names = put_back_names(std::slice::from_ref(&long), &[]);
    assert!(
        names.chars().count() <= NAMES_ROOM + 20,
        "{} characters",
        names.chars().count()
    );
    assert!(names.ends_with("..."), "{names}");
}

/// Ruling 3, a whole session: 400 untracked files in 40 scratch folders matched `.hamignore`, and the copy of the end is not saved, so
/// they are committed after all. The line names folders, stays short and counts the rest.
#[tokio::test(flavor = "multi_thread")]
async fn i1456fix_a_session_whose_copy_fails_writes_a_short_committed_after_all_line() {
    let steps = scratch("i1456fix-put-back").join("engine-steps");
    std::fs::write(&steps, "6\n").unwrap();
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
        timeout_s: 600,
        snapshot_every_s: Some(0),
        edit_cfg: Some(Box::new(|c: &mut agentd::config::Config| {
            c.direct.gitleaks_bin = None;
            c.direct.upload_retry_pause = Duration::from_millis(100);
        })),
        repo_files: vec![(".hamignore", "/suite-scratch-*/\n")],
        ..Opts::default()
    })
    .await;
    d.aws.fail_puts("snapshot.bundle", 4);
    let gate = async {
        let until = Instant::now() + Duration::from_secs(60);
        let engine_wrote = |d: &Direct| {
            let log = d.fake_engine_log();
            ["src/calc.py", "tests/test_calc.py"]
                .iter()
                .all(|f| log.lines().any(|l| l.ends_with(&format!("/{f} written"))))
        };
        while !engine_wrote(&d) {
            assert!(Instant::now() < until, "the engine did not write its files");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let repo = d.worktree();
        for dir in 0..40 {
            for f in 0..10 {
                write(
                    &repo,
                    &format!("suite-scratch-{dir:04}/run-{f:03}.log"),
                    "scratch\n",
                );
            }
        }
        std::fs::write(&steps, "1000000\n").unwrap();
    };
    let ((_, resp), ()) = tokio::join!(d.invoke(), gate);
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert!(d.aws.put_attempts(&keys::snapshot_bundle_key(RUN)) >= 4);
    let line = d
        .log
        .lines()
        .into_iter()
        .find(|l| l.starts_with("direct turn commit left out undone: "))
        .expect("the committed-after-all line");
    println!(
        "I1456FIX-PUT-BACK-LINE: {} characters: {line}",
        line.chars().count()
    );
    let names = line
        .split_once(" are committed after all: ")
        .expect("the line's words")
        .1;
    assert!(
        line.starts_with("direct turn commit left out undone: the copy of the end was not saved, so 400 files left out (400 matched .hamignore) are committed after all: suite-scratch-0000/, suite-scratch-0001/"),
        "{line}"
    );
    let (shown, rest) = names.rsplit_once(" and ").expect("the count of the rest");
    assert!(shown.chars().count() <= NAMES_ROOM, "{line}");
    assert_eq!(
        rest,
        format!("{} more entries", 40 - shown.split(", ").count()),
        "{line}"
    );
}

// ---- coverage of the error branches (the lead's coverage finding; tests of code that already exists, so no red run) ---------------------

/// The scanner of the build host (`GITLEAKS_BIN`, else `gitleaks` on `PATH`): the pinned gitleaks of `tools.lock`.
fn gitleaks() -> PathBuf {
    if let Some(p) = std::env::var_os("GITLEAKS_BIN") {
        return PathBuf::from(p);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|d| d.join("gitleaks"))
        .find(|p| p.is_file())
        .expect("gitleaks on PATH or GITLEAKS_BIN: the pinned scanner of tools.lock")
}

fn scan(data: &Path) -> Scan {
    Scan {
        gitleaks: gitleaks(),
        scratch: data.to_path_buf(),
        limit: Duration::from_secs(300),
    }
}

/// A session record with a 64-hex digest under a key-like name, made at run time from `seed`: a file the secret scan flags.
fn session_record(seed: &str) -> String {
    let digest: String = Sha256::digest(seed.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{{\n  \"session\": \"s1\",\n  \"record_key\": \"{digest}\"\n}}\n")
}

/// The session record of issue 1148, outside the deny pattern.
const SESSION: &str = "records/sessions/session-0001.json";

fn write_scratch(repo: &Path) {
    for f in SCRATCH {
        write(repo, f, "scratch\n");
    }
}

/// A thread that appends to `path` until it is stopped: a file that changes between `add -A` and `rm --cached`, so git refuses to take it
/// out of the index (its staged content differs from both the file and the head) and the take-out stages everything again.
struct Grows {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Grows {
    fn start(path: PathBuf) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                let mut f = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&path)
                    .unwrap();
                f.write_all(b"x\n").unwrap();
                drop(f);
                std::thread::sleep(Duration::from_micros(200));
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }

    fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}

/// A base whose tree holds `.hamignore` as a submodule's commit, a missing blob or nothing readable: each is not applied, with its sentence.
#[tokio::test]
async fn i1456fix_a_hamignore_base_that_cannot_be_applied_says_why() {
    let (wt, _) = checkout("i1456fix-base-cases").await;
    let repo = &wt.repo;
    // A submodule's commit at the path.
    git(
        repo,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            "160000,1234567890123456789012345678901234567890,.hamignore",
        ],
    );
    git(repo, &["commit", "-q", "-m", ".hamignore as a submodule"]);
    let submodule = git(repo, &["rev-parse", "HEAD"]);
    assert_eq!(
        hamignore_at_start(&wt, &submodule).await,
        Hamignore::NotApplied(
            "the base commit holds .hamignore as a submodule's commit, not as a file".to_string()
        )
    );
    // A name that names no commit.
    match hamignore_at_start(&wt, "no-such-base-commit").await {
        Hamignore::NotApplied(why) => assert!(
            why.starts_with("the base commit could not be read: "),
            "{why}"
        ),
        other => panic!("{other:?}"),
    }
    // A regular file whose blob the repository does not hold.
    let mut entry = b"100644 .hamignore\0".to_vec();
    entry.extend((0..20u8).map(|i| i.wrapping_mul(13).wrapping_add(1)));
    let mut child = std::process::Command::new("git")
        .args(["hash-object", "-t", "tree", "--literally", "-w", "--stdin"])
        .current_dir(repo)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&entry).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "git made the tree");
    let tree = String::from_utf8(out.stdout).unwrap().trim().to_string();
    let missing = git(
        repo,
        &["commit-tree", &tree, "-m", "a blob that is missing"],
    );
    match hamignore_at_start(&wt, &missing).await {
        Hamignore::NotApplied(why) => assert!(
            why.starts_with("the file could not be read from the base commit: "),
            "{why}"
        ),
        other => panic!("{other:?}"),
    }
}

/// The untracked files cannot be listed (`.git/info/exclude` is a folder, which git refuses): the end commit is an error and commits
/// nothing.
#[tokio::test]
async fn i1456fix_an_untracked_listing_that_fails_commits_nothing() {
    let (wt, data) = checkout("i1456fix-no-listing").await;
    write_scratch(&wt.repo);
    let before = git(&wt.repo, &["rev-parse", "HEAD"]);
    std::fs::remove_file(wt.repo.join(".git/info/exclude")).unwrap();
    std::fs::create_dir(wt.repo.join(".git/info/exclude")).unwrap();
    let records = Records::Default;
    let committed =
        commit_turn_as_ignoring(&wt, 1, &AUTHOR, None, Some(&ignore(DENY, &data, &records))).await;
    assert!(committed.is_err(), "{committed:?}");
    std::fs::remove_dir(wt.repo.join(".git/info/exclude")).unwrap();
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD"]), before);
}

/// agentd's data directory has a name that is no UTF-8 text: the patterns are not applied and the commit holds every file.
#[tokio::test]
async fn i1456fix_a_data_directory_whose_name_is_not_utf8_applies_nothing() {
    let (wt, data) = checkout("i1456fix-not-utf8").await;
    let data = data.with_file_name(std::ffi::OsStr::from_bytes(b"agent-data-\xff"));
    write_scratch(&wt.repo);
    let records = Records::Default;
    let (_, _, ignored) =
        commit_turn_as_ignoring(&wt, 1, &AUTHOR, None, Some(&ignore(DENY, &data, &records)))
            .await
            .unwrap();
    assert_eq!(
        ignored,
        Ignored::NotApplied("agentd's data directory has a name that is not UTF-8".to_string())
    );
    for f in SCRATCH {
        assert!(in_head(&wt.repo, f), "{f} is committed");
    }
}

/// The list of names cannot be written (a folder holds its place in agentd's data directory): the matched files stay in the commit, and
/// a flagged file too.
#[tokio::test]
async fn i1456fix_a_list_of_names_that_cannot_be_written_leaves_nothing_out() {
    let (wt, data) = checkout("i1456fix-no-list").await;
    std::fs::create_dir_all(data.join("left-out.list")).unwrap();
    write_scratch(&wt.repo);
    let records = Records::Default;
    let (_, _, ignored) =
        commit_turn_as_ignoring(&wt, 1, &AUTHOR, None, Some(&ignore(DENY, &data, &records)))
            .await
            .unwrap();
    match &ignored {
        Ignored::NotApplied(why) => {
            assert!(why.starts_with("the list of files to leave out: "), "{why}")
        }
        other => panic!("{other:?}"),
    }
    for f in SCRATCH {
        assert!(in_head(&wt.repo, f), "{f} is committed");
    }
    // The secret scan's own take-out meets the same folder: the flagged file stays in the commit.
    let (wt, data) = checkout("i1456fix-no-list-scan").await;
    std::fs::create_dir_all(data.join("left-out.list")).unwrap();
    write(&wt.repo, SESSION, &session_record("i1456fix-no-list"));
    let (_, found, _) = commit_turn_as_ignoring(&wt, 1, &AUTHOR, Some(&scan(&data)), None)
        .await
        .unwrap();
    match &found {
        Scanned::NotRun(why) => {
            assert!(why.starts_with("the list of files to leave out: "), "{why}")
        }
        other => panic!("{other:?}"),
    }
    assert!(in_head(&wt.repo, SESSION));
}

/// A matched file that changes while it is taken out of the index: git refuses, everything is staged again and the commit holds every
/// file.
#[tokio::test]
async fn i1456fix_a_matched_file_that_changes_during_the_take_out_is_committed() {
    let (wt, data) = checkout("i1456fix-grows").await;
    write_scratch(&wt.repo);
    let grows = Grows::start(wt.repo.join(SCRATCH[1]));
    let records = Records::Default;
    let committed =
        commit_turn_as_ignoring(&wt, 1, &AUTHOR, None, Some(&ignore(DENY, &data, &records))).await;
    grows.stop();
    let (_, _, ignored) = committed.unwrap();
    match &ignored {
        Ignored::NotApplied(why) => assert!(
            why.starts_with("the index did not lose exactly the files to leave out, so every file was staged again"),
            "{why}"
        ),
        other => panic!("{other:?}"),
    }
    for f in SCRATCH {
        assert!(in_head(&wt.repo, f), "{f} is committed");
    }
}

/// The flagged file changes while the scan takes it out of the index: the scan's `add -A` stages the matched files again too, so the commit
/// holds every file and `.hamignore` says it was not applied.
#[tokio::test]
async fn i1456fix_a_failed_index_check_of_the_scan_stages_the_matched_files_again() {
    let (wt, data) = checkout("i1456fix-scan-grows").await;
    write_scratch(&wt.repo);
    write(&wt.repo, SESSION, &session_record("i1456fix-scan-grows"));
    let grows = Grows::start(wt.repo.join(SESSION));
    let records = Records::Default;
    let committed = commit_turn_as_ignoring(
        &wt,
        1,
        &AUTHOR,
        Some(&scan(&data)),
        Some(&ignore(DENY, &data, &records)),
    )
    .await;
    grows.stop();
    let (_, found, ignored) = committed.unwrap();
    match &found {
        Scanned::NotRun(why) => assert!(
            why.starts_with("the index did not lose exactly the files to leave out, so every file was staged again"),
            "{why}"
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        ignored,
        Ignored::NotApplied(
            "the index check of the secret scan failed and every file was staged again".to_string()
        )
    );
    for f in SCRATCH.iter().chain([SESSION].iter()) {
        assert!(in_head(&wt.repo, f), "{f} is committed");
    }
}

/// An untracked name that is an embedded repository: `add -A` stages it as a submodule's commit, which the scan does not read, so the scan
/// has nothing to do.
#[tokio::test]
async fn i1456fix_an_embedded_repository_gives_the_scan_nothing_to_read() {
    let (wt, data) = checkout("i1456fix-embedded").await;
    let sub = wt.repo.join("vendored");
    std::fs::create_dir_all(&sub).unwrap();
    git(&sub, &["init", "-q"]);
    write(&sub, "lib.py", "x = 1\n");
    git(&sub, &["add", "lib.py"]);
    git(&sub, &["commit", "-q", "-m", "vendored"]);
    let (_, found, ignored) = commit_turn_as_ignoring(&wt, 1, &AUTHOR, Some(&scan(&data)), None)
        .await
        .unwrap();
    assert_eq!(found, Scanned::Nothing);
    assert_eq!(ignored, Ignored::Nothing);
    assert_eq!(
        git(&wt.repo, &["ls-tree", "HEAD", "--", "vendored"])
            .split_whitespace()
            .next(),
        Some("160000")
    );
}

/// A whole session (the real driver in process, the fake engine, a fake AWS): the engine writes its two files, and then the stand-in
/// suite (`scratch`) writes what it leaves. The base holds `.hamignore` with the deny pattern unless `base` says otherwise. Returns the
/// session and the delivered clone.
async fn session(
    label: &str,
    base: Vec<(&'static str, &'static str)>,
    scanner: bool,
    before: impl FnOnce(&mut Direct),
    scratch_of_the_suite: fn(&Path),
) -> (Direct, PathBuf) {
    let steps = scratch(label).join("engine-steps");
    std::fs::write(&steps, "6\n").unwrap();
    let mut d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
        timeout_s: 600,
        snapshot_every_s: Some(0),
        edit_cfg: Some(Box::new(move |c: &mut agentd::config::Config| {
            c.direct.gitleaks_bin = scanner.then(gitleaks);
            c.direct.upload_retry_pause = Duration::from_millis(100);
        })),
        repo_files: base,
        ..Opts::default()
    })
    .await;
    before(&mut d);
    let gate = async {
        let until = Instant::now() + Duration::from_secs(60);
        let engine_wrote = |d: &Direct| {
            let log = d.fake_engine_log();
            ["src/calc.py", "tests/test_calc.py"]
                .iter()
                .all(|f| log.lines().any(|l| l.ends_with(&format!("/{f} written"))))
        };
        while !engine_wrote(&d) {
            assert!(Instant::now() < until, "the engine did not write its files");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        scratch_of_the_suite(&d.worktree());
        std::fs::write(&steps, "1000000\n").unwrap();
    };
    let ((_, resp), ()) = tokio::join!(d.invoke(), gate);
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let bundle = d.bundle_file().expect("the bundle was uploaded");
    let clone = scratch(&format!("{label}-clone")).join("clone");
    git(
        clone.parent().unwrap(),
        &[
            "clone",
            "-q",
            "-b",
            &format!("harness/{RUN}/direct"),
            bundle.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    (d, clone)
}

fn line_of(d: &Direct, prefix: &str) -> Option<String> {
    d.log.lines().into_iter().find(|l| l.starts_with(prefix))
}

/// The base holds `.hamignore` as a submodule's commit: the session logs why it is not applied and delivers the scratch.
#[tokio::test(flavor = "multi_thread")]
async fn i1456fix_a_session_on_a_submodule_hamignore_logs_why_it_is_not_applied() {
    let (d, clone) = session(
        "i1456fix-submodule-run",
        Vec::new(),
        false,
        |d| {
            let repo = d.dir.join("python-calc");
            git(
                &repo,
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    "160000,1234567890123456789012345678901234567890,.hamignore",
                ],
            );
            git(&repo, &["commit", "-q", "-m", ".hamignore as a submodule"]);
            let bundle = d.dir.join("repo-submodule.bundle");
            git(
                &repo,
                &["bundle", "create", "-q", bundle.to_str().unwrap(), "--all"],
            );
            d.aws
                .put(&keys::repo_bundle_key(RUN), std::fs::read(&bundle).unwrap());
        },
        write_scratch,
    )
    .await;
    assert_eq!(
        line_of(&d, "direct turn commit .hamignore not applied: ").as_deref(),
        Some(
            "direct turn commit .hamignore not applied: the base commit holds .hamignore as a submodule's commit, not as a file"
        ),
        "{:?}",
        d.log.lines()
    );
    for f in SCRATCH {
        assert!(clone.join(f).is_file(), "{f} is delivered");
    }
    assert_eq!(d.summary().left_out, None);
}

/// The leave-out of a turn fails (the list of names cannot be written in agentd's data directory): the turn logs that `.hamignore` was
/// not applied, with the reason, and delivers every file.
#[tokio::test(flavor = "multi_thread")]
async fn i1456fix_a_turn_whose_leave_out_fails_logs_that_hamignore_was_not_applied() {
    let (d, clone) = session(
        "i1456fix-turn-not-applied",
        vec![(".hamignore", DENY)],
        false,
        |d| std::fs::create_dir_all(d.agent_data().join("left-out.list")).unwrap(),
        write_scratch,
    )
    .await;
    let line = line_of(&d, "direct turn commit .hamignore not applied: ");
    assert!(
        line.as_deref().is_some_and(|l| l.starts_with(
            "direct turn commit .hamignore not applied: the list of files to leave out: "
        )),
        "{:?}",
        d.log.lines()
    );
    for f in SCRATCH {
        assert!(clone.join(f).is_file(), "{f} is delivered");
    }
    assert_eq!(d.summary().left_out, None);
}

/// `.hamignore` leaves the scratch out and the secret scan flags a session record; the copy of the end is not saved, so all four are
/// committed after all, and the line counts both kinds.
#[tokio::test(flavor = "multi_thread")]
async fn i1456fix_the_committed_after_all_line_counts_matched_and_flagged_files() {
    let (d, clone) = session(
        "i1456fix-both-kinds",
        vec![(".hamignore", DENY)],
        true,
        |d| d.aws.fail_puts("snapshot.bundle", 4),
        |repo| {
            write_scratch(repo);
            write(repo, SESSION, &session_record("i1456fix-both-kinds"));
        },
    )
    .await;
    let want = format!(
        "direct turn commit left out undone: the copy of the end was not saved, so 4 files left out (3 matched .hamignore, 1 the secret scan flags) are committed after all: {SESSION}, {}",
        SCRATCH.join(", ")
    );
    assert_eq!(
        line_of(&d, "direct turn commit left out undone: ").as_deref(),
        Some(want.as_str()),
        "{:?}",
        d.log.lines()
    );
    for f in SCRATCH.iter().chain([SESSION].iter()) {
        assert!(clone.join(f).is_file(), "{f} is delivered");
    }
}

/// Review of this change: the folders and the files in them of [`i1456fix_the_log_entries_of_many_folders_stay_within_the_bound`].
const MANY_FOLDERS: usize = 2_000;
const FILES_PER_FOLDER: usize = 10;

/// The bound of the work of the end commit on its own thread for [`MANY_FOLDERS`] scratch folders: the processor clock of the test's
/// thread, which runs the commit (a current-thread runtime) and not git, whose processes have clocks of their own. Measured on the
/// session's machine in a debug build: 4.3 s while the log entries walked every untracked name for every folder, 0.18 s since.
const MANY_FOLDERS_BOUND: Duration = Duration::from_millis(1_000);

/// The entries of the `.hamignore` log line (a folder when every untracked file under it was left out) are made in time that grows with
/// the number of folders and files, not with their product: 2,000 scratch folders of 10 files each.
#[tokio::test]
async fn i1456fix_the_log_entries_of_many_folders_stay_within_the_bound() {
    let (wt, data) = checkout("i1456fix-many-folders").await;
    for d in 0..MANY_FOLDERS {
        let dir = wt.repo.join(format!("suite-scratch-{d:05}"));
        std::fs::create_dir_all(&dir).unwrap();
        for f in 0..FILES_PER_FOLDER {
            std::fs::write(dir.join(format!("run-{f:02}.log")), "").unwrap();
        }
    }
    write(&wt.repo, "src/new.py", "def new():\n    return 1\n");
    let records = Records::Default;
    let started = thread_cpu();
    let (_, _, ignored) =
        commit_turn_as_ignoring(&wt, 1, &AUTHOR, None, Some(&ignore(DENY, &data, &records)))
            .await
            .unwrap();
    let took = thread_cpu() - started;
    println!(
        "I1456FIX-MANY-FOLDERS: {MANY_FOLDERS} folders of {FILES_PER_FOLDER} files: {} ms of the test thread's processor time (bound {} ms)",
        took.as_millis(),
        MANY_FOLDERS_BOUND.as_millis()
    );
    let Ignored::LeftOut { files, entries } = &ignored else {
        panic!("the files were not left out: {ignored:?}");
    };
    assert_eq!(files.len(), MANY_FOLDERS * FILES_PER_FOLDER);
    assert_eq!(entries.len(), MANY_FOLDERS, "one entry per folder");
    assert!(entries.iter().all(|e| e.ends_with('/')), "named by folder");
    assert!(in_head(&wt.repo, "src/new.py"));
    assert!(
        took < MANY_FOLDERS_BOUND,
        "the end commit took {took:?} of the test thread's processor time, over {MANY_FOLDERS_BOUND:?}"
    );
}

/// The names of a long list of flagged files alone (no `.hamignore` entries) are cut the same way: file by file while they fit 300
/// characters, then ` and <k> more`.
#[test]
fn i1456fix_a_long_list_of_flagged_files_alone_is_cut_too() {
    let files: Vec<String> = (0..40)
        .map(|i| format!("records/sessions/session-{i:04}.json"))
        .collect();
    let names = put_back_names(&files, &[]);
    let (shown, rest) = names.rsplit_once(" and ").expect("the count of the rest");
    assert!(shown.chars().count() <= NAMES_ROOM, "{names}");
    let named: Vec<&str> = shown.split(", ").collect();
    assert_eq!(named, files[..named.len()].to_vec(), "in order");
    assert_eq!(rest, format!("{} more", files.len() - named.len()));
}
