//! The step that takes an earlier request's lifecycle records out of a follow-up's work tree, called by itself
//! (`agentd::direct::earlier_records::settle`) on a checkout the test made as the clone of a bundle leaves it.
//!
//! A whole run always starts from a fresh clone, which holds tracked files only and the head's content. The states in which the step must
//! leave a checkout alone (a file below the records that git does not track, a record whose file differs from the head, a checkout an
//! earlier invocation left, a checkout on another branch) cannot be reached through a run, so they are made here. Each case first shows
//! that the same seed in a clean checkout does get the commit: the trigger of the case.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::earlier_records::{self, MAX_ENTRIES, Outcome, Request, SUBJECT};
use agentd::workspace::Worktree;
use common::git;
use std::path::{Path, PathBuf};

const BRANCH: &str = "harness/01M4XTESTRUNDIRECT00000001/direct";
/// The identity the worker gives the repository (`workspace::AGENT_AUTHOR`): the engine's commits carry it.
const ENGINE: (&str, &str) = ("ham agent", "agent@harness.invalid");
const CARD: &str = "# Goal\n\n1. `python3 -m pytest -q` -> exit 0\n";

fn commit_as_engine(repo: &Path, message: &str) {
    for args in [vec!["add", "-A"], vec!["commit", "-q", "-m", message]] {
        let out = std::process::Command::new("git")
            .args(&args)
            .current_dir(repo)
            .env("GIT_AUTHOR_NAME", ENGINE.0)
            .env("GIT_AUTHOR_EMAIL", ENGINE.1)
            .env("GIT_COMMITTER_NAME", ENGINE.0)
            .env("GIT_COMMITTER_EMAIL", ENGINE.1)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

fn write(repo: &Path, rel: &str, text: &str) {
    let path = repo.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A seed with the records an engine wrote (and `more` files under the red records), and a checkout of it as the clone of a bundle
/// leaves one: on the run's branch, at the seed. Returns the checkout, the seed and the run's private data folder.
struct Made {
    wt: Worktree,
    seed: String,
    agent_data: PathBuf,
    /// The repository the seed was made in: another session clones it again.
    source: PathBuf,
}

fn made(label: &str, more: usize) -> Made {
    made_with(label, more, &[])
}

/// [`made`] with `extra` files (path, text) the engine wrote beside the records.
fn made_with(label: &str, more: usize, extra: &[(&str, &str)]) -> Made {
    let dir = common::scratch(label);
    let source = common::python_calc(&dir);
    write(&source, ".ham/lifecycle/GOAL.md", CARD);
    write(&source, ".ham/research/01-note.md", "# Note\n");
    write(&source, ".ham/context/INDEX.md", "# Index\n");
    for i in 0..more {
        write(&source, &format!(".ham/lifecycle/red/{i:04}.txt"), "red\n");
    }
    for (rel, text) in extra {
        write(&source, rel, text);
    }
    commit_as_engine(&source, "the earlier run");
    let seed = git(&source, &["rev-parse", "HEAD"]);
    let root = dir.join("workspace");
    std::fs::create_dir_all(&root).unwrap();
    let repo = root.join("repo");
    git(
        &dir,
        &[
            "clone",
            "-q",
            source.to_str().unwrap(),
            repo.to_str().unwrap(),
        ],
    );
    git(&repo, &["checkout", "-q", "-B", BRANCH]);
    let agent_data = dir.join("agent-data");
    std::fs::create_dir_all(&agent_data).unwrap();
    Made {
        wt: Worktree {
            root,
            repo,
            branch: BRANCH.to_string(),
        },
        seed,
        agent_data,
        source,
    }
}

/// A new checkout of the seed of `m`, as the clone of the original bundle leaves it in another machine: another session or a retry.
fn checkout_again(m: &Made, label: &str) -> Made {
    let dir = common::scratch(label);
    let root = dir.join("workspace");
    std::fs::create_dir_all(&root).unwrap();
    let repo = root.join("repo");
    git(
        &dir,
        &[
            "clone",
            "-q",
            "--no-local",
            m.source.to_str().unwrap(),
            repo.to_str().unwrap(),
        ],
    );
    git(&repo, &["checkout", "-q", "-B", BRANCH, &m.seed]);
    let agent_data = dir.join("agent-data");
    std::fs::create_dir_all(&agent_data).unwrap();
    Made {
        wt: Worktree {
            root,
            repo,
            branch: BRANCH.to_string(),
        },
        seed: m.seed.clone(),
        agent_data,
        source: m.source.clone(),
    }
}

async fn settle(m: &Made, fresh: bool) -> Outcome {
    earlier_records::settle(
        &m.wt,
        &Request {
            head_sha: Some(&m.seed),
            remove: true,
            folder: ".ham",
            agent_data: &m.agent_data,
            follow_up: true,
        },
        &m.seed,
        fresh,
    )
    .await
    .expect("no undo failed")
}

/// The same seed in a clean checkout gets the commit: without this, a case below would pass for any reason.
async fn trigger(label: &str, more: usize) -> String {
    let m = made(label, more);
    let out = settle(&m, true).await;
    let commit = out.commit.clone().expect("the step computes a commit");
    assert_eq!(out.settled.base, commit, "{out:?}");
    assert_eq!(git(&m.wt.repo, &["rev-parse", "HEAD"]), commit);
    assert_eq!(
        git(&m.wt.repo, &["log", "-1", "--format=%s|%P"]),
        format!("{SUBJECT}|{}", m.seed)
    );
    assert!(!m.wt.repo.join(".ham/lifecycle").exists());
    assert!(m.wt.repo.join(".ham/context/INDEX.md").is_file());
    assert_eq!(git(&m.wt.repo, &["status", "--porcelain"]), "");
    commit
}

/// Nothing was made in the checkout: the head is the seed, the card is in the work tree and the index is the head's.
fn assert_left_alone(m: &Made, out: &Outcome, why: &str) {
    assert_eq!(out.settled.base, m.seed, "the base is the origin: {out:?}");
    let note = out.settled.note.as_deref().unwrap_or_default();
    assert!(
        note.starts_with("not removed:") && note.contains(why),
        "the line for the log says why: {note}"
    );
    assert_eq!(git(&m.wt.repo, &["rev-parse", "HEAD"]), m.seed);
    assert_eq!(
        std::fs::read_to_string(m.wt.repo.join(".ham/research/01-note.md")).unwrap(),
        "# Note\n"
    );
    assert!(m.wt.repo.join(".ham/lifecycle/GOAL.md").is_file());
    assert!(
        git(
            &m.wt.repo,
            &["diff-index", "--cached", "--name-only", "HEAD", "--"]
        )
        .is_empty(),
        "the index is the head's"
    );
}

#[test]
fn b866_step_the_subject_is_the_one_the_runs_see() {
    assert_eq!(
        SUBJECT,
        "harness: earlier request's records removed from the work tree"
    );
    assert_eq!(MAX_ENTRIES, 1000);
}

// Issue 1117: the engine reads the commit's message before its first prompt; the message says that scripts a run kept beside the
// records go too, and how to list every file that went.
#[tokio::test]
async fn i1117_step_the_message_of_a_commit_that_takes_scripts_out_names_them_and_how_to_list_them()
{
    let m = made_with(
        "i1117-scripts",
        0,
        &[
            (".ham/lifecycle/mutants.sh", "#!/bin/sh\necho mutants\n"),
            (".ham/lifecycle/stdlib_only.py", "print('stdlib')\n"),
        ],
    );
    let out = settle(&m, true).await;
    let commit = out.commit.clone().expect("the step computes a commit");
    assert_eq!(out.settled.base, commit, "{out:?}");
    let gone = git(&m.wt.repo, &["show", "--name-only", "--format=", &commit]);
    for script in [".ham/lifecycle/mutants.sh", ".ham/lifecycle/stdlib_only.py"] {
        assert!(gone.lines().any(|l| l == script), "{script} went: {gone}");
    }
    let body = git(&m.wt.repo, &["log", "-1", "--format=%B", &commit]);
    assert!(body.contains("any script a run kept there"), "{body}");
    assert!(
        body.contains("`git show --name-only <this commit>` lists every file that went"),
        "{body}"
    );
    assert!(
        body.contains("`git show <this commit>^:<path>` prints one"),
        "{body}"
    );
}

/// The message a worker before issue 1117 gave the commit, as it was: a run whose later session runs on a newer worker restores that commit.
const MESSAGE_BEFORE_1117: &str = "harness: earlier request's records removed from the work tree\n\n\
This run is a follow-up of a run that reported done. Before its first prompt the harness took the lifecycle records of the earlier request \
(the goal card, the run log, the red records and the research notes) out of the work tree, so that this request starts with records of its \
own. Nothing is lost: they are in the parent of this commit and in the zip of the earlier run. `git show <this commit>^:<path>` prints one. \
`run.remove_earlier_records = false` in ham's config.toml leaves them in place for your runs.\n";

/// The output of a git call with the harness's identity and fixed dates.
fn git_as_harness(repo: &Path, args: &[&str], date: &str) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_AUTHOR_NAME", "ham harness")
        .env("GIT_AUTHOR_EMAIL", "harness@harness.invalid")
        .env("GIT_COMMITTER_NAME", "ham harness")
        .env("GIT_COMMITTER_EMAIL", "harness@harness.invalid")
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

// Issue 1117: the message changed, so a newer worker computes another commit for the same seed than an earlier worker made. A later
// session of a run that began on the earlier worker restores the earlier commit with the engine's work on top; its base is that commit,
// and the records it took out are not counted as the run's own change.
#[tokio::test]
async fn i1117_step_a_later_session_on_a_newer_worker_takes_the_commit_an_earlier_worker_made_as_the_base()
 {
    let m = made("i1117-earlier-worker", 0);
    let first = settle(&m, true).await;
    let computed = first.commit.clone().expect("the step computes a commit");
    assert_eq!(first.settled.base, computed, "{first:?}");
    let repo = &m.wt.repo;
    let tree = git(repo, &["rev-parse", &format!("{computed}^{{tree}}")]);
    let when = git(repo, &["show", "-s", "--format=%ct", &m.seed]);
    let date = format!("{when} +0000");
    let earlier = git_as_harness(
        repo,
        &[
            "commit-tree",
            &tree,
            "-p",
            &m.seed,
            "-m",
            MESSAGE_BEFORE_1117,
        ],
        &date,
    );
    assert_ne!(
        earlier, computed,
        "the earlier message gives another commit"
    );
    git(repo, &["checkout", "-q", "-B", BRANCH, &earlier]);
    assert!(!repo.join(".ham/lifecycle/GOAL.md").exists());
    write(repo, "calc.py", "# the engine's work\n");
    commit_as_engine(repo, "the engine's work in the first session");
    let out = settle(&m, false).await;
    assert_eq!(out.settled.base, earlier, "{out:?}");
    let note = out.settled.note.as_deref().unwrap_or_default();
    assert!(note.contains("that took the earlier records out"), "{note}");
    // The trigger: a commit of the harness on the seed with the same tree and another subject is not taken for it.
    let other = git_as_harness(
        repo,
        &["commit-tree", &tree, "-p", &m.seed, "-m", "another subject"],
        &date,
    );
    git(repo, &["checkout", "-q", "-B", BRANCH, &other]);
    write(repo, "calc.py", "# the engine's work, once more\n");
    commit_as_engine(repo, "the engine's work in the first session");
    let out = settle(&m, false).await;
    assert_eq!(out.settled.base, m.seed, "{out:?}");
}

#[tokio::test]
async fn b866_step_an_untracked_file_below_the_records_leaves_the_checkout_as_it_was() {
    let made_in_a_clean_checkout = trigger("b866-untracked-trigger", 0).await;
    let m = made("b866-untracked", 0);
    write(&m.wt.repo, ".ham/research/stray.md", "not tracked\n");
    let out = settle(&m, true).await;
    assert_left_alone(&m, &out, "is not a file of the head");
    assert_eq!(
        out.commit.as_deref().map(str::len),
        Some(made_in_a_clean_checkout.len()),
        "the commit the step computes for the seed is still named: {out:?}"
    );
    assert_eq!(
        std::fs::read_to_string(m.wt.repo.join(".ham/research/stray.md")).unwrap(),
        "not tracked\n"
    );
    assert_eq!(
        git(&m.wt.repo, &["status", "--porcelain"]),
        "?? .ham/research/stray.md"
    );
}

#[tokio::test]
async fn b866_step_a_record_that_differs_from_the_head_leaves_the_checkout_as_it_was() {
    trigger("b866-differs-trigger", 0).await;
    let m = made("b866-differs", 0);
    write(
        &m.wt.repo,
        ".ham/lifecycle/GOAL.md",
        "edited in the checkout\n",
    );
    let out = settle(&m, true).await;
    assert_left_alone(&m, &out, "differs from the head");
    assert_eq!(
        std::fs::read_to_string(m.wt.repo.join(".ham/lifecycle/GOAL.md")).unwrap(),
        "edited in the checkout\n",
        "the edit is not lost"
    );
}

#[tokio::test]
async fn b866_step_more_than_a_thousand_entries_are_left_alone() {
    // 998 red records beside the card and the note are 1,000 entries: handled. One more is left alone.
    trigger("b866-thousand-trigger", MAX_ENTRIES - 2).await;
    let m = made("b866-thousand", MAX_ENTRIES - 1);
    let out = settle(&m, true).await;
    assert_left_alone(&m, &out, "more than 1000 entries");
    assert_eq!(out.commit, None, "the step computes no commit: {out:?}");
    assert_eq!(git(&m.wt.repo, &["status", "--porcelain"]), "");
}

#[tokio::test]
async fn b866_step_a_checkout_an_earlier_invocation_left_at_the_seed_gets_no_commit() {
    let computed = trigger("b866-reused-trigger", 0).await;
    let m = made("b866-reused", 0);
    let out = settle(&m, false).await;
    assert_left_alone(&m, &out, "the checkout was made by an earlier invocation");
    assert_eq!(
        out.commit.as_deref().map(str::len),
        Some(computed.len()),
        "{out:?}"
    );
    assert_eq!(git(&m.wt.repo, &["status", "--porcelain"]), "");
}

#[tokio::test]
async fn b866_step_a_checkout_on_another_branch_is_left_alone() {
    trigger("b866-branch-trigger", 0).await;
    let m = made("b866-branch", 0);
    git(&m.wt.repo, &["checkout", "-q", "-B", "other"]);
    let out = settle(&m, true).await;
    assert_left_alone(&m, &out, "the checkout is not as the bundle left it");
}

#[tokio::test]
async fn b866_step_a_request_that_keeps_the_records_or_names_no_seed_computes_nothing() {
    let m = made("b866-keeps", 0);
    let kept = earlier_records::settle(
        &m.wt,
        &Request {
            head_sha: Some(&m.seed),
            remove: false,
            folder: ".ham",
            agent_data: &m.agent_data,
            follow_up: true,
        },
        &m.seed,
        true,
    )
    .await
    .unwrap();
    assert_left_alone(&m, &kept, "removeEarlierRecords is not true");
    assert_eq!(kept.commit, None);
    let no_seed = earlier_records::settle(
        &m.wt,
        &Request {
            head_sha: None,
            remove: true,
            folder: ".ham",
            agent_data: &m.agent_data,
            follow_up: true,
        },
        &m.seed,
        true,
    )
    .await
    .unwrap();
    assert_left_alone(&m, &no_seed, "names no seed commit");
    assert_eq!(no_seed.commit, None);
}

/// The step takes only the entries of the removed files out of the checkout's index. What git knows about every other tracked file (its
/// size and times) stays, so the next `git status` does not read every tracked file of the repository again.
#[tokio::test]
async fn b866_step_the_index_keeps_what_git_knows_about_the_files_that_stay() {
    let known = |repo: &Path| {
        git(
            repo,
            &["ls-files", "--debug", "--", ".ham/context/INDEX.md"],
        )
    };
    let m = made("b866-index-stat", 0);
    let before = known(&m.wt.repo);
    assert!(
        before.contains("size: 8") && !before.contains("mtime: 0:0"),
        "TRIGGER PRESENT: the clone's index knows the file that stays: {before}"
    );
    let out = settle(&m, true).await;
    assert_eq!(
        Some(out.settled.base.as_str()),
        out.commit.as_deref(),
        "TRIGGER PRESENT: the step made the commit: {out:?}"
    );
    assert_eq!(
        known(&m.wt.repo),
        before,
        "the index entry of a file that stays is as the clone left it"
    );
    assert_eq!(git(&m.wt.repo, &["status", "--porcelain"]), "");
    assert!(
        git(
            &m.wt.repo,
            &["ls-files", "--", ".ham/lifecycle", ".ham/research"]
        )
        .is_empty(),
        "the entries of the removed records are out of the index"
    );
}

/// The line for the log says how long the step took, in seconds: the cost of the step at the start of a run is a number in every log.
#[tokio::test]
async fn b866_step_the_log_line_says_how_long_the_step_took() {
    fn seconds(note: &str) -> f64 {
        let (_, tail) = note
            .rsplit_once("; the step took ")
            .unwrap_or_else(|| panic!("no seconds in: {note}"));
        let number = tail
            .strip_suffix(" s")
            .unwrap_or_else(|| panic!("no unit in: {note}"));
        assert_eq!(
            number.split_once('.').map(|(_, d)| d.len()),
            Some(2),
            "two decimals: {note}"
        );
        number.parse().unwrap()
    }
    // A step that made the commit, and a step that left the checkout alone.
    let m = made("b866-seconds", 0);
    let out = settle(&m, true).await;
    let note = out.settled.note.clone().unwrap();
    assert!(note.starts_with("removed 2 of 2 entries"), "{note}");
    let took = seconds(&note);
    assert!((0.0..600.0).contains(&took), "{note}");
    let m = made("b866-seconds-kept", 0);
    let out = settle(&m, false).await;
    let note = out.settled.note.clone().unwrap();
    assert!(note.starts_with("not removed:"), "{note}");
    assert!(seconds(&note) >= 0.0);
}

/// A seed whose records hold an executable file, a link and a note two folders deep, and a checkout of it as the clone of a bundle
/// leaves one.
fn made_with_a_link_and_a_mode(label: &str) -> Made {
    use std::os::unix::fs::PermissionsExt;
    let dir = common::scratch(label);
    let source = common::python_calc(&dir);
    write(&source, ".ham/lifecycle/GOAL.md", CARD);
    write(
        &source,
        ".ham/lifecycle/red/01-run.sh",
        "#!/bin/sh\nexit 1\n",
    );
    std::fs::set_permissions(
        source.join(".ham/lifecycle/red/01-run.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::os::unix::fs::symlink("../GOAL.md", source.join(".ham/lifecycle/red/card")).unwrap();
    write(&source, ".ham/research/deep/er/01-note.md", "# Note\n");
    write(&source, ".ham/context/INDEX.md", "# Index\n");
    commit_as_engine(&source, "the earlier run");
    let seed = git(&source, &["rev-parse", "HEAD"]);
    let root = dir.join("workspace");
    std::fs::create_dir_all(&root).unwrap();
    let repo = root.join("repo");
    git(
        &dir,
        &[
            "clone",
            "-q",
            source.to_str().unwrap(),
            repo.to_str().unwrap(),
        ],
    );
    git(&repo, &["checkout", "-q", "-B", BRANCH]);
    set_head_modes(&repo.join(".ham"));
    let agent_data = dir.join("agent-data");
    std::fs::create_dir_all(&agent_data).unwrap();
    Made {
        wt: Worktree {
            root,
            repo,
            branch: BRANCH.to_string(),
        },
        seed,
        agent_data,
        source,
    }
}

/// Every regular file below `dir` gets the mode the step writes back for its entry, 0755 for an executable and 0644 for the rest. git
/// checks a file out with the mode its umask leaves (0775 and 0664 under 0002), so without this the modes the case compares came from the
/// umask of the test run.
fn set_head_modes(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = std::fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            set_head_modes(&path);
        } else if meta.is_file() {
            let mode = if meta.permissions().mode() & 0o111 != 0 {
                0o755
            } else {
                0o644
            };
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
    }
}

fn walk_state(repo: &Path, rel: &str, out: &mut Vec<String>) {
    use std::os::unix::fs::PermissionsExt;
    let path = repo.join(rel);
    let meta = std::fs::symlink_metadata(&path).unwrap();
    if meta.file_type().is_symlink() {
        out.push(format!(
            "link {rel} -> {}",
            std::fs::read_link(&path).unwrap().display()
        ));
    } else if meta.is_dir() {
        out.push(format!("dir {rel}"));
        let mut names: Vec<String> = std::fs::read_dir(&path)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        for name in names {
            walk_state(repo, &format!("{rel}/{name}"), out);
        }
    } else {
        out.push(format!(
            "file {rel} {:o} {:?}",
            meta.permissions().mode() & 0o777,
            std::fs::read_to_string(&path).unwrap()
        ));
    }
}

/// Everything of the checkout the step may touch: each path below `.ham` with its kind, mode and content, the index and the head.
fn undo_state(repo: &Path) -> Vec<String> {
    let mut out = Vec::new();
    walk_state(repo, ".ham", &mut out);
    out.push(format!("index {}", git(repo, &["ls-files", "-s"])));
    out.push(format!("head {}", git(repo, &["rev-parse", "HEAD"])));
    out.push(format!(
        "status {:?}",
        git(repo, &["status", "--porcelain"])
    ));
    out
}

/// The undo. The branch cannot be moved (another git holds the lock of its ref), which the step finds only at its last stage, after
/// the files left the work tree and the index was read. Everything is put back as it was: every file with its content and mode, the
/// link, the folders, the index and the head, and the line for the log says so.
#[tokio::test]
async fn b866_step_a_branch_that_cannot_be_moved_puts_the_tree_back() {
    // TRIGGER PRESENT: a seed of the same shape in a checkout whose branch can be moved gets the commit, and all four records leave
    // the tree.
    let free = made_with_a_link_and_a_mode("b866-undo-trigger");
    let out = settle(&free, true).await;
    let made_there = out.commit.clone().expect("the step computes a commit");
    assert_eq!(git(&free.wt.repo, &["rev-parse", "HEAD"]), made_there);
    assert!(!free.wt.repo.join(".ham/lifecycle").exists());
    assert!(!free.wt.repo.join(".ham/research").exists());

    let m = made_with_a_link_and_a_mode("b866-undo");
    let before = undo_state(&m.wt.repo);
    assert!(
        before
            .iter()
            .any(|l| l.starts_with("link .ham/lifecycle/red/card -> ../GOAL.md"))
            && before
                .iter()
                .any(|l| l.starts_with("file .ham/lifecycle/red/01-run.sh 755 ")),
        "TRIGGER PRESENT: a link and an executable file are among the records: {before:#?}"
    );
    // Another git holds the lock of the branch's ref: `update-ref` gives up after its short wait.
    let lock =
        m.wt.repo
            .join(".git/refs/heads")
            .join(format!("{BRANCH}.lock"));
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    std::fs::write(&lock, "").unwrap();
    let out = settle(&m, true).await;
    std::fs::remove_file(&lock).unwrap();
    let note = out.settled.note.clone().unwrap_or_default();
    assert!(
        note.starts_with("not removed: tree put back:"),
        "the line for the log says that the tree was put back: {note}"
    );
    assert_eq!(out.settled.base, m.seed, "the base is the origin: {out:?}");
    let commit = out
        .commit
        .clone()
        .expect("the commit the step computes for the seed is still named");
    assert_eq!(git(&m.wt.repo, &["rev-parse", "HEAD"]), m.seed);
    assert_eq!(
        undo_state(&m.wt.repo),
        before,
        "every file, link, mode, folder and the index are as before"
    );
    assert!(
        git(
            &m.wt.repo,
            &["diff-index", "--cached", "--name-only", "HEAD", "--"]
        )
        .is_empty(),
        "the index is the head's"
    );
    // The lock is gone: the same checkout is still one the step can be made in.
    let again = settle(&m, true).await;
    assert_eq!(again.settled.base, commit, "{again:?}");
    assert_eq!(git(&m.wt.repo, &["rev-parse", "HEAD"]), commit);
}

// Issue 1175 review: the private folder of the run is the worker's own, and its name need not be UTF-8 text. The release before took the
// records out whatever that name was; the message file in that folder goes to git as a path, so a name with the byte 0xff gets the commit.
#[tokio::test]
async fn i1175_step_a_private_folder_whose_name_is_no_utf8_text_gets_the_commit() {
    use std::os::unix::ffi::OsStrExt as _;
    let mut m = made("i1175-private-0xff", 0);
    let odd = m
        .agent_data
        .with_file_name(std::ffi::OsStr::from_bytes(b"agent-data-\xff"));
    std::fs::rename(&m.agent_data, &odd).unwrap();
    assert!(odd.to_str().is_none(), "the folder's name is no UTF-8 text");
    m.agent_data = odd;
    let out = settle(&m, true).await;
    let commit = out
        .commit
        .clone()
        .unwrap_or_else(|| panic!("the step computes a commit: {out:?}"));
    assert_eq!(out.settled.base, commit, "{out:?}");
    assert_eq!(git(&m.wt.repo, &["rev-parse", "HEAD"]), commit);
    assert_eq!(
        git(&m.wt.repo, &["log", "-1", "--format=%s|%P"]),
        format!("{SUBJECT}|{}", m.seed)
    );
    assert!(!m.wt.repo.join(".ham/lifecycle").exists());
    let left: Vec<_> = std::fs::read_dir(&m.agent_data)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "the private files are removed: {left:?}");
}

#[tokio::test]
async fn b866_step_the_private_index_is_gone_after_the_step() {
    let m = made("b866-index", 0);
    settle(&m, true).await;
    let left: Vec<_> = std::fs::read_dir(&m.agent_data)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "the private index is removed: {left:?}");
}

/// The output of a git call with the given author and committer and fixed dates.
fn git_as(
    repo: &Path,
    args: &[&str],
    date: &str,
    author: (&str, &str),
    committer: (&str, &str),
) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_AUTHOR_NAME", author.0)
        .env("GIT_AUTHOR_EMAIL", author.1)
        .env("GIT_COMMITTER_NAME", committer.0)
        .env("GIT_COMMITTER_EMAIL", committer.1)
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

// Issue 1117: the commit an earlier worker made has the seed as its only parent. A commit of the harness with the same tree and message on
// another commit of the run is not taken for it: the base stays the seed.
#[tokio::test]
async fn i1117_step_a_commit_of_the_earlier_message_on_another_parent_is_not_taken() {
    let m = made("i1117-other-parent", 0);
    let first = settle(&m, true).await;
    let computed = first.commit.clone().expect("the step computes a commit");
    let repo = &m.wt.repo;
    let tree = git(repo, &["rev-parse", &format!("{computed}^{{tree}}")]);
    let when = git(repo, &["show", "-s", "--format=%ct", &m.seed]);
    let date = format!("{when} +0000");
    git(repo, &["checkout", "-q", "-B", BRANCH, &m.seed]);
    write(repo, "calc.py", "# the engine's first change\n");
    commit_as_engine(repo, "the engine's first change");
    let between = git(repo, &["rev-parse", "HEAD"]);
    let look_alike = git_as_harness(
        repo,
        &[
            "commit-tree",
            &tree,
            "-p",
            &between,
            "-m",
            MESSAGE_BEFORE_1117,
        ],
        &date,
    );
    git(repo, &["checkout", "-q", "-B", BRANCH, &look_alike]);
    write(repo, "calc.py", "# the engine's work\n");
    commit_as_engine(repo, "the engine's work in the first session");
    let out = settle(&m, false).await;
    assert_eq!(out.settled.base, m.seed, "{out:?}");
}

// Issue 1117: the commit an earlier worker made has the harness as its author and as its committer. A commit on the seed with the same tree,
// message and author but another committer is not taken for it: the base stays the seed.
#[tokio::test]
async fn i1117_step_a_commit_of_the_earlier_message_with_another_committer_is_not_taken() {
    let m = made("i1117-other-committer", 0);
    let first = settle(&m, true).await;
    let computed = first.commit.clone().expect("the step computes a commit");
    let repo = &m.wt.repo;
    let tree = git(repo, &["rev-parse", &format!("{computed}^{{tree}}")]);
    let when = git(repo, &["show", "-s", "--format=%ct", &m.seed]);
    let date = format!("{when} +0000");
    let look_alike = git_as(
        repo,
        &[
            "commit-tree",
            &tree,
            "-p",
            &m.seed,
            "-m",
            MESSAGE_BEFORE_1117,
        ],
        &date,
        ("ham harness", "harness@harness.invalid"),
        ENGINE,
    );
    git(repo, &["checkout", "-q", "-B", BRANCH, &look_alike]);
    write(repo, "calc.py", "# the engine's work\n");
    commit_as_engine(repo, "the engine's work in the first session");
    let out = settle(&m, false).await;
    assert_eq!(out.settled.base, m.seed, "{out:?}");
}

// ---- issue 1175: the message lists the paths that went ----------------------------------------------------------------------------

/// The most paths the message names.
const LISTED: usize = earlier_records::MAX_LISTED;

/// The line of the message that heads its list of paths, and the paths on the lines after it, one a line.
fn listed(repo: &Path, commit: &str) -> (String, Vec<String>) {
    let body = git(repo, &["log", "-1", "--format=%B", commit]);
    let (_, list) = body
        .split_once("\n\nThe ")
        .unwrap_or_else(|| panic!("the message has no list of the files that went: {body}"));
    let mut lines = list.lines();
    let head = format!("The {}", lines.next().unwrap_or_default());
    let paths = lines
        .take_while(|l| !l.is_empty() && !l.starts_with("... and "))
        .map(String::from)
        .collect();
    (head, paths)
}

/// The paths the commit took out, in git's order.
fn went(repo: &Path, commit: &str) -> Vec<String> {
    git(repo, &["show", "--name-only", "--format=", commit])
        .lines()
        .map(String::from)
        .collect()
}

fn body_of(repo: &Path, commit: &str) -> String {
    git(repo, &["log", "-1", "--format=%B", commit])
}

// Issue 1175: the engine of a follow-up reads the commit's message in the history. The message names each path that went, a script a run
// kept under `.ham/lifecycle` among them, and says how to print one; a file that stays is not named.
#[tokio::test]
async fn i1175_step_the_message_names_every_removed_path_with_a_script_among_them() {
    let m = made_with(
        "i1175-paths",
        0,
        &[
            (".ham/lifecycle/mutants.sh", "#!/bin/sh\necho mutants\n"),
            (".ham/lifecycle/red/01-split.txt", "red\n"),
        ],
    );
    let out = settle(&m, true).await;
    let commit = out.commit.clone().expect("the step computes a commit");
    assert_eq!(out.settled.base, commit, "{out:?}");
    let repo = &m.wt.repo;
    let gone = went(repo, &commit);
    assert!(
        gone.iter().any(|p| p == ".ham/lifecycle/mutants.sh"),
        "TRIGGER PRESENT: the script went: {gone:?}"
    );
    let (head, paths) = listed(repo, &commit);
    assert_eq!(head, format!("The {} files that went:", gone.len()));
    assert_eq!(
        paths, gone,
        "the message names each removed path, in git's order"
    );
    let body = body_of(repo, &commit);
    assert!(
        !body.contains(".ham/context/INDEX.md"),
        "a file that stays is not named: {body}"
    );
    assert!(
        body.contains("`git show <this commit>^:<path>` prints one"),
        "{body}"
    );
    // The command the message gives prints the script as the earlier run left it.
    assert_eq!(
        git(
            repo,
            &["show", &format!("{commit}^:.ham/lifecycle/mutants.sh")]
        ),
        "#!/bin/sh\necho mutants"
    );
}

// Issue 1175: past the limit the message names the first paths, in git's order, gives the total and says how to list them all; at the
// limit it names every path and gives no remainder.
#[tokio::test]
async fn i1175_step_past_the_limit_the_message_names_the_first_paths_and_the_total() {
    // The card, the note and the script beside LISTED + 3 red records.
    let m = made_with(
        "i1175-limit",
        LISTED + 3,
        &[(".ham/lifecycle/mutants.sh", "#!/bin/sh\necho mutants\n")],
    );
    let out = settle(&m, true).await;
    let commit = out.commit.clone().expect("the step computes a commit");
    let repo = &m.wt.repo;
    let gone = went(repo, &commit);
    let total = LISTED + 3 + 3;
    assert_eq!(
        gone.len(),
        total,
        "TRIGGER PRESENT: more files went than the limit"
    );
    let (head, paths) = listed(repo, &commit);
    assert_eq!(
        head,
        format!("The {total} files that went, the first {LISTED} of them:")
    );
    assert_eq!(paths, gone[..LISTED], "the first paths, in git's order");
    let body = body_of(repo, &commit);
    assert!(
        body.contains(&format!(
            "... and {} more. `git show --name-only <this commit>` lists all {total}.",
            total - LISTED
        )),
        "{body}"
    );
    assert!(
        !body.contains(&format!("\n{}\n", gone[LISTED])),
        "a path past the limit is not named: {body}"
    );
    assert!(
        body.contains("`git show <this commit>^:<path>` prints one"),
        "{body}"
    );
    // At the limit: the card and the note beside LISTED - 2 red records.
    let m = made("i1175-at-limit", LISTED - 2);
    let out = settle(&m, true).await;
    let commit = out.commit.clone().expect("the step computes a commit");
    let (head, paths) = listed(&m.wt.repo, &commit);
    assert_eq!(head, format!("The {LISTED} files that went:"));
    assert_eq!(paths, went(&m.wt.repo, &commit));
    let body = body_of(&m.wt.repo, &commit);
    assert!(!body.contains("... and "), "{body}");
}

// Issue 1175: the list is part of the message and the message is a function of the seed alone, so the same seed gives the same commit in
// another session (a new clone in another folder), in a repeat call on the same checkout, and in a retry (one more new clone).
#[tokio::test]
async fn i1175_step_the_same_seed_gives_the_same_commit_in_every_session_call_and_retry() {
    let m = made_with(
        "i1175-same",
        LISTED + 1,
        &[(".ham/lifecycle/mutants.sh", "#!/bin/sh\necho mutants\n")],
    );
    let first = settle(&m, true).await;
    let commit = first.commit.clone().expect("the step computes a commit");
    assert_eq!(first.settled.base, commit, "{first:?}");
    let (head, _) = listed(&m.wt.repo, &commit);
    assert!(
        head.ends_with(&format!("the first {LISTED} of them:")),
        "TRIGGER PRESENT: the message lists the paths: {head}"
    );
    // A repeat call on the same checkout makes nothing and takes the same commit as the base.
    let again = settle(&m, false).await;
    assert_eq!(again.settled.base, commit, "{again:?}");
    assert_eq!(again.commit.as_deref(), Some(commit.as_str()));
    assert_eq!(git(&m.wt.repo, &["rev-parse", "HEAD"]), commit);
    // Another session and a retry clone the seed again, each in a folder of its own, and make the same commit.
    for label in ["i1175-same-session-2", "i1175-same-retry"] {
        let other = checkout_again(&m, label);
        let out = settle(&other, true).await;
        assert_eq!(out.settled.base, commit, "{label}: {out:?}");
        assert_eq!(
            git(&other.wt.repo, &["rev-parse", "HEAD"]),
            commit,
            "{label}"
        );
        assert_eq!(
            body_of(&other.wt.repo, &commit),
            body_of(&m.wt.repo, &commit),
            "{label}"
        );
    }
}

/// The message that the workers of releases 5.53 to 5.55 gave the commit, as it was: it names no path. The message of release 5.52 is
/// [`MESSAGE_BEFORE_1117`].
const MESSAGE_BEFORE_1175: &str = "harness: earlier request's records removed from the work tree\n\n\
This run is a follow-up of a run that reported done. Before its first prompt the harness took the lifecycle records of the earlier request \
out of the work tree, so that this request starts with records of its own: every file that only runs wrote in the lifecycle and research \
folders of the records folder, among them the goal card, the run log, the red records, the research notes and any script a run kept there. \
A file a person committed there stays. Nothing is lost: they are in the parent of this commit and in the zip of the earlier run. \
`git show --name-only <this commit>` lists every file that went, and `git show <this commit>^:<path>` prints one. \
`run.remove_earlier_records = false` in ham's config.toml leaves them in place for your runs.\n";

// Issue 1175: the message changed again, so a later session on a newer worker must find the commit that a worker of release 5.52, or of
// releases 5.53 to 5.55, made for the seed with its own message (`made_before`), and take it as the base.
#[tokio::test]
async fn i1175_step_a_later_session_takes_the_commit_a_worker_of_release_5_52_or_5_53_to_5_55_made()
{
    for (label, message) in [
        ("i1175-release-5-52", MESSAGE_BEFORE_1117),
        ("i1175-release-5-53-to-5-55", MESSAGE_BEFORE_1175),
    ] {
        let m = made_with(
            label,
            0,
            &[(".ham/lifecycle/mutants.sh", "#!/bin/sh\necho mutants\n")],
        );
        let first = settle(&m, true).await;
        let computed = first.commit.clone().expect("the step computes a commit");
        let repo = &m.wt.repo;
        let tree = git(repo, &["rev-parse", &format!("{computed}^{{tree}}")]);
        let when = git(repo, &["show", "-s", "--format=%ct", &m.seed]);
        let date = format!("{when} +0000");
        let earlier = git_as_harness(
            repo,
            &["commit-tree", &tree, "-p", &m.seed, "-m", message],
            &date,
        );
        assert_ne!(
            earlier, computed,
            "TRIGGER PRESENT: {label}: the earlier message gives another commit"
        );
        git(repo, &["checkout", "-q", "-B", BRANCH, &earlier]);
        write(repo, "calc.py", "# the engine's work\n");
        commit_as_engine(repo, "the engine's work in the first session");
        let out = settle(&m, false).await;
        assert_eq!(out.settled.base, earlier, "{label}: {out:?}");
        let note = out.settled.note.as_deref().unwrap_or_default();
        assert!(
            note.contains("that took the earlier records out"),
            "{label}: {note}"
        );
    }
}
