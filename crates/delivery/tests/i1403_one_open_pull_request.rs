//! Issue 1403: one open pull request per line of work. A follow-up whose parent branch `harness/<parent>` still holds the commit the
//! parent delivered no longer stacks its pull request on that branch: it targets the parent pull request's own destination (a `harness/`
//! destination that an older gateway stacked on is walked through the follow-up records to the first other branch), lists the whole line
//! since that destination, and, after its link comment on the parent posted, closes the parent while CodeCommit reads it OPEN.
//!
//! Each case runs the real `push-pr` over the CodeCommit fake's bare repositories, with commit ids from git at run time.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::error::DeliveryError;
use delivery::follow_up::{Aim, FollowUp, FollowUpIntent, FollowUpOpened};
use delivery::gateway::{
    Gateway, NewComment, NewPullRequest, PullRequestInfo, PushPrOutput, PushPrRequest,
};
use delivery::git::Git;
use harness_protocol::store::s3::verified_bundle_key;
use std::path::{Path, PathBuf};

const AT: u64 = 1_790_337_600;
/// The parent run, the one `RUN` (from `common`) continues.
const PARENT: &str = "01KAB3C4D5E6F7G8H9J0K1M2N5";
/// The run the parent continued, in the three-run chains.
const EARLIER: &str = "01KAB3C4D5E6F7G8H9J0K1M2N4";
/// A run of no chain here.
const THIRD: &str = "01KAB3C4D5E6F7G8H9J0K1M2N6";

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

fn bundle_of(w: &World, work: &Path, run: &str) -> String {
    let f = w.root.join(format!("{run}.bundle"));
    let head = verified_bundle(work, run, &f);
    w.gw.blobs
        .insert(&verified_bundle_key(run), std::fs::read(&f).unwrap());
    head
}

/// The repository with `main` (two commits and a root build file), and the run `first` delivered through the real `push-pr` (PR 1 into
/// `main`). Returns the working repository, `main`'s tip, the delivered head and PR 1's link.
async fn first_delivery(w: &World, first: &str) -> (PathBuf, String, String, String) {
    let (work, shas) = work_repo(
        &w.root,
        "fixture-work",
        &[
            &[
                ("calc.py", "def add(a, b):\n    return a + b\n"),
                ("buildspec.yml", "version: 0.2\n"),
            ],
            &[("tests/test_calc.py", "from calc import add\n")],
        ],
    );
    publish(&work, &w.remotes_dir, FIXTURE);
    commit(
        &work,
        &[("notes.md", Some("- percent_change\n"))],
        "first work",
    );
    let head = bundle_of(w, &work, first);
    let out = w.gw.push_pr(&request(first, &head, None)).await.unwrap();
    assert_eq!(out.pull_request_id, "1");
    (work, shas[1].clone(), head, out.url)
}

/// The two-run line: PARENT delivered PR 1 into `main`; RUN's bundle holds PARENT's head and one more commit.
struct Line {
    work: PathBuf,
    base: String,
    parent_head: String,
    parent_url: String,
    head: String,
}

async fn two_runs(w: &World) -> Line {
    let (work, base, parent_head, parent_url) = first_delivery(w, PARENT).await;
    commit(&work, &[("README.md", Some("# calc\n"))], "follow-up work");
    let head = bundle_of(w, &work, RUN);
    Line {
        work,
        base,
        parent_head,
        parent_url,
        head,
    }
}

impl Line {
    fn request(&self) -> PushPrRequest {
        request(
            RUN,
            &self.head,
            Some(follow(PARENT, &self.parent_head, &self.parent_url)),
        )
    }
}

fn follow(run: &str, head: &str, url: &str) -> FollowUp {
    FollowUp {
        run_id: run.into(),
        head_sha: head.into(),
        pull_request_url: Some(url.into()),
    }
}

