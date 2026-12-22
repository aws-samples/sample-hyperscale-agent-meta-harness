//! Issue 1193: `stage` also stages the branches of the run's own repository that the request names in `fetchBranches`. The list passes the
//! protocol's one check (with the target) before any call; each branch is asked of the repository before anything is written, and a branch it
//! lacks ends the stage `Invalid` with the sentence form of `--read`. After the base bundle, each branch is fetched into the same scratch and
//! written as `runs/<run>/input/fetch/<i>.bundle`: the branch at `refs/hamh/fetch/<i>`, with what the base reaches left out. The base bundle
//! itself is what it was without the member. The CodeCommit fake's repositories are bare repositories, so git runs for real. Issue 1479:
//! the output names the number of bundles (`fetchBranchCount`) in place of one entry per branch; each bundle in the bucket names its tip.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::error::DeliveryError;
use delivery::gateway::{Gateway, GatewayRequest, StageRequest, StageTarget};
use delivery::git::Git;
use harness_protocol::store::s3;
use harness_protocol::target::RunTarget;
use serde_json::json;
use std::path::{Path, PathBuf};

const AT: u64 = 1_790_337_600; // 2026-09-25T12:00:00Z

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

/// The run's own repository: `main` with two commits, `feature` with one commit of its own on the first, and `merged` at the first commit
/// (a branch that `main` already holds). Returns (main's commits, feature's tip).
fn with_target(w: &World) -> (Vec<String>, String) {
    let (work, shas) = work_repo(
        &w.root,
        "target-work",
        &[
            &[("app.py", "print('app')\n")],
            &[("app.py", "print('app 2')\n")],
        ],
    );
    git(&work, &["checkout", "-q", "-b", "feature", &shas[0]]);
    let tip = commit(
        &work,
        &[("login.py", Some("def login(): pass\n"))],
        "add login",
    );
    git(&work, &["branch", "merged", &shas[0]]);
    git(&work, &["checkout", "-q", "main"]);
    publish(&work, &w.remotes_dir, FIXTURE);
    (shas, tip)
}

fn req(target: StageTarget, branches: &[&str]) -> StageRequest {
    let mut v = json!({"operation": "stage", "runId": RUN, "target": format!("cc:{FIXTURE}")});
    if !branches.is_empty() {
        v["fetchBranches"] = json!(branches);
    }
    let GatewayRequest::Stage(mut r) = serde_json::from_value(v).unwrap() else {
        panic!("a stage request")
    };
    r.target = target;
    r
}

fn repo_target() -> StageTarget {
    StageTarget::Run(RunTarget::Repo {
        repo: format!("cc:{FIXTURE}").parse().unwrap(),
    })
}

/// A clone of the staged base bundle, with every staged branch bundle fetched into it the way agentd does.
fn clone_with_branches(w: &World, keys: &[String], into: &str) -> PathBuf {
    let base = w.root.join(format!("{into}-base.bundle"));
    std::fs::write(&base, w.gw.blobs.get(&s3::repo_bundle_key(RUN)).unwrap()).unwrap();
    let dir = w.root.join(into);
    git(
        &w.root,
        &["clone", "-q", base.to_str().unwrap(), dir.to_str().unwrap()],
    );
    for (i, key) in keys.iter().enumerate() {
        let b = w.root.join(format!("{into}-{i}.bundle"));
        std::fs::write(&b, w.gw.blobs.get(key).unwrap()).unwrap();
        git(&dir, &["bundle", "verify", "-q", b.to_str().unwrap()]);
        git(
            &dir,
            &[
                "fetch",
                "-q",
                b.to_str().unwrap(),
                &format!("+refs/hamh/fetch/{i}:refs/hamh/got/{i}"),
            ],
        );
    }
    dir
}

fn ancestor(dir: &Path, a: &str, b: &str) -> bool {
    git_ok(dir, &["merge-base", "--is-ancestor", a, b])
}

