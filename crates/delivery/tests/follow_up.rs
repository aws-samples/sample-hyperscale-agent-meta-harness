//! `repo-gateway push-pr` for a follow-up run: the pull request of a run that continues an earlier run's delivered commit
//! shows only the new work, points where the old run's branch says it should, and links to the old pull request (and back).
//!
//! The three cases of the maintainers' sentence, each with real git over the CodeCommit fake's bare repositories:
//! - the old branch still points at the commit that run delivered: the new pull request targets the destination of the old run's pull
//!   request and the old one is closed after the link (issue 1403; it stacked on the old branch before, which a record of that time still does);
//! - the old work was merged, or the branch was deleted: it targets the destination branch of the old run's pull request;
//! - the old branch is alive but moved: a delivery conflict, no pull request, nothing pushed.
//!
//! The fake refuses what CodeCommit refuses (the same source and destination, a changed request under one token, a comment on a pull
//! request of another repository, a commit that does not exist); the tests at the end hold the fake to the API reference.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::checks::{pr_console_url, pull_request_id_in};
use delivery::error::DeliveryError;
use delivery::follow_up::{Aim, Facts, FollowUp, FollowUpIntent, FollowUpOpened, Plan, decide};
use delivery::gateway::{
    AimBase, CodeCommit, Gateway, GatewayRequest, NewComment, NewPullRequest, PushPrOutput,
    PushPrRequest,
};
use delivery::git::Git;
use harness_protocol::store::s3::verified_bundle_key;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const AT: u64 = 1_790_337_600;
/// The earlier run; `RUN` (from `common`) is the follow-up run.
const OLD: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X4Z";
/// A third run, for a pull request that is not the earlier run's.
const THIRD: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X5A";

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    remotes_dir: PathBuf,
    gw: Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>,
}

fn world() -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let remotes_dir = root.join("codecommit");
    let work = root.join("work");
    let home = root.join("home");
    for d in [&remotes_dir, &work, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes_dir),
        allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes_dir),
        git: Git::new("git", &home),
        stage: "live".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: work,
        gitleaks_bin: common_gitleaks_bin(),
        clock: || AT,
        repo_names: Default::default(),
        throttle: Default::default(),
    };
    World {
        _tmp: tmp,
        root,
        remotes_dir,
        gw,
    }
}

fn bare(w: &World) -> PathBuf {
    w.remotes_dir.join(format!("{FIXTURE}.git"))
}

fn request(run: &str, head: &str, follow_up: Option<FollowUp>) -> PushPrRequest {
    PushPrRequest {
        run_id: run.into(),
        target: format!("cc:{FIXTURE}").parse().unwrap(),
        head_sha: head.into(),
        title: "ham: add percent_change".into(),
        description: "Run description.".into(),
        comments: vec!["| table |".into()],
        source_ref: None,
        follow_up,
        aim_base: None,
        workflow_files: false,
        workflow_base: None,
        risk_base: None,
    }
}

/// What the first run left in the repository and what the follow-up run delivers.
struct Delivered {
    work: PathBuf,
    /// `main` of the repository.
    base: String,
    /// The commit the old run delivered (PR 1, `harness/OLD` to `main`).
    old_head: String,
    /// The follow-up run's head: `old_head` and one more commit.
    new_head: String,
    /// The link of PR 1.
    old_url: String,
}

fn bundle_of(w: &World, work: &Path, run: &str) -> String {
    let f = w.root.join(format!("{run}.bundle"));
    let head = verified_bundle(work, run, &f);
    w.gw.blobs
        .insert(&verified_bundle_key(run), std::fs::read(&f).unwrap());
    head
}

/// The fixture repository with `main` (two commits). The old run delivered a commit through the real `push-pr` (PR 1), and the
/// follow-up run's verified bundle holds that commit and one more. The repository has the root `buildspec.yml` that the pull-request
/// check runs, so the check rule is attached to both pull requests.
async fn after_first_delivery(w: &World) -> Delivered {
    after_first_delivery_with(w, true).await
}

async fn after_first_delivery_with(w: &World, build_file: bool) -> Delivered {
    let first_files: &[(&str, &str)] = if build_file {
        &[
            ("calc.py", "def add(a, b):\n    return a + b\n"),
            ("buildspec.yml", "version: 0.2\n"),
        ]
    } else {
        &[("calc.py", "def add(a, b):\n    return a + b\n")]
    };
    let (work, shas) = work_repo(
        &w.root,
        "fixture-work",
        &[
            first_files,
            &[("tests/test_calc.py", "from calc import add\n")],
        ],
    );
    publish(&work, &w.remotes_dir, FIXTURE);
    let base = shas[1].clone();
    commit(
        &work,
        &[("notes.md", Some("- percent_change\n"))],
        "old work",
    );
    let old_head = bundle_of(w, &work, OLD);
    let first = w.gw.push_pr(&request(OLD, &old_head, None)).await.unwrap();
    assert_eq!(first.pull_request_id, "1");
    commit(&work, &[("README.md", Some("# calc\n"))], "follow-up work");
    let new_head = bundle_of(w, &work, RUN);
    Delivered {
        work,
        base,
        old_head,
        new_head,
        old_url: first.url,
    }
}

fn follow(d: &Delivered) -> FollowUp {
    FollowUp {
        run_id: OLD.into(),
        head_sha: d.old_head.clone(),
        pull_request_url: Some(d.old_url.clone()),
    }
}

fn pr_of_new_run(w: &World) -> (NewPullRequest, delivery::gateway::PullRequestInfo) {
    w.gw.codecommit
        .prs
        .lock()
        .unwrap()
        .iter()
        .find(|(p, _)| p.client_request_token == format!("hamh-pr-{RUN}"))
        .cloned()
        .expect("the follow-up run opened a pull request")
}

fn comments_on(w: &World, id: &str) -> Vec<NewComment> {
    w.gw.codecommit
        .comments
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.pull_request_id == id)
        .cloned()
        .collect()
}

/// The note on a pull request that targets another branch than main: it says why no check is attached and claims nothing
/// about the work (root invariant 1), and it is a legal, short comment.
fn not_main_note(content: &str) {
    for part in [
        "No pull request check is attached.",
        "does not target main",
        "hamh-prcheck-required",
        "does not block merging",
        "Review the changes yourself",
    ] {
        assert!(content.contains(part), "{part}: {content}");
    }
    assert_eq!(harness_protocol::direct::banned_claim_word(content), None);
    delivery::checks::check_comment(content).unwrap();
    assert!(content.len() < 600, "a short note: {}", content.len());
}

/// The no-check note of the pull request `id`, if it has one.
fn no_check_note_of(w: &World, id: &str) -> Option<String> {
    comments_on(w, id)
        .into_iter()
        .find(|c| c.client_request_token == format!("hamh-pr-{RUN}-nocheck"))
        .map(|c| c.content)
}

fn opened(out: &PushPrOutput) -> &FollowUpOpened {
    out.follow_up
        .as_ref()
        .expect("a follow-up run reports where it points")
}

