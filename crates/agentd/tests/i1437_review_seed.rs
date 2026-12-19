//! Issue 1437: a review of a delivered run whose seed has the shape of a run started with --base <branch>@<commit> on a branch other
//! than main, called through agentd's public API (`earlier_records::settle`, `continue_from::fresh_check`) on checkouts the test made as
//! the clone of a bundle leaves them.
//!
//! The shape: a base commit on a branch other than main (`--base <branch>@<commit>`) that holds an earlier run's records, which only runs
//! of the product committed; the issue-888 commit of the harness that took them out at the first start of the next run (no link to the
//! earlier run, `follow_up: false`); then that run's engine commits, which add its own records and code. That head is the delivered head
//! P. A review run is a follow-up of it: the records step makes one commit whose parent is P and whose tree is P without the run's own
//! records, and the `continue_from` tripwire accepts exactly P and that commit.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::continue_from::fresh_check;
use agentd::direct::earlier_records::{self, Outcome, Request, SUBJECT};
use agentd::workspace::Worktree;
use common::git;
use std::path::{Path, PathBuf};

/// The branch the earlier run was started on: not main.
const START_BRANCH: &str = "f91-head";
/// The branches the two runs work on in their sessions (made-up run ids).
const RUN_BRANCH: &str = "harness/01MA2F1B0000000000000000R1/direct";
const REVIEW_BRANCH: &str = "harness/01MA2REV1EW000000000000R2/direct";
/// The identity the worker gives the repository (`workspace::AGENT_AUTHOR`): the engine's commits carry it.
const ENGINE: (&str, &str) = ("ham agent", "agent@harness.invalid");
/// The red records of the delivered run: with its card and its log, the 11 files the issue counted.
const RED: usize = 9;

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

/// A checkout of `source` at `at` on `branch`, as the clone of a bundle leaves it, and the run's private data folder.
fn checkout(dir: &Path, source: &Path, at: &str, branch: &str) -> (Worktree, PathBuf) {
    let root = dir.join("workspace");
    std::fs::create_dir_all(&root).unwrap();
    let repo = root.join("repo");
    git(
        dir,
        &[
            "clone",
            "-q",
            "--no-local",
            source.to_str().unwrap(),
            repo.to_str().unwrap(),
        ],
    );
    git(&repo, &["checkout", "-q", "-B", branch, at]);
    let agent_data = dir.join("agent-data");
    std::fs::create_dir_all(&agent_data).unwrap();
    (
        Worktree {
            root,
            repo,
            branch: branch.to_string(),
        },
        agent_data,
    )
}

async fn settle(wt: &Worktree, agent_data: &Path, seed: &str, follow_up: bool) -> Outcome {
    earlier_records::settle(
        wt,
        &Request {
            head_sha: Some(seed),
            remove: true,
            folder: ".ham",
            agent_data,
            follow_up,
        },
        seed,
        true,
    )
    .await
    .expect("no undo failed")
}

/// The paths of the tree of `commit`, one a line, in git's order.
fn tree_paths(repo: &Path, commit: &str) -> Vec<String> {
    git(repo, &["ls-tree", "-r", "--name-only", commit])
        .lines()
        .map(str::to_string)
        .collect()
}

/// The delivered run's own records, which the review's step must take out.
fn own_records() -> Vec<String> {
    let mut paths = vec![
        ".ham/lifecycle/GOAL.md".to_string(),
        ".ham/lifecycle/LOG.md".to_string(),
    ];
    paths.extend((0..RED).map(|i| format!(".ham/lifecycle/red/{i:02}-case.txt")));
    paths
}

struct Seed {
    /// The checkout the delivered run worked in: the review clones it.
    source: PathBuf,
    /// The commit `--base <branch>@<commit>` named, the issue-888 commit on it, and the delivered head P.
    start: String,
    no_link: String,
    head: String,
}

/// The delivered head of a run started with `--base f91-head@<commit>`: see the module doc.
async fn delivered_seed(label: &str) -> Seed {
    let dir = common::scratch(label);
    // The repository: main, then the branch the earlier run delivered to, with that run's records and code.
    let origin = common::python_calc(&dir);
    git(&origin, &["checkout", "-q", "-b", START_BRANCH]);
    write(
        &origin,
        ".ham/lifecycle/GOAL.md",
        "# Goal of the earlier run\n",
    );
    write(&origin, ".ham/lifecycle/LOG.md", "RUN | earlier\n");
    write(&origin, ".ham/research/01-earlier.md", "# Earlier note\n");
    write(&origin, "src/earlier.py", "def earlier():\n    return 1\n");
    commit_as_engine(&origin, "the earlier run");
    let start = git(&origin, &["rev-parse", "HEAD"]);
    assert_ne!(
        git(&origin, &["rev-parse", "main"]),
        start,
        "the start commit is on a branch other than main"
    );
    // The delivered run's first session: the issue-888 step takes the earlier run's records out of the work tree (no link to that run).
    let run_dir = dir.join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    let (wt, agent_data) = checkout(&run_dir, &origin, &start, RUN_BRANCH);
    let out = settle(&wt, &agent_data, &start, false).await;
    let no_link = out
        .commit
        .clone()
        .expect("the issue-888 step computes a commit");
    assert_eq!(out.settled.base, no_link, "{out:?}");
    assert_eq!(
        git(&wt.repo, &["log", "-1", "--format=%s|%P"]),
        format!("{SUBJECT}|{start}")
    );
    assert!(!wt.repo.join(".ham/lifecycle/GOAL.md").exists());
    // The engine writes its own records and code, and a person's context index that stays.
    for rel in own_records() {
        write(&wt.repo, &rel, &format!("{rel} of the delivered run\n"));
    }
    write(&wt.repo, ".ham/context/INDEX.md", "# Index\n");
    write(
        &wt.repo,
        "src/calc.py",
        &format!(
            "{}\n\ndef percent_change(a, b):\n    return (b - a) / a * 100\n",
            common::BASE_CALC
        ),
    );
    commit_as_engine(&wt.repo, "Add percent_change");
    write(
        &wt.repo,
        "tests/test_percent.py",
        "def test_percent():\n    pass\n",
    );
    commit_as_engine(&wt.repo, "Test percent_change");
    let head = git(&wt.repo, &["rev-parse", "HEAD"]);
    Seed {
        source: wt.repo.clone(),
        start,
        no_link,
        head,
    }
}