/// The record the gateway of the base wrote for a follow-up of `old` while `harness/<old>` held `recorded`: aimed at that branch.
fn stacked_record(run: &str, old: &str, recorded: &str, url: &str, head: &str) -> FollowUpIntent {
    FollowUpIntent {
        run_id: run.into(),
        old_run_id: old.into(),
        recorded_head: recorded.into(),
        old_pull_request_url: Some(url.into()),
        head_sha: head.into(),
        destination_ref: format!("refs/heads/harness/{old}"),
        aim: Aim::OldBranch,
        pr_merged: false,
        in_history: false,
        written_at: "2026-12-15T18:48:00Z".into(),
    }
}

/// The three-run chain an older gateway left: EARLIER delivered PR 1 into `main`; PARENT continued it and, following its record aimed at
/// `harness/EARLIER`, opened PR 2 stacked on that branch; RUN's bundle holds PARENT's head and one more commit.
struct Chain {
    base: String,
    parent_head: String,
    parent_url: String,
    head: String,
}

impl Chain {
    fn request(&self) -> PushPrRequest {
        request(
            RUN,
            &self.head,
            Some(follow(PARENT, &self.parent_head, &self.parent_url)),
        )
    }
}

async fn three_runs(w: &World) -> Chain {
    let (work, base, earlier_head, earlier_url) = first_delivery(w, EARLIER).await;
    commit(&work, &[("parent.md", Some("parent\n"))], "parent work");
    let parent_head = bundle_of(w, &work, PARENT);
    w.gw.allowlist.intents.lock().unwrap().insert(
        PARENT.into(),
        stacked_record(PARENT, EARLIER, &earlier_head, &earlier_url, &parent_head),
    );
    let parent =
        w.gw.push_pr(&request(
            PARENT,
            &parent_head,
            Some(follow(EARLIER, &earlier_head, &earlier_url)),
        ))
        .await
        .unwrap();
    assert_eq!(parent.pull_request_id, "2");
    assert_eq!(
        pr(w, "2").0.destination_ref,
        format!("refs/heads/harness/{EARLIER}"),
        "the parent is stacked, as an older gateway left it"
    );
    assert!(
        is_open(w, "1"),
        "a stacked parent leaves its own parent open"
    );
    commit(&work, &[("README.md", Some("# calc\n"))], "follow-up work");
    let head = bundle_of(w, &work, RUN);
    Chain {
        base,
        parent_head,
        parent_url: parent.url,
        head,
    }
}

fn pr(w: &World, id: &str) -> (NewPullRequest, PullRequestInfo) {
    w.gw.codecommit
        .prs
        .lock()
        .unwrap()
        .iter()
        .find(|(_, i)| i.pull_request_id == id)
        .cloned()
        .unwrap()
}

fn prs_of_run(w: &World) -> Vec<(NewPullRequest, PullRequestInfo)> {
    w.gw.codecommit
        .prs
        .lock()
        .unwrap()
        .iter()
        .filter(|(p, _)| p.client_request_token == format!("hamh-pr-{RUN}"))
        .cloned()
        .collect()
}

fn is_open(w: &World, id: &str) -> bool {
    pr(w, id).1.open
}

/// How often `UpdatePullRequestStatus` was asked to close pull request `id`.
fn closes(w: &World, id: &str) -> usize {
    let call = format!("UpdatePullRequestStatus {id} CLOSED");
    w.gw.codecommit
        .calls()
        .iter()
        .filter(|c| **c == call)
        .count()
}

