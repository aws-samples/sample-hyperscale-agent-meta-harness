//! A save of the work must not fail on its own lock file, and must not change what it copies because of one.
//!
//! The measurement of the save's cost met this on a bench run and reproduced it with plain git: `git add -A` on a large file that is
//! rewritten in place ends with a bus error and leaves `index.lock` in the private repository of the copies. The look went on to the copy
//! of the whole tree, which is made for a repository whose history cannot be read any more, said that its copy was stored and left the
//! lock where it was. The next look could not stage at all ("Unable to create '.../index.lock': File exists"), and when its copy of the
//! whole tree failed too, the run was told that a copy of the work could not be saved. Lock files were removed only after a look that
//! had ended in an error.
//!
//! These tests hold three things. A lock that a git which has ended left behind does not send a look to the copy of the whole tree: the
//! lock is removed and the tree is staged again in the index agentd keeps, so the copy holds what that index tracks. A save whose
//! `git add` died stores its copy, and the save after it does not meet the lock. An index that cannot be used at all still gives the copy
//! of the whole tree, as before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::snapshot::{GiveUp, Snapshotter};
use common::{git, python_calc, scratch};
use direct_support::{Direct, Opts, RUN, checkout_of_copy};
use harness_protocol::direct::s3 as keys;
use harness_protocol::runtime::TurnOutcome;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What the run is told when a copy was given up or failed.
const NOT_SAVED: &str = "A copy of the work could not be saved; ham keeps trying.";

/// A repository whose base tracks `build/out.txt` while an ignore rule matches `build/` now, and the private repository of its copies.
/// Only the index agentd keeps, which is seeded with the base, still tracks that file: a copy of the whole tree leaves it out.
async fn setup(label: &str) -> (PathBuf, PathBuf, PathBuf, Snapshotter) {
    let dir = scratch(label);
    let repo = python_calc(&dir);
    std::fs::create_dir_all(repo.join("build")).unwrap();
    std::fs::write(repo.join("build/out.txt"), "tracked at the base\n").unwrap();
    git(&repo, &["add", "-f", "build/out.txt"]);
    git(
        &repo,
        &["commit", "-q", "-m", "a build file the base tracks"],
    );
    let base = git(&repo, &["rev-parse", "HEAD"]);
    std::fs::create_dir_all(repo.join(".git/info")).unwrap();
    let mut exclude = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(repo.join(".git/info/exclude"))
        .unwrap();
    writeln!(exclude, "build/").unwrap();
    drop(exclude);
    let data = dir.join("agent-data");
    std::fs::create_dir_all(&data).unwrap();
    let snap = Snapshotter::new(&data, &repo, &base).await.unwrap();
    (dir, repo, data, snap)
}

/// A clone of `bundle` on its `snapshot` branch.
fn clone_of(dir: &Path, bundle: &Path, name: &str) -> PathBuf {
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
    clone
}

/// The lock files of the private repository that are there now.
fn locks_left(private: &Path) -> Vec<&'static str> {
    [
        "index.lock",
        "index-whole.lock",
        "HEAD.lock",
        "config.lock",
        "refs/heads/snapshot.lock",
        "snapshot.bundle.lock",
    ]
    .into_iter()
    .filter(|name| private.join(name).exists())
    .collect()
}

