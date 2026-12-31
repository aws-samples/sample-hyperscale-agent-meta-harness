//! Issue 1503: a review of a later commit of the run's own repository, over the real repo-gateway and real git repositories. The stored
//! request of such a review names the commit as its seed (`continueFrom.headSha`), the source run's branch (`baseRef`) and the commit again
//! (`requiredBaseSha`) on the `s3-only` target. `prepare` then stages the source run's repository at that branch and commit, `start-session`
//! takes the staged commit as the seed, and the bundle the session restores has the commit checked out with the base and the delivered head
//! in its history. A stored request that is not such a review is refused as before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::delivery_common;
#[allow(unused_imports)]
use crate::support;

use delivery::gateway::{Gateway, GatewayRequest};
use delivery::git::Git;
use delivery_common::{
    FakeAllowlist, FakeCodeCommit, LocalRemotes, MemBlobs, commit, git, git_ok, publish, tmp,
};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::ContinueFrom;
use harness_protocol::store::{RunItem, s3};
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use std::path::PathBuf;
use support::fakes::*;

const SOURCE: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X4Z";
const NAME: &str = "hamh-e2e-python-calc";

/// A repository whose branch `harness/<SOURCE>` holds a pipeline's merge of a package branch into what the source run delivered.
struct World {
    _tmp: tempfile::TempDir,
    gw: Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>,
    out: PathBuf,
    base: String,
    delivered: String,
    merge: String,
    package: String,
}

fn world() -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let dir = |n: &str| {
        let d = root.join(n);
        std::fs::create_dir_all(&d).unwrap();
        d
    };
    let (remotes, work, home, out) = (dir("codecommit"), dir("work"), dir("home"), dir("out"));
    let repo = dir("repo");
    let branch = format!("harness/{SOURCE}");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "a pipeline"]);
    git(&repo, &["config", "user.email", "pipeline@example.invalid"]);
    let base = commit(&repo, &[("app.py", Some("print(1)\n"))], "base");
    git(&repo, &["checkout", "-q", "-b", "package"]);
    let package = commit(&repo, &[("pkg.txt", Some("1.2\n"))], "package");
    git(&repo, &["checkout", "-q", "-b", &branch, "main"]);
    let delivered = commit(&repo, &[("app.py", Some("print(2)\n"))], "the run's work");
    git(
        &repo,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            "merge the package",
            "package",
        ],
    );
    let merge = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["checkout", "-q", "main"]);
    publish(&repo, &remotes, NAME);
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes),
        allowlist: FakeAllowlist::with(&[&format!("cc:{NAME}")]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes),
        git: Git::new("git", &home),
        stage: "direct".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: work,
        gitleaks_bin: "gitleaks".into(),
        clock: || 1_790_337_600,
        repo_names: Default::default(),
        throttle: Default::default(),
    };
    World {
        _tmp: tmp,
        gw,
        out,
        base,
        delivered,
        merge,
        package,
    }
}

fn source(target: Value) -> RunItem {
    serde_json::from_value(json!({
        "runId": SOURCE, "ownerPrincipalArn": OWNER, "promptSha256": "cd".repeat(32), "target": target, "status": "complete",
        "phase": "green", "enginePolicyVersion": 0, "createdAt": "2026-10-13T17:00:00Z", "version": 3
    }))
    .unwrap()
}

/// The stored request of a review of `head`, with `edit` applied, beside the source run on `target`.
fn review(head: &str, target: Value, edit: impl FnOnce(&mut StartDirectRunRequest)) -> Mem {
    let mem = Mem::default();
    let prompt =
        format!("Review of run {SOURCE}: base {BASE}, proposed head {head}.\nThe contract.");
    let mut r = mem.seed(RunTarget::S3Only, &prompt, MODEL);
    r.continue_from = Some(ContinueFrom {
        run_id: SOURCE.into(),
        head_sha: Some(head.into()),
    });
    r.base_ref = Some(format!("harness/{SOURCE}"));
    r.required_base_sha = Some(head.into());
    edit(&mut r);
    mem.replace_request(serde_json::to_vec(&r).unwrap());
    let mut runs = mem.0.runs.lock().unwrap();
    runs.insert(SOURCE.into(), source(target));
    drop(runs);
    mem
}