fn any_close(w: &World) -> bool {
    w.gw.codecommit
        .calls()
        .iter()
        .any(|c| c.starts_with("UpdatePullRequestStatus"))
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

fn opened(out: &PushPrOutput) -> &FollowUpOpened {
    out.follow_up
        .as_ref()
        .expect("a follow-up run reports where it points")
}

// ---- (1) the parent branch holds the delivered commit ---------------------------------------------------------------------

#[tokio::test]
async fn i1403_a_parent_branch_holding_the_delivered_commit_aims_at_the_parents_destination_and_closes_the_parent_after_the_link()
 {
    let w = world();
    let l = two_runs(&w).await;
    let out = w.gw.push_pr(&l.request()).await.unwrap();
    let prs = prs_of_run(&w);
    assert_eq!(prs.len(), 1);
    let (new, info) = &prs[0];
    assert_eq!(
        new.destination_ref, "refs/heads/main",
        "the parent's destination"
    );
    assert_eq!(
        info.destination_commit, l.base,
        "the list starts at main: it holds the parent's changes and this run's"
    );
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
        comments_on(&w, &out.pull_request_id)
            .iter()
            .all(|c| c.client_request_token != format!("hamh-pr-{RUN}-nocheck"))
    );
    // The note says where the pull request points and why, in the words of the aim.
    let note = comments_on(&w, &out.pull_request_id)
        .into_iter()
        .find(|c| c.client_request_token == format!("hamh-pr-{RUN}-follow-up"))
        .unwrap()
        .content;
    for want in [
        format!("harness/{PARENT} still holds {}", &l.parent_head[..12]),
        "is not merged".to_string(),
        "targets main".to_string(),
        "is closed".to_string(),
    ] {
        assert!(note.contains(&want), "{want} in {note}");
    }
    assert_eq!(harness_protocol::direct::banned_claim_word(&note), None);
    // The parent is closed, once, and only after its link comment posted.
    assert!(!is_open(&w, "1"), "the parent reads CLOSED");
    assert_eq!(closes(&w, "1"), 1);
    let calls = w.gw.codecommit.calls();
    let link = calls
        .iter()
        .rposition(|c| c == "PostCommentForPullRequest 1")
        .unwrap();
    let close = calls
        .iter()
        .position(|c| c == "UpdatePullRequestStatus 1 CLOSED")
        .unwrap();
    assert!(link < close, "{calls:?}");
    assert!(
        comments_on(&w, "1")
            .iter()
            .any(|c| c.client_request_token == format!("hamh-pr-{RUN}-link"))
    );
}

// ---- (2) the walk ---------------------------------------------------------------------------------------------------------

#[tokio::test]
async fn i1403_a_parent_stacked_on_an_earlier_harness_branch_is_walked_to_main() {
    let w = world();
    let c = three_runs(&w).await;
    let out = w.gw.push_pr(&c.request()).await.unwrap();
    let (new, info) = prs_of_run(&w).remove(0);
    assert_eq!(new.destination_ref, "refs/heads/main");
    assert_eq!(info.destination_commit, c.base, "the whole line since main");
    assert_eq!(opened(&out).destination_ref, "refs/heads/main");
    assert!(opened(&out).old_pull_request_closed);
    assert!(!is_open(&w, "2"), "the parent is closed");
    assert!(is_open(&w, "1"), "only the parent is closed");
}

#[tokio::test]
async fn i1403_a_chain_whose_record_is_missing_stops_at_the_last_harness_destination() {
    let w = world();
    let c = three_runs(&w).await;
    w.gw.allowlist.intents.lock().unwrap().remove(PARENT);
    let out = w.gw.push_pr(&c.request()).await.unwrap();
    let (new, _) = prs_of_run(&w).remove(0);
    assert_eq!(new.destination_ref, format!("refs/heads/harness/{EARLIER}"));
    assert_eq!(
        opened(&out).destination_ref,
        format!("refs/heads/harness/{EARLIER}")
    );
    // The new pull request lists the parent's work as well, so it replaces the parent's pull request.
    assert!(opened(&out).old_pull_request_closed);
    assert!(!is_open(&w, "2"));
}

/// One change to the three-run chain before the follow-up delivers.
type ChainEdit = fn(&World);

#[tokio::test]
async fn i1403_a_chain_whose_record_or_pull_request_names_another_run_stops_at_the_last_harness_destination()
 {
    // The walk takes a destination only from the pull request of the run the record names, in this repository: a record that names
    // another earlier run, a link that is no pull request of this repository and a pull request of another source each stop it.
    let edits: [(&str, ChainEdit); 4] = [
        ("another earlier run", |w| {
            let mut i = w.gw.allowlist.intents.lock().unwrap();
            i.get_mut(PARENT).unwrap().old_run_id = THIRD.into();
        }),
        ("a link of another repository", |w| {
            let mut i = w.gw.allowlist.intents.lock().unwrap();
            i.get_mut(PARENT).unwrap().old_pull_request_url =
                Some(delivery::checks::pr_console_url("hamh-e2e-other", "1"));
        }),
        ("a pull request of another source", |w| {
            w.gw.codecommit.edit_pull_request("1", |p| {
                p.source_ref = format!("refs/heads/harness/{THIRD}");
            });
        }),
        // `GetPullRequest` takes only an id, shared by every repository of the account.
        ("a pull request of another repository", |w| {
            w.gw.codecommit.edit_pull_request("1", |p| {
                p.repository = "hamh-e2e-other".into();
            });
        }),
    ];
    for (what, edit) in edits {
        let w = world();
        let c = three_runs(&w).await;
        edit(&w);
        let out = w.gw.push_pr(&c.request()).await.unwrap();
        assert_eq!(
            prs_of_run(&w)[0].0.destination_ref,
            format!("refs/heads/harness/{EARLIER}"),
            "{what}"
        );
        assert!(opened(&out).old_pull_request_closed, "{what}");
    }
}