fn conflict(r: Result<PushPrOutput, DeliveryError>) -> String {
    match r {
        Err(DeliveryError::Refused(m)) => m,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn invalid(r: Result<PushPrOutput, DeliveryError>) -> String {
    match r {
        Err(DeliveryError::Invalid(m)) => m,
        other => panic!("expected an invalid request, got {other:?}"),
    }
}

/// Nothing of the follow-up run reached the repository: no branch, no pull request, no comment.
fn nothing_delivered(w: &World) {
    let r = refs(&bare(w));
    assert!(
        !r.contains_key(&format!("refs/heads/harness/{RUN}")),
        "the branch of the follow-up run was pushed: {r:?}"
    );
    assert!(
        w.gw.codecommit
            .prs
            .lock()
            .unwrap()
            .iter()
            .all(|(p, _)| p.client_request_token != format!("hamh-pr-{RUN}")),
        "a pull request was opened"
    );
    assert!(
        w.gw.codecommit.comments.lock().unwrap().iter().all(|c| !c
            .client_request_token
            .starts_with(&format!("hamh-pr-{RUN}"))),
        "a comment was posted"
    );
}

// ---- the three cases --------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn while_the_old_branch_holds_the_delivered_commit_the_new_pull_request_targets_main_and_closes_the_old_one()
 {
    let w = world();
    let d = after_first_delivery(&w).await;
    let out =
        w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
            .await
            .unwrap();

    let r = refs(&bare(&w));
    assert_eq!(
        r.get(&format!("refs/heads/harness/{RUN}")),
        Some(&d.new_head)
    );
    assert_eq!(
        r.get(&format!("refs/heads/harness/{OLD}")),
        Some(&d.old_head),
        "the old branch is untouched"
    );
    assert_eq!(r.get("refs/heads/main"), Some(&d.base), "main is untouched");

    let (pr, info) = pr_of_new_run(&w);
    assert_eq!(pr.source_ref, format!("refs/heads/harness/{RUN}"));
    // Issue 1403: the destination of the old pull request, so one pull request per line of work stays open.
    assert_eq!(pr.destination_ref, "refs/heads/main");
    assert_eq!(
        info.destination_commit, d.base,
        "the list of changes starts at main: the old run's changes and the new ones"
    );
    assert_eq!(info.source_commit, d.new_head);

    assert_eq!(
        opened(&out),
        &FollowUpOpened {
            destination_ref: "refs/heads/main".into(),
            aim: Aim::OldBranch,
            old_pull_request_id: Some("1".into()),
            old_pull_request_linked: true,
            old_pull_request_closed: true,
        }
    );
    // A pull request into main gets the PR check rule like any other, and no not-main note.
    assert_eq!(
        out.approval_rules,
        vec!["hamh-prcheck-required".to_string()]
    );
    assert!(
        w.gw.codecommit.rules.lock().unwrap().contains_key(&(
            out.pull_request_id.clone(),
            "hamh-prcheck-required".to_string()
        )),
        "the rule on the new pull request"
    );
    assert_eq!(no_check_note_of(&w, &out.pull_request_id), None);
    // The old pull request into main keeps its rule, and it is closed.
    assert!(
        w.gw.codecommit
            .rules
            .lock()
            .unwrap()
            .contains_key(&("1".to_string(), "hamh-prcheck-required".to_string()))
    );
    assert!(
        !w.gw
            .codecommit
            .prs
            .lock()
            .unwrap()
            .iter()
            .find(|(_, i)| i.pull_request_id == "1")
            .unwrap()
            .1
            .open,
        "the old pull request is closed"
    );
}

#[tokio::test]
async fn a_follow_up_without_a_root_build_file_gets_the_note_once_and_still_links_the_old_pull_request()
 {
    // No root buildspec.yml, no check rule; each pull request gets one note, and the follow-up comments and links are as before.
    let w = world();
    let d = after_first_delivery_with(&w, false).await;
    let out =
        w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
            .await
            .unwrap();
    assert!(out.approval_rules.is_empty());
    assert!(w.gw.codecommit.rules.lock().unwrap().is_empty());
    assert!(opened(&out).old_pull_request_linked);
    let tokens = |id: &str| -> Vec<String> {
        comments_on(&w, id)
            .into_iter()
            .map(|c| c.client_request_token)
            .collect()
    };
    // PR 2 (this run): its table, the note, then the follow-up note; PR 1: its table and its note, then the link to PR 2.
    assert_eq!(
        tokens("2"),
        [
            format!("hamh-pr-{RUN}-c0"),
            format!("hamh-pr-{RUN}-nocheck"),
            format!("hamh-pr-{RUN}-follow-up")
        ]
    );
    assert_eq!(
        tokens("1"),
        [
            format!("hamh-pr-{OLD}-c0"),
            format!("hamh-pr-{OLD}-nocheck"),
            format!("hamh-pr-{RUN}-link")
        ]
    );
}

#[tokio::test]
async fn a_merged_old_pull_request_sends_the_new_one_to_the_destination_of_the_old_one() {
    for squash in [false, true] {
        let w = world();
        let d = after_first_delivery(&w).await;
        // The user merged PR 1 in the console and left the branch where it was.
        w.gw.codecommit.merge_pull_request("1", squash);
        assert_eq!(
            refs(&bare(&w)).get(&format!("refs/heads/harness/{OLD}")),
            Some(&d.old_head),
            "the merge left the branch (squash {squash})"
        );
        let out =
            w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
                .await
                .unwrap();
        let (pr, _) = pr_of_new_run(&w);
        assert_eq!(pr.destination_ref, "refs/heads/main", "squash {squash}");
        assert_eq!(opened(&out).aim, Aim::Merged, "squash {squash}");
        assert!(opened(&out).old_pull_request_linked, "squash {squash}");
    }
}

#[tokio::test]
async fn work_that_reached_the_destination_branch_by_git_alone_counts_as_merged() {
    // The user merged harness/OLD into main with git: PR 1 still reads OPEN, the branch still holds the delivered commit, and `main`
    // has the commit in its history.
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit.set_branch(FIXTURE, "main", &d.old_head);
    let out =
        w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
            .await
            .unwrap();
    let (pr, _) = pr_of_new_run(&w);
    assert_eq!(pr.destination_ref, "refs/heads/main");
    assert_eq!(opened(&out).aim, Aim::Merged);
}

#[tokio::test]
async fn a_deleted_old_branch_sends_the_new_pull_request_to_the_destination_of_the_old_one() {
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit
        .delete_branch(FIXTURE, &format!("harness/{OLD}"));
    let out =
        w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
            .await
            .unwrap();
    let (pr, info) = pr_of_new_run(&w);
    assert_eq!(pr.destination_ref, "refs/heads/main");
    assert_eq!(info.destination_commit, d.base);
    assert_eq!(opened(&out).aim, Aim::Deleted);
    assert_eq!(opened(&out).old_pull_request_id.as_deref(), Some("1"));
    // The branch of the follow-up run carries the old work with it: the push brought the commits the repository no longer had.
    assert_eq!(
        refs(&bare(&w)).get(&format!("refs/heads/harness/{RUN}")),
        Some(&d.new_head)
    );
}

#[tokio::test]
async fn a_moved_old_branch_is_a_delivery_conflict_and_nothing_is_delivered() {
    // Someone pushed one more commit to harness/OLD after the old run delivered, and a second case moved it to an unrelated commit.
    for variant in ["a descendant", "another line of history"] {
        let w = world();
        let d = after_first_delivery(&w).await;
        let moved = if variant == "a descendant" {
            let c = commit(&d.work, &[("late.md", Some("late\n"))], "someone's edit");
            // `commit` ran in the work repository; the bare repository gets the object through a fetch of the work branch.
            git(
                &bare(&w),
                &[
                    "fetch",
                    "-q",
                    d.work.to_str().unwrap(),
                    "HEAD:refs/hamh/late",
                ],
            );
            c
        } else {
            git(&d.work, &["checkout", "-q", "--orphan", "elsewhere"]);
            let c = commit(&d.work, &[("other.md", Some("other\n"))], "unrelated");
            git(
                &bare(&w),
                &[
                    "fetch",
                    "-q",
                    d.work.to_str().unwrap(),
                    "HEAD:refs/hamh/other",
                ],
            );
            c
        };
        w.gw.codecommit
            .set_branch(FIXTURE, &format!("harness/{OLD}"), &moved);
        let m = conflict(
            w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
                .await,
        );
        for want in [
            "delivery conflict",
            &format!("harness/{OLD}"),
            &d.old_head[..12],
            &moved[..12],
        ] {
            assert!(m.contains(want), "{variant}: {want} in {m}");
        }
        assert!(
            !["verified", "tested", "gated", "evaluated"]
                .iter()
                .any(|b| m.to_lowercase().contains(b)),
            "the harness claims nothing about the work: {m}"
        );
        nothing_delivered(&w);
    }
}

// ---- the destination of the old pull request -------------------------------------------------------------------------------

#[tokio::test]
async fn an_old_pull_request_aimed_at_another_branch_sends_the_new_one_there() {
    // The old run was itself a follow-up whose pull request targeted harness/THIRD; its branch is gone, harness/THIRD lives.
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit
        .set_branch(FIXTURE, &format!("harness/{THIRD}"), &d.base);
    w.gw.codecommit.edit_pull_request("1", |i| {
        i.destination_ref = format!("refs/heads/harness/{THIRD}");
    });
    w.gw.codecommit
        .delete_branch(FIXTURE, &format!("harness/{OLD}"));
    let out =
        w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
            .await
            .unwrap();
    let (pr, _) = pr_of_new_run(&w);
    assert_eq!(pr.destination_ref, format!("refs/heads/harness/{THIRD}"));
    assert_eq!(opened(&out).aim, Aim::Deleted);
}

#[tokio::test]
async fn a_destination_branch_that_is_gone_too_is_a_delivery_conflict() {
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit.edit_pull_request("1", |i| {
        i.destination_ref = format!("refs/heads/harness/{THIRD}");
    });
    w.gw.codecommit
        .delete_branch(FIXTURE, &format!("harness/{OLD}"));
    let m = conflict(
        w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
            .await,
    );
    assert!(
        m.contains("delivery conflict")
            && m.contains(&format!("harness/{THIRD}"))
            && m.contains("no longer exists"),
        "{m}"
    );
    nothing_delivered(&w);
}

#[tokio::test]
async fn an_old_run_that_opened_no_pull_request_leaves_main_as_the_destination_and_nothing_to_link()
{
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit
        .delete_branch(FIXTURE, &format!("harness/{OLD}"));
    let mut f = follow(&d);
    f.pull_request_url = None;
    let out =
        w.gw.push_pr(&request(RUN, &d.new_head, Some(f)))
            .await
            .unwrap();
    let (pr, _) = pr_of_new_run(&w);
    assert_eq!(pr.destination_ref, "refs/heads/main");
    let o = opened(&out);
    assert_eq!(
        (
            o.aim,
            o.old_pull_request_id.as_deref(),
            o.old_pull_request_linked
        ),
        (Aim::Deleted, None, false)
    );
    assert!(
        comments_on(&w, "1")
            .iter()
            .all(|c| !c.client_request_token.contains(RUN)),
        "no link was posted on the old pull request"
    );
}

// ---- the links --------------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_two_pull_requests_link_to_each_other() {
    let w = world();
    let d = after_first_delivery(&w).await;
    let out =
        w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
            .await
            .unwrap();
    // Issue 1403: the new pull request targets main, the destination of the old one, so it carries the check rule and no no-check
    // note. Its comments: the table comment, then a comment that names the old pull request, the branch it targets and why.
    assert_eq!(
        out.approval_rules,
        vec!["hamh-prcheck-required".to_string()]
    );
    let on_new = comments_on(&w, &out.pull_request_id);
    assert_eq!(on_new.len(), 2, "{on_new:?}");
    assert_eq!(on_new[0].content, "| table |");
    assert_eq!(
        (
            on_new[0].before_commit_id.as_str(),
            on_new[0].after_commit_id.as_str()
        ),
        (d.base.as_str(), d.new_head.as_str()),
        "the table starts at main, where the list of changes starts"
    );
    assert!(
        on_new
            .iter()
            .all(|c| c.client_request_token != format!("hamh-pr-{RUN}-nocheck")),
        "{on_new:?}"
    );
    assert_eq!(
        on_new[1].client_request_token,
        format!("hamh-pr-{RUN}-follow-up")
    );
    let note = &on_new[1].content;
    for want in [
        d.old_url.as_str(),
        OLD,
        &format!("harness/{OLD}"),
        &d.old_head[..12],
        "targets main",
    ] {
        assert!(note.contains(want), "{want} in {note}");
    }
    // Old pull request: a comment with the link to the new one, on its own two commits.
    let on_old = comments_on(&w, "1");
    let link = on_old
        .iter()
        .find(|c| c.client_request_token == format!("hamh-pr-{RUN}-link"))
        .expect("the old pull request links to the new one");
    assert!(
        link.content.contains(&out.url) && link.content.contains(RUN),
        "{}",
        link.content
    );
    assert_eq!(
        (
            link.before_commit_id.as_str(),
            link.after_commit_id.as_str()
        ),
        (d.base.as_str(), d.old_head.as_str())
    );
}

#[tokio::test]
async fn a_merged_old_pull_request_whose_commits_read_equal_is_linked_through_its_merge_base() {
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit.merge_pull_request("1", false);
    // After a fast-forward merge the destination tip can be the source commit; a comment needs two different commits.
    w.gw.codecommit.edit_pull_request("1", |i| {
        i.destination_commit = i.source_commit.clone();
    });
    let out =
        w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
            .await
            .unwrap();
    assert!(opened(&out).old_pull_request_linked);
    let link = &comments_on(&w, "1")
        .into_iter()
        .find(|c| c.client_request_token == format!("hamh-pr-{RUN}-link-mb"))
        .expect("the merge-base pair has its own token");
    assert_eq!(link.before_commit_id, d.base, "the merge base");
    assert_eq!(link.after_commit_id, d.old_head);
}

#[tokio::test]
async fn an_old_pull_request_that_takes_no_comment_does_not_stop_the_new_one() {
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit.merge_pull_request("1", false);
    // Every pair of commits the old pull request reports is equal: CodeCommit refuses any comment on it.
    w.gw.codecommit.edit_pull_request("1", |i| {
        i.destination_commit = i.source_commit.clone();
        i.merge_base = i.source_commit.clone();
    });
    let out =
        w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
            .await
            .unwrap();
    let o = opened(&out);
    assert!(!o.old_pull_request_linked);
    assert_eq!(o.aim, Aim::Merged);
    let (_, _) = pr_of_new_run(&w);
    // The new pull request still names the old one, so the link exists on one side.
    let on_new = comments_on(&w, &out.pull_request_id);
    assert!(
        on_new.iter().any(|c| c.content.contains(&d.old_url)),
        "{on_new:?}"
    );
}

#[tokio::test]
async fn a_second_delivery_of_the_same_follow_up_posts_nothing_twice() {
    let w = world();
    let d = after_first_delivery(&w).await;
    let req = request(RUN, &d.new_head, Some(follow(&d)));
    let a = w.gw.push_pr(&req).await.unwrap();
    let comments_after_one = w.gw.codecommit.comments.lock().unwrap().len();
    let b = w.gw.push_pr(&req).await.unwrap();
    assert_eq!(a.pull_request_id, b.pull_request_id);
    assert_eq!(
        w.gw.codecommit.prs.lock().unwrap().len(),
        2,
        "PR 1 and PR 2"
    );
    assert_eq!(
        w.gw.codecommit.comments.lock().unwrap().len(),
        comments_after_one
    );
    // Issue 1403: the first delivery closed the old pull request; the second reads it CLOSED, closes nothing and answers the rest the same.
    let (first, second) = (opened(&a), opened(&b));
    assert!(first.old_pull_request_closed);
    assert!(!second.old_pull_request_closed);
    assert_eq!(
        &FollowUpOpened {
            old_pull_request_closed: true,
            ..second.clone()
        },
        first
    );
    assert_eq!(a.approval_rules, b.approval_rules);
    assert_eq!(a.comments, b.comments);
}

// ---- refused before anything is read or pushed -----------------------------------------------------------------------------

#[tokio::test]
async fn a_follow_up_member_that_cannot_be_right_is_invalid_before_any_read_or_push() {
    let w = world();
    let d = after_first_delivery(&w).await;
    let reads = w.gw.blobs.reads.lock().unwrap().len();
    let calls = w.gw.codecommit.calls().len();
    let bad = |edit: &dyn Fn(&mut FollowUp)| {
        let mut f = follow(&d);
        edit(&mut f);
        request(RUN, &d.new_head, Some(f))
    };
    for (what, req) in [
        ("the run itself", bad(&|f| f.run_id = RUN.into())),
        ("not a ULID", bad(&|f| f.run_id = "not-a-ulid".into())),
        ("a short head", bad(&|f| f.head_sha = "abc".into())),
        (
            "an upper-case head",
            bad(&|f| f.head_sha = d.old_head.to_uppercase()),
        ),
        (
            "a link that is not ours",
            bad(&|f| {
                f.pull_request_url = Some("https://example.invalid/pull-requests/1/details".into())
            }),
        ),
        (
            "a link of another repository",
            bad(&|f| f.pull_request_url = Some(pr_console_url("hamh-e2e-other-20260925", "1"))),
        ),
        (
            "a link with a text id",
            bad(&|f| f.pull_request_url = Some(pr_console_url(FIXTURE, "1x"))),
        ),
    ] {
        let m = invalid(w.gw.push_pr(&req).await);
        assert!(!m.is_empty(), "{what}");
    }
    assert_eq!(
        w.gw.blobs.reads.lock().unwrap().len(),
        reads,
        "no read of the bucket"
    );
    assert_eq!(w.gw.codecommit.calls().len(), calls, "no CodeCommit call");
    nothing_delivered(&w);
}

#[tokio::test]
async fn a_pull_request_that_is_not_the_old_runs_is_invalid_and_nothing_is_pushed() {
    // PR 2: a pull request of another branch of the same repository. PR ids are global, so the link of PR 1 could be edited to it.
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit
        .set_branch(FIXTURE, &format!("harness/{THIRD}"), &d.old_head);
    w.gw.codecommit
        .create_pull_request(&NewPullRequest {
            repository: FIXTURE.into(),
            title: "t".into(),
            description: "d".into(),
            source_ref: format!("refs/heads/harness/{THIRD}"),
            destination_ref: "refs/heads/main".into(),
            client_request_token: format!("hamh-pr-{THIRD}"),
        })
        .await
        .unwrap();
    let mut f = follow(&d);
    f.pull_request_url = Some(pr_console_url(FIXTURE, "2"));
    let m = invalid(w.gw.push_pr(&request(RUN, &d.new_head, Some(f))).await);
    assert!(m.contains("2") && m.contains(OLD), "{m}");
    nothing_delivered(&w);
}

#[tokio::test]
async fn a_pull_request_of_another_repository_is_invalid() {
    let w = world();
    let d = after_first_delivery(&w).await;
    // The same ids in a second repository.
    let other = "hamh-e2e-other-20260925";
    git(
        &w.remotes_dir,
        &[
            "clone",
            "-q",
            "--bare",
            bare(&w).to_str().unwrap(),
            w.remotes_dir.join(format!("{other}.git")).to_str().unwrap(),
        ],
    );
    w.gw.codecommit
        .create_pull_request(&NewPullRequest {
            repository: other.into(),
            title: "t".into(),
            description: "d".into(),
            source_ref: format!("refs/heads/harness/{OLD}"),
            destination_ref: "refs/heads/main".into(),
            client_request_token: "x".into(),
        })
        .await
        .unwrap();
    let mut f = follow(&d);
    f.pull_request_url = Some(pr_console_url(FIXTURE, "2"));
    let m = invalid(w.gw.push_pr(&request(RUN, &d.new_head, Some(f))).await);
    assert!(m.contains(other) || m.contains("repository"), "{m}");
    nothing_delivered(&w);
}

// ---- the wire and the unchanged run ----------------------------------------------------------------------------------------

#[test]
fn the_request_reads_its_follow_up_member_off_the_wire_and_refuses_unknown_members() {
    let wire = |extra: Value| {
        let mut v = json!({
            "operation": "push-pr", "runId": RUN, "target": format!("cc:{FIXTURE}"), "headSha": "a".repeat(40),
            "title": "t", "description": "d"
        });
        v["followUp"] = extra;
        serde_json::from_value::<GatewayRequest>(v)
    };
    let ok = wire(json!({"runId": OLD, "headSha": "b".repeat(40), "pullRequestUrl": pr_console_url(FIXTURE, "7")})).unwrap();
    let GatewayRequest::PushPr(r) = ok else {
        panic!("a push-pr request")
    };
    assert_eq!(
        r.follow_up,
        Some(FollowUp {
            run_id: OLD.into(),
            head_sha: "b".repeat(40),
            pull_request_url: Some(pr_console_url(FIXTURE, "7")),
        })
    );
    let bare_one = wire(json!({"runId": OLD, "headSha": "b".repeat(40)})).unwrap();
    assert!(matches!(
        bare_one,
        GatewayRequest::PushPr(PushPrRequest {
            follow_up: Some(FollowUp {
                pull_request_url: None,
                ..
            }),
            ..
        })
    ));
    assert!(wire(json!({"runId": OLD, "headSha": "b".repeat(40), "branch": "x"})).is_err());
}

#[tokio::test]
async fn a_run_that_continues_nothing_is_delivered_as_before() {
    let w = world();
    let d = after_first_delivery(&w).await;
    // PR 1 of the old run is the run that continues nothing: main as destination, no follow-up member in the answer.
    let (pr, _) = w.gw.codecommit.prs.lock().unwrap()[0].clone();
    assert_eq!(pr.destination_ref, "refs/heads/main");
    let out =
        w.gw.push_pr(&request(RUN, &d.new_head, None))
            .await
            .unwrap();
    assert!(out.follow_up.is_none());
    assert!(
        !serde_json::to_value(&out)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("followUp")
    );
    let (pr, _) = pr_of_new_run(&w);
    assert_eq!(pr.destination_ref, "refs/heads/main");
}

// ---- the link in a console URL ----------------------------------------------------------------------------------------------

#[test]
fn the_pull_request_id_is_read_only_from_the_link_this_crate_writes() {
    assert_eq!(
        pull_request_id_in(&pr_console_url(FIXTURE, "405"), FIXTURE).as_deref(),
        Some("405")
    );
    for (what, url) in [
        (
            "another repository",
            pr_console_url("hamh-e2e-other", "405"),
        ),
        ("a text id", pr_console_url(FIXTURE, "4o5")),
        ("an empty id", pr_console_url(FIXTURE, "")),
        ("a very long id", pr_console_url(FIXTURE, &"7".repeat(40))),
        ("an id with a path", pr_console_url(FIXTURE, "1/../2")),
        (
            "another page",
            pr_console_url(FIXTURE, "405").replace("/details", "/activity"),
        ),
        (
            "another host",
            pr_console_url(FIXTURE, "405").replace("console.aws.amazon.com", "example.invalid"),
        ),
        (
            "a trailing query",
            format!("{}?x=1", pr_console_url(FIXTURE, "405")),
        ),
        (
            "a trailing space",
            format!("{} ", pr_console_url(FIXTURE, "405")),
        ),
        ("nothing", String::new()),
    ] {
        assert_eq!(pull_request_id_in(&url, FIXTURE), None, "{what}: {url}");
    }
}

// ---- the decision, by itself ------------------------------------------------------------------------------------------------

fn facts<'a>(old_tip: Option<&'a str>, dest_tip: Option<&'a str>, merged: bool) -> Facts<'a> {
    Facts {
        old_run: OLD,
        recorded_head: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        old_branch_tip: old_tip,
        destination_ref: "refs/heads/main",
        destination_tip: dest_tip,
        merged,
    }
}

#[test]
fn the_decision_table() {
    let h = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let other = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let dest = "refs/heads/main".to_string();
    let old = format!("refs/heads/harness/{OLD}");
    let open = |r: &str, aim| Plan::Open {
        destination_ref: r.to_string(),
        aim,
    };
    // The branch holds the delivered commit (issue 1403): the destination of the old pull request, or the old branch when it is gone.
    assert_eq!(
        decide(&facts(Some(h), Some(other), false)),
        open(&dest, Aim::OldBranch)
    );
    assert_eq!(
        decide(&facts(Some(h), None, false)),
        open(&old, Aim::OldBranch),
        "a destination that is gone stacks on the old branch"
    );
    // Merged, with the branch kept, moved or deleted.
    assert_eq!(
        decide(&facts(Some(h), Some(other), true)),
        open(&dest, Aim::Merged)
    );
    assert_eq!(
        decide(&facts(Some(other), Some(other), true)),
        open(&dest, Aim::Merged),
        "merged outranks a moved branch"
    );
    assert_eq!(
        decide(&facts(None, Some(other), true)),
        open(&dest, Aim::Merged)
    );
    // Deleted and not merged.
    assert_eq!(
        decide(&facts(None, Some(other), false)),
        open(&dest, Aim::Deleted)
    );
    // Alive but moved.
    let Plan::Conflict(m) = decide(&facts(Some(other), Some(other), false)) else {
        panic!("moved is a conflict")
    };
    assert!(m.starts_with("delivery conflict"), "{m}");
    // A destination that is gone is a conflict whenever it is needed.
    for f in [facts(None, None, false), facts(Some(h), None, true)] {
        let Plan::Conflict(m) = decide(&f) else {
            panic!("a missing destination is a conflict: {f:?}")
        };
        assert!(m.contains("no longer exists") && m.contains("main"), "{m}");
    }
}

// ---- the fake holds to the API reference ------------------------------------------------------------------------------------

#[tokio::test]
async fn the_fake_refuses_what_codecommit_refuses() {
    let w = world();
    let d = after_first_delivery(&w).await;
    let cc = &w.gw.codecommit;
    let pr = |src: &str, dest: &str, token: &str| NewPullRequest {
        repository: FIXTURE.into(),
        title: "t".into(),
        description: "d".into(),
        source_ref: src.into(),
        destination_ref: dest.into(),
        client_request_token: token.into(),
    };
    // SourceAndDestinationAreSameException.
    let e = cc
        .create_pull_request(&pr("refs/heads/main", "refs/heads/main", "t1"))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Invalid(m) if m.contains("SourceAndDestinationAreSameException")),
        "{e}"
    );
    // InvalidReferenceNameException: a bare branch name is not a reference.
    let e = cc
        .create_pull_request(&pr("harness/x", "refs/heads/main", "t2"))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Invalid(m) if m.contains("InvalidReferenceNameException")),
        "{e}"
    );
    // IdempotencyParameterMismatchException: the token of PR 1 with another destination.
    let e = cc
        .create_pull_request(&pr(
            &format!("refs/heads/harness/{OLD}"),
            &format!("refs/heads/harness/{RUN}"),
            &format!("hamh-pr-{OLD}"),
        ))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Invalid(m) if m.contains("IdempotencyParameterMismatchException")),
        "{e}"
    );
    // The same parameters return the first pull request.
    let (sent, _) = cc.prs.lock().unwrap()[0].clone();
    let first = cc.create_pull_request(&sent).await.unwrap();
    assert_eq!(first.pull_request_id, "1");
    // RepositoryNotAssociatedWithPullRequestException.
    let note = |repo: &str, id: &str, before: &str, after: &str| NewComment {
        repository: repo.into(),
        pull_request_id: id.into(),
        before_commit_id: before.into(),
        after_commit_id: after.into(),
        content: "c".into(),
        client_request_token: format!("tok-{repo}-{id}"),
    };
    let e = cc
        .post_comment(&note("hamh-e2e-other", "1", &d.base, &d.old_head))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Invalid(m) if m.contains("RepositoryNotAssociatedWithPullRequestException")),
        "{e}"
    );
    // PullRequestDoesNotExistException and CommitDoesNotExistException are the races the adapter retries.
    let e = cc
        .post_comment(&note(FIXTURE, "99", &d.base, &d.old_head))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Unavailable(m) if m.contains("PullRequestDoesNotExistException")),
        "{e}"
    );
    let e = cc
        .post_comment(&note(FIXTURE, "1", &"c".repeat(40), &d.old_head))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Unavailable(m) if m.contains("CommitDoesNotExistException")),
        "{e}"
    );
    // GetPullRequest of an id nobody made.
    let e = cc.get_pull_request("99").await.unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Unavailable(m) if m.contains("PullRequestDoesNotExistException")),
        "{e}"
    );
    // GetPullRequest answers the fields a follow-up reads.
    let got = cc.get_pull_request("1").await.unwrap();
    assert_eq!(
        (
            got.repository.as_str(),
            got.source_ref.as_str(),
            got.destination_ref.as_str(),
            got.merged
        ),
        (
            FIXTURE,
            format!("refs/heads/harness/{OLD}").as_str(),
            "refs/heads/main",
            false
        )
    );
    assert_eq!(got.merge_base, d.base);
}

