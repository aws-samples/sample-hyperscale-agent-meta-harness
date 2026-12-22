//! Issue 1217: the stage step refuses a branch of `fetchBranches` that nests with the base branch it stages, before anything is written:
//! the session's clone holds the base as `refs/remotes/origin/<base>`, and git cannot hold a branch inside its folder beside it. The base is
//! the request's `baseRef` (checked with the list, before any call), the repository's default branch for a run without one (checked once
//! `GetRepository` named it, before any fetch), and `main` for a follow-up, whose base bundle holds the delivered head on `main`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::error::DeliveryError;
use delivery::gateway::{FromRun, Gateway, GatewayRequest, StageRequest, StageTarget};
use delivery::git::Git;
use harness_protocol::target::RunTarget;
use serde_json::json;
use std::path::PathBuf;

const AT: u64 = 1_790_337_600; // 2026-09-25T12:00:00Z
const NESTS: &str = "a branch and a branch inside its folder cannot both be in the session's clone";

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
    let w = World {
        _tmp: tmp,
        root,
        remotes_dir,
        gw,
    };
    // The run's own repository: `main` with one commit, and `feature` beside it.
    let (work, shas) = work_repo(&w.root, "target-work", &[&[("app.py", "print('app')\n")]]);
    git(&work, &["branch", "feature", &shas[0]]);
    publish(&work, &w.remotes_dir, FIXTURE);
    w
}

fn req(base: Option<&str>, branches: &[&str]) -> StageRequest {
    let mut v = json!({"operation": "stage", "runId": RUN, "target": format!("cc:{FIXTURE}"), "fetchBranches": branches});
    if let Some(b) = base {
        v["baseRef"] = json!(b);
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

fn nothing_fetched_or_written(w: &World) {
    assert!(w.gw.remotes.calls.lock().unwrap().is_empty(), "no fetch");
    assert!(w.gw.blobs.keys().is_empty(), "nothing was written");
}

#[tokio::test]
async fn i1217_a_branch_that_nests_with_the_named_base_makes_no_call() {
    let w = world();
    for (base, branches, words) in [
        (
            "main",
            vec!["main/x"],
            format!("--fetch-branch main/x nests with the run's base branch main; {NESTS}"),
        ),
        (
            "refs/heads/main/x",
            vec!["feature", "main"],
            format!(
                "--fetch-branch main nests with the run's base branch refs/heads/main/x; {NESTS}"
            ),
        ),
    ] {
        let m = invalid(w.gw.stage(&req(Some(base), &branches)).await);
        assert_eq!(m, words);
    }
    assert!(w.gw.codecommit.calls().is_empty(), "no CodeCommit call");
    nothing_fetched_or_written(&w);
}

#[tokio::test]
async fn i1217_a_branch_that_nests_with_the_default_branch_is_refused_before_any_fetch() {
    let w = world();
    let m = invalid(w.gw.stage(&req(None, &["main/x"])).await);
    assert_eq!(
        m,
        format!("--fetch-branch main/x nests with the run's base branch main; {NESTS}")
    );
    nothing_fetched_or_written(&w);
    // A default branch inside a folder, and the folder's own name as the branch to fetch.
    w.gw.codecommit
        .default_branch
        .lock()
        .unwrap()
        .insert(FIXTURE.into(), "main/x".into());
    let m = invalid(w.gw.stage(&req(None, &["main"])).await);
    assert_eq!(
        m,
        format!("--fetch-branch main nests with the run's base branch main/x; {NESTS}")
    );
    nothing_fetched_or_written(&w);
}

#[tokio::test]
async fn i1217_a_follow_up_checks_its_branches_against_main() {
    let w = world();
    let mut r = req(None, &["main/x"]);
    r.from_run = Some(FromRun {
        run_id: "01K5ZQ4T8M3N6P7R9S0V1W2X4Z".into(),
        head_sha: "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b".into(),
    });
    let m = invalid(w.gw.stage(&r).await);
    assert_eq!(
        m,
        format!("--fetch-branch main/x nests with the run's base branch main; {NESTS}")
    );
    assert!(w.gw.codecommit.calls().is_empty(), "no CodeCommit call");
    nothing_fetched_or_written(&w);
}

#[tokio::test]
async fn i1217_the_base_itself_is_staged_beside_the_base() {
    let w = world();
    let out = w.gw.stage(&req(None, &["main", "feature"])).await.unwrap();
    // Issue 1479: the output counts the bundles; each is at its place in the list.
    assert_eq!(out.fetch_branch_count, 2);
    for i in 0..2 {
        assert!(
            w.gw.blobs
                .get(&harness_protocol::store::s3::fetch_bundle_key(RUN, i))
                .is_some()
        );
    }
}