#[tokio::test]
async fn i1403_a_chain_that_returns_to_a_run_seen_before_stops() {
    // Records that point back at a run already walked (a loop no gateway writes): EARLIER's record names PARENT and PARENT's pull
    // request, whose destination is harness/EARLIER again. The walk ends at the first run it meets twice instead of reading forever;
    // a walk without that stop meets the fake's bound on its call log (`FakeCodeCommit::call`) and fails here rather than hang.
    let w = world();
    let c = three_runs(&w).await;
    w.gw.allowlist.intents.lock().unwrap().insert(
        EARLIER.into(),
        stacked_record(EARLIER, PARENT, &c.parent_head, &c.parent_url, &c.head),
    );
    w.gw.codecommit.edit_pull_request("1", |p| {
        p.destination_ref = format!("refs/heads/harness/{PARENT}");
    });
    let out = w.gw.push_pr(&c.request()).await.unwrap();
    assert_eq!(
        prs_of_run(&w)[0].0.destination_ref,
        format!("refs/heads/harness/{PARENT}"),
        "the walk stopped at the run it started from, which is the stacked destination"
    );
    assert!(!opened(&out).old_pull_request_closed);
    assert!(is_open(&w, "2"));
}

#[tokio::test]
async fn i1403_a_chain_whose_earlier_destination_is_no_branch_stops_before_it() {
    let w = world();
    let c = three_runs(&w).await;
    w.gw.codecommit.edit_pull_request("1", |p| {
        p.destination_ref = "refs/tags/v1".into();
    });
    let out = w.gw.push_pr(&c.request()).await.unwrap();
    assert_eq!(
        prs_of_run(&w)[0].0.destination_ref,
        format!("refs/heads/harness/{EARLIER}")
    );
    assert!(opened(&out).old_pull_request_closed);
}

// ---- (3) a failed CreatePullRequest ---------------------------------------------------------------------------------------

#[tokio::test]
async fn i1403_a_failed_create_closes_nothing_and_the_retry_closes_once() {
    let w = world();
    let l = two_runs(&w).await;
    let req = l.request();
    w.gw.codecommit.fail_next("CreatePullRequest");
    let first = w.gw.push_pr(&req).await;
    assert!(
        matches!(first, Err(DeliveryError::Unavailable(_))),
        "{first:?}"
    );
    assert!(!any_close(&w), "nothing after CreatePullRequest runs");
    assert!(is_open(&w, "1"));
    // The retry follows the record the first attempt wrote (aimed at main) and closes the parent.
    let out = w.gw.push_pr(&req).await.unwrap();
    assert_eq!(opened(&out).destination_ref, "refs/heads/main");
    assert!(opened(&out).old_pull_request_closed);
    assert_eq!(closes(&w, "1"), 1);
    // Another retry reads the parent CLOSED and does not close it again.
    let again = w.gw.push_pr(&req).await.unwrap();
    assert_eq!(again.pull_request_id, out.pull_request_id);
    assert!(!opened(&again).old_pull_request_closed);
    assert_eq!(closes(&w, "1"), 1);
}

// ---- (4) a parent that is not OPEN ----------------------------------------------------------------------------------------

