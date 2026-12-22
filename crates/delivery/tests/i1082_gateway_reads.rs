//! Issue 1082: `stage` also stages the repositories a run reads besides its own (`readRepos`). Each one passes the protocol's one check and
//! the checks a target gets (the stage's repository-name rule, the allowlist, the repository's account and Region) before any fetch; each
//! is then fetched at its branch (the default branch when the item names none) into a scratch of its own and written as
//! `runs/<run>/input/read/<name>.bundle`. The worker's sessions read that key through their grant on the run's own input. The CodeCommit
//! fake's repositories are bare repositories, so git runs for real.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::error::DeliveryError;
use delivery::gateway::{Gateway, GatewayRequest, StageRequest, StageTarget};
use delivery::git::Git;
use harness_protocol::direct::ReadRepo;
use harness_protocol::store::s3;
use harness_protocol::target::RunTarget;
use serde_json::json;
use std::path::PathBuf;

const AT: u64 = 1_790_337_600; // 2026-09-25T12:00:00Z
const NOTES: &str = "hamh-e2e-notes";
const PRODUCT: &str = "hamh-e2e-product";

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    remotes_dir: PathBuf,
    gw: Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>,
}

fn world(allowed: &[&str]) -> World {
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
        allowlist: FakeAllowlist::with(allowed),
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

fn cc(name: &str) -> String {
    format!("cc:{name}")
}

/// The run's own repository: main with one commit.
fn with_target(w: &World) {
    let (work, _) = work_repo(&w.root, "target-work", &[&[("app.py", "print('app')\n")]]);
    publish(&work, &w.remotes_dir, FIXTURE);
}

/// The repository the run reads: main with two commits, and the branch `release` at the first.
fn with_notes(w: &World) -> Vec<String> {
    let (work, shas) = work_repo(
        &w.root,
        "notes-work",
        &[
            &[("CONTRACTS.md", "first\n")],
            &[
                ("CONTRACTS.md", "second\n"),
                ("docker/Dockerfile", "FROM scratch\n"),
            ],
        ],
    );
    git(&work, &["branch", "release", &shas[0]]);
    publish(&work, &w.remotes_dir, NOTES);
    shas
}

/// A second repository to read: main with one commit.
fn with_product(w: &World) -> Vec<String> {
    let (work, shas) = work_repo(
        &w.root,
        "product-work",
        &[&[("Dockerfile", "FROM scratch\n")]],
    );
    publish(&work, &w.remotes_dir, PRODUCT);
    shas
}

fn read(repo: &str, branch: Option<&str>) -> ReadRepo {
    ReadRepo {
        repo: repo.parse().unwrap(),
        branch: branch.map(str::to_string),
    }
}

fn req(reads: Vec<ReadRepo>) -> StageRequest {
    StageRequest {
        required_base_sha: None,
        run_id: RUN.into(),
        target: StageTarget::Repo(cc(FIXTURE).parse().unwrap()),
        base_ref: None,
        from_run: None,
        container_signals: None,
        read_repos: reads,
        fetch_branches: Vec::new(),
        fetch_branch_count: None,
        fetch_branches_sha256: None,
    }
}

fn head_of(w: &World, key: &str, into: &str) -> (String, PathBuf) {
    let bundle = w.root.join(format!("{into}.bundle"));
    std::fs::write(&bundle, w.gw.blobs.get(key).unwrap()).unwrap();
    let dir = w.root.join(into);
    git(
        &w.root,
        &[
            "clone",
            "-q",
            bundle.to_str().unwrap(),
            dir.to_str().unwrap(),
        ],
    );
    (git(&dir, &["rev-parse", "HEAD"]), dir)
}

fn key(name: &str) -> String {
    s3::read_bundle_key(RUN, name)
}

#[tokio::test]
async fn i1082_a_read_is_staged_at_the_default_branch_under_the_runs_input() {
    let w = world(&[&cc(FIXTURE), &cc(NOTES)]);
    with_target(&w);
    let shas = with_notes(&w);
    let out =
        w.gw.stage(&req(vec![read(&cc(NOTES), None)]))
            .await
            .unwrap();
    assert_eq!(out.read_repos.len(), 1);
    let staged = &out.read_repos[0];
    assert_eq!(staged.repo, cc(NOTES));
    assert_eq!(staged.git_ref, "refs/heads/main");
    assert_eq!(staged.sha, shas[1]);
    assert_eq!(staged.key, key(NOTES));
    assert!(staged.key.starts_with(&s3::input_prefix(RUN)));
    let (head, dir) = head_of(&w, &key(NOTES), "notes-copy");
    assert_eq!(head, shas[1]);
    assert_eq!(
        std::fs::read_to_string(dir.join("CONTRACTS.md")).unwrap(),
        "second\n"
    );
    // The run's own base is staged as before.
    assert!(w.gw.blobs.get(&s3::repo_bundle_key(RUN)).is_some());
    let v = serde_json::to_value(&out).unwrap();
    assert_eq!(v["readRepos"][0]["ref"], "refs/heads/main");
    assert_eq!(v["readRepos"][0]["key"], key(NOTES));
}

#[tokio::test]
async fn i1082_a_read_names_a_branch_after_the_at_sign() {
    let w = world(&[&cc(FIXTURE), &cc(NOTES)]);
    with_target(&w);
    let shas = with_notes(&w);
    let out =
        w.gw.stage(&req(vec![read(&cc(NOTES), Some("release"))]))
            .await
            .unwrap();
    assert_eq!(out.read_repos[0].git_ref, "refs/heads/release");
    assert_eq!(out.read_repos[0].sha, shas[0]);
    let (head, dir) = head_of(&w, &key(NOTES), "notes-release");
    assert_eq!(head, shas[0]);
    assert_eq!(
        std::fs::read_to_string(dir.join("CONTRACTS.md")).unwrap(),
        "first\n"
    );
    assert!(!dir.join("docker").exists());
}

#[tokio::test]
async fn i1082_a_branch_written_as_a_full_ref_is_that_branch() {
    let w = world(&[&cc(FIXTURE), &cc(NOTES)]);
    with_target(&w);
    let shas = with_notes(&w);
    let out =
        w.gw.stage(&req(vec![read(&cc(NOTES), Some("refs/heads/release"))]))
            .await
            .unwrap();
    assert_eq!(out.read_repos[0].git_ref, "refs/heads/release");
    assert_eq!(out.read_repos[0].sha, shas[0]);
    let (head, dir) = head_of(&w, &key(NOTES), "notes-full-ref");
    assert_eq!(head, shas[0]);
    assert_eq!(
        std::fs::read_to_string(dir.join("CONTRACTS.md")).unwrap(),
        "first\n"
    );
}

#[tokio::test]
async fn i1082_two_reads_are_staged_in_the_requests_order_each_at_its_own_branch() {
    let w = world(&[&cc(FIXTURE), &cc(NOTES), &cc(PRODUCT)]);
    with_target(&w);
    let notes = with_notes(&w);
    let product = with_product(&w);
    let out =
        w.gw.stage(&req(vec![
            read(&cc(NOTES), Some("release")),
            read(&cc(PRODUCT), None),
        ]))
        .await
        .unwrap();
    let got: Vec<(String, String, String, String)> = out
        .read_repos
        .iter()
        .map(|s| {
            (
                s.repo.clone(),
                s.git_ref.clone(),
                s.sha.clone(),
                s.key.clone(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            (
                cc(NOTES),
                "refs/heads/release".to_string(),
                notes[0].clone(),
                key(NOTES)
            ),
            (
                cc(PRODUCT),
                "refs/heads/main".to_string(),
                product[0].clone(),
                key(PRODUCT)
            ),
        ]
    );
    let (head, dir) = head_of(&w, &key(NOTES), "notes-of-two");
    assert_eq!(head, notes[0]);
    assert_eq!(
        std::fs::read_to_string(dir.join("CONTRACTS.md")).unwrap(),
        "first\n"
    );
    let (head, dir) = head_of(&w, &key(PRODUCT), "product-of-two");
    assert_eq!(head, product[0]);
    assert_eq!(
        std::fs::read_to_string(dir.join("Dockerfile")).unwrap(),
        "FROM scratch\n"
    );
    let v = serde_json::to_value(&out).unwrap();
    assert_eq!(v["readRepos"][0]["repo"], cc(NOTES));
    assert_eq!(v["readRepos"][1]["repo"], cc(PRODUCT));
}

#[tokio::test]
async fn i1082_a_stage_without_reads_writes_what_it_wrote_and_says_nothing_of_reads() {
    let w = world(&[&cc(FIXTURE)]);
    with_target(&w);
    let out = w.gw.stage(&req(vec![])).await.unwrap();
    assert!(out.read_repos.is_empty());
    assert_eq!(w.gw.blobs.keys(), vec![s3::repo_bundle_key(RUN)]);
    assert!(
        serde_json::to_value(&out)
            .unwrap()
            .get("readRepos")
            .is_none()
    );
}

#[tokio::test]
async fn i1082_a_read_off_the_allowlist_is_refused_before_any_fetch() {
    let w = world(&[&cc(FIXTURE)]);
    with_target(&w);
    with_notes(&w);
    let e =
        w.gw.stage(&req(vec![read(&cc(NOTES), None)]))
            .await
            .unwrap_err();
    let DeliveryError::Refused(m) = e else {
        panic!("expected a refusal, got {e:?}");
    };
    assert_eq!(
        m,
        format!(
            "refused for --read: cc:{NOTES} is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:{NOTES}`"
        )
    );
    assert!(
        w.gw.remotes.calls.lock().unwrap().is_empty(),
        "no fetch at all"
    );
    assert!(w.gw.blobs.keys().is_empty());
}

#[tokio::test]
async fn i1082_a_read_outside_the_name_rule_is_refused_before_any_lookup() {
    let w = world(&[&cc(FIXTURE), "cc:python-calc"]);
    with_target(&w);
    let e =
        w.gw.stage(&req(vec![read("cc:python-calc", None)]))
            .await
            .unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Refused(m) if m == "refused for --read: cc:python-calc is outside the hamh-e2e- prefix; the stage owner can allow it with ./setup.sh --update --repo-name 'python-calc,hamh-e2e-*'"),
        "{e:?}"
    );
    assert!(w.gw.codecommit.calls().is_empty());
    assert!(w.gw.blobs.keys().is_empty());
}

#[tokio::test]
async fn i1082_a_list_the_check_refuses_makes_no_call() {
    let w = world(&[&cc(FIXTURE), &cc(NOTES)]);
    with_target(&w);
    for (items, words) in [
        (
            vec![read("gh:octo/repo", None)],
            "--read takes a CodeCommit repository (cc:<name>); gh:octo/repo is not one",
        ),
        (
            vec![read(&cc(NOTES), None), read(&cc(NOTES), Some("release"))],
            "--read names cc:hamh-e2e-notes twice; a run reads each repository once",
        ),
    ] {
        let e = w.gw.stage(&req(items)).await.unwrap_err();
        assert!(
            matches!(&e, DeliveryError::Invalid(m) if m == words),
            "{e:?}"
        );
    }
    assert!(w.gw.codecommit.calls().is_empty());
    assert!(w.gw.remotes.calls.lock().unwrap().is_empty());
    assert!(w.gw.blobs.keys().is_empty());
}

#[tokio::test]
async fn i1082_a_missing_branch_is_invalid_and_its_copy_is_not_written() {
    let w = world(&[&cc(FIXTURE), &cc(NOTES)]);
    with_target(&w);
    with_notes(&w);
    let e =
        w.gw.stage(&req(vec![read(&cc(NOTES), Some("nope"))]))
            .await
            .unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Invalid(m) if m == "--read cc:hamh-e2e-notes@nope: nope does not exist in cc:hamh-e2e-notes"),
        "{e:?}"
    );
    assert!(w.gw.blobs.get(&key(NOTES)).is_none());
}

