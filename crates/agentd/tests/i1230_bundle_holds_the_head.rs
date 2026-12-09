//! Issue 1230: the end bundle holds the head the summary names, also when the end could not put HEAD back on the
//! run's branch.
//!
//! A run on a test stage ended blocked in delivery after 11 commits of work: its summary and its final saved copy named the run's head, and
//! its end bundle named the run's branch at the run's base, so the delivery found the head in no ref of the bundle. The engine had left
//! HEAD detached above the branch. The end sequence's first step moves the branch forward to HEAD's
//! commit with `git update-ref`; when that call fails (a lock file of the branch's ref that an ended git left, a reflog path that cannot be
//! written), the step answers an error, the end sequence logs it and commits on the detached HEAD, and the bundle of the branch
//! (`workspace::write_bundle`) holds only the base.
//!
//! These tests end a run the way that run ended: the goal loop's blocked-twice stop, with the engine's HEAD detached above the run's branch
//! and the branch's ref locked, so the branch cannot be moved. The fake engine's wrapper makes the move (`WRAP_HEAD_OFF_LOCKED_BRANCH`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::{BUNDLE_AT_HEAD, HEAD_BACK};
use agentd::workspace::{
    BundledHead, KEPT_REF_PREFIX, Worktree, WsError, prepare_local, write_bundle_at,
};
use common::{git, plugin_folder, python_calc, scratch};
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::DirectOutcome;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The goal settings of `tests/direct_goal.rs`: the plugin folder of the repository and times short enough to run in seconds.
fn settings() -> GoalSettings {
    let m: BTreeMap<String, String> = [
        (
            "AGENTD_GOAL_PLUGIN_DIR",
            plugin_folder().display().to_string(),
        ),
        ("AGENTD_GOAL_POLL_MS", "20".to_string()),
        ("AGENTD_GOAL_SETTLE_MS", "150".to_string()),
        ("AGENTD_GOAL_DEAD_GRACE_MS", "150".to_string()),
        ("AGENTD_GOAL_KICK_AFTER_S", "1".to_string()),
        ("AGENTD_GOAL_DRAIN_S", "3".to_string()),
        ("AGENTD_GOAL_CLEARED_CONFIRM_MS", "200".to_string()),
        ("AGENTD_GOAL_FALLBACK_QUIET_S", "1".to_string()),
        ("AGENTD_GOAL_CLAIM_WAIT_MS", "300".to_string()),
        ("AGENTD_GOAL_EVENTS_EVERY_S", "0".to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

/// A run of the goal loop whose engine leaves HEAD detached above the run's branch, with the branch's ref locked, and whose loop ends on the
/// blocked-twice brake.
async fn blocked_run_off_a_locked_branch() -> Direct {
    let d = Direct::start(Opts {
        scenario: "goal_blocked_twice",
        timeout_s: 60,
        engine_env: vec![("WRAP_HEAD_OFF_LOCKED_BRANCH", "1".to_string())],
        ..Opts::default()
    })
    .await;
    let goal =
        GoalHook::for_engine("cline", settings()).expect("the plugin folder is in the repository");
    let modules: Vec<Arc<dyn DirectHook>> = vec![goal];
    let deps = Deps {
        hooks: Some(Hooks::new(modules)),
        ..Deps::default()
    };
    let _ = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    d
}

/// The run's end: the bundle names the run's branch at the head the summary names, and that head holds the engine's commits.
#[tokio::test(flavor = "multi_thread")]
async fn i1230_a_blocked_run_whose_engine_left_head_off_a_locked_branch_bundles_the_head_the_summary_names()
 {
    let d = blocked_run_off_a_locked_branch().await;
    let home = d.agent_data().join("home");
    let read = |name: &str| {
        std::fs::read_to_string(home.join(name))
            .unwrap_or_else(|e| panic!("TRIGGER PRESENT is not shown: {name}: {e}"))
            .trim()
            .to_string()
    };
    let (start, engine_head, branch) = (
        read("i1230-start"),
        read("i1230-engine-head"),
        read("i1230-branch"),
    );
    let branch_name = format!("harness/{RUN}/direct");
    assert_eq!(
        branch,
        format!("refs/heads/{branch_name}"),
        "TRIGGER PRESENT is not shown: the engine did not start on the run's branch"
    );
    println!(
        "TRIGGER PRESENT: the engine started on {branch} at {start}, left HEAD detached at {engine_head} three commits above it and left the lock of the branch's ref"
    );
    // The ending of the incident: the goal loop's brake on the same BLOCKED: line.
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedOther, "{s:?}");
    let detail = s.detail.clone().unwrap_or_default();
    assert!(detail.contains("Rule: blocked-twice."), "{detail}");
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
            .any(|l| l == format!("{head} refs/heads/{branch_name}")),
        "headSha {head} is not the run's branch in the bundle the run uploaded (the engine's head is {engine_head}, the start {start}); its refs:\n{heads}"
    );
    // What the delivery does with it: the bundle verifies alone, and the head it names holds the engine's commits and its tree.
    let clone = d.dir.join("i1230-clone");
    git(
        &d.dir,
        &[
            "clone",
            "-q",
            "-b",
            &branch_name,
            bundle.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    assert_eq!(git(&clone, &["rev-parse", "HEAD"]), head);
    git(
        &clone,
        &["merge-base", "--is-ancestor", &engine_head, "HEAD"],
    );
    git(&clone, &["merge-base", "--is-ancestor", &start, "HEAD"]);
    for n in 1..=3 {
        assert_eq!(
            std::fs::read_to_string(clone.join(format!("WORK{n}.md"))).unwrap(),
            format!("work {n}\n")
        );
    }
    // The worker says why the bundle names the branch at the head, once; the checkout's own branch is not moved past its lock.
    let said: Vec<String> = d
        .log
        .lines()
        .into_iter()
        .filter(|l| l.starts_with(BUNDLE_AT_HEAD) || l.starts_with(HEAD_BACK))
        .collect();
    println!("the worker said: {said:?}");
    let at_head: Vec<&String> = said
        .iter()
        .filter(|l| l.starts_with(BUNDLE_AT_HEAD))
        .collect();
    assert_eq!(at_head.len(), 1, "{said:?}");
    assert!(at_head[0].contains(&head), "{said:?}");
    assert_eq!(
        git(&d.worktree(), &["rev-parse", &branch]),
        start,
        "the checkout's own branch is moved past its lock"
    );
}

/// A checkout of the python-calc repository on its run's branch. Returns the checkout and the commit it starts on.
async fn checkout(label: &str) -> (Worktree, String, PathBuf) {
    let d = scratch(label);
    let src = python_calc(&d);
    let wt = prepare_local(&d.join("ws"), "run1230", "a1", &src)
        .await
        .unwrap();
    let start = git(&wt.repo, &["rev-parse", "HEAD"]);
    (wt, start, d)
}

/// Detaches HEAD and commits `n` files above it; returns the last commit.
fn commit_detached(wt: &Worktree, n: u32) -> String {
    git(&wt.repo, &["checkout", "-q", "--detach"]);
    for i in 1..=n {
        std::fs::write(wt.repo.join(format!("W{i}.md")), format!("w {i}\n")).unwrap();
        git(&wt.repo, &["add", &format!("W{i}.md")]);
        git(&wt.repo, &["commit", "-q", "-m", &format!("Add w {i}")]);
    }
    git(&wt.repo, &["rev-parse", "HEAD"])
}

fn branch_of(wt: &Worktree) -> String {
    git(
        &wt.repo,
        &["rev-parse", &format!("refs/heads/{}", wt.branch)],
    )
}

fn heads_of(d: &Path, bundle: &Path) -> Vec<String> {
    git(d, &["bundle", "list-heads", bundle.to_str().unwrap()])
        .lines()
        .map(str::to_string)
        .collect()
}

/// The branch stands at the head: the bundle is the branch's, as before.
#[tokio::test]
async fn i1230_a_branch_at_the_head_is_bundled_as_it_is() {
    let (wt, start, d) = checkout("i1230-on").await;
    let out = d.join("out/bundle");
    let place = write_bundle_at(&wt, Some(&start), &out, &d.join("data"))
        .await
        .unwrap();
    assert_eq!(place, BundledHead::OnBranch);
    assert_eq!(
        heads_of(&d, &out),
        [format!("{start} refs/heads/{}", wt.branch)]
    );
}

/// The head descends from the branch and nothing holds the branch: it is moved forward to the head in the checkout and bundled.
#[tokio::test]
async fn i1230_a_branch_below_the_head_is_moved_forward_and_bundled() {
    let (wt, start, d) = checkout("i1230-below").await;
    let head = commit_detached(&wt, 2);
    let out = d.join("out/bundle");
    let place = write_bundle_at(&wt, Some(&head), &out, &d.join("data"))
        .await
        .unwrap();
    assert_eq!(place, BundledHead::Moved { from: Some(start) });
    assert_eq!(branch_of(&wt), head);
    assert_eq!(
        heads_of(&d, &out),
        [format!("{head} refs/heads/{}", wt.branch)]
    );
}

/// The branch's ref is locked: the checkout's branch keeps its commit, the bundle names the branch at the head, verifies alone and
/// holds the head's history; the private repository is gone afterwards.
#[tokio::test]
async fn i1230_a_locked_branch_is_left_alone_and_the_bundle_names_it_at_the_head() {
    let (wt, start, d) = checkout("i1230-locked").await;
    let head = commit_detached(&wt, 3);
    let lock = wt.repo.join(format!(".git/refs/heads/{}.lock", wt.branch));
    std::fs::write(&lock, "stale\n").unwrap();
    let (out, data) = (d.join("out/bundle"), d.join("data"));
    let place = write_bundle_at(&wt, Some(&head), &out, &data)
        .await
        .unwrap();
    let BundledHead::Named { kept, why } = &place else {
        panic!("{place:?}");
    };
    assert_eq!(kept.as_deref(), Some(start.as_str()));
    assert!(why.contains("cannot lock ref"), "{why}");
    assert_eq!(
        branch_of(&wt),
        start,
        "the checkout's branch is not moved past its lock"
    );
    assert!(lock.exists());
    assert_eq!(
        heads_of(&d, &out),
        [format!("{head} refs/heads/{}", wt.branch)]
    );
    let clone = d.join("clone");
    git(
        &d,
        &[
            "clone",
            "-q",
            "-b",
            &wt.branch,
            out.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    assert_eq!(git(&clone, &["rev-parse", "HEAD"]), head);
    git(&clone, &["merge-base", "--is-ancestor", &start, "HEAD"]);
    assert!(!data.join("bundle-of-head.git").exists());
}

/// The head does not hold the branch's commit: the branch is not moved (no commit is dropped from it), and the bundle names the branch at
/// the head first and keeps the branch's commit under the kept ref.
#[tokio::test]
async fn i1230_a_head_beside_the_branch_keeps_the_branch_commit_in_the_bundle() {
    let (wt, start, d) = checkout("i1230-beside").await;
    std::fs::write(wt.repo.join("ON_BRANCH.md"), "kept\n").unwrap();
    git(&wt.repo, &["add", "ON_BRANCH.md"]);
    git(
        &wt.repo,
        &["commit", "-q", "-m", "Add the branch's own notes"],
    );
    let on_branch = branch_of(&wt);
    git(&wt.repo, &["checkout", "-q", "--detach", &start]);
    let head = commit_detached(&wt, 1);
    let out = d.join("out/bundle");
    let place = write_bundle_at(&wt, Some(&head), &out, &d.join("data"))
        .await
        .unwrap();
    assert!(
        matches!(&place, BundledHead::Named { kept: Some(k), .. } if *k == on_branch),
        "{place:?}"
    );
    assert_eq!(branch_of(&wt), on_branch);
    assert_eq!(
        heads_of(&d, &out),
        [
            format!("{head} refs/heads/{}", wt.branch),
            format!("{on_branch} {KEPT_REF_PREFIX}{}", wt.branch)
        ]
    );
}

/// A head that is no full commit id is refused before git is run; no head is the bundle of the branch, as before.
#[tokio::test]
async fn i1230_a_head_that_is_no_commit_id_is_refused_and_no_head_bundles_the_branch() {
    let (wt, start, d) = checkout("i1230-name").await;
    let out = d.join("out/bundle");
    let e = write_bundle_at(&wt, Some("HEAD"), &out, &d.join("data"))
        .await
        .unwrap_err();
    assert!(matches!(e, WsError::Git(_)), "{e:?}");
    assert!(!out.exists());
    assert_eq!(
        write_bundle_at(&wt, None, &out, &d.join("data"))
            .await
            .unwrap(),
        BundledHead::OnBranch
    );
    assert_eq!(
        heads_of(&d, &out),
        [format!("{start} refs/heads/{}", wt.branch)]
    );
}