/// The private repository holds the lock of a `git add` that has ended (what a git that died in the middle leaves). Before, the look
/// went to the copy of the whole tree: it stored a copy without the file that only the kept index tracks, left the lock, and every look
/// after it hashed the whole tree again.
#[tokio::test]
async fn b860_a_lock_that_a_dead_git_left_does_not_fail_a_look_or_change_its_copy() {
    let (dir, repo, data, mut snap) = setup("b860-lock").await;
    let private = data.join("snapshot.git");
    std::fs::write(private.join("index.lock"), b"").unwrap();
    std::fs::write(repo.join("notes.txt"), "work after the lock was left\n").unwrap();
    let made = snap
        .snapshot_until(&GiveUp::at(None))
        .await
        .expect("the look ends without an error")
        .expect("the tree changed");
    assert_eq!(
        locks_left(&private),
        Vec::<&str>::new(),
        "TRIGGER PRESENT: the look stored a copy and left the lock of a git that has ended"
    );
    assert!(
        !private.join("index-whole").exists(),
        "TRIGGER PRESENT: a lock that no living process holds sent the look to the copy of the whole tree"
    );
    let clone = clone_of(&dir, &made.bundle, "clone");
    assert!(
        clone.join("build/out.txt").is_file(),
        "TRIGGER PRESENT: the copy lacks a file the base tracks: it was not made in the index agentd keeps"
    );
    assert_eq!(
        std::fs::read_to_string(clone.join("notes.txt")).unwrap(),
        "work after the lock was left\n"
    );
    // The look after it: nothing changed, so no copy, and still no copy of the whole tree.
    assert_eq!(snap.snapshot_until(&GiveUp::at(None)).await, Ok(None));
    assert!(!private.join("index-whole").exists());
    // And the one after a change stores it.
    std::fs::write(repo.join("notes.txt"), "more work\n").unwrap();
    let next = snap
        .snapshot_until(&GiveUp::at(None))
        .await
        .unwrap()
        .expect("the tree changed");
    let clone = clone_of(&dir, &next.bundle, "clone-next");
    assert_eq!(
        std::fs::read_to_string(clone.join("notes.txt")).unwrap(),
        "more work\n"
    );
    assert!(clone.join("build/out.txt").is_file());
}

/// The index agentd keeps cannot be read at all (not a lock: staging fails again after the locks are gone). The copy is then the whole
/// tree, as before this change: a look that can make a copy never makes none. No lock is left either way.
#[tokio::test]
async fn b860_an_index_that_cannot_be_used_still_gives_the_copy_of_the_whole_tree() {
    let (dir, repo, data, mut snap) = setup("b860-bad-index").await;
    let private = data.join("snapshot.git");
    std::fs::write(private.join("index"), b"this is no index file\n").unwrap();
    std::fs::write(repo.join("notes.txt"), "work\n").unwrap();
    let made = snap
        .snapshot_until(&GiveUp::at(None))
        .await
        .expect("the look ends without an error")
        .expect("the tree changed");
    let clone = clone_of(&dir, &made.bundle, "clone");
    assert_eq!(
        std::fs::read_to_string(clone.join("notes.txt")).unwrap(),
        "work\n"
    );
    assert!(clone.join("src/calc.py").is_file());
    assert_eq!(locks_left(&private), Vec::<&str>::new());
    // The copy lacks the file that only the base tracks, and the run is told that a copy was stored: the worker's log is where the
    // difference is said, once.
    assert!(!clone.join("build/out.txt").exists());
    let note = snap.take_whole_note().expect(
        "TRIGGER PRESENT: the copy holds the whole tree after two failed stagings, and nothing says so",
    );
    assert!(
        note.contains("could not be staged") && note.contains("whole tree"),
        "{note}"
    );
    assert_eq!(snap.take_whole_note(), None, "the note is said once");
    // A look whose staging goes through says nothing.
    std::fs::remove_file(private.join("index")).unwrap();
    std::fs::write(repo.join("notes.txt"), "more work\n").unwrap();
    snap.snapshot_until(&GiveUp::at(None))
        .await
        .expect("the look ends without an error")
        .expect("the tree changed");
    assert_eq!(snap.take_whole_note(), None);
}

// ---- a whole turn: the save whose git add dies, and the save after it ------------------------------------------------------------

/// Every version of `snapshot.json` in the bucket, oldest first.
fn records(d: &Direct) -> Vec<serde_json::Value> {
    d.aws
        .versions_of(&keys::snapshot_json_key(RUN))
        .iter()
        .map(|(_, b)| serde_json::from_slice(b).unwrap())
        .collect()
}