// ---- review findings ---------------------------------------------------------

#[tokio::test]
async fn a_follow_up_head_the_new_head_does_not_descend_from_is_invalid_and_nothing_is_pushed() {
    // Every Open plan lists the changes since the recorded commit; if that commit is not in the history of the new head, any list is wrong.
    let w = world();
    let d = after_first_delivery(&w).await;
    let mut f = follow(&d);
    f.head_sha = "f".repeat(40);
    let m = invalid(w.gw.push_pr(&request(RUN, &d.new_head, Some(f))).await);
    assert!(m.contains("history") && m.contains(&"f".repeat(12)), "{m}");
    nothing_delivered(&w);
}

#[tokio::test]
async fn the_link_on_the_old_pull_request_tries_the_documented_pair_first() {
    // CreatePullRequest's destination commit is the pair the harness has proven live on new pull requests; the merge base is the fallback.
    let w = world();
    let d = after_first_delivery(&w).await;
    let first_commit = git(&bare(&w), &["rev-parse", &format!("{}~1", d.base)]);
    w.gw.codecommit.edit_pull_request("1", |i| {
        i.merge_base = first_commit.clone();
    });
    w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
        .await
        .unwrap();
    let link = comments_on(&w, "1")
        .into_iter()
        .find(|c| c.client_request_token == format!("hamh-pr-{RUN}-link"))
        .expect("posted with the destination pair");
    assert_eq!(
        link.before_commit_id, d.base,
        "the destination commit, not the merge base"
    );
    assert!(
        !comments_on(&w, "1")
            .iter()
            .any(|c| c.client_request_token == format!("hamh-pr-{RUN}-link-mb")),
        "the fallback pair was not needed"
    );
}