fn on_repo() -> Value {
    json!({"mode": "repo", "repo": format!("cc:{NAME}")})
}

async fn op(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

async fn prepare(mem: &Mem) -> Result<Value, RunSessionError> {
    op(mem, json!({"op": "prepare", "runId": RUN})).await
}

#[tokio::test]
async fn i1503_the_session_restores_the_merge_with_the_base_and_the_delivered_head_behind_it() {
    for mode in ["repo", "new-repo"] {
        let w = world();
        let target = json!({"mode": mode, "repo": format!("cc:{NAME}")});
        let mem = review(&w.merge, target, |_| {});
        let out = prepare(&mem).await.unwrap();
        // The review stays a zip alone: only the stage reads the repository.
        assert_eq!(out["target"], json!({"mode": "s3-only"}), "{out}");
        assert!(out.get("newRepo").is_none(), "{out}");
        assert_eq!(
            out["stage"],
            json!({"operation": "stage", "runId": RUN, "target": format!("cc:{NAME}"),
                   "baseRef": format!("harness/{SOURCE}"), "requiredBaseSha": w.merge,
                   "containerSignals": ["rust-repository", "default", "rust-repository"]})
        );
        let request: GatewayRequest = serde_json::from_value(out["stage"].clone()).unwrap();
        let staged = w.gw.handle(request).await.unwrap();
        assert_eq!(staged["baseSha"], w.merge, "{staged}");
        // The clone a session makes of the staged bundle.
        let bundle = w.out.join("repo.bundle");
        std::fs::write(&bundle, w.gw.blobs.get(&s3::repo_bundle_key(RUN)).unwrap()).unwrap();
        git(&w.out, &["clone", "-q", bundle.to_str().unwrap(), "clone"]);
        let clone = w.out.join("clone");
        assert_eq!(git(&clone, &["rev-parse", "HEAD"]), w.merge);
        assert!(
            clone.join("pkg.txt").is_file(),
            "the package is in the tree"
        );
        for behind in [&w.base, &w.delivered, &w.package] {
            assert!(git_ok(
                &clone,
                &["merge-base", "--is-ancestor", behind, "HEAD"]
            ));
        }
        // The session starts on it, and on no other staged commit.
        let mut other = staged.clone();
        other["baseSha"] = json!(w.delivered);
        let start =
            |s: Value| json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": s});
        let e = op(&mem, start(other)).await.unwrap_err().to_string();
        // The words name the commit the review needs, never a head "the earlier run delivered": that one was staged here.
        assert!(
            e.contains(&w.merge[..12]) && e.contains(&w.delivered[..12]),
            "{e}"
        );
        assert!(!e.contains("the earlier run delivered"), "{e}");
        assert!(mem.invocations().is_empty());
        op(&mem, start(staged)).await.unwrap();
        assert_eq!(
            mem.turn().unwrap().base_sha.as_deref(),
            Some(w.merge.as_str())
        );
    }
}

#[tokio::test]
async fn i1503_a_branch_that_moved_since_the_start_blocks_the_review() {
    let w = world();
    let mem = review(&w.package, on_repo(), |_| {});
    let out = prepare(&mem).await.unwrap();
    let request: GatewayRequest = serde_json::from_value(out["stage"].clone()).unwrap();
    let e = w.gw.handle(request).await.unwrap_err().to_string();
    assert!(
        e.contains(&w.merge[..12]) && e.contains(&w.package[..12]),
        "{e}"
    );
    assert!(w.gw.blobs.keys().is_empty());
}

#[tokio::test]
async fn i1503_a_stored_request_that_is_no_such_review_reads_no_repository() {
    let head = "4c1e0b9a8d7f6e5d4c3b2a1908f7e6d5c4b3a291";
    type Edit = fn(&mut StartDirectRunRequest);
    let cases: [(&str, Value, Edit); 5] = [
        ("a zip source", json!({"mode": "s3-only"}), |_| {}),
        ("another branch", on_repo(), |r| {
            r.base_ref = Some("main".into())
        }),
        ("no commit", on_repo(), |r| r.required_base_sha = None),
        ("another seed", on_repo(), |r| {
            r.required_base_sha = Some("5".repeat(40))
        }),
        ("no branch", on_repo(), |r| r.base_ref = None),
    ];
    for (what, target, edit) in cases {
        let mem = review(head, target, edit);
        match prepare(&mem).await {
            Err(RunSessionError::Invalid(m)) => {
                assert!(
                    m.contains("continueFrom") && m.contains(SOURCE),
                    "{what}: {m}"
                );
            }
            other => panic!("{what}: {other:?}"),
        }
    }
    // The source run must be the review's owner's.
    let mem = review(head, on_repo(), |_| {});
    let (role, _) = OWNER.rsplit_once('/').unwrap();
    let arn = format!("{role}/someone");
    mem.0
        .runs
        .lock()
        .unwrap()
        .get_mut(SOURCE)
        .unwrap()
        .owner_principal_arn = arn;
    let e = prepare(&mem).await.unwrap_err().to_string();
    assert!(e.contains("owner") && !e.contains("someone"), "{e}");
}

/// The fact control-api's check of the start rests on, over the gateway's own operation: the bundle of the branch without the delivered head
/// names that head as a commit it needs exactly when the head is an ancestor of the branch's commit and is not that commit itself.
#[tokio::test]
async fn i1503_the_branchs_bundle_names_the_delivered_head_only_when_it_is_an_ancestor() {
    use harness_protocol::bundle_header::{bundle_head_of, needs};
    let w = world();
    let bare = w.gw.codecommit.root.join(format!("{NAME}.git"));
    let tree = git(&bare, &["rev-parse", &format!("{}^{{tree}}", w.base)]);
    let lone = git(
        &bare,
        &[
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@example.invalid",
            "commit-tree",
            &tree,
            "-m",
            "a line of its own",
        ],
    );
    for (what, tip, later) in [
        ("the merge", &w.merge, true),
        ("the merged branch", &w.package, false),
        ("the base", &w.base, false),
        ("the delivered head itself", &w.delivered, false),
        ("a line of its own", &lone, false),
    ] {
        w.gw.codecommit
            .set_branch(NAME, &format!("harness/{SOURCE}"), tip);
        let ask = json!({"operation": "stage-message-branch", "runId": RUN, "messageId": RUN, "target": format!("cc:{NAME}"),
                         "branch": format!("harness/{SOURCE}"), "baseSha": w.delivered});
        w.gw.handle(serde_json::from_value(ask).unwrap())
            .await
            .unwrap();
        let bytes = w.gw.blobs.get(&s3::message_fetch_bundle_key(RUN, RUN));
        let bytes = bytes.unwrap();
        let at = harness_protocol::messages::message_fetch_ref(RUN);
        assert_eq!(&bundle_head_of(&bytes, &at).unwrap(), tip, "{what}");
        assert_eq!(
            needs(&bytes).unwrap().contains(&w.delivered),
            later,
            "{what}"
        );
    }
}

/// The read that tells a commit the repository does not hold, over the gateway's own operation and the payload control-api sends.
#[tokio::test]
async fn i1503_the_gateway_says_whether_the_repository_holds_a_commit() {
    let w = world();
    for (commit, says) in [
        (w.merge.clone(), ["start", "none"].as_slice()),
        ("5".repeat(40), ["fail"].as_slice()),
    ] {
        let ask = control_api::aws::commit_exists_payload(NAME, &commit, &w.delivered);
        let request: GatewayRequest = serde_json::from_value(ask).unwrap();
        let v = w.gw.handle(request).await.unwrap();
        assert!(says.contains(&v["action"].as_str().unwrap()), "{v}");
        let absent = v["message"]
            .as_str()
            .unwrap()
            .contains("CommitDoesNotExistException");
        assert_eq!(absent, says == ["fail"], "{v}");
    }
    assert!(w.gw.blobs.keys().is_empty(), "nothing is written");
}