#[tokio::test]
async fn i1403_a_parent_that_reads_closed_or_merged_is_not_closed() {
    // Closed by the user, branch kept: the pull request still goes to the parent's destination, and nothing is closed.
    let w = world();
    let l = two_runs(&w).await;
    w.gw.codecommit.edit_pull_request("1", |i| i.open = false);
    let out = w.gw.push_pr(&l.request()).await.unwrap();
    assert_eq!(opened(&out).destination_ref, "refs/heads/main");
    assert!(opened(&out).old_pull_request_linked);
    assert!(!opened(&out).old_pull_request_closed);
    assert!(!any_close(&w));
    // Merged: the aim is the merged one, as before, and nothing is closed.
    let w = world();
    let l = two_runs(&w).await;
    w.gw.codecommit.merge_pull_request("1", false);
    let out = w.gw.push_pr(&l.request()).await.unwrap();
    assert_eq!(opened(&out).aim, Aim::Merged);
    assert!(!opened(&out).old_pull_request_closed);
    assert!(!any_close(&w));
}

#[tokio::test]
async fn i1403_a_parent_that_takes_no_link_comment_is_not_closed() {
    // The close comes only after the link: an open parent whose every pair of commits reads equal takes no comment, so it stays open
    // and the new pull request, which names it, stands.
    let w = world();
    let l = two_runs(&w).await;
    w.gw.codecommit.edit_pull_request("1", |i| {
        i.destination_commit = i.source_commit.clone();
        i.merge_base = i.source_commit.clone();
    });
    let out = w.gw.push_pr(&l.request()).await.unwrap();
    assert_eq!(opened(&out).destination_ref, "refs/heads/main");
    assert!(!opened(&out).old_pull_request_linked);
    assert!(!opened(&out).old_pull_request_closed);
    assert!(!any_close(&w));
    assert!(is_open(&w, "1"));
}

// ---- (5) a stored record decides --------------------------------------------------------------------------------------------

#[tokio::test]
async fn i1403_a_stored_record_aimed_at_the_parents_branch_closes_nothing() {
    // A record the base's gateway wrote: the retry follows it into harness/PARENT, as before, and the parent stays open.
    let w = world();
    let l = two_runs(&w).await;
    w.gw.allowlist.intents.lock().unwrap().insert(
        RUN.into(),
        stacked_record(RUN, PARENT, &l.parent_head, &l.parent_url, &l.head),
    );
    let out = w.gw.push_pr(&l.request()).await.unwrap();
    assert_eq!(
        prs_of_run(&w)[0].0.destination_ref,
        format!("refs/heads/harness/{PARENT}")
    );
    assert!(opened(&out).old_pull_request_linked);
    assert!(!opened(&out).old_pull_request_closed);
    assert!(!any_close(&w));
    assert!(is_open(&w, "1"));
}

#[tokio::test]
async fn i1403_a_stored_record_aimed_at_the_parents_destination_closes_the_parent() {
    let w = world();
    let l = two_runs(&w).await;
    let mut rec = stacked_record(RUN, PARENT, &l.parent_head, &l.parent_url, &l.head);
    rec.destination_ref = "refs/heads/main".into();
    w.gw.allowlist
        .intents
        .lock()
        .unwrap()
        .insert(RUN.into(), rec);
    let out = w.gw.push_pr(&l.request()).await.unwrap();
    assert_eq!(prs_of_run(&w)[0].0.destination_ref, "refs/heads/main");
    assert!(opened(&out).old_pull_request_closed);
    assert!(!is_open(&w, "1"));
}

// ---- (6) a close CodeCommit refuses ---------------------------------------------------------------------------------------

#[tokio::test]
async fn i1403_a_close_codecommit_refuses_for_good_fails_nothing() {
    let w = world();
    let l = two_runs(&w).await;
    w.gw.codecommit.refuse_next("UpdatePullRequestStatus");
    let out =
        w.gw.push_pr(&l.request())
            .await
            .expect("a refused close does not fail the delivery");
    assert_eq!(opened(&out).destination_ref, "refs/heads/main");
    assert!(opened(&out).old_pull_request_linked);
    assert!(
        !opened(&out).old_pull_request_closed,
        "the answer says it was not closed"
    );
    assert_eq!(closes(&w, "1"), 1, "the close was asked once");
}

