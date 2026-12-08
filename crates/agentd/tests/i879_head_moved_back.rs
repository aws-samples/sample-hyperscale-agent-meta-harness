//! Issue 879: the engine leaves the main checkout on another commit, and the run still delivers the tree it ended with.
//!
//! On a test stage a review round ran `git --work-tree=<scratch> checkout -q <base> --` in the main checkout. With no path after `--` that
//! is a switch of HEAD: git wrote the base's files into the scratch folder, set the index to the base's tree and left HEAD detached at the
//! base. The files of the main checkout stayed as they were, so the engine's last commit read as uncommitted changes. The engine reported
//! done.
//!
//! Why the bundle lacked the head: the end sequence commits what the tree holds on HEAD (`git commit`), and on a detached HEAD that commit
//! moves HEAD alone; the run's branch stayed on the engine's commit. The bundle holds the run's branch (`workspace::write_bundle`), and the
//! summary named the end commit as the head, so the delivery found that head in no ref of the bundle and refused the run.
//!
//! The end sequence now puts HEAD back on the run's branch before it commits (`workspace::reattach_head`): the branch keeps the engine's
//! commits, and the end commit records the tree the engine left on top of them. These tests drive that with the host's git, first as a
//! whole run of the in-process driver with the fake engine, whose wrapper makes the move (`WRAP_HEAD_BACK_TO_BASE`), then the step alone.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::HEAD_BACK;
use agentd::workspace::{HeadPlace, Worktree, WsError, commit_turn, prepare_local, reattach_head};
use common::{git, python_calc, scratch};
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::DirectOutcome;