#[tokio::test]
async fn after_a_squash_merge_the_new_pull_request_says_its_list_repeats_the_old_changes() {
    // A squash merge puts the old work in main under a new commit, so the commits of the old run are not in main's history and the new pull
    // request lists them again (their content merges cleanly). The note says so; after a fast-forward merge it says nothing of the kind.
    for (squash, repeats) in [(true, true), (false, false)] {
        let w = world();
        let d = after_first_delivery(&w).await;
        w.gw.codecommit.merge_pull_request("1", squash);
        let out =
            w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
                .await
                .unwrap();
        let note = comments_on(&w, &out.pull_request_id)
            .into_iter()
            .map(|c| c.content)
            .find(|c| c.contains("Follow-up of run"))
            .unwrap();
        assert_eq!(
            note.contains("squash") && note.contains("listed again"),
            repeats,
            "squash {squash}: {note}"
        );
    }
}

#[tokio::test]
async fn the_note_does_not_claim_a_merged_pull_request_when_only_the_history_says_so() {
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit.set_branch(FIXTURE, "main", &d.old_head);
    let mut f = follow(&d);
    f.pull_request_url = None;
    let out =
        w.gw.push_pr(&request(RUN, &d.new_head, Some(f)))
            .await
            .unwrap();
    let note = comments_on(&w, &out.pull_request_id)
        .into_iter()
        .map(|c| c.content)
        .find(|c| c.contains("Follow-up of run"))
        .unwrap();
    assert!(note.contains("already in main"), "{note}");
    assert!(!note.contains("is merged"), "{note}");
}

// ---- issue 1114: a run that is no follow-up and started from another branch than main --------------------------------------------------------

/// The branch the run started from, `harness/OLD`, with the commit it had then: the commit the old run delivered.
fn started_from(d: &Delivered) -> AimBase {
    AimBase {
        branch_ref: format!("refs/heads/harness/{OLD}"),
        sha: d.old_head.clone(),
        pull_request_url: None,
    }
}

fn based(head: &str, aim: Option<AimBase>) -> PushPrRequest {
    let mut r = request(RUN, head, None);
    r.aim_base = aim;
    r
}

