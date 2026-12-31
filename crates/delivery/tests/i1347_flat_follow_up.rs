//! Issue 1347: `repo-gateway push-pr` for a follow-up run whose history the validator flattened (the secret scan refused an earlier
//! commit, the repair session ran, and the verified bundle holds one export commit on `harness/<run>`, `Harness-Export-Of: <the run's head>`).
//! The delivery pushes that branch at the export commit and opens its pull request, and every follow-up check judges the earlier run's
//! commit against the commit it pushes, never against the run's original head, which the verified bundle does not hold.
//!
//! The export is built by hand as the validator builds it: one commit of the follow-up head's tree whose only parent is the earlier run's
//! delivered commit, with the message of `export::export_message`. Commit ids come from git at run time.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::error::DeliveryError;
use delivery::follow_up::{Aim, FollowUp, FollowUpOpened};
use delivery::gateway::{Gateway, NewPullRequest, PullRequestInfo, PushPrOutput, PushPrRequest};
use delivery::git::Git;
use harness_protocol::store::s3::verified_bundle_key;
use std::path::PathBuf;

const AT: u64 = 1_790_337_600;
/// The earlier run; `RUN` (from `common`) is the follow-up run whose history was flattened.
const OLD: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X4Z";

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

/// What the earlier run left in the repository and what the flattened follow-up delivers.
struct Flat {
    /// `main` of the repository.
    base: String,
    /// The commit the earlier run delivered (PR 1, `harness/OLD` into `main`).
    old_head: String,
    /// The follow-up run's own commits: the session's commit and the repair session's commit, the head the plan names.
    originals: Vec<String>,
    /// The export commit: the tree of the run's head on its parent, the only commit of the run in the verified bundle.
    export: String,
    /// The link of PR 1.
    old_url: String,
    /// The working repository the bundles were made from.
    work: PathBuf,
}

impl Flat {
    fn head(&self) -> &str {
        self.originals.last().unwrap()
    }
}

/// The fixture repository with `main` (two commits, a root build file). The earlier run delivered one commit through the real `push-pr`
/// (PR 1). The follow-up run committed twice on that commit (its first commit held a value the scan refused, the repair replaced it), and
/// its verified bundle is the flattened export: `harness/RUN` at one commit of the head's tree whose only parent is `parent_of(old head, base)`.
async fn flattened_follow_up(w: &World, parent_of: fn(&str, &str) -> String) -> Flat {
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
    let base = shas[1].clone();
    commit(
        &work,
        &[("notes.md", Some("- percent_change\n"))],
        "old work",
    );
    let f = w.root.join(format!("{OLD}.bundle"));
    let old_head = verified_bundle(&work, OLD, &f);
    w.gw.blobs
        .insert(&verified_bundle_key(OLD), std::fs::read(&f).unwrap());
    let first = w.gw.push_pr(&request(OLD, &old_head, None)).await.unwrap();
    assert_eq!(first.pull_request_id, "1");
    let session = commit(
        &work,
        &[("settings.py", Some("VALUE = \"refused by the scan\"\n"))],
        "follow-up work",
    );
    let repaired = commit(
        &work,
        &[
            ("settings.py", Some("VALUE = None\n")),
            ("README.md", Some("# calc\n")),
        ],
        "repair",
    );
    let parent = parent_of(&old_head, &base);
    let message = delivery::export::export_message(RUN, &repaired, Some(&parent));
    let export = git(
        &work,
        &[
            "commit-tree",
            &format!("{repaired}^{{tree}}"),
            "-p",
            &parent,
            "-m",
            &message,
        ],
    );
    let branch = format!("harness/{RUN}");
    git(&work, &["branch", "-f", &branch, &export]);
    let out = w.root.join(format!("{RUN}.bundle"));
    git(
        &work,
        &["bundle", "create", "-q", out.to_str().unwrap(), &branch],
    );
    w.gw.blobs
        .insert(&verified_bundle_key(RUN), std::fs::read(&out).unwrap());
    Flat {
        base,
        old_head,
        originals: vec![session, repaired],
        export,
        old_url: first.url,
        work,
    }
}