#[tokio::test]
async fn i1403_a_transient_close_failure_is_unavailable_and_the_retry_closes() {
    let w = world();
    let l = two_runs(&w).await;
    let req = l.request();
    w.gw.codecommit.fail_next("UpdatePullRequestStatus");
    let first = w.gw.push_pr(&req).await;
    assert!(
        matches!(first, Err(DeliveryError::Unavailable(_))),
        "{first:?}"
    );
    assert!(is_open(&w, "1"));
    let out = w.gw.push_pr(&req).await.unwrap();
    assert!(opened(&out).old_pull_request_closed);
    assert!(!is_open(&w, "1"));
    assert_eq!(prs_of_run(&w).len(), 1, "one pull request");
    assert_eq!(
        closes(&w, "1"),
        2,
        "the failed close and the one of the retry"
    );
}

// ---- (7) the walked destination is gone -----------------------------------------------------------------------------------

#[tokio::test]
async fn i1403_a_walked_destination_that_is_gone_stacks_on_the_parents_branch_and_closes_nothing() {
    let w = world();
    let c = three_runs(&w).await;
    w.gw.allowlist.journal_into(&w.gw.codecommit.calls);
    w.gw.codecommit.delete_branch(FIXTURE, "main");
    let out = w.gw.push_pr(&c.request()).await.unwrap();
    let calls = w.gw.codecommit.calls();
    let walked = calls
        .iter()
        .position(|c| *c == format!("GetFollowUpIntent {PARENT}"))
        .expect("the walk read the parent's record");
    let create = calls
        .iter()
        .rposition(|c| c.starts_with("CreatePullRequest "))
        .unwrap();
    assert!(
        walked < create,
        "the walk comes before this run's pull request: {calls:?}"
    );
    let (new, info) = prs_of_run(&w).remove(0);
    assert_eq!(new.destination_ref, format!("refs/heads/harness/{PARENT}"));
    assert_eq!(info.destination_commit, c.parent_head);
    assert!(!opened(&out).old_pull_request_closed);
    assert!(!any_close(&w));
    assert!(is_open(&w, "2"));
    // The note says the stacked pull request starts at the parent's commit and that the parent stays open.
    let note = comments_on(&w, &out.pull_request_id)
        .into_iter()
        .find(|c| c.client_request_token == format!("hamh-pr-{RUN}-follow-up"))
        .unwrap()
        .content;
    for want in [
        format!("targets harness/{PARENT} because that branch still holds"),
        format!("The pull request of run {PARENT} stays open."),
    ] {
        assert!(note.contains(&want), "{want} in {note}");
    }
}

// ---- review of run D1403: a parent branch moved between the attempts ------------------------------------------------------