fn notes_of(w: &World, id: &str) -> String {
    comments_on(w, id)
        .iter()
        .map(|c| c.content.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn i1114_a_run_started_from_a_branch_opens_its_pull_request_into_that_branch() {
    let w = world();
    let d = after_first_delivery(&w).await;
    let out =
        w.gw.push_pr(&based(&d.new_head, Some(started_from(&d))))
            .await
            .unwrap();
    let (pr, info) = pr_of_new_run(&w);
    assert_eq!(pr.destination_ref, format!("refs/heads/harness/{OLD}"));
    assert_eq!(
        info.destination_commit, d.old_head,
        "the list of changes starts at the commit the run started from"
    );
    assert!(out.follow_up.is_none());
    assert!(!notes_of(&w, &out.pull_request_id).contains("targets `main`"));
    // Issue 610: the PR check starts only for a pull request into main, so this one gets no rule and the note.
    assert!(out.approval_rules.is_empty(), "{:?}", out.approval_rules);
    not_main_note(&no_check_note_of(&w, &out.pull_request_id).expect("the note"));
    // Without the member the pull request targets main, as before, and carries the rule.
    let w = world();
    let d = after_first_delivery(&w).await;
    let out = w.gw.push_pr(&based(&d.new_head, None)).await.unwrap();
    assert_eq!(pr_of_new_run(&w).0.destination_ref, "refs/heads/main");
    assert_eq!(out.approval_rules, ["hamh-prcheck-required"]);
    assert_eq!(no_check_note_of(&w, &out.pull_request_id), None);
}

#[tokio::test]
async fn i1114_a_branch_that_moved_on_keeps_the_aim() {
    let w = world();
    let d = after_first_delivery(&w).await;
    // Someone pushed one more commit to the branch after the run started from it: the run's own head does not hold it.
    git(&d.work, &["checkout", "-q", "-b", "late", &d.old_head]);
    let later = commit(&d.work, &[("late.md", Some("late\n"))], "someone's edit");
    git(
        &bare(&w),
        &[
            "fetch",
            "-q",
            d.work.to_str().unwrap(),
            "HEAD:refs/hamh/late",
        ],
    );
    w.gw.codecommit
        .set_branch(FIXTURE, &format!("harness/{OLD}"), &later);
    w.gw.push_pr(&based(&d.new_head, Some(started_from(&d))))
        .await
        .unwrap();
    assert_eq!(
        pr_of_new_run(&w).0.destination_ref,
        format!("refs/heads/harness/{OLD}")
    );
}

#[tokio::test]
async fn i1114_a_deleted_branch_sends_the_pull_request_to_main_with_a_note() {
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit
        .delete_branch(FIXTURE, &format!("harness/{OLD}"));
    let out =
        w.gw.push_pr(&based(&d.new_head, Some(started_from(&d))))
            .await
            .unwrap();
    assert_eq!(pr_of_new_run(&w).0.destination_ref, "refs/heads/main");
    let notes = notes_of(&w, &out.pull_request_id);
    assert_eq!(
        out.comments,
        comments_on(&w, &out.pull_request_id).len(),
        "the count names every comment posted, the note on the base among them"
    );
    for want in [
        &format!("harness/{OLD}") as &str,
        "no longer exists",
        "targets `main`",
    ] {
        assert!(notes.contains(want), "{want} in {notes}");
    }
}

#[tokio::test]
async fn i1114_a_rewritten_branch_sends_the_pull_request_to_main_with_a_note() {
    let w = world();
    let d = after_first_delivery(&w).await;
    git(&d.work, &["checkout", "-q", "--orphan", "elsewhere"]);
    let other = commit(&d.work, &[("other.md", Some("other\n"))], "unrelated");
    git(
        &bare(&w),
        &[
            "fetch",
            "-q",
            d.work.to_str().unwrap(),
            "HEAD:refs/hamh/other",
        ],
    );
    w.gw.codecommit
        .set_branch(FIXTURE, &format!("harness/{OLD}"), &other);
    let out =
        w.gw.push_pr(&based(&d.new_head, Some(started_from(&d))))
            .await
            .unwrap();
    assert_eq!(pr_of_new_run(&w).0.destination_ref, "refs/heads/main");
    let notes = notes_of(&w, &out.pull_request_id);
    assert_eq!(
        out.comments,
        comments_on(&w, &out.pull_request_id).len(),
        "the count names every comment posted, the note on the base among them"
    );
    for want in [
        &format!("harness/{OLD}") as &str,
        &d.old_head[..12],
        "no longer holds",
        "targets `main`",
    ] {
        assert!(notes.contains(want), "{want} in {notes}");
    }
}

#[tokio::test]
async fn i1114_an_aim_that_is_no_branch_other_than_main_or_comes_with_a_follow_up_is_refused_before_anything_is_pushed()
 {
    for (branch_ref, sha) in [
        ("refs/heads/main", None),
        ("refs/tags/v1", None),
        ("harness/x", None),
        ("refs/heads/harness/x", Some("not-a-sha")),
    ] {
        let w = world();
        let d = after_first_delivery(&w).await;
        let aim = AimBase {
            branch_ref: branch_ref.into(),
            sha: sha.map_or_else(|| d.old_head.clone(), str::to_string),
            pull_request_url: None,
        };
        let m = invalid(w.gw.push_pr(&based(&d.new_head, Some(aim))).await);
        assert!(m.contains("aimBase"), "{branch_ref}: {m}");
        nothing_delivered(&w);
    }
    let w = world();
    let d = after_first_delivery(&w).await;
    let mut both = request(RUN, &d.new_head, Some(follow(&d)));
    both.aim_base = Some(started_from(&d));
    let m = invalid(w.gw.push_pr(&both).await);
    assert!(m.contains("aimBase") && m.contains("followUp"), "{m}");
    nothing_delivered(&w);
}

#[test]
fn i1114_the_request_reads_aim_base_and_refuses_an_unknown_member_inside_it() {
    let v = json!({"operation": "push-pr", "runId": RUN, "target": format!("cc:{FIXTURE}"), "headSha": "a".repeat(40),
        "title": "t", "description": "d", "aimBase": {"ref": format!("refs/heads/harness/{OLD}"), "sha": "b".repeat(40)}});
    let r: GatewayRequest = serde_json::from_value(v.clone()).unwrap();
    let GatewayRequest::PushPr(p) = r else {
        panic!("{v}")
    };
    assert_eq!(
        p.aim_base.unwrap().branch_ref,
        format!("refs/heads/harness/{OLD}")
    );
    let mut bad = v;
    bad["aimBase"]["extra"] = json!(1);
    assert!(serde_json::from_value::<GatewayRequest>(bad).is_err());
}

// Issue 1114: the commit of an aim is a whole commit id: a short id of 12 characters is refused before anything is pushed.
#[tokio::test]
async fn i1114_an_aim_whose_commit_is_a_short_id_is_refused_before_anything_is_pushed() {
    let w = world();
    let d = after_first_delivery(&w).await;
    let aim = AimBase {
        branch_ref: format!("refs/heads/harness/{OLD}"),
        sha: d.old_head[..12].to_string(),
        pull_request_url: None,
    };
    let m = invalid(w.gw.push_pr(&based(&d.new_head, Some(aim))).await);
    assert!(m.contains("aimBase sha"), "{m}");
    nothing_delivered(&w);
}

// Issue 1114: an aim whose commit the repository does not hold is a branch that no longer holds the start commit: the pull request targets
// main with the note, and git is never asked whether a commit it does not know is an ancestor.
#[tokio::test]
async fn i1114_an_aim_whose_commit_the_repository_does_not_hold_sends_the_pull_request_to_main_with_a_note()
 {
    let w = world();
    let d = after_first_delivery(&w).await;
    let aim = AimBase {
        branch_ref: format!("refs/heads/harness/{OLD}"),
        sha: "e".repeat(40),
        pull_request_url: None,
    };
    let out = w.gw.push_pr(&based(&d.new_head, Some(aim))).await.unwrap();
    assert_eq!(pr_of_new_run(&w).0.destination_ref, "refs/heads/main");
    let notes = notes_of(&w, &out.pull_request_id);
    assert!(notes.contains("no longer holds"), "{notes}");
}

// ---- issue 1161 point 11: a run started from an earlier run's branch whose pull request is merged ---------------------------------------------

/// The aim of a run started from `harness/OLD`, with the link of the earlier run's pull request (PR 1) as the delivery plan reads it.
fn started_from_with_pr(d: &Delivered) -> AimBase {
    AimBase {
        pull_request_url: Some(d.old_url.clone()),
        ..started_from(d)
    }
}

// A squash merge leaves `harness/OLD` where it was, so the branch still holds the start commit; a pull request into it would merge into a
// branch whose work is already in main. The pull request targets main and a comment says why, and that the earlier changes are listed again.
#[tokio::test]
async fn i1161_after_a_squash_merge_of_the_earlier_pull_request_the_pull_request_targets_main_and_says_why()
 {
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit.merge_pull_request("1", true);
    let out =
        w.gw.push_pr(&based(&d.new_head, Some(started_from_with_pr(&d))))
            .await
            .unwrap();
    assert_eq!(pr_of_new_run(&w).0.destination_ref, "refs/heads/main");
    let notes = notes_of(&w, &out.pull_request_id);
    for want in [
        &format!("harness/{OLD}") as &str,
        &d.old_url,
        "is merged",
        "squash",
        "targets `main`",
        "listed again",
    ] {
        assert!(notes.contains(want), "{want} in {notes}");
    }
    assert_eq!(
        out.comments,
        comments_on(&w, &out.pull_request_id).len(),
        "the count names every comment posted, the note on the base among them"
    );
}

// Any merge sends the pull request to main: after a fast-forward merge the earlier commits are in main's history, so the note says the pull
// request was merged and does not say that its changes are listed again.
#[tokio::test]
async fn i1161_after_a_plain_merge_of_the_earlier_pull_request_the_pull_request_targets_main() {
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit.merge_pull_request("1", false);
    let out =
        w.gw.push_pr(&based(&d.new_head, Some(started_from_with_pr(&d))))
            .await
            .unwrap();
    assert_eq!(pr_of_new_run(&w).0.destination_ref, "refs/heads/main");
    let notes = notes_of(&w, &out.pull_request_id);
    assert!(
        notes.contains("is merged") && notes.contains("targets `main`"),
        "{notes}"
    );
    assert!(!notes.contains("listed again"), "{notes}");
}

// The earlier pull request still open: the pull request stays on the branch, with no note, as before.
#[tokio::test]
async fn i1161_an_open_earlier_pull_request_keeps_the_aim_at_the_branch() {
    let w = world();
    let d = after_first_delivery(&w).await;
    let out =
        w.gw.push_pr(&based(&d.new_head, Some(started_from_with_pr(&d))))
            .await
            .unwrap();
    assert_eq!(
        pr_of_new_run(&w).0.destination_ref,
        format!("refs/heads/harness/{OLD}")
    );
    assert!(!notes_of(&w, &out.pull_request_id).contains("targets `main`"));
}

// The link is read only as the link of the earlier run's own pull request: one of another repository, or a pull request whose source is not
// the branch the run started from, is refused before anything is pushed; the link is accepted only with an aim at `harness/<runId>`.
#[tokio::test]
async fn i1161_a_link_that_is_not_the_pull_request_of_the_branch_is_refused_before_anything_is_pushed()
 {
    let w = world();
    let d = after_first_delivery(&w).await;
    let mut aim = started_from_with_pr(&d);
    aim.pull_request_url = Some(pr_console_url("hamh-e2e-other", "1"));
    let m = invalid(w.gw.push_pr(&based(&d.new_head, Some(aim))).await);
    assert!(m.contains("aimBase.pullRequestUrl"), "{m}");
    nothing_delivered(&w);

    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit.edit_pull_request("1", |i| {
        i.source_ref = format!("refs/heads/harness/{THIRD}");
    });
    let m = invalid(
        w.gw.push_pr(&based(&d.new_head, Some(started_from_with_pr(&d))))
            .await,
    );
    assert!(m.contains(&format!("harness/{OLD}")), "{m}");
    nothing_delivered(&w);

    let w = world();
    let d = after_first_delivery(&w).await;
    let aim = AimBase {
        branch_ref: "refs/heads/release/2.0".into(),
        sha: d.old_head.clone(),
        pull_request_url: Some(d.old_url.clone()),
    };
    let m = invalid(w.gw.push_pr(&based(&d.new_head, Some(aim))).await);
    assert!(m.contains("aimBase.pullRequestUrl"), "{m}");
    nothing_delivered(&w);
}

#[test]
fn i1161_the_request_reads_the_link_of_the_earlier_pull_request_in_aim_base() {
    let v = json!({"operation": "push-pr", "runId": RUN, "target": format!("cc:{FIXTURE}"), "headSha": "a".repeat(40),
        "title": "t", "description": "d", "aimBase": {"ref": format!("refs/heads/harness/{OLD}"), "sha": "b".repeat(40),
        "pullRequestUrl": pr_console_url(FIXTURE, "1")}});
    let GatewayRequest::PushPr(p) = serde_json::from_value(v).unwrap() else {
        panic!("push-pr")
    };
    assert_eq!(
        p.aim_base.unwrap().pull_request_url,
        Some(pr_console_url(FIXTURE, "1"))
    );
}

//
// A fast-forward merge (the destination moves to the earlier run's commit), a three-way merge (a merge commit on a destination that took
// other work meanwhile), a squash merge (one new commit that holds the earlier tree; the earlier commits are not in the destination's
// history) and a branch deleted without a merge. Each case asserts where the pull request points, what its description says and what the
// comment on it says. The gateway does not try to find the squash commit and stack on it.

/// The part of the squash sentence that the description and the comment both carry.
const I457_SQUASH: &str = "is merged by a squash";
const I457_REPEATS: &str = "listed again";

/// The follow-up note on the new pull request (the comment that names the earlier run).
fn i457_note_of(w: &World, out: &PushPrOutput) -> String {
    comments_on(w, &out.pull_request_id)
        .into_iter()
        .map(|c| c.content)
        .find(|c| c.contains("Follow-up of run"))
        .expect("the follow-up note")
}

async fn i457_deliver(w: &World, d: &Delivered) -> PushPrOutput {
    w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(d))))
        .await
        .unwrap()
}