/// The export as the validator builds it for a follow-up: its parent is the earlier run's delivered commit.
fn on_the_old_head(old_head: &str, _base: &str) -> String {
    old_head.to_string()
}

/// An export whose parent is `main`, which does not hold the earlier run's commit.
fn on_main(_old_head: &str, base: &str) -> String {
    base.to_string()
}

fn follow(d: &Flat) -> FollowUp {
    FollowUp {
        run_id: OLD.into(),
        head_sha: d.old_head.clone(),
        pull_request_url: Some(d.old_url.clone()),
    }
}

fn prs_of_new_run(w: &World) -> Vec<(NewPullRequest, PullRequestInfo)> {
    w.gw.codecommit
        .prs
        .lock()
        .unwrap()
        .iter()
        .filter(|(p, _)| p.client_request_token == format!("hamh-pr-{RUN}"))
        .cloned()
        .collect()
}

fn opened(out: &PushPrOutput) -> &FollowUpOpened {
    out.follow_up
        .as_ref()
        .expect("a follow-up run reports where it points")
}

/// None of the run's original commits reached the repository.
fn no_original_in_remote(w: &World, d: &Flat) {
    for sha in &d.originals {
        assert!(
            !git_ok(&bare(w), &["cat-file", "-e", &format!("{sha}^{{commit}}")]),
            "the original commit {sha} is in the remote"
        );
    }
}

#[tokio::test]
async fn i1347_a_flattened_follow_up_pushes_its_branch_at_the_export_and_opens_its_pull_request() {
    let w = world();
    let d = flattened_follow_up(&w, on_the_old_head).await;
    let out =
        w.gw.push_pr(&request(RUN, d.head(), Some(follow(&d))))
            .await;
    let out = out.expect("the flattened follow-up is delivered");

    let r = refs(&bare(&w));
    assert_eq!(
        r.get(&format!("refs/heads/harness/{RUN}")),
        Some(&d.export),
        "the run branch is pushed at the export commit"
    );
    assert_eq!(
        r.get(&format!("refs/heads/harness/{OLD}")),
        Some(&d.old_head),
        "the earlier run's branch is untouched"
    );
    assert_eq!(r.get("refs/heads/main"), Some(&d.base), "main is untouched");
    no_original_in_remote(&w, &d);

    let prs = prs_of_new_run(&w);
    assert_eq!(prs.len(), 1, "one pull request");
    let (pr, info) = &prs[0];
    assert_eq!(pr.source_ref, format!("refs/heads/harness/{RUN}"));
    assert_eq!(info.source_commit, d.export);
    // follow_up::decide: the earlier run's branch still holds the commit it delivered and its work is not merged, so the pull request
    // targets the destination of the earlier pull request (issue 1403) and lists the changes from main.
    assert_eq!(pr.destination_ref, "refs/heads/main");
    assert_eq!(info.destination_commit, d.base);
    assert_eq!(out.head_sha, d.export);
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
}

#[tokio::test]
async fn i1347_a_retry_of_a_flattened_follow_up_answers_the_same_pull_request_and_its_record_names_the_export()
 {
    let w = world();
    let d = flattened_follow_up(&w, on_the_old_head).await;
    let req = request(RUN, d.head(), Some(follow(&d)));
    // The first attempt opens the pull request and fails on its first comment (a throttle): `Unavailable`, which the machine retries.
    w.gw.codecommit.fail_next("PostCommentForPullRequest");
    let first = w.gw.push_pr(&req).await;
    assert!(
        matches!(first, Err(DeliveryError::Unavailable(_))),
        "{first:?}"
    );
    let prs = prs_of_new_run(&w);
    assert_eq!(prs.len(), 1, "the first attempt opened the pull request");
    let (pr, info) = prs[0].clone();

    let out = w.gw.push_pr(&req).await.expect("the retry is delivered");
    assert_eq!(out.pull_request_id, info.pull_request_id);
    assert_eq!(out.head_sha, d.export);
    assert_eq!(
        prs_of_new_run(&w)
            .into_iter()
            .map(|(p, _)| p)
            .collect::<Vec<_>>(),
        vec![pr],
        "one pull request, unchanged"
    );
    let rec =
        w.gw.allowlist
            .intents
            .lock()
            .unwrap()
            .get(RUN)
            .cloned()
            .expect("the follow-up record is written");
    assert_eq!(rec.head_sha, d.export, "the record names the export commit");
    assert_eq!(rec.recorded_head, d.old_head);
    assert_eq!(rec.destination_ref, "refs/heads/main");
    assert_eq!(rec.aim, Aim::OldBranch);
    assert_eq!(
        refs(&bare(&w)).get(&format!("refs/heads/harness/{RUN}")),
        Some(&d.export)
    );
    no_original_in_remote(&w, &d);
}

