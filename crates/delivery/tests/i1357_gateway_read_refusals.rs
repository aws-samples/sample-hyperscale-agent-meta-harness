//! Issue 1357: `stage` puts every repository of `readRepos` through the checks a target gets (the stage's repository-name rule, the
//! allowlist, the repository's existence, account and Region) and collects each refusal, so a run whose reads the stage does not admit is
//! blocked with one reason that names every such repository in the request's order (`ham_core::allowlist::refused_for_read`):
//! `refused for --read: <why 1> | <why 2> | ...`. It still refuses before any fetch and before anything is written. Any other error (an
//! allowlist that cannot be read) is answered at once and unchanged.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::error::DeliveryError;
use delivery::follow_up::FollowUpIntent;
use delivery::gateway::{Gateway, StageRequest, StageTarget};
use delivery::git::Git;
use delivery::ports::{Allowlist, FollowUpIntents};
use harness_protocol::direct::ReadRepo;
use harness_protocol::store::RepoAllowItem;
use harness_protocol::target::RepoTarget;
use std::path::PathBuf;

const AT: u64 = 1_790_337_600; // 2026-09-25T12:00:00Z
const NOTES: &str = "hamh-e2e-notes";
const PRODUCT: &str = "hamh-e2e-product";
const LEDGER: &str = "hamh-e2e-dep-ledger";
const OUTSIDE: &str = "python-calc";
const DOWN: &str = "hamh-e2e-down";
const DOWN_WORDS: &str =
    "dynamodb GetItem REPOALLOW#: ProvisionedThroughputExceededException (injected)";

/// The fake allowlist, except that a read of `cc:hamh-e2e-down` fails as a throttle does.
struct Flaky(FakeAllowlist);

impl Allowlist for Flaky {
    async fn repo_allow(
        &self,
        target: &RepoTarget,
    ) -> Result<Option<RepoAllowItem>, DeliveryError> {
        if target.to_string() == cc(DOWN) {
            return Err(DeliveryError::unavailable(DOWN_WORDS));
        }
        self.0.repo_allow(target).await
    }
    async fn add_repo_allow(
        &self,
        item: &RepoAllowItem,
    ) -> Result<Option<RepoAllowItem>, DeliveryError> {
        self.0.add_repo_allow(item).await
    }
}

impl FollowUpIntents for Flaky {
    async fn follow_up_intent(
        &self,
        run_id: &str,
    ) -> Result<Option<FollowUpIntent>, DeliveryError> {
        self.0.follow_up_intent(run_id).await
    }
    async fn put_follow_up_intent(
        &self,
        item: &FollowUpIntent,
    ) -> Result<Option<FollowUpIntent>, DeliveryError> {
        self.0.put_follow_up_intent(item).await
    }
}

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    remotes_dir: PathBuf,
    gw: Gateway<FakeCodeCommit, Flaky, MemBlobs, LocalRemotes>,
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
        allowlist: Flaky(FakeAllowlist::with(allowed)),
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

/// A repository with main and one commit, published under `name`.
fn with_repo(w: &World, name: &str) {
    let (work, _) = work_repo(
        &w.root,
        &format!("{name}-work"),
        &[&[("README.md", "one\n")]],
    );
    publish(&work, &w.remotes_dir, name);
}

fn read(name: &str) -> ReadRepo {
    ReadRepo {
        repo: cc(name).parse().unwrap(),
        branch: None,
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

fn off_list(name: &str) -> String {
    format!(
        "cc:{name} is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:{name}`"
    )
}

#[tokio::test]
async fn i1357_a_stage_with_three_refused_reads_refuses_once_naming_all_three_before_any_fetch() {
    let w = world(&[&cc(FIXTURE), &cc(PRODUCT), &cc(OUTSIDE)]);
    with_repo(&w, FIXTURE);
    with_repo(&w, PRODUCT);
    with_repo(&w, NOTES);
    with_repo(&w, LEDGER);
    let e =
        w.gw.stage(&req(vec![
            read(NOTES),
            read(PRODUCT),
            read(OUTSIDE),
            read(LEDGER),
        ]))
        .await
        .unwrap_err();
    let DeliveryError::Refused(m) = e else {
        panic!("expected one refusal, got {e:?}");
    };
    assert_eq!(
        m,
        format!(
            "refused for --read: {} | cc:{OUTSIDE} is outside the hamh-e2e- prefix; the stage owner can allow it with ./setup.sh --update --repo-name '{OUTSIDE},hamh-e2e-*' | {}",
            off_list(NOTES),
            off_list(LEDGER)
        )
    );
    assert!(
        w.gw.remotes.calls.lock().unwrap().is_empty(),
        "no fetch at all"
    );
    assert!(w.gw.blobs.keys().is_empty(), "nothing written");
}

#[tokio::test]
async fn i1357_a_read_that_does_not_exist_is_named_beside_one_off_the_allowlist() {
    let w = world(&[&cc(FIXTURE), &cc(PRODUCT)]);
    with_repo(&w, FIXTURE);
    let e =
        w.gw.stage(&req(vec![read(PRODUCT), read(NOTES)]))
            .await
            .unwrap_err();
    let DeliveryError::Refused(m) = e else {
        panic!("expected one refusal, got {e:?}");
    };
    assert!(
        m.starts_with(&format!(
            "refused for --read: cc:{PRODUCT} does not exist in "
        )),
        "{m}"
    );
    assert!(m.ends_with(&format!(" | {}", off_list(NOTES))), "{m}");
    assert_eq!(m.matches("refused for --read: ").count(), 1, "{m}");
    assert!(w.gw.blobs.keys().is_empty(), "nothing written");
}

#[tokio::test]
async fn i1357_an_allowlist_read_that_fails_is_answered_unchanged_after_a_refused_read() {
    let w = world(&[&cc(FIXTURE)]);
    with_repo(&w, FIXTURE);
    let e =
        w.gw.stage(&req(vec![read(NOTES), read(DOWN)]))
            .await
            .unwrap_err();
    assert_eq!(e, DeliveryError::unavailable(DOWN_WORDS));
    assert!(
        w.gw.remotes.calls.lock().unwrap().is_empty(),
        "no fetch at all"
    );
    assert!(w.gw.blobs.keys().is_empty(), "nothing written");
}