/// The user merged pull request 1 with a merge commit after other work landed on `main`: `main` gets one commit of its own, then a merge
/// commit whose parents are that commit and the earlier run's head; the pull request reports the merge.
fn i457_merge_three_way(w: &World) {
    let clone = w.root.join("three-way");
    git(
        &w.root,
        &[
            "clone",
            "-q",
            bare(w).to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    git(&clone, &["checkout", "-q", "main"]);
    commit(&clone, &[("other.md", Some("other work\n"))], "other work");
    git(
        &clone,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            "Merge harness/OLD",
            &format!("origin/harness/{OLD}"),
        ],
    );
    git(&clone, &["push", "-q", "origin", "main"]);
    w.gw.codecommit.edit_pull_request("1", |i| i.merged = true);
}

#[tokio::test]
async fn i457_a_squash_merge_puts_the_repeat_sentence_in_the_description_and_the_comment() {
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit.merge_pull_request("1", true);
    let out = i457_deliver(&w, &d).await;
    let (pr, info) = pr_of_new_run(&w);
    assert_eq!(pr.destination_ref, "refs/heads/main");
    assert_eq!(opened(&out).aim, Aim::Merged);
    // The earlier commits are not in main's history: the list starts below them and repeats their changes.
    assert_eq!(info.merge_base, d.base);
    assert!(
        pr.description.starts_with("Run description."),
        "{}",
        pr.description
    );
    assert!(
        pr.description
            .contains(&format!("The pull request of run {OLD} {I457_SQUASH}"))
            && pr.description.contains(I457_REPEATS),
        "the description says the list repeats the earlier changes: {}",
        pr.description
    );
    let note = i457_note_of(&w, &out);
    assert!(
        note.contains(I457_SQUASH) && note.contains(I457_REPEATS),
        "the comment says it too: {note}"
    );
}

#[tokio::test]
async fn i457_a_fast_forward_merge_keeps_the_description_as_it_was() {
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit.merge_pull_request("1", false);
    assert_eq!(
        refs(&bare(&w)).get("refs/heads/main"),
        Some(&d.old_head),
        "main moved to the earlier run's commit"
    );
    let out = i457_deliver(&w, &d).await;
    let (pr, info) = pr_of_new_run(&w);
    assert_eq!(pr.destination_ref, "refs/heads/main");
    assert_eq!(opened(&out).aim, Aim::Merged);
    assert_eq!(info.merge_base, d.old_head, "only the new work is listed");
    assert_eq!(pr.description, "Run description.");
    let note = i457_note_of(&w, &out);
    assert!(
        note.contains("is merged and its commits are in the history of main"),
        "{note}"
    );
    assert!(!note.contains(I457_REPEATS), "{note}");
}

#[tokio::test]
async fn i457_a_three_way_merge_targets_main_and_lists_only_the_new_work() {
    let w = world();
    let d = after_first_delivery(&w).await;
    i457_merge_three_way(&w);
    let main = refs(&bare(&w)).get("refs/heads/main").cloned().unwrap();
    assert_ne!(main, d.old_head, "a merge commit, not a fast-forward");
    assert_eq!(
        git(&bare(&w), &["rev-list", "--parents", "-n", "1", &main])
            .split(' ')
            .count(),
        3,
        "the merge commit has two parents"
    );
    let out = i457_deliver(&w, &d).await;
    let (pr, info) = pr_of_new_run(&w);
    assert_eq!(pr.destination_ref, "refs/heads/main");
    assert_eq!(opened(&out).aim, Aim::Merged);
    assert!(opened(&out).old_pull_request_linked);
    assert_eq!(info.destination_commit, main);
    assert_eq!(
        info.merge_base, d.old_head,
        "the earlier commits are in main's history, so only the new work is listed"
    );
    assert_eq!(pr.description, "Run description.");
    let note = i457_note_of(&w, &out);
    assert!(
        note.contains("is merged and its commits are in the history of main"),
        "{note}"
    );
    assert!(
        !note.contains(I457_SQUASH) && !note.contains(I457_REPEATS),
        "{note}"
    );
}

#[tokio::test]
async fn i457_a_branch_deleted_without_a_merge_keeps_the_description_as_it_was() {
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.codecommit
        .delete_branch(FIXTURE, &format!("harness/{OLD}"));
    let out = i457_deliver(&w, &d).await;
    let (pr, info) = pr_of_new_run(&w);
    assert_eq!(pr.destination_ref, "refs/heads/main");
    assert_eq!(opened(&out).aim, Aim::Deleted);
    assert_eq!(
        info.merge_base, d.base,
        "the earlier run's unmerged work is part of this pull request"
    );
    assert_eq!(pr.description, "Run description.");
    let note = i457_note_of(&w, &out);
    assert!(
        note.contains(&format!("Branch harness/{OLD} no longer exists")),
        "{note}"
    );
    assert!(!note.contains(I457_SQUASH), "{note}");
}

//
// The machine retries a delivery that failed with `Unavailable`. CreatePullRequest's token is the run's, so a retry must ask for the same
// pull request: the gateway writes the decision of the first attempt (`FOLLOWUP#<runId>`) before it pushes or opens anything, and a retry
// reads it instead of deciding again from the repository as it is then.

/// The pull requests the follow-up run opened (its own token).
fn i455_prs_of_new_run(w: &World) -> Vec<NewPullRequest> {
    w.gw.codecommit
        .prs
        .lock()
        .unwrap()
        .iter()
        .filter(|(p, _)| p.client_request_token == format!("hamh-pr-{RUN}"))
        .map(|(p, _)| p.clone())
        .collect()
}

#[tokio::test]
async fn i455_a_retry_after_the_earlier_pull_request_was_merged_opens_the_pull_request_of_the_first_attempt()
 {
    let w = world();
    let d = after_first_delivery(&w).await;
    let req = request(RUN, &d.new_head, Some(follow(&d)));
    // The first attempt opens the pull request into main (issue 1403) and fails on its first comment (a throttle): `Unavailable`, retried.
    w.gw.codecommit.fail_next("PostCommentForPullRequest");
    let first = w.gw.push_pr(&req).await;
    assert!(
        matches!(first, Err(DeliveryError::Unavailable(_))),
        "{first:?}"
    );
    let (pr, info) = pr_of_new_run(&w);
    assert_eq!(pr.destination_ref, "refs/heads/main");
    // Before the retry the user merges the earlier pull request: deciding again would now answer the merged aim.
    w.gw.codecommit.merge_pull_request("1", false);
    let out =
        w.gw.push_pr(&req)
            .await
            .expect("the retry opens the pull request of the first attempt");
    assert_eq!(out.pull_request_id, info.pull_request_id);
    assert_eq!(opened(&out).destination_ref, "refs/heads/main");
    assert_eq!(opened(&out).aim, Aim::OldBranch);
    assert_eq!(
        i455_prs_of_new_run(&w),
        vec![pr],
        "one pull request, unchanged"
    );
    let note = comments_on(&w, &out.pull_request_id)
        .into_iter()
        .map(|c| c.content)
        .find(|c| c.contains("Follow-up of run"))
        .unwrap();
    assert!(note.contains("targets main"), "{note}");
}

#[tokio::test]
async fn i455_a_retry_after_a_failed_create_and_a_moved_destination_asks_for_the_first_destination()
{
    let w = world();
    let d = after_first_delivery(&w).await;
    // Issue 1403: the record a gateway before issue 1403 wrote, aimed at harness/OLD; this test is about that record's retry path.
    i455_seed_old_record(&w, &d);
    let req = request(RUN, &d.new_head, Some(follow(&d)));
    // CreatePullRequest fails transiently on the first attempt (it may or may not have made the pull request).
    w.gw.codecommit.fail_next("CreatePullRequest");
    let first = w.gw.push_pr(&req).await;
    assert!(
        matches!(first, Err(DeliveryError::Unavailable(_))),
        "{first:?}"
    );
    assert!(i455_prs_of_new_run(&w).is_empty());
    // The earlier pull request is merged by a squash before the retry; main moved.
    w.gw.codecommit.merge_pull_request("1", true);
    let out = w.gw.push_pr(&req).await.unwrap();
    let prs = i455_prs_of_new_run(&w);
    assert_eq!(prs.len(), 1);
    assert_eq!(
        prs[0].destination_ref,
        format!("refs/heads/harness/{OLD}"),
        "the destination of the first attempt"
    );
    assert_eq!(opened(&out).aim, Aim::OldBranch);
    assert_eq!(prs[0].description, "Run description.");
}

/// The record the gateway writes for the follow-up of `d` while harness/OLD still holds the earlier head.
fn i455_record(d: &Delivered) -> FollowUpIntent {
    FollowUpIntent {
        run_id: RUN.into(),
        old_run_id: OLD.into(),
        recorded_head: d.old_head.clone(),
        old_pull_request_url: Some(d.old_url.clone()),
        head_sha: d.new_head.clone(),
        destination_ref: format!("refs/heads/harness/{OLD}"),
        aim: Aim::OldBranch,
        pr_merged: false,
        in_history: false,
        written_at: "2026-09-25T12:00:00Z".into(),
    }
}

/// Issue 1403: `i455_record` is the record a gateway before issue 1403 wrote (aimed at harness/OLD itself), which the gateway no longer
/// writes and a retry still follows; this seeds it, so a test of that record's retry path keeps testing it.
fn i455_seed_old_record(w: &World, d: &Delivered) {
    w.gw.allowlist
        .intents
        .lock()
        .unwrap()
        .insert(RUN.into(), i455_record(d));
}

/// Issue 1403: the record the gateway writes now in the same state: aimed at the destination of the earlier pull request, `main`.
fn i1403_record(d: &Delivered) -> FollowUpIntent {
    FollowUpIntent {
        destination_ref: "refs/heads/main".into(),
        ..i455_record(d)
    }
}

#[tokio::test]
async fn i455_the_first_attempt_writes_the_record_before_the_pull_request_is_created() {
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.allowlist.journal_into(&w.gw.codecommit.calls);
    let start = w.gw.codecommit.calls().len();
    let out =
        w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
            .await
            .unwrap();
    let calls = w.gw.codecommit.calls()[start..].to_vec();
    let put = calls
        .iter()
        .position(|c| c == &format!("PutFollowUpIntent {RUN}"))
        .expect("the record is written");
    let create = calls
        .iter()
        .position(|c| c.starts_with("CreatePullRequest "))
        .expect("the pull request is created");
    assert!(put < create, "the record comes first: {calls:?}");
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.starts_with("PutFollowUpIntent"))
            .count(),
        1,
        "{calls:?}"
    );
    let mut rec =
        w.gw.allowlist
            .intents
            .lock()
            .unwrap()
            .get(RUN)
            .cloned()
            .unwrap();
    assert_eq!(rec.written_at, delivery::credential::rfc3339(AT));
    rec.written_at = i455_record(&d).written_at;
    assert_eq!(rec, i1403_record(&d));
    assert_eq!(opened(&out).destination_ref, rec.destination_ref);
}

