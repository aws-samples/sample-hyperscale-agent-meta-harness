//! Issue 1365: a run pinned to its start commit (`--base <branch>@<commit>`, the stage member `requiredBaseSha`). `stage` refuses a member
//! that is no full lowercase commit, or one beside a target or a follow-up that has no branch tip to compare, before any read. For a run of an
//! existing repository it fetches the branch, compares the tip with the required commit and, on a mismatch, ends the stage `Invalid` with one
//! sentence that names the branch, the repository, the tip and the required commit (12 characters each) and says the run did not start:
//! nothing is written to the bucket, so the run is blocked before any session starts. An equal tip stages as without the member, and
//! a request without it stages as before. The CodeCommit fake's repositories are bare repositories, so git runs for real.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::error::DeliveryError;
use delivery::gateway::{FromRun, Gateway, GatewayRequest, StageRequest, StageTarget};
use delivery::git::Git;
use harness_protocol::store::s3;
use harness_protocol::target::RunTarget;
use serde_json::json;
use std::path::PathBuf;

const AT: u64 = 1_790_337_600; // 2026-09-25T12:00:00Z

struct World {
    _tmp: tempfile::TempDir,
    gw: Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>,
    /// The two commits of `main`, oldest first: the tip is the second.
    shas: Vec<String>,
}

fn world() -> World {
    let tmp = tmp();
    let root: PathBuf = tmp.path().to_path_buf();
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
    let (work, shas) = work_repo(
        &root,
        "target-work",
        &[
            &[("app.py", "print('app')\n")],
            &[("app.py", "print('app 2')\n")],
        ],
    );
    publish(&work, &remotes_dir, FIXTURE);
    World {
        _tmp: tmp,
        gw,
        shas,
    }
}

/// The stage payload as run-session writes it: a repository run on `main`, with `requiredBaseSha` when `required` names one.
fn req(required: Option<&str>) -> StageRequest {
    let mut v = json!({"operation": "stage", "runId": RUN, "target": format!("cc:{FIXTURE}"), "baseRef": "main"});
    if let Some(sha) = required {
        v["requiredBaseSha"] = json!(sha);
    }
    let GatewayRequest::Stage(mut r) = serde_json::from_value(v).unwrap() else {
        panic!("a stage request")
    };
    r.target = StageTarget::Run(RunTarget::Repo {
        repo: format!("cc:{FIXTURE}").parse().unwrap(),
    });
    r
}

fn invalid<T: std::fmt::Debug>(r: Result<T, DeliveryError>) -> String {
    match r {
        Err(DeliveryError::Invalid(m)) => m,
        other => panic!("expected an invalid request, got {other:?}"),
    }
}

#[tokio::test]
async fn i1365_a_tip_that_differs_from_the_required_commit_is_refused_and_nothing_is_written() {
    let w = world();
    let old = w.shas[0].clone();
    let tip = w.shas[1].clone();
    let m = invalid(w.gw.stage(&req(Some(&old))).await);
    assert_eq!(
        m,
        format!(
            "--base main@{}: the tip of main in cc:{FIXTURE} is {}, not the required commit {}, so the run did not start; start it again with the commit the branch holds now, or move main back",
            &old[..12],
            &tip[..12],
            &old[..12]
        )
    );
    assert!(
        w.gw.blobs.keys().is_empty(),
        "no bundle and no tree listing: {:?}",
        w.gw.blobs.keys()
    );
}

#[tokio::test]
async fn i1365_a_tip_equal_to_the_required_commit_stages_as_without_the_member() {
    let w = world();
    let tip = w.shas[1].clone();
    let pinned = w.gw.stage(&req(Some(&tip))).await.unwrap();
    assert_eq!(pinned.base_sha, tip);
    assert_eq!(pinned.base_ref, "refs/heads/main");
    assert!(
        w.gw.blobs.keys().contains(&s3::repo_bundle_key(RUN)),
        "{:?}",
        w.gw.blobs.keys()
    );
    let other = world();
    let plain = other.gw.stage(&req(None)).await.unwrap();
    assert_eq!(plain.base_sha, other.shas[1]);
    assert_eq!(plain.base_ref, pinned.base_ref);
    assert_eq!(other.gw.blobs.keys(), w.gw.blobs.keys());
}

#[tokio::test]
async fn i1365_a_member_that_is_no_full_lowercase_commit_is_refused_before_any_read() {
    let w = world();
    let tip = w.shas[1].clone();
    for bad in [tip.to_uppercase(), tip[..12].to_string(), "x".repeat(40)] {
        let m = invalid(w.gw.stage(&req(Some(&bad))).await);
        assert!(m.contains("requiredBaseSha"), "{m}");
    }
    assert!(w.gw.codecommit.calls().is_empty(), "no CodeCommit call");
    assert!(w.gw.remotes.calls.lock().unwrap().is_empty(), "no fetch");
    assert!(w.gw.blobs.keys().is_empty(), "nothing was written");
}

#[tokio::test]
async fn i1365_the_member_beside_an_s3_only_run_or_a_follow_up_is_refused_before_any_read() {
    let w = world();
    let tip = w.shas[1].clone();
    let mut s3_only = req(Some(&tip));
    s3_only.target = StageTarget::Run(RunTarget::S3Only);
    s3_only.base_ref = None;
    let m = invalid(w.gw.stage(&s3_only).await);
    assert!(m.contains("requiredBaseSha"), "{m}");
    let mut follow = req(Some(&tip));
    follow.base_ref = None;
    follow.from_run = Some(FromRun {
        run_id: "01K5ZQ4T8M3N6P7R9S0V1W2X4Z".into(),
        head_sha: tip.clone(),
    });
    let m = invalid(w.gw.stage(&follow).await);
    assert!(m.contains("requiredBaseSha"), "{m}");
    assert!(w.gw.codecommit.calls().is_empty(), "no CodeCommit call");
    assert!(w.gw.blobs.keys().is_empty(), "nothing was written");
}
