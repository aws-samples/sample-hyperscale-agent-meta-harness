//! Issue 1336: the repo-gateway's read-only operation `base-exists`, which control-api's start check asks: whether `refs/heads/<baseRef>`
//! exists in the `cc:` repository. It reads the branch as `stage` does, with the same sentence for a branch that is not there
//! (`baseRef <ref> does not exist in cc:<name>`), and writes nothing to the bucket. The CodeCommit fake's repositories are bare repositories,
//! so git runs for real.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::gateway::{Gateway, GatewayRequest};
use delivery::git::Git;
use serde_json::{Value, json};
use std::path::PathBuf;

const AT: u64 = 1_790_337_600; // 2026-09-25T12:00:00Z

struct World {
    _tmp: tempfile::TempDir,
    gw: Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>,
}

/// The run's own repository with `main` and `feature`.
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
        // Issue 1413: the throttle wait of a push-pr step; this test makes none.
        throttle: Default::default(),
    };
    let (work, _) = work_repo(&root, "target-work", &[&[("app.py", "print('app')\n")]]);
    git(&work, &["branch", "feature"]);
    publish(&work, &remotes_dir, FIXTURE);
    World { _tmp: tmp, gw }
}

async fn ask(w: &World, base: &str) -> Value {
    let req: GatewayRequest = serde_json::from_value(json!({
        "operation": "base-exists", "target": format!("cc:{FIXTURE}"), "baseRef": base
    }))
    .unwrap();
    w.gw.handle(req).await.unwrap()
}

#[tokio::test]
async fn i1336_base_exists_answers_yes_for_a_branch_the_repository_holds() {
    let w = world();
    for base in ["main", "feature", "refs/heads/feature"] {
        let v = ask(&w, base).await;
        assert_eq!(v["exists"], json!(true), "{base}: {v}");
        assert!(v.get("message").is_none(), "{base}: {v}");
    }
    assert!(w.gw.blobs.keys().is_empty(), "nothing was written");
}

#[tokio::test]
async fn i1336_base_exists_answers_no_with_the_stage_sentence_for_a_missing_branch() {
    let w = world();
    let v = ask(&w, "release/2").await;
    assert_eq!(v["exists"], json!(false), "{v}");
    assert_eq!(
        v["message"],
        json!(format!(
            "baseRef refs/heads/release/2 does not exist in cc:{FIXTURE}"
        )),
        "{v}"
    );
    assert!(w.gw.blobs.keys().is_empty(), "nothing was written");
}

#[tokio::test]
async fn i1336_base_exists_refuses_a_target_off_the_allowlist_before_any_read() {
    let w = world();
    let req: GatewayRequest = serde_json::from_value(json!({
        "operation": "base-exists", "target": "cc:hamh-e2e-other", "baseRef": "main"
    }))
    .unwrap();
    assert!(w.gw.handle(req).await.is_err());
    assert!(
        w.gw.remotes.calls.lock().unwrap().is_empty(),
        "no fetch for a target off the allowlist"
    );
}