#[tokio::test]
async fn i455_a_record_that_cannot_be_written_opens_no_pull_request_and_is_unavailable() {
    let w = world();
    let d = after_first_delivery(&w).await;
    let req = request(RUN, &d.new_head, Some(follow(&d)));
    *w.gw.allowlist.intent_writes_fail.lock().unwrap() = true;
    let r = w.gw.push_pr(&req).await;
    assert!(matches!(r, Err(DeliveryError::Unavailable(_))), "{r:?}");
    nothing_delivered(&w);
    assert!(w.gw.allowlist.intents.lock().unwrap().is_empty());
    // The machine retries; once the table takes the write, the delivery goes on.
    *w.gw.allowlist.intent_writes_fail.lock().unwrap() = false;
    let out = w.gw.push_pr(&req).await.unwrap();
    assert_eq!(opened(&out).aim, Aim::OldBranch);
}

#[tokio::test]
async fn i455_a_run_that_continues_nothing_writes_no_record() {
    let w = world();
    w.gw.allowlist.journal_into(&w.gw.codecommit.calls);
    // The earlier run of the fixture is a plain run: its delivery opens PR 1 without a follow-up member.
    let _d = after_first_delivery(&w).await;
    assert!(w.gw.allowlist.intents.lock().unwrap().is_empty());
    let calls = w.gw.codecommit.calls();
    assert!(
        calls.iter().all(|c| !c.contains("FollowUpIntent")),
        "no read or write of a record: {calls:?}"
    );
    assert!(calls.iter().any(|c| c.starts_with("CreatePullRequest ")));
}

/// One change to a stored record.
type I455Edit = fn(&mut FollowUpIntent, &Delivered);

#[tokio::test]
async fn i455_a_record_whose_facts_differ_is_refused_and_opens_nothing() {
    let edits: [(&str, I455Edit); 4] = [
        ("the earlier run", |r, _| r.old_run_id = THIRD.into()),
        ("the recorded head", |r, d| r.recorded_head = d.base.clone()),
        ("the delivered head", |r, d| r.head_sha = d.old_head.clone()),
        ("the earlier link", |r, _| r.old_pull_request_url = None),
    ];
    for (what, edit) in edits {
        let w = world();
        let d = after_first_delivery(&w).await;
        let mut rec = i455_record(&d);
        edit(&mut rec, &d);
        w.gw.allowlist
            .intents
            .lock()
            .unwrap()
            .insert(RUN.into(), rec);
        let m = conflict(
            w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
                .await,
        );
        assert!(m.contains("follow-up record"), "{what}: {m}");
        assert!(m.contains("No pull request was opened"), "{what}: {m}");
        nothing_delivered(&w);
    }
}

#[tokio::test]
async fn d457fix_a_retry_whose_recorded_old_branch_moved_is_the_moved_branch_conflict() {
    // Review of run D457, finding 3: the first attempt chose harness/OLD (it still held the earlier head) and failed at CreatePullRequest;
    // the user then pushed one more commit to harness/OLD. A pull request stacked on the moved branch would list wrong changes, so the
    // retry answers the conflict a first attempt would have answered, and opens nothing.
    let w = world();
    let d = after_first_delivery(&w).await;
    // Issue 1403: the record a gateway before issue 1403 wrote, aimed at harness/OLD; this test is about that record's retry path.
    i455_seed_old_record(&w, &d);
    let req = request(RUN, &d.new_head, Some(follow(&d)));
    w.gw.codecommit.fail_next("CreatePullRequest");
    let first = w.gw.push_pr(&req).await;
    assert!(
        matches!(first, Err(DeliveryError::Unavailable(_))),
        "{first:?}"
    );
    assert!(i455_prs_of_new_run(&w).is_empty());
    // The user's push: one more commit on top of the earlier head, so harness/OLD has moved away from the recorded commit.
    git(&d.work, &["checkout", "-q", "--detach", &d.old_head]);
    let moved = commit(&d.work, &[("late.md", Some("late\n"))], "someone's push");
    git(
        &bare(&w),
        &[
            "fetch",
            "-q",
            d.work.to_str().unwrap(),
            "HEAD:refs/hamh/late",
        ],
    );
    w.gw.codecommit
        .set_branch(FIXTURE, &format!("harness/{OLD}"), &moved);
    let m = conflict(w.gw.push_pr(&req).await);
    for want in [
        "delivery conflict",
        &format!("branch harness/{OLD} was moved"),
        &d.old_head[..12],
        &moved[..12],
    ] {
        assert!(m.contains(want), "{want} in {m}");
    }
    assert!(i455_prs_of_new_run(&w).is_empty());
}