#[tokio::test]
async fn i1437_the_records_step_of_a_review_makes_one_commit_on_a_seed_of_this_shape() {
    let s = delivered_seed("i1437-seed").await;
    let review = common::scratch("i1437-review");
    let (wt, agent_data) = checkout(&review, &s.source, &s.head, REVIEW_BRANCH);
    let out = settle(&wt, &agent_data, &s.head, true).await;
    let made = out.commit.clone().expect("the step computes a commit");
    assert_eq!(
        out.settled.base, made,
        "the review's work starts on it: {out:?}"
    );
    assert_ne!(made, s.head);
    let repo = &wt.repo;
    assert_eq!(git(repo, &["rev-parse", "HEAD"]), made);
    // Its parent is the seed (`git rev-parse HEAD^` prints P), its subject the harness's, its author the harness.
    assert_eq!(git(repo, &["rev-parse", "HEAD^"]), s.head);
    assert_eq!(
        git(repo, &["log", "-1", "--format=%s|%an|%P"]),
        format!("{SUBJECT}|ham harness|{}", s.head)
    );
    // Its tree is the seed's minus the delivered run's own records: the 11 files of the issue, nothing else.
    let gone = own_records();
    assert_eq!(gone.len(), 11);
    let want: Vec<String> = tree_paths(repo, &s.head)
        .into_iter()
        .filter(|p| !gone.contains(p))
        .collect();
    assert_eq!(tree_paths(repo, &made), want);
    let mut removed: Vec<String> = git(repo, &["diff", "--name-status", &s.head, &made])
        .lines()
        .map(str::to_string)
        .collect();
    removed.sort();
    let mut expected: Vec<String> = gone.iter().map(|p| format!("D\t{p}")).collect();
    expected.sort();
    assert_eq!(removed, expected, "only deletions of those records");
    assert!(repo.join(".ham/context/INDEX.md").is_file());
    assert!(repo.join("tests/test_percent.py").is_file());
    assert_eq!(git(repo, &["status", "--porcelain"]), "");
    // The reviewed diff B..P is untouched: P is in the history, and the earlier commits are its ancestors.
    for ancestor in [&s.start, &s.no_link, &s.head] {
        git(repo, &["merge-base", "--is-ancestor", ancestor, "HEAD"]);
    }
}

#[tokio::test]
async fn i1437_fresh_check_accepts_the_seed_and_that_commit_and_refuses_any_other() {
    let s = delivered_seed("i1437-check").await;
    let review = common::scratch("i1437-check-review");
    let (wt, agent_data) = checkout(&review, &s.source, &s.head, REVIEW_BRANCH);
    let repo = wt.repo.clone();
    // Before the step: HEAD is the seed, and the seed is accepted with or without the commit the step computes.
    fresh_check(&repo, &s.head, Some(&s.head), None)
        .await
        .unwrap();
    let out = settle(&wt, &agent_data, &s.head, true).await;
    let made = out.commit.clone().expect("the step computes a commit");
    // After the step: HEAD is that commit; the step found the seed, and a second invocation finds the commit.
    fresh_check(&repo, &s.head, Some(&s.head), Some(&made))
        .await
        .unwrap();
    fresh_check(&repo, &s.head, Some(&made), Some(&made))
        .await
        .unwrap();
    fresh_check(&repo, &s.head, None, Some(&made))
        .await
        .unwrap();
    // Without the commit the step computes, HEAD at it is refused.
    let e = fresh_check(&repo, &s.head, Some(&s.head), None)
        .await
        .unwrap_err();
    assert!(e.contains("not the seed commit"), "{e}");
    // A found head that is neither is refused, whatever HEAD is.
    for other in [&s.start, &s.no_link] {
        let e = fresh_check(&repo, &s.head, Some(other), Some(&made))
            .await
            .unwrap_err();
        assert!(e.contains(&other[..12]), "{e}");
    }
    // A HEAD at any other commit is refused: the issue-888 commit, the start commit, an engine commit, a child of the harness commit.
    let engine_parent = git(&repo, &["rev-parse", &format!("{}^", s.head)]);
    for other in [&s.no_link, &s.start, &engine_parent] {
        git(&repo, &["checkout", "-q", other]);
        let e = fresh_check(&repo, &s.head, None, Some(&made))
            .await
            .unwrap_err();
        assert!(e.contains(&other[..12]), "{e}");
    }
    git(&repo, &["checkout", "-q", &made]);
    write(&repo, "review/FINDINGS.md", "# Review\n");
    commit_as_engine(&repo, "a commit on the harness commit");
    let child = git(&repo, &["rev-parse", "HEAD"]);
    let e = fresh_check(&repo, &s.head, None, Some(&made))
        .await
        .unwrap_err();
    assert!(e.contains(&child[..12]), "{e}");
}