/// A whole run in which the engine commits a file and then moves HEAD back to the commit it started on: the bundle holds the head the
/// summary names, that head holds the engine's commit in its history, and its tree is the tree the engine left.
#[tokio::test(flavor = "multi_thread")]
async fn i879_a_run_whose_engine_moved_head_back_to_the_base_delivers_the_tree_it_ended_with() {
    let d = Direct::start(Opts {
        engine_env: vec![("WRAP_HEAD_BACK_TO_BASE", "1".to_string())],
        ..Opts::default()
    })
    .await;
    d.invoke().await;
    let home = d.agent_data().join("home");
    let read = |name: &str| {
        std::fs::read_to_string(home.join(name))
            .unwrap_or_else(|e| panic!("TRIGGER PRESENT is not shown: {name}: {e}"))
            .trim()
            .to_string()
    };
    let (engine_commit, moved_to, start) = (
        read("head-moved-commit"),
        read("head-moved-to"),
        read("head-start"),
    );
    assert_eq!(
        moved_to, start,
        "TRIGGER PRESENT is not shown: HEAD did not move back to the commit the engine started on"
    );
    println!(
        "TRIGGER PRESENT: the engine committed {engine_commit} and left HEAD detached at {start}, with that commit's changes uncommitted"
    );
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{s:?}");
    let head = s
        .git
        .head_sha
        .clone()
        .unwrap_or_else(|| panic!("no head in the summary: {s:?}"));
    let bundle = d.bundle_file().expect("the bundle was uploaded");
    let heads = git(&d.dir, &["bundle", "list-heads", bundle.to_str().unwrap()]);
    assert!(
        heads
            .lines()
            .any(|l| l == format!("{head} refs/heads/harness/{RUN}/direct")),
        "TRIGGER PRESENT: headSha {head} is not in the bundle the run uploaded; its refs:\n{heads}"
    );
    let clone = d.dir.join("i879-clone");
    git(
        &d.dir,
        &[
            "clone",
            "-q",
            "-b",
            &format!("harness/{RUN}/direct"),
            bundle.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    assert_eq!(git(&clone, &["rev-parse", "HEAD"]), head);
    git(
        &clone,
        &["merge-base", "--is-ancestor", &engine_commit, "HEAD"],
    );
    assert_eq!(
        std::fs::read_to_string(clone.join("KEPT.md")).unwrap(),
        "kept\n"
    );
    // The tree the engine ended with: its own commit and the two edits of the scenario after the move.
    let wt = d.worktree();
    for file in ["KEPT.md", "src/calc.py", "tests/test_calc.py"] {
        assert_eq!(
            std::fs::read(clone.join(file)).unwrap(),
            std::fs::read(wt.join(file)).unwrap(),
            "{file}"
        );
    }
    assert_eq!(
        git(&wt, &["symbolic-ref", "HEAD"]),
        format!("refs/heads/harness/{RUN}/direct")
    );
    // The worker says what it found and did, once.
    let said: Vec<String> = d
        .log
        .lines()
        .into_iter()
        .filter(|l| l.starts_with(HEAD_BACK))
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains(&format!("the engine left a detached HEAD at {start}")),
        "{said:?}"
    );
    assert!(said[0].contains(&engine_commit), "{said:?}");
}

/// A checkout of the python-calc repository on the run's branch, with one commit of the engine on it. Returns the checkout, the commit
/// the run started on and the engine's commit.
async fn checkout(label: &str) -> (Worktree, String, String) {
    let d = scratch(label);
    let src = python_calc(&d);
    let wt = prepare_local(&d.join("ws"), "run879", "a1", &src)
        .await
        .unwrap();
    let start = git(&wt.repo, &["rev-parse", "HEAD"]);
    std::fs::write(wt.repo.join("KEPT.md"), "kept\n").unwrap();
    git(&wt.repo, &["add", "KEPT.md"]);
    git(&wt.repo, &["commit", "-q", "-m", "Add the kept notes"]);
    let work = git(&wt.repo, &["rev-parse", "HEAD"]);
    (wt, start, work)
}

fn branch_of(wt: &Worktree) -> String {
    git(
        &wt.repo,
        &["rev-parse", &format!("refs/heads/{}", wt.branch)],
    )
}

/// The move of the incident, the step alone: the branch keeps the engine's commit, HEAD names the branch, and the end commit records the
/// tree the engine left (its commit and the edit after the move) on top of the branch.
#[tokio::test]
async fn i879_a_head_moved_back_to_the_start_is_put_back_on_the_branch_and_the_end_commit_lands_there()
 {
    let (wt, start, work) = checkout("i879-back").await;
    let scratch_dir = wt.root.join("scratch-start");
    std::fs::create_dir_all(&scratch_dir).unwrap();
    git(
        &wt.repo,
        &[
            &format!("--work-tree={}", scratch_dir.display()),
            "checkout",
            "-q",
            &start,
            "--",
        ],
    );
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD"]), start);
    assert!(
        !git(&wt.repo, &["status", "--porcelain"]).is_empty(),
        "TRIGGER PRESENT is not shown: the engine's commit does not read as uncommitted"
    );
    std::fs::write(wt.repo.join("src/after.py"), "after = 1\n").unwrap();
    let place = reattach_head(&wt).await.unwrap();
    assert_eq!(
        place,
        HeadPlace::Moved {
            left_on: "a detached HEAD".to_string(),
            at: start.clone(),
            branch_at: work.clone(),
            carried: false,
        }
    );
    assert_eq!(
        git(&wt.repo, &["symbolic-ref", "HEAD"]),
        format!("refs/heads/{}", wt.branch)
    );
    // The files the engine committed are tracked again: the end commit's scan of files the engine never added to git (issue 1148)
    // reads untracked names against the index, and the move had left the index at the start's tree.
    let untracked = git(&wt.repo, &["ls-files", "--others", "--exclude-standard"]);
    assert!(
        !untracked.lines().any(|f| f == "KEPT.md"),
        "a file the engine committed reads as never added to git: {untracked}"
    );
    assert!(
        untracked.lines().any(|f| f == "src/after.py"),
        "{untracked}"
    );
    // The index is the one the move left: the end commit stages the files the tree holds.
    let head = commit_turn(&wt, 1).await.unwrap();
    assert_eq!(branch_of(&wt), head);
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD~1"]), work);
    let files = git(&wt.repo, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(
        files.lines().any(|f| f == "KEPT.md") && files.lines().any(|f| f == "src/after.py"),
        "{files}"
    );
    assert_eq!(git(&wt.repo, &["status", "--porcelain"]), "");
}

/// The engine committed on a detached HEAD that descends from the branch: the branch moves forward to it, so those commits are delivered.
#[tokio::test]
async fn i879_commits_made_on_a_detached_head_above_the_branch_are_carried_onto_it() {
    let (wt, _, work) = checkout("i879-ahead").await;
    git(&wt.repo, &["checkout", "-q", "--detach"]);
    std::fs::write(wt.repo.join("AHEAD.md"), "ahead\n").unwrap();
    git(&wt.repo, &["add", "AHEAD.md"]);
    git(&wt.repo, &["commit", "-q", "-m", "Add the notes ahead"]);
    let ahead = git(&wt.repo, &["rev-parse", "HEAD"]);
    assert_eq!(branch_of(&wt), work, "the branch stayed behind");
    let place = reattach_head(&wt).await.unwrap();
    assert_eq!(
        place,
        HeadPlace::Moved {
            left_on: "a detached HEAD".to_string(),
            at: ahead.clone(),
            branch_at: ahead.clone(),
            carried: true,
        }
    );
    assert_eq!(branch_of(&wt), ahead);
    assert_eq!(
        commit_turn(&wt, 1).await.unwrap(),
        ahead,
        "nothing to commit"
    );
}

/// The engine switched to a branch of its own: HEAD names the run's branch again and the branch takes the engine's commits when they
/// descend from it; the engine's branch is left as it is.
#[tokio::test]
async fn i879_a_head_on_another_branch_is_put_back_on_the_run_branch() {
    let (wt, _, _) = checkout("i879-other").await;
    git(&wt.repo, &["checkout", "-q", "-b", "side"]);
    std::fs::write(wt.repo.join("SIDE.md"), "side\n").unwrap();
    git(&wt.repo, &["add", "SIDE.md"]);
    git(&wt.repo, &["commit", "-q", "-m", "Add the side notes"]);
    let side = git(&wt.repo, &["rev-parse", "HEAD"]);
    let place = reattach_head(&wt).await.unwrap();
    assert_eq!(
        place,
        HeadPlace::Moved {
            left_on: "branch side".to_string(),
            at: side.clone(),
            branch_at: side.clone(),
            carried: true,
        }
    );
    assert_eq!(
        git(&wt.repo, &["symbolic-ref", "HEAD"]),
        format!("refs/heads/{}", wt.branch)
    );
    assert_eq!(git(&wt.repo, &["rev-parse", "refs/heads/side"]), side);
}

/// A HEAD on the run's branch is left as it is, and so is the reflog.
#[tokio::test]
async fn i879_a_head_on_the_run_branch_is_left_alone() {
    let (wt, _, work) = checkout("i879-on").await;
    let reflog = git(&wt.repo, &["reflog", "-n", "5"]);
    assert_eq!(reattach_head(&wt).await.unwrap(), HeadPlace::OnBranch);
    assert_eq!(branch_of(&wt), work);
    assert_eq!(git(&wt.repo, &["reflog", "-n", "5"]), reflog);
}

/// A checkout whose `.git` is no longer its own directory gets no git call: the step refuses as every git call of the end sequence does.
#[tokio::test]
async fn i879_a_redirected_git_dir_is_refused() {
    let (wt, _, _) = checkout("i879-redirect").await;
    let real = wt.root.join("gitreal");
    std::fs::rename(wt.repo.join(".git"), &real).unwrap();
    std::fs::write(
        wt.repo.join(".git"),
        format!("gitdir: {}\n", real.display()),
    )
    .unwrap();
    let e = reattach_head(&wt).await.unwrap_err();
    assert!(matches!(e, WsError::Untrusted(_)), "{e:?}");
}