/// The `copy_not_saved` notices of the run, in order.
fn copy_notices(d: &Direct) -> Vec<String> {
    d.aws
        .progress("notify")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["reason"] == "copy_not_saved")
        .map(|v| v["detail"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// A checkout of the snapshot bundle the bucket holds now, on its `snapshot` branch. A copy of a whole turn holds what the run
/// changed since it started, so it is put together with the bundle the run started from, the way
/// every reader does it; cloned alone, git refuses it for the commits it needs.
fn clone_of_snapshot(d: &Direct, name: &str) -> PathBuf {
    checkout_of_copy(&d.aws, &d.dir, &keys::snapshot_bundle_key(RUN), name)
}

/// Waits until `seen` holds, at most `limit`; `false` when it never did.
async fn wait_for(limit: Duration, mut seen: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while !seen() {
        if began.elapsed() > limit {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    true
}

/// Looks into the copy in the bucket each time a new one is there (its record is stored after its bundle, so a new record means both).
#[derive(Default)]
struct CopyWatch {
    seen: usize,
    clones: u32,
}

impl CopyWatch {
    /// Whether a copy that came since the last call holds the file `name`.
    fn new_copy_holds(&mut self, d: &Direct, name: &str) -> bool {
        let now = records(d).len();
        if now == self.seen {
            return false;
        }
        self.seen = now;
        self.clones += 1;
        clone_of_snapshot(d, &format!("copy-{}", self.clones))
            .join(name)
            .is_file()
    }
}

/// What the stand-in writes into the lock it leaves ([`dying_git`]). No git writes it: a git that runs makes its lock file empty and
/// fills it with the index it is about to put in place.
const LEFT_BY_THE_DEAD_ADD: &str = "left by the add that died";

/// Whether `lock` is the lock that the add that died left: the file holds the stand-in's text. That a lock file is there says less
/// while the worker runs: every look's own git holds a lock of the same name while it works on the index (its `git add`, for one),
/// so a test that asks only whether the file is there can meet the lock of a later look's git and take it for the dead add's.
fn left_by_the_dead_add(lock: &Path) -> bool {
    std::fs::read_to_string(lock).is_ok_and(|text| text.starts_with(LEFT_BY_THE_DEAD_ADD))
}

/// A stand-in for what the measurement met, in a folder that leads the search path of `agentd serve`. The `git add` into the index the
/// copies keep that stages the file `file` ends as the git that read a file while it was rewritten in place did: the index is as it was
/// before that add, its lock is left, and the process ends on a bus error. It ends so once: the file `died` is there from then on, and
/// every later call is the real git. While the file `whole` is there, no `git add` into the index of a copy of the whole tree works.
/// The lock it leaves holds a text of the stand-in's own ([`LEFT_BY_THE_DEAD_ADD`]), so that a test can tell it from the lock that a
/// git holds while it runs ([`left_by_the_dead_add`]).
///
/// A git call on the private repository of the copies that takes the index lock and starts while that lock is there is noted in the
/// file `met`, one line with its arguments, before it runs (issue 1047). Those are the calls that fail on the lock: `add`,
/// `update-index`, `read-tree`, `write-tree`, `reset`, `checkout`, `commit` and the other commands that write the index, and a
/// `status` that may refresh it (one without `--no-optional-locks` and without `GIT_OPTIONAL_LOCKS=0`). A call that only reads
/// (`rev-parse`, `ls-files`, `cat-file`, `ls-tree`, `for-each-ref`, a `status` that takes no optional lock) never takes the lock,
/// so its meeting it is no fault of the worker and is not noted. A worker that leaves the lock is then seen by what its next
/// staging met, however late the test looks: a read of the lock at one moment missed a worker that left it when a later look
/// removed it first.
///
/// Which add dies is decided by what the add did, not by when it began. Until one has died the stand-in keeps a copy of the index, runs
/// the real git and reads the index that git left; when that index holds `file`, the stand-in puts the index back as it was and ends
/// as above. A look whose add began before the test wrote `file` and whose git read the tree after it stages `file` too, and so it is
/// that add that dies. No save stores `file` before an add has died, whatever look is under way when the test writes the file.
/// (Before, the stand-in asked for a mark of the test when the add began. An add that was past that question when the mark was set and
/// read the tree after the test's file was written stored the file, no add had died, and the test's check of its own trigger failed.)
fn dying_git(dir: &Path, file: &str) -> DyingGit {
    let found = std::process::Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let real = String::from_utf8(found.stdout).unwrap().trim().to_string();
    assert!(real.starts_with('/'), "git on the search path: {real:?}");
    let bin = dir.join("dying-git-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let died = dir.join("the-add-that-staged-the-file-died");
    let before = dir.join("the-index-before-the-add");
    let whole = dir.join("the-whole-tree-is-not-staged");
    let met = dir.join("git-calls-that-met-the-lock");
    let script = format!(
        r#"#!/bin/sh
case "$GIT_DIR" in
  */snapshot.git)
    if [ -f "$GIT_DIR/index.lock" ] && read -r held < "$GIT_DIR/index.lock" && [ "$held" = '{left}' ]; then
      sub=; skip=0; optional=1
      for a in "$@"; do
        if [ "$skip" = 1 ]; then skip=0; continue; fi
        case "$a" in
          -C|-c) skip=1 ;;
          --no-optional-locks) optional=0 ;;
          -*) ;;
          *) sub=$a; break ;;
        esac
      done
      [ "${{GIT_OPTIONAL_LOCKS:-1}}" = 0 ] && optional=0
      case "$sub" in
        add|update-index|read-tree|write-tree|reset|checkout|switch|restore|commit|rm|mv|stash|merge|apply|am|cherry-pick|revert|rebase)
          echo "$*" >> '{met}' ;;
        status) if [ "$optional" = 1 ]; then echo "$*" >> '{met}'; fi ;;
      esac
    fi ;;