#[tokio::test]
async fn i1347_a_flattened_follow_up_whose_export_lacks_the_earlier_commit_is_invalid_and_delivers_nothing()
 {
    let w = world();
    let d = flattened_follow_up(&w, on_main).await;
    let r =
        w.gw.push_pr(&request(RUN, d.head(), Some(follow(&d))))
            .await;
    let m = match r {
        Err(DeliveryError::Invalid(m)) => m,
        other => panic!("expected an invalid request, got {other:?}"),
    };
    assert!(
        m.contains(&format!(
            "followUp.headSha {} is not in the history of the head {} being delivered",
            &d.old_head[..12],
            &d.export[..12]
        )),
        "{m}"
    );
    assert!(
        !refs(&bare(&w)).contains_key(&format!("refs/heads/harness/{RUN}")),
        "the branch of the follow-up run was pushed"
    );
    assert!(prs_of_new_run(&w).is_empty(), "a pull request was opened");
    assert!(
        w.gw.codecommit.comments.lock().unwrap().iter().all(|c| !c
            .client_request_token
            .starts_with(&format!("hamh-pr-{RUN}"))),
        "a comment was posted"
    );
    assert!(
        w.gw.allowlist.intents.lock().unwrap().is_empty(),
        "no follow-up record is written for a refused delivery"
    );
    no_original_in_remote(&w, &d);
}

/// Issue 1347: the earlier run's commit is present in the verified bundle, on a second ref, but is no ancestor of the export: the
/// follow-up is invalid and delivers nothing, as when the export lacks the commit. Only the ancestry of the head being delivered decides.
#[tokio::test]
async fn i1347_a_flattened_follow_up_whose_bundle_holds_the_earlier_commit_off_the_export_history_is_invalid()
 {
    let w = world();
    let d = flattened_follow_up(&w, on_main).await;
    // The verified bundle carries `harness/RUN` at the export (on main) and a second ref at the earlier run's commit.
    let side = "refs/heads/side";
    git(&d.work, &["update-ref", side, &d.old_head]);
    let out = w.root.join(format!("{RUN}-side.bundle"));
    git(
        &d.work,
        &[
            "bundle",
            "create",
            "-q",
            out.to_str().unwrap(),
            &format!("harness/{RUN}"),
            side,
        ],
    );
    w.gw.blobs
        .insert(&verified_bundle_key(RUN), std::fs::read(&out).unwrap());
    let r =
        w.gw.push_pr(&request(RUN, d.head(), Some(follow(&d))))
            .await;
    let m = match r {
        Err(DeliveryError::Invalid(m)) => m,
        other => panic!("expected an invalid request, got {other:?}"),
    };
    assert!(
        m.contains(&format!(
            "followUp.headSha {} is not in the history of the head {} being delivered",
            &d.old_head[..12],
            &d.export[..12]
        )),
        "{m}"
    );
    assert!(
        !refs(&bare(&w)).contains_key(&format!("refs/heads/harness/{RUN}")),
        "the branch of the follow-up run was pushed"
    );
    assert!(prs_of_new_run(&w).is_empty(), "a pull request was opened");
    assert!(
        w.gw.allowlist.intents.lock().unwrap().is_empty(),
        "no follow-up record is written for a refused delivery"
    );
    no_original_in_remote(&w, &d);
}