fn base_heads(w: &World) -> String {
    let base = w.root.join("heads-base.bundle");
    std::fs::write(&base, w.gw.blobs.get(&s3::repo_bundle_key(RUN)).unwrap()).unwrap();
    git(&w.root, &["bundle", "list-heads", base.to_str().unwrap()])
}

#[tokio::test]
async fn i1193_a_feature_branch_is_staged_with_its_history_beside_an_unchanged_base() {
    let w = world();
    let (main, tip) = with_target(&w);
    let out = w.gw.stage(&req(repo_target(), &["feature"])).await.unwrap();
    assert_eq!(out.base_sha, main[1]);
    assert_eq!(out.fetch_branch_count, 1);
    let key = s3::fetch_bundle_key(RUN, 0);
    assert!(key.starts_with(&s3::input_prefix(RUN)));
    assert!(
        w.gw.blobs
            .meta(&key)
            .is_some_and(|m| m.sha256_hex.len() == 64)
    );
    // The base bundle names HEAD and main only, as without the member.
    let heads = base_heads(&w);
    assert_eq!(heads.lines().count(), 2, "{heads}");
    assert!(
        heads.contains("refs/heads/main") && !heads.contains("feature"),
        "{heads}"
    );
    // The branch bundle names the one ref of its place and leaves out what the base holds.
    let b = w.root.join("feature.bundle");
    std::fs::write(&b, w.gw.blobs.get(&key).unwrap()).unwrap();
    let listed = git(&w.root, &["bundle", "list-heads", b.to_str().unwrap()]);
    assert_eq!(listed, format!("{tip} refs/hamh/fetch/0"));
    let header = String::from_utf8_lossy(&std::fs::read(&b).unwrap()[..200]).to_string();
    // git names the boundary of what it left out: the commit the branch shares with main, which the base holds.
    assert!(header.contains(&format!("-{} ", main[0])), "{header}");
    assert!(!header.contains(&format!("-{tip}")), "{header}");
    // A clone of the base takes the bundle: the branch's tip, its own commit and the commit it shares with main are there.
    let dir = clone_with_branches(&w, std::slice::from_ref(&key), "clone-feature");
    assert_eq!(git(&dir, &["rev-parse", "refs/hamh/got/0"]), tip);
    assert!(ancestor(&dir, &main[0], "refs/hamh/got/0"));
    assert!(!ancestor(&dir, &main[1], "refs/hamh/got/0"));
    assert_eq!(
        git(&dir, &["show", "refs/hamh/got/0:login.py"]),
        "def login(): pass"
    );
    let v = serde_json::to_value(&out).unwrap();
    assert_eq!(v["fetchBranchCount"], 1);
    assert!(v.get("fetchBranches").is_none(), "{v}");
}

#[tokio::test]
async fn i1193_branches_the_base_already_reaches_are_staged_too_each_at_its_place() {
    let w = world();
    let (main, tip) = with_target(&w);
    let out =
        w.gw.stage(&req(
            repo_target(),
            &["merged", "refs/heads/feature", "main"],
        ))
        .await
        .unwrap();
    assert_eq!(out.fetch_branch_count, 3);
    // Each branch's bundle at its place names that branch's tip.
    for (i, sha) in [&main[0], &tip, &main[1]].into_iter().enumerate() {
        let b = w.root.join(format!("three-{i}.bundle"));
        std::fs::write(&b, w.gw.blobs.get(&s3::fetch_bundle_key(RUN, i)).unwrap()).unwrap();
        let listed = git(&w.root, &["bundle", "list-heads", b.to_str().unwrap()]);
        assert_eq!(listed, format!("{sha} refs/hamh/fetch/{i}"));
    }
    let keys: Vec<String> = (0..3).map(|i| s3::fetch_bundle_key(RUN, i)).collect();
    let dir = clone_with_branches(&w, &keys, "clone-three");
    assert_eq!(git(&dir, &["rev-parse", "refs/hamh/got/0"]), main[0]);
    assert_eq!(git(&dir, &["rev-parse", "refs/hamh/got/1"]), tip);
    assert_eq!(git(&dir, &["rev-parse", "refs/hamh/got/2"]), main[1]);
}