#[tokio::test]
async fn i1082_an_empty_repository_with_no_branch_named_is_refused() {
    let w = world(&[&cc(FIXTURE), &cc(NOTES)]);
    with_target(&w);
    let empty = w.remotes_dir.join(format!("{NOTES}.git"));
    git(
        &w.remotes_dir,
        &["init", "-q", "--bare", empty.to_str().unwrap()],
    );
    let e =
        w.gw.stage(&req(vec![read(&cc(NOTES), None)]))
            .await
            .unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Refused(m) if m == "refused: --read cc:hamh-e2e-notes has no default branch (an empty repository); name a branch with @<branch>"),
        "{e:?}"
    );
}

#[tokio::test]
async fn i1082_a_read_whose_branch_is_missing_or_whose_repository_is_empty_writes_nothing() {
    // The second repository lacks its branch: neither the base nor the first copy is written.
    let w = world(&[&cc(FIXTURE), &cc(NOTES), &cc(PRODUCT)]);
    with_target(&w);
    with_notes(&w);
    with_product(&w);
    let e =
        w.gw.stage(&req(vec![
            read(&cc(NOTES), None),
            read(&cc(PRODUCT), Some("nope")),
        ]))
        .await
        .unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Invalid(m) if m == "--read cc:hamh-e2e-product@nope: nope does not exist in cc:hamh-e2e-product"),
        "{e:?}"
    );
    assert_eq!(w.gw.blobs.keys(), Vec::<String>::new());
    // An empty repository and no branch named.
    let w = world(&[&cc(FIXTURE), &cc(NOTES)]);
    with_target(&w);
    let empty = w.remotes_dir.join(format!("{NOTES}.git"));
    git(
        &w.remotes_dir,
        &["init", "-q", "--bare", empty.to_str().unwrap()],
    );
    let e =
        w.gw.stage(&req(vec![read(&cc(NOTES), None)]))
            .await
            .unwrap_err();
    assert!(matches!(&e, DeliveryError::Refused(_)), "{e:?}");
    assert_eq!(w.gw.blobs.keys(), Vec::<String>::new());
}