#[tokio::test]
async fn d1403fix_a_retry_after_a_push_to_the_parents_branch_keeps_the_new_pull_request_and_leaves_the_parent_open()
 {
    // Finding 1: the first attempt writes the record aimed at main, opens the pull request and fails on its first comment; the user then
    // pushes to harness/PARENT, and the machine retries. The parent's branch now holds commits the new pull request does not list, and
    // CodeCommit cannot reopen a closed pull request, so the retry keeps the new pull request and leaves the parent OPEN.
    let w = world();
    let l = two_runs(&w).await;
    let req = l.request();
    w.gw.codecommit.fail_next("PostCommentForPullRequest");
    let first = w.gw.push_pr(&req).await;
    assert!(
        matches!(first, Err(DeliveryError::Unavailable(_))),
        "{first:?}"
    );
    let (created, _) = prs_of_run(&w).remove(0);
    assert_eq!(created.destination_ref, "refs/heads/main");
    // The user's push: one more commit on top of the parent's head.
    git(&l.work, &["checkout", "-q", "--detach", &l.parent_head]);
    let moved = commit(&l.work, &[("late.md", Some("late\n"))], "someone's push");
    let bare = w.remotes_dir.join(format!("{FIXTURE}.git"));
    git(
        &bare,
        &[
            "fetch",
            "-q",
            l.work.to_str().unwrap(),
            "HEAD:refs/hamh/late",
        ],
    );
    w.gw.codecommit
        .push_branch(FIXTURE, &format!("harness/{PARENT}"), &moved);
    let out =
        w.gw.push_pr(&req)
            .await
            .expect("the retry keeps the new pull request");
    assert!(is_open(&w, "1"), "the moved parent stays OPEN");
    assert!(!any_close(&w), "no close was asked");
    assert!(!opened(&out).old_pull_request_closed);
    assert_eq!(
        out.old_branch_moved_to.as_deref(),
        Some(moved.as_str()),
        "the answer names the moved tip"
    );
    assert_eq!(
        serde_json::to_value(&out).unwrap()["oldBranchMovedTo"],
        serde_json::json!(moved)
    );
    let prs = prs_of_run(&w);
    assert_eq!(prs.len(), 1, "one pull request, the first attempt's");
    assert_eq!(prs[0].0, created);
    assert_eq!(out.pull_request_id, prs[0].1.pull_request_id);
    // The link comment on the parent says why it stays open.
    let link = comments_on(&w, "1")
        .into_iter()
        .find(|c| {
            c.client_request_token
                .starts_with(&format!("hamh-pr-{RUN}-link"))
        })
        .expect("the parent links to the new pull request");
    for want in [
        out.url.clone(),
        format!(
            "Run {PARENT} delivered {}, and this pull request now reports {} as its source commit",
            &l.parent_head[..12],
            &moved[..12]
        ),
        format!("commits were pushed to branch harness/{PARENT} after that run"),
        "this pull request stays open".to_string(),
    ] {
        assert!(link.content.contains(&want), "{want} in {}", link.content);
    }
    assert_eq!(
        harness_protocol::direct::banned_claim_word(&link.content),
        None
    );
    delivery::checks::check_comment(&link.content).unwrap();
}

#[tokio::test]
async fn d1403fix_a_parent_whose_branch_holds_the_delivered_commit_names_no_moved_tip() {
    // The answer carries the moved tip only when the parent was left open for it.
    let w = world();
    let l = two_runs(&w).await;
    let out = w.gw.push_pr(&l.request()).await.unwrap();
    assert!(opened(&out).old_pull_request_closed);
    assert_eq!(out.old_branch_moved_to, None);
    assert!(
        serde_json::to_value(&out)
            .unwrap()
            .get("oldBranchMovedTo")
            .is_none()
    );
    let link = comments_on(&w, "1")
        .into_iter()
        .find(|c| c.client_request_token == format!("hamh-pr-{RUN}-link"))
        .unwrap();
    assert!(!link.content.contains("was moved"), "{}", link.content);
}

#[tokio::test]
async fn d1403fix_the_note_on_the_new_pull_request_names_both_conditions_of_the_close() {
    // The note is posted before the parent is read for the close and must read the same on every attempt (one token), so it names both
    // conditions instead of a promise a moved branch would break.
    let w = world();
    let l = two_runs(&w).await;
    let out = w.gw.push_pr(&l.request()).await.unwrap();
    let note = comments_on(&w, &out.pull_request_id)
        .into_iter()
        .find(|c| c.client_request_token == format!("hamh-pr-{RUN}-follow-up"))
        .unwrap()
        .content;
    let want = format!(
        "which is closed after the link to this one is posted while it is still open and branch harness/{PARENT} still holds that commit."
    );
    assert!(note.contains(&want), "{want} in {note}");
}