esac
add=0
for a in "$@"; do if [ "$a" = add ]; then add=1; fi; done
if [ "$add" = 1 ]; then
  case "$GIT_INDEX_FILE" in
    */snapshot.git/index)
      if [ ! -e '{died}' ]; then
        cp -p "$GIT_INDEX_FILE" '{before}'
        '{real}' "$@"
        rc=$?
        if '{real}' -C "$GIT_WORK_TREE" ls-files --error-unmatch -- '{file}' >/dev/null 2>&1; then
          cp -p '{before}' "$GIT_INDEX_FILE"
          : > '{died}'
          echo '{left}' > "$GIT_DIR/index.lock"
          kill -s BUS $$
        fi
        exit "$rc"
      fi ;;
    */snapshot.git/index-whole)
      if [ -e '{whole}' ]; then echo 'fatal: stand-in: the whole tree is not staged' >&2; exit 128; fi ;;
  esac
fi
exec '{real}' "$@"
"#,
        died = died.display(),
        before = before.display(),
        left = LEFT_BY_THE_DEAD_ADD,
        whole = whole.display(),
        met = met.display(),
    );
    let path = bin.join("git");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    DyingGit {
        bin,
        died,
        whole,
        met,
    }
}

/// The paths of [`dying_git`]: the folder of the stand-in, and the files `died`, `whole` and `met`.
struct DyingGit {
    bin: PathBuf,
    died: PathBuf,
    whole: PathBuf,
    met: PathBuf,
}