#[tokio::test]
async fn i1082_every_read_passes_the_target_checks_before_any_branch_is_decided() {
    // The first repository is empty and names no branch; the second is not on the allowlist. The allowlist refusal comes first.
    let w = world(&[&cc(FIXTURE), &cc(NOTES)]);
    with_target(&w);
    let empty = w.remotes_dir.join(format!("{NOTES}.git"));
    git(
        &w.remotes_dir,
        &["init", "-q", "--bare", empty.to_str().unwrap()],
    );
    with_product(&w);
    let e =
        w.gw.stage(&req(vec![read(&cc(NOTES), None), read(&cc(PRODUCT), None)]))
            .await
            .unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Refused(m) if m.starts_with("refused for --read: cc:hamh-e2e-product is not on the allowlist")),
        "{e:?}"
    );
    assert_eq!(w.gw.blobs.keys(), Vec::<String>::new());
}

#[tokio::test]
async fn i1082_an_s3_only_run_stages_its_reads_too() {
    let w = world(&[&cc(NOTES)]);
    let shas = with_notes(&w);
    let mut r = req(vec![read(&cc(NOTES), None)]);
    r.target = StageTarget::Run(RunTarget::S3Only);
    let out = w.gw.stage(&r).await.unwrap();
    assert_eq!(out.read_repos[0].sha, shas[1]);
    assert!(w.gw.blobs.get(&key(NOTES)).is_some());
}

#[test]
fn i1082_the_stage_request_takes_read_repos_and_defaults_to_none() {
    let with: GatewayRequest = serde_json::from_value(json!({
        "operation": "stage", "runId": RUN, "target": cc(FIXTURE),
        "readRepos": [{"repo": cc(NOTES), "ref": "release"}],
    }))
    .unwrap();
    let GatewayRequest::Stage(s) = with else {
        panic!("a stage request")
    };
    assert_eq!(s.read_repos, vec![read(&cc(NOTES), Some("release"))]);
    let without: GatewayRequest = serde_json::from_value(json!({
        "operation": "stage", "runId": RUN, "target": cc(FIXTURE),
    }))
    .unwrap();
    let GatewayRequest::Stage(s) = without else {
        panic!("a stage request")
    };
    assert!(s.read_repos.is_empty());
}