#[tokio::test]
async fn d1403fix_a_push_after_the_link_and_a_failed_close_leaves_the_parent_open_and_keeps_its_link()
 {
    // The first attempt posts the link and fails on the close (a throttle); the user then pushes to harness/PARENT. The retry must not
    // close the parent, and the parent still holds the link to the new pull request.
    let w = world();
    let l = two_runs(&w).await;
    let req = l.request();
    w.gw.codecommit.fail_next("UpdatePullRequestStatus");
    let first = w.gw.push_pr(&req).await;
    assert!(
        matches!(first, Err(DeliveryError::Unavailable(_))),
        "{first:?}"
    );
    git(&l.work, &["checkout", "-q", "--detach", &l.parent_head]);
    let moved = commit(&l.work, &[("late.md", Some("late\n"))], "someone's push");
    let bare = w.remotes_dir.join(format!("{FIXTURE}.git"));
    git(
        &bare,
        &[
            "fetch",
            "-q",
            l.work.to_str().unwrap(),
            "HEAD:refs/hamh/late",
        ],
    );
    w.gw.codecommit
        .push_branch(FIXTURE, &format!("harness/{PARENT}"), &moved);
    let out = w.gw.push_pr(&req).await.expect("the retry is delivered");
    assert!(is_open(&w, "1"), "the moved parent stays OPEN");
    assert_eq!(
        closes(&w, "1"),
        1,
        "only the failed close of the first attempt"
    );
    assert!(!opened(&out).old_pull_request_closed);
    assert!(
        opened(&out).old_pull_request_linked,
        "the parent links to the new pull request"
    );
    assert_eq!(out.old_branch_moved_to.as_deref(), Some(moved.as_str()));
    let links: Vec<NewComment> = comments_on(&w, "1")
        .into_iter()
        .filter(|c| {
            c.client_request_token
                .starts_with(&format!("hamh-pr-{RUN}-link"))
        })
        .collect();
    // The retry's link differs from the first attempt's (another source commit, another text), so CodeCommit refuses its token
    // (IdempotencyParameterMismatchException) and the merge-base pair, under its own token, takes the comment that says why.
    assert_eq!(links.len(), 2, "{links:?}");
    assert_eq!(
        links[1].client_request_token,
        format!("hamh-pr-{RUN}-link-mb")
    );
    assert!(
        links[1].content.contains("stays open"),
        "{}",
        links[1].content
    );
}

#[tokio::test]
async fn d1403fix_a_parent_whose_branch_was_pushed_and_then_deleted_stays_open_and_its_link_claims_no_branch_tip()
 {
    // The user pushed to harness/PARENT and then deleted it before the follow-up delivered: the aim is the deleted one and, in the fake,
    // the parent's pull request still reports the pushed commit as its source, so it is not closed, and the link names that commit as the pull request's, not as
    // the tip of a branch that no longer exists.
    let w = world();
    let l = two_runs(&w).await;
    git(&l.work, &["checkout", "-q", "--detach", &l.parent_head]);
    let moved = commit(&l.work, &[("late.md", Some("late\n"))], "someone's push");
    let bare = w.remotes_dir.join(format!("{FIXTURE}.git"));
    git(
        &bare,
        &[
            "fetch",
            "-q",
            l.work.to_str().unwrap(),
            "HEAD:refs/hamh/late",
        ],
    );
    w.gw.codecommit
        .push_branch(FIXTURE, &format!("harness/{PARENT}"), &moved);
    w.gw.codecommit
        .delete_branch(FIXTURE, &format!("harness/{PARENT}"));
    let out = w.gw.push_pr(&l.request()).await.unwrap();
    assert_eq!(opened(&out).aim, Aim::Deleted);
    assert!(is_open(&w, "1"), "the parent stays OPEN");
    assert!(!any_close(&w));
    assert_eq!(out.old_branch_moved_to.as_deref(), Some(moved.as_str()));
    let link = comments_on(&w, "1")
        .into_iter()
        .find(|c| c.client_request_token == format!("hamh-pr-{RUN}-link"))
        .unwrap()
        .content;
    assert!(!link.contains("now points at"), "{link}");
    assert!(
        link.contains(&format!(
            "this pull request now reports {} as its source commit",
            &moved[..12]
        )),
        "{link}"
    );
}

#[tokio::test]
async fn d1403fix_an_open_parent_whose_branch_was_deleted_is_closed_after_the_link() {
    // The guide's claim: an old pull request that is still open is closed after the link when its branch was deleted too.
    let w = world();
    let l = two_runs(&w).await;
    w.gw.codecommit
        .delete_branch(FIXTURE, &format!("harness/{PARENT}"));
    let out = w.gw.push_pr(&l.request()).await.unwrap();
    assert_eq!(opened(&out).aim, Aim::Deleted);
    assert!(opened(&out).old_pull_request_closed);
    assert!(!is_open(&w, "1"));
    assert_eq!(out.old_branch_moved_to, None);
}
