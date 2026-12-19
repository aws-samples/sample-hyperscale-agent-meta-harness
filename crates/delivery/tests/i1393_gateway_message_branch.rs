//! Issue 1393: the repo-gateway's operation `fetch-branch`, which control-api invokes for a message `ham say <runId> '<text>'
//! --fetch-branch <branch>` sends to a running session. It checks the target as every operation does, asks the run's own repository for the branch, and
//! writes the branch alone as `runs/<run>/input/fetch/m-<messageId>.bundle` (the branch at `refs/hamh/fetch/m-<messageId>`), the way `stage`
//! writes the start's fetch bundles, with its SHA-256 in the metadata. A branch the repository does not hold is refused with the sentence of
//! the start's `--fetch-branch`, and nothing is written. The CodeCommit fake's repositories are bare repositories, so git runs for real.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::error::DeliveryError;
use delivery::gateway::{Gateway, GatewayRequest};
use delivery::git::Git;
use serde_json::{Value, json};
use std::path::PathBuf;

const AT: u64 = 1_790_337_600; // 2026-09-25T12:00:00Z
const MESSAGE: &str = "01M5A2R7K3C9XJ4D8E6F000001";

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    gw: Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>,
    feature: String,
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
        // Issue 1413: the throttle wait of a push-pr step; this test makes none.
        throttle: Default::default(),
    };
    let (work, shas) = work_repo(&root, "target-work", &[&[("app.py", "print('app')\n")]]);
    git(&work, &["checkout", "-q", "-b", "feature", &shas[0]]);
    let feature = commit(
        &work,
        &[("login.py", Some("def login(): pass\n"))],
        "add login",
    );
    git(&work, &["checkout", "-q", "main"]);
    publish(&work, &remotes_dir, FIXTURE);
    World {
        _tmp: tmp,
        root,
        gw,
        feature,
    }
}

fn req(branch: &str) -> GatewayRequest {
    serde_json::from_value(json!({
        "operation": "fetch-branch", "runId": RUN, "messageId": MESSAGE,
        "target": format!("cc:{FIXTURE}"), "branch": branch
    }))
    .unwrap()
}

#[tokio::test]
async fn i1393_fetch_branch_writes_the_branch_bundle_at_the_message_key() {
    let w = world();
    let v: Value = w.gw.handle(req("feature")).await.unwrap();
    let key = format!("runs/{RUN}/input/fetch/m-{MESSAGE}.bundle");
    assert_eq!(v["key"], json!(key), "{v}");
    assert_eq!(v["branch"], json!("feature"), "{v}");
    assert_eq!(v["ref"], json!("refs/heads/feature"), "{v}");
    assert_eq!(v["sha"], json!(w.feature), "{v}");
    assert_eq!(
        w.gw.blobs.keys(),
        vec![key.clone()],
        "only the bundle is written"
    );
    let bytes = w.gw.blobs.get(&key).unwrap();
    assert_eq!(v["sizeBytes"], json!(bytes.len()), "{v}");
    // The bundle names the branch at refs/hamh/fetch/m-<messageId>, and a clone of the repository fetches it.
    let b = w.root.join("m.bundle");
    std::fs::write(&b, &bytes).unwrap();
    let heads = git(&w.root, &["bundle", "list-heads", b.to_str().unwrap()]);
    assert!(
        heads.contains(&format!("{} refs/hamh/fetch/m-{MESSAGE}", w.feature)),
        "{heads}"
    );
}

#[tokio::test]
async fn i1393_a_branch_the_repository_does_not_hold_is_refused_and_nothing_is_written() {
    let w = world();
    match w.gw.handle(req("release/2")).await {
        Err(DeliveryError::Invalid(m)) => assert_eq!(
            m,
            format!("--fetch-branch release/2: release/2 does not exist in cc:{FIXTURE}")
        ),
        other => panic!("expected an invalid request, got {other:?}"),
    }
    assert!(w.gw.blobs.keys().is_empty(), "nothing was written");
}

#[tokio::test]
async fn i1393_a_name_that_is_no_branch_is_refused_before_any_read() {
    let w = world();
    assert!(matches!(
        w.gw.handle(req("a..b")).await,
        Err(DeliveryError::Invalid(_))
    ));
    assert!(w.gw.codecommit.calls().is_empty(), "no CodeCommit call");
    assert!(w.gw.blobs.keys().is_empty(), "nothing was written");
}