#[tokio::test]
async fn i1193_a_branch_the_repository_lacks_blocks_the_stage_before_anything_is_written() {
    let w = world();
    with_target(&w);
    let e =
        w.gw.stage(&req(repo_target(), &["feature", "nope"]))
            .await
            .unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Invalid(m) if *m == format!("--fetch-branch nope: nope does not exist in cc:{FIXTURE}")),
        "{e:?}"
    );
    assert_eq!(w.gw.blobs.keys(), Vec::<String>::new());
    // Written as a full ref, the sentence names the branch as the user wrote it.
    let e =
        w.gw.stage(&req(repo_target(), &["refs/heads/gone/away"]))
            .await
            .unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Invalid(m) if *m == format!("--fetch-branch refs/heads/gone/away: refs/heads/gone/away does not exist in cc:{FIXTURE}")),
        "{e:?}"
    );
    assert_eq!(w.gw.blobs.keys(), Vec::<String>::new());
}

#[tokio::test]
async fn i1193_a_list_the_check_refuses_makes_no_call() {
    let w = world();
    with_target(&w);
    for (target, branches, words) in [
        (
            repo_target(),
            vec!["a..b"],
            "--fetch-branch a..b: \"a..b\" is not a branch name",
        ),
        (
            repo_target(),
            vec!["feature", "feature"],
            "--fetch-branch names feature twice; a run fetches each branch once",
        ),
        (
            StageTarget::Run(RunTarget::S3Only),
            vec!["feature"],
            "--fetch-branch brings in a branch of the run's own repository; an --s3-only run has none (use --repo cc:<name>)",
        ),
        (
            StageTarget::Run(RunTarget::NewRepo {
                repo: format!("cc:{FIXTURE}").parse().unwrap(),
            }),
            vec!["feature"],
            "--fetch-branch brings in a branch of the run's own repository; a --new-repo run has none yet (use --repo cc:<name>)",
        ),
    ] {
        let e = w.gw.stage(&req(target, &branches)).await.unwrap_err();
        assert!(
            matches!(&e, DeliveryError::Invalid(m) if m == words),
            "{e:?}"
        );
    }
    // Issue 1479: the list has no count of 8; a list that nests is still refused before any call.
    let e =
        w.gw.stage(&req(repo_target(), &["f1", "f2", "f1/x"]))
            .await
            .unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Invalid(m) if m.contains("a branch inside its folder")),
        "{e:?}"
    );
    assert!(w.gw.codecommit.calls().is_empty(), "no CodeCommit call");
    assert!(w.gw.remotes.calls.lock().unwrap().is_empty(), "no fetch");
    assert!(w.gw.blobs.keys().is_empty());
}

#[tokio::test]
async fn i1193_a_stage_without_the_member_writes_what_it_wrote_and_says_nothing_of_branches() {
    let w = world();
    with_target(&w);
    let out = w.gw.stage(&req(repo_target(), &[])).await.unwrap();
    assert_eq!(out.fetch_branch_count, 0);
    assert_eq!(w.gw.blobs.keys(), vec![s3::repo_bundle_key(RUN)]);
    let v = serde_json::to_value(&out).unwrap();
    assert!(v.get("fetchBranches").is_none(), "{v}");
    assert!(v.get("fetchBranchCount").is_none(), "{v}");
}

#[test]
fn i1193_the_stage_request_takes_fetch_branches_and_defaults_to_none() {
    let r = req(repo_target(), &["feature", "main"]);
    assert_eq!(
        r.fetch_branches,
        vec!["feature".to_string(), "main".to_string()]
    );
    assert!(req(repo_target(), &[]).fetch_branches.is_empty());
}