#[tokio::test]
async fn d457fix_a_retry_on_a_moved_old_branch_does_not_deny_the_pull_request_the_first_attempt_opened()
 {
    // The first attempt opened the pull request into harness/OLD and failed on its first comment; the user then pushed to harness/OLD.
    // The retry refuses, and its words must not say that no pull request exists: the one the first attempt opened stays open.
    let w = world();
    let d = after_first_delivery(&w).await;
    // Issue 1403: the record a gateway before issue 1403 wrote, aimed at harness/OLD; this test is about that record's retry path.
    i455_seed_old_record(&w, &d);
    let req = request(RUN, &d.new_head, Some(follow(&d)));
    w.gw.codecommit.fail_next("PostCommentForPullRequest");
    let first = w.gw.push_pr(&req).await;
    assert!(
        matches!(first, Err(DeliveryError::Unavailable(_))),
        "{first:?}"
    );
    assert_eq!(i455_prs_of_new_run(&w).len(), 1);
    git(&d.work, &["checkout", "-q", "--detach", &d.old_head]);
    let moved = commit(&d.work, &[("late.md", Some("late\n"))], "someone's push");
    git(
        &bare(&w),
        &[
            "fetch",
            "-q",
            d.work.to_str().unwrap(),
            "HEAD:refs/hamh/late",
        ],
    );
    w.gw.codecommit
        .set_branch(FIXTURE, &format!("harness/{OLD}"), &moved);
    let m = conflict(w.gw.push_pr(&req).await);
    assert!(
        m.contains(&format!("branch harness/{OLD} was moved")),
        "{m}"
    );
    assert!(!m.contains("No pull request was opened"), "{m}");
    assert!(m.contains("earlier attempt"), "{m}");
    assert_eq!(harness_protocol::direct::banned_claim_word(&m), None);
    assert_eq!(
        i455_prs_of_new_run(&w).len(),
        1,
        "the first attempt's pull request, nothing more"
    );
}

#[tokio::test]
async fn d457fix_a_retry_whose_old_branch_moved_onto_this_runs_head_goes_on() {
    // Issue 457: the first attempt opened the pull request into harness/OLD and failed on its first comment; then the
    // pull request was merged by fast-forward, so harness/OLD moved, but onto this run's own head, which holds the recorded commit. The
    // changes the pull request lists are still this run's, so the retry goes on: it gets the first attempt's pull request back, opens no
    // second one, and reports no conflict.
    let w = world();
    let d = after_first_delivery(&w).await;
    // Issue 1403: the record a gateway before issue 1403 wrote, aimed at harness/OLD; this test is about that record's retry path.
    i455_seed_old_record(&w, &d);
    let req = request(RUN, &d.new_head, Some(follow(&d)));
    w.gw.codecommit.fail_next("PostCommentForPullRequest");
    let first = w.gw.push_pr(&req).await;
    assert!(
        matches!(first, Err(DeliveryError::Unavailable(_))),
        "{first:?}"
    );
    assert_eq!(i455_prs_of_new_run(&w).len(), 1);
    w.gw.codecommit
        .set_branch(FIXTURE, &format!("harness/{OLD}"), &d.new_head);
    let out = w.gw.push_pr(&req).await.unwrap();
    assert_eq!(
        opened(&out).destination_ref,
        format!("refs/heads/harness/{OLD}")
    );
    assert_eq!(opened(&out).aim, Aim::OldBranch);
    assert_eq!(
        i455_prs_of_new_run(&w).len(),
        1,
        "the first attempt's pull request, nothing more"
    );
}

#[tokio::test]
async fn d457fix_a_retry_whose_old_branch_was_reset_behind_the_recorded_commit_is_the_moved_branch_conflict()
 {
    // Issue 457: between the attempts harness/OLD was reset to the earlier run's base. That base is in the history of this run's head, but
    // it lies before the recorded commit, so the branch no longer holds the earlier run's work and a pull request into it would list that
    // work as this run's change. The retry answers the moved-branch conflict and opens no second pull request.
    let w = world();
    let d = after_first_delivery(&w).await;
    // Issue 1403: the record a gateway before issue 1403 wrote, aimed at harness/OLD; this test is about that record's retry path.
    i455_seed_old_record(&w, &d);
    let req = request(RUN, &d.new_head, Some(follow(&d)));
    w.gw.codecommit.fail_next("CreatePullRequest");
    let first = w.gw.push_pr(&req).await;
    assert!(
        matches!(first, Err(DeliveryError::Unavailable(_))),
        "{first:?}"
    );
    assert!(i455_prs_of_new_run(&w).is_empty());
    w.gw.codecommit
        .set_branch(FIXTURE, &format!("harness/{OLD}"), &d.base);
    let m = conflict(w.gw.push_pr(&req).await);
    for want in [
        "delivery conflict",
        &format!("branch harness/{OLD} was moved"),
        &d.old_head[..12],
        &d.base[..12],
    ] {
        assert!(m.contains(want), "{want} in {m}");
    }
    assert!(i455_prs_of_new_run(&w).is_empty());
}

#[tokio::test]
async fn d457fix_a_retry_whose_recorded_old_branch_still_holds_the_earlier_head_opens_it() {
    // Guard of the same check: a record that aims at harness/OLD while that branch still holds the recorded head is followed.
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.allowlist
        .intents
        .lock()
        .unwrap()
        .insert(RUN.into(), i455_record(&d));
    let out =
        w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
            .await
            .unwrap();
    assert_eq!(
        opened(&out).destination_ref,
        format!("refs/heads/harness/{OLD}")
    );
    assert_eq!(opened(&out).aim, Aim::OldBranch);
}

#[tokio::test]
async fn i455_a_record_that_differs_only_in_its_destination_is_followed() {
    // The record wins over the repository: harness/OLD still holds the earlier head, but the first attempt chose main.
    let w = world();
    let d = after_first_delivery(&w).await;
    let mut rec = i455_record(&d);
    rec.destination_ref = "refs/heads/main".into();
    rec.aim = Aim::Merged;
    rec.pr_merged = true;
    w.gw.allowlist
        .intents
        .lock()
        .unwrap()
        .insert(RUN.into(), rec);
    let out =
        w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
            .await
            .unwrap();
    let (pr, _) = pr_of_new_run(&w);
    assert_eq!(pr.destination_ref, "refs/heads/main");
    assert_eq!(opened(&out).aim, Aim::Merged);
}

#[tokio::test]
async fn i455_a_retry_whose_recorded_destination_was_deleted_is_a_delivery_conflict() {
    // The first attempt chose harness/OLD and failed before the pull request; the user then deleted harness/OLD. The retry keeps the
    // first attempt's choice, so it cannot open the pull request anywhere: a refusal that names the branch, not a transient error.
    let w = world();
    let d = after_first_delivery(&w).await;
    // Issue 1403: the record a gateway before issue 1403 wrote, aimed at harness/OLD; this test is about that record's retry path.
    i455_seed_old_record(&w, &d);
    let req = request(RUN, &d.new_head, Some(follow(&d)));
    w.gw.codecommit.fail_next("CreatePullRequest");
    let first = w.gw.push_pr(&req).await;
    assert!(
        matches!(first, Err(DeliveryError::Unavailable(_))),
        "{first:?}"
    );
    w.gw.codecommit
        .delete_branch(FIXTURE, &format!("harness/{OLD}"));
    let m = conflict(w.gw.push_pr(&req).await);
    assert!(m.contains("follow-up record"), "{m}");
    assert!(m.contains(&format!("harness/{OLD}")), "{m}");
    assert!(m.contains("no longer exists"), "{m}");
    assert!(i455_prs_of_new_run(&w).is_empty());
}

#[tokio::test]
async fn i455_a_record_whose_destination_is_no_branch_is_refused() {
    let w = world();
    let d = after_first_delivery(&w).await;
    let mut rec = i455_record(&d);
    rec.destination_ref = "refs/tags/v1".into();
    w.gw.allowlist
        .intents
        .lock()
        .unwrap()
        .insert(RUN.into(), rec);
    let m = conflict(
        w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
            .await,
    );
    assert!(m.contains("refs/tags/v1"), "{m}");
    // The refusal of the record's own shape, before the repository is asked whether such a ref exists.
    assert!(m.contains("this delivery names a branch"), "{m}");
    nothing_delivered(&w);
}

#[tokio::test]
async fn i455_a_retry_still_checks_the_earlier_pull_request() {
    // With a record in place the earlier pull request is still read: one that is not the earlier run's is invalid, as on a first attempt.
    let w = world();
    let d = after_first_delivery(&w).await;
    w.gw.allowlist
        .intents
        .lock()
        .unwrap()
        .insert(RUN.into(), i455_record(&d));
    w.gw.codecommit.edit_pull_request("1", |i| {
        i.source_ref = format!("refs/heads/harness/{THIRD}");
    });
    let m = invalid(
        w.gw.push_pr(&request(RUN, &d.new_head, Some(follow(&d))))
            .await,
    );
    assert!(m.contains("is not the pull request of run"), "{m}");
    nothing_delivered(&w);
}

#[test]
fn i457_a_squash_sentence_that_would_pass_the_limit_leaves_the_description_as_it_is() {
    use delivery::follow_up::{Landed, squash_description};
    let squash = Landed {
        pr_merged: true,
        in_history: false,
    };
    let with = squash_description(
        "Run description.",
        OLD,
        "refs/heads/main",
        Aim::Merged,
        squash,
        10_000,
    );
    assert!(
        with.starts_with("Run description.\n\n") && with.contains("is merged by a squash"),
        "{with}"
    );
    let room = with.chars().count();
    assert_eq!(
        squash_description(
            "Run description.",
            OLD,
            "refs/heads/main",
            Aim::Merged,
            squash,
            room
        ),
        with,
        "a description that fits exactly takes the sentence"
    );
    assert_eq!(
        squash_description(
            "Run description.",
            OLD,
            "refs/heads/main",
            Aim::Merged,
            squash,
            room - 1
        ),
        "Run description.",
        "one character too long: the description stays as it is"
    );
}