/// The git calls on the private repository of the copies that started while the dead add's lock was there ([`dying_git`]), in order.
fn calls_that_met_the_lock(met: &Path) -> Vec<String> {
    std::fs::read_to_string(met)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// What the worker's log says of the look that stored record `seen` of the bucket (counted from 1): the line that names the number
/// that record has. The worker writes the line after the store has answered the record, so the line is waited for, 5 s at the most.
async fn line_of_copy(d: &Direct, seen: usize) -> String {
    let Some(n) = seen
        .checked_sub(1)
        .and_then(|i| records(d).get(i).map(|r| r["count"].to_string()))
    else {
        return "no copy is in the bucket".to_string();
    };
    let want = format!("direct turn copy look n={n} stored ");
    let mut line = String::new();
    wait_for(Duration::from_secs(5), || {
        line = d
            .process
            .as_ref()
            .unwrap()
            .log_text()
            .lines()
            .find(|l| l.contains(&want))
            .unwrap_or_default()
            .to_string();
        !line.is_empty()
    })
    .await;
    if line.is_empty() {
        format!("the worker's log has no line of copy {n}")
    } else {
        line
    }
}

/// The stand-in itself, called as the worker calls git for a look (`-C <tree> add -A`, with the private repository, the tree and the
/// kept index in the environment). An add that does not stage the named file is the real git and ends with git's own code. The add
/// that stages the file leaves the index as it was, leaves the lock, writes `died` and ends on a bus error, wherever the stand-in was
/// started. The add after it is the real git and stages the file. The whole turn below rests on this: the save that stores the file
/// is the save whose git add died, whenever that add began.
#[tokio::test]
async fn b860_the_stand_in_ends_the_add_that_stages_the_file_once_and_leaves_the_index_as_it_was() {
    let (dir, repo, data, _snap) = setup("b860-stand-in").await;
    let stand_in = dying_git(&dir, "first.txt");
    let (bin, died) = (&stand_in.bin, &stand_in.died);
    let private = data.join("snapshot.git");
    let (index, lock) = (private.join("index"), private.join("index.lock"));
    assert!(
        index.is_file(),
        "TRIGGER PRESENT: the index the copies keep is there before the first add"
    );
    // The stand-in is read by the shell its first line names: a script that is started by its name while another test of this
    // program starts a process can be refused as a file that is being written.
    let call_with = |started_in: &Path, args: &[&str], more: &[(&str, &str)]| {
        std::process::Command::new("/bin/sh")
            .arg(bin.join("git"))
            .arg("-C")
            .arg(&repo)
            .args(args)
            .env("GIT_DIR", &private)
            .env("GIT_WORK_TREE", &repo)
            .env("GIT_INDEX_FILE", &index)
            .envs(more.iter().copied())
            .current_dir(started_in)
            .output()
            .unwrap()
    };
    let call = |started_in: &Path, args: &[&str]| call_with(started_in, args, &[]);
    let tracked = |name: &str| {
        call(&dir, &["ls-files", "--error-unmatch", "--", name])
            .status
            .success()
    };
    // An add that git refuses ends with git's own code, and nothing has died.
    let refused = call(&dir, &["add", "--no-such-option"]);
    assert_eq!(refused.status.code(), Some(129), "{refused:?}");
    assert!(!died.exists() && !lock.exists());
    // An add that stages another file: the real git, and nothing has died.
    std::fs::write(repo.join("notes.txt"), "work\n").unwrap();
    let plain = call(&dir, &["add", "-A"]);
    assert!(plain.status.success(), "{plain:?}");
    assert!(tracked("notes.txt") && !died.exists() && !lock.exists());
    // The add that stages the named file. It is started in a folder of the tree here: the stand-in asks the index for the file from
    // the top of the tree, wherever it was started (the worker starts the git of a look outside the tree).
    let as_it_was = std::fs::read(&index).unwrap();
    std::fs::write(repo.join("first.txt"), "the file\n").unwrap();
    let dying = call(&repo.join("src"), &["add", "-A"]);
    assert_eq!(
        dying.status.signal(),
        Some(libc::SIGBUS),
        "the add that staged the file ends on a bus error: {dying:?}"
    );
    assert!(died.exists(), "the stand-in says that an add has died");
    assert!(
        lock.exists(),
        "the add that died left the lock of the index"
    );
    assert!(
        left_by_the_dead_add(&lock),
        "the lock that the add that died left holds the stand-in's text: {:?}",
        std::fs::read_to_string(&lock)
    );
    assert!(
        std::fs::read(&index).unwrap() == as_it_was,
        "the add that died left the index as it was before it"
    );
    assert!(!tracked("first.txt"));
    // Issue 1047: only a git call that takes the index lock is noted when it starts while the dead add's lock is there, with its
    // arguments. A call that only reads (`tracked` above, a `rev-parse`, a `cat-file`, a status that takes no optional lock) is
    // not: it never takes that lock, so meeting the lock is no fault of the worker.
    let _ = call(&dir, &["rev-parse", "HEAD"]);
    let _ = call(&dir, &["cat-file", "-t", "HEAD"]);
    let _ = call(&dir, &["--no-optional-locks", "status", "--porcelain"]);
    let _ = call_with(
        &dir,
        &["status", "--porcelain"],
        &[("GIT_OPTIONAL_LOCKS", "0")],
    );
    assert_eq!(
        calls_that_met_the_lock(&stand_in.met),
        Vec::<String>::new(),
        "a git call that takes no index lock was noted as one that met the dead add's lock"
    );
    let met_add = call(&dir, &["add", "-A"]);
    assert!(!met_add.status.success(), "{met_add:?}");
    let _ = call(&dir, &["status", "--porcelain"]);
    // The worker puts `-c <key>=<value>` guards in front of every subcommand; the value is no subcommand.
    let met_tree = call(&dir, &["-c", "core.hooksPath=/dev/null", "write-tree"]);
    assert!(!met_tree.status.success(), "{met_tree:?}");
    assert_eq!(
        calls_that_met_the_lock(&stand_in.met),
        vec![
            format!("-C {} add -A", repo.display()),
            format!("-C {} status --porcelain", repo.display()),
            format!(
                "-C {} -c core.hooksPath=/dev/null write-tree",
                repo.display()
            ),
        ],
        "the stand-in notes the git calls that take the index lock and met the dead add's lock: an add, a status that \
         refreshes the index, and a write-tree behind a -c guard"
    );
    // A lock that a git holds while it runs is not taken for the dead add's: git makes the file empty and fills it with the index
    // it writes.
    for held in [&b""[..], &as_it_was[..]] {
        std::fs::write(&lock, held).unwrap();
        assert!(
            lock.exists() && !left_by_the_dead_add(&lock),
            "a lock that holds {} bytes of a git's own was taken for the dead add's",
            held.len()
        );
        // Nor by the stand-in's note: a call that takes the index lock and meets such a lock is not noted.
        let _ = call(&dir, &["add", "-A"]);
        assert_eq!(
            calls_that_met_the_lock(&stand_in.met).len(),
            3,
            "a call that met a lock of {} bytes of a git's own was noted as one that met the dead add's",
            held.len()
        );
    }
    // The add after it, once the lock is gone (the worker removes it): the real git.
    std::fs::remove_file(&lock).unwrap();
    let after = call(&dir, &["add", "-A"]);
    assert!(after.status.success(), "{after:?}");
    assert!(tracked("first.txt") && !lock.exists());
    // No second add dies: a later change of the file is staged by the real git.
    std::fs::write(repo.join("first.txt"), "the file, changed\n").unwrap();
    let later = call(&dir, &["add", "-A"]);
    assert!(later.status.success() && !lock.exists(), "{later:?}");
}

/// A real `agentd serve` process whose engine wrote its files and now works on for `silence_s` seconds without a tool call, on a timer of
/// 300 ms; the copy of the engine's edits is stored.
async fn working_process(silence_s: &str, more: Vec<(&'static str, String)>) -> Direct {
    let mut agentd_env = vec![
        ("AGENTD_DIRECT_SNAPSHOT_EVERY_MS", "300".to_string()),
        ("AGENTD_DIRECT_SNAPSHOT_FLOOR_MS", "50".to_string()),
    ];
    agentd_env.extend(more);
    let d = Direct::start_process(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_SILENCE_S", silence_s.into())],
        agentd_env,
        ..Opts::default()
    })
    .await;
    let (code, text) = d.post().await;
    assert_eq!(code, 200, "{text}");
    assert!(
        wait_for(Duration::from_secs(30), || !records(&d).is_empty()).await,
        "the copy after the engine's first tool call"
    );
    // The engine's edits are two tool calls. On a calm machine the look the second one asks for is over by now; on a busy one it can
    // be under way or still to come (the copy task spaces its looks by the time the last one took). The test does not rest on
    // either: the add that stages its file dies, whichever look runs it ([`dying_git`]).
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    d
}

/// The sequence the measurement met. The `git add` of one save dies and leaves its lock. Before, that save said "stored" (it had copied
/// the whole tree) and left the lock; the save after it could not stage, and when its copy of the whole tree failed too the run was told
/// that a copy of the work could not be saved, with an error that names the lock.
#[tokio::test(flavor = "multi_thread")]
async fn b860_a_save_whose_git_add_died_stores_its_copy_and_the_save_after_it_does_not_meet_the_lock()
 {
    let scratch = common::scratch("b860-died-add");
    let stand_in = dying_git(&scratch, "first.txt");
    let (died, whole) = (&stand_in.died, &stand_in.whole);
    let d = working_process(
        "25",
        vec![("PATH", format!("{}:/usr/bin:/bin", stand_in.bin.display()))],
    )
    .await;
    let lock = d.agent_data().join("snapshot.git/index.lock");
    let mut watch = CopyWatch::default();

    // The first save: the git add that stages first.txt dies and leaves the lock, whichever look runs it.
    std::fs::write(
        d.worktree().join("first.txt"),
        "written before the save whose git add dies\n",
    )
    .unwrap();
    let first_stored = wait_for(Duration::from_secs(10), || {
        watch.new_copy_holds(&d, "first.txt")
    })
    .await;
    // Whether that save left the lock is read at once, before the worker's log is read.
    // A lock file that is there would say less: a later look's own git holds a lock of the same name while it runs. The test asks
    // for the lock that holds the stand-in's text ([`left_by_the_dead_add`]). This read is of one moment: a later look whose
    // staging fails on the lock removes it, and a read after that finds none. What every git call that takes the index lock met is
    // read at the end.
    let lock_left = left_by_the_dead_add(&lock);
    // The worker's own line of the copy the test looked into last: the copy that holds first.txt, when one came.
    let line = line_of_copy(&d, watch.seen).await;
    assert!(
        died.exists(),
        "TRIGGER PRESENT is not shown: the git add of a save did not die (the stand-in was not reached); a copy that holds first.txt \
         was stored: {first_stored}; the worker's line of the newest copy the test looked into: {line}"
    );
    assert!(
        first_stored,
        "the save whose git add died stored no copy: {:?}",
        records(&d)
    );
    // The line was waited for 5 s at the most ([`line_of_copy`]). The worker writes the line of a look that stored a copy at once,
    // or, when a keep of the run's commits follows that look, when the keep ends or the next look starts, whichever is first. The
    // next look starts within the spacing of the looks, and a timer that a test set caps that spacing at five of its periods:
    // 1.5 s here. The 5 s are more than three times that.
    assert!(
        line.contains(" stored by="),
        "the worker's log names the look that stored the copy with first.txt: {line}"
    );

    // The save after it. A copy of the whole tree cannot be made now, as on the bench, where the same file ended that git too.
    std::fs::write(whole, "set\n").unwrap();
    std::fs::write(
        d.worktree().join("second.txt"),
        "written before the save after it\n",
    )
    .unwrap();
    let second_stored = wait_for(Duration::from_secs(10), || {
        watch.new_copy_holds(&d, "second.txt")
    })
    .await;
    let notices = copy_notices(&d);
    let log = d.process.as_ref().unwrap().log_text();
    let failed: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("direct turn snapshot failed"))
        .collect();
    assert!(
        !notices.iter().any(|n| n == NOT_SAVED) && failed.is_empty(),
        "TRIGGER PRESENT: the save after one whose git add died failed on the lock that git left, and the run was told: notices \
         {notices:?}; log {failed:?}"
    );
    assert!(
        !lock_left,
        "TRIGGER PRESENT: the save whose git add died said its copy was stored and left the lock of that git"
    );
    assert!(second_stored, "{:?}", records(&d));
    let resp = d.wait_result().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    // Issue 1047: no git call of the worker on the private repository that takes the index lock, in any look or in the copy of the
    // end, started while the dead add's lock was there ([`dying_git`] notes only those). The worker removes the lock right after
    // the staging that failed, before its next such call, so a worker that left it is seen here, whenever a later look removed it
    // and however late the test reads. A call that only reads and meets the lock is not counted: it takes no index lock.
    let met = calls_that_met_the_lock(&stand_in.met);
    assert!(
        met.is_empty(),
        "TRIGGER PRESENT: the save whose git add died left the lock of that git, and later git calls of the worker met it: {met:?}"
    );
    assert_eq!(
        d.summary().snapshots.failures,
        0,
        "no save of this run failed: {:?}",
        d.summary().snapshots
    );
    assert!(!lock.exists());
}
