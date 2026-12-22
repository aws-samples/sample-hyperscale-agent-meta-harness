//! Issue 1479: the stage step takes the run's `fetchBranches` out of the run machine's state. run-session's `prepare` writes the list as
//! `runs/<run>/input/fetch-branches.json` and the stage payload carries `fetchBranchCount` and `fetchBranchesSha256`. The repo-gateway reads
//! the object at the key of the run id, checks its SHA-256, its exact JSON and its count, then runs the protocol's rules on the list and stages
//! each branch as before; anything wrong with the object ends the stage `Invalid` with the key named, before any git call or write. The
//! inline `fetchBranches` of an earlier run-session still stages. The branch check lists the repository's branches once (`git ls-remote
//! --heads`) and looks each one up exactly, and a branch deleted before the fetch is named exactly. The output carries the count of the
//! branches staged (`fetchBranchCount`), not one entry per branch. The CodeCommit fake's repositories are bare repositories, so git runs for
//! real behind a stand-in that logs each call.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::error::DeliveryError;
use delivery::gateway::{Gateway, GatewayRequest, StageOutput, StageRequest, StageTarget};
use delivery::git::Git;
use harness_protocol::store::s3;
use harness_protocol::target::RunTarget;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

const AT: u64 = 1_790_337_600; // 2026-09-25T12:00:00Z

/// A git in front of the real one, shell builtins and git only: it writes each call's arguments as one line to `calls`, and, once `delete`
/// names a ref, it deletes that ref from the repository `remote` names right before the branch fetch (a fetch that names `--stdin` or a
/// `refs/hamh/fetch/` refspec), as a push of someone else between the check and the fetch would.
const STAND_IN: &str = r#"#!/bin/sh
d=${0%/*}
printf '%s\n' "$*" >> "$d/calls"
if [ -f "$d/delete" ]; then
  fetch=0
  hit=0
  for a in "$@"; do
    [ "$a" = fetch ] && fetch=1
    case "$a" in --stdin|*refs/hamh/fetch/*) hit=1 ;; esac
  done
  if [ "$fetch" = 1 ] && [ "$hit" = 1 ]; then
    IFS= read -r remote < "$d/remote"
    IFS= read -r gone < "$d/delete"
    git --git-dir="$remote" update-ref -d "$gone"
  fi
fi
exec git "$@"
"#;

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    remotes_dir: PathBuf,
    stand_in: PathBuf,
    gw: Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>,
}

fn world() -> World {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let remotes_dir = root.join("codecommit");
    let work = root.join("work");
    let home = root.join("home");
    let stand_in = root.join("stand-in");
    for d in [&remotes_dir, &work, &home, &stand_in] {
        std::fs::create_dir_all(d).unwrap();
    }
    let bin = stand_in.join("git");
    std::fs::write(&bin, STAND_IN).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes_dir),
        allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes_dir),
        git: Git::new(&bin, &home),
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
        stand_in,
        gw,
    }
}

impl World {
    /// Every git call of the gateway so far, one line of arguments each (the fixture's own git calls run the real git).
    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.stand_in.join("calls"))
            .map(|s| s.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }
    fn ls_remotes(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|l| l.split(' ').any(|w| w == "ls-remote"))
            .collect()
    }
    /// The stand-in deletes `full` from the run's repository right before the branch fetch.
    fn delete_before_fetch(&self, full: &str) {
        std::fs::write(
            self.stand_in.join("remote"),
            format!(
                "{}\n",
                self.remotes_dir.join(format!("{FIXTURE}.git")).display()
            ),
        )
        .unwrap();
        std::fs::write(self.stand_in.join("delete"), format!("{full}\n")).unwrap();
    }
}

/// The run's own repository: `main` with two commits and the branches `names`, each with one commit of its own on main's first.
/// Returns (main's commits, each branch's tip in the order of `names`).
fn with_branches(w: &World, names: &[String]) -> (Vec<String>, Vec<String>) {
    let (work, shas) = work_repo(
        &w.root,
        "target-work",
        &[
            &[("app.py", "print('app')\n")],
            &[("app.py", "print('app 2')\n")],
        ],
    );
    let mut tips = Vec::with_capacity(names.len());
    for (i, b) in names.iter().enumerate() {
        git(&work, &["checkout", "-q", "-b", b, &shas[0]]);
        tips.push(commit(
            &work,
            &[(&format!("pkg_{i}.py"), Some(&format!("N = {i}\n")))],
            &format!("base of package {i}"),
        ));
    }
    git(&work, &["checkout", "-q", "main"]);
    publish(&work, &w.remotes_dir, FIXTURE);
    (shas, tips)
}

fn packages(n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("base/pkg-{i:02}")).collect()
}

fn repo_target() -> StageTarget {
    StageTarget::Run(RunTarget::Repo {
        repo: format!("cc:{FIXTURE}").parse().unwrap(),
    })
}

/// The key of the list object, written out here so the test holds its own copy of the layout.
fn key() -> String {
    format!("runs/{RUN}/input/fetch-branches.json")
}

fn body_of(names: &[String]) -> Vec<u8> {
    serde_json::to_vec(&json!({ "fetchBranches": names })).unwrap()
}

fn sha(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

fn req(v: Value, target: StageTarget) -> StageRequest {
    let GatewayRequest::Stage(mut r) = serde_json::from_value(v).unwrap() else {
        panic!("a stage request")
    };
    r.target = target;
    r
}

fn counted(count: Value, digest: &str) -> Value {
    json!({"operation": "stage", "runId": RUN, "target": format!("cc:{FIXTURE}"), "fetchBranchCount": count, "fetchBranchesSha256": digest})
}

/// The list object of `names` in the bucket and the payload prepare would send with it.
fn stored(w: &World, names: &[String]) -> StageRequest {
    let body = body_of(names);
    w.gw.blobs.insert(&key(), body.clone());
    req(counted(json!(names.len()), &sha(&body)), repo_target())
}

/// The bundle at place `i` names its branch's tip at `refs/hamh/fetch/<i>`, and only that ref.
fn assert_bundle(w: &World, i: usize, tip: &str) {
    let k = s3::fetch_bundle_key(RUN, i);
    let b = w.root.join(format!("got-{i}.bundle"));
    std::fs::write(&b, w.gw.blobs.get(&k).unwrap_or_else(|| panic!("no {k}"))).unwrap();
    let heads = git(&w.root, &["bundle", "list-heads", b.to_str().unwrap()]);
    assert_eq!(heads, format!("{tip} refs/hamh/fetch/{i}"), "{k}");
}

fn invalid(r: Result<StageOutput, DeliveryError>) -> String {
    match r {
        Err(DeliveryError::Invalid(m)) => m,
        other => panic!("not Invalid: {other:?}"),
    }
}

/// Nothing of the stage happened: no git process, no repository call, no remote, and the bucket holds only what the test put there.
fn untouched(w: &World, keys: &[String]) {
    assert_eq!(w.calls(), Vec::<String>::new(), "no git call");
    assert!(w.gw.codecommit.calls().is_empty(), "no CodeCommit call");
    assert!(w.gw.remotes.calls.lock().unwrap().is_empty(), "no remote");
    assert_eq!(w.gw.blobs.keys(), keys.to_vec(), "no write");
}

#[tokio::test]
async fn i1479_eighteen_branches_are_staged_from_the_object_and_the_output_holds_their_count() {
    let w = world();
    let names = packages(18);
    let (main, tips) = with_branches(&w, &names);
    let out = w.gw.stage(&stored(&w, &names)).await.unwrap();
    assert_eq!(out.base_sha, main[1]);
    for (i, tip) in tips.iter().enumerate() {
        assert_bundle(&w, i, tip);
    }
    assert!(w.gw.blobs.get(&s3::fetch_bundle_key(RUN, 18)).is_none());
    let v = serde_json::to_value(&out).unwrap();
    assert_eq!(v["fetchBranchCount"], 18, "{v}");
    assert!(v.get("fetchBranches").is_none(), "{v}");
    for b in &names {
        assert!(!v.to_string().contains(b.as_str()), "{b} in {v}");
    }
}

#[tokio::test]
async fn i1479_nine_inline_branches_of_an_earlier_run_session_are_staged() {
    let w = world();
    let names = packages(9);
    let (_, tips) = with_branches(&w, &names);
    let r = req(
        json!({"operation": "stage", "runId": RUN, "target": format!("cc:{FIXTURE}"), "fetchBranches": names}),
        repo_target(),
    );
    let out = w.gw.stage(&r).await.unwrap();
    for (i, tip) in tips.iter().enumerate() {
        assert_bundle(&w, i, tip);
    }
    let v = serde_json::to_value(&out).unwrap();
    assert_eq!(v["fetchBranchCount"], 9, "{v}");
    assert!(v.get("fetchBranches").is_none(), "{v}");
    // The inline path reads no list object.
    assert!(!w.gw.blobs.reads.lock().unwrap().contains(&key()));
}

#[tokio::test]
async fn i1479_an_object_that_is_not_the_list_the_payload_names_ends_the_stage_before_any_call() {
    let names = packages(3);
    let good = body_of(&names);
    let cases: Vec<(Value, Option<Vec<u8>>, bool, &str)> = vec![
        // A digest that differs.
        (
            counted(json!(3), &sha(b"other")),
            Some(good.clone()),
            false,
            "differs from fetchBranchesSha256",
        ),
        // A count that differs.
        (
            counted(json!(4), &sha(&good)),
            Some(good.clone()),
            false,
            "holds 3 branches; fetchBranchCount says 4",
        ),
        // No object.
        (
            counted(json!(3), &sha(&good)),
            None,
            false,
            "there is no object at the key",
        ),
        // An object the role may not read (S3 answers 403, also for a key that does not exist without a list grant).
        (
            counted(json!(3), &sha(&good)),
            Some(good.clone()),
            true,
            "the bucket refused the read",
        ),
        // A count of 0.
        (
            counted(json!(0), &sha(&good)),
            Some(good.clone()),
            false,
            "is named with a fetchBranchCount of 0; a stage without branches names none",
        ),
    ];
    for (i, (payload, object, deny, words)) in cases.into_iter().enumerate() {
        let w = world();
        with_branches(&w, &names);
        let mut keys = Vec::new();
        if let Some(b) = object {
            w.gw.blobs.insert(&key(), b);
            keys.push(key());
        }
        if deny {
            w.gw.blobs.deny(&key());
        }
        let m = invalid(w.gw.stage(&req(payload, repo_target())).await);
        assert!(m.contains(&key()), "{i}: {m}");
        assert!(m.contains(words), "{i}: {m}");
        untouched(&w, &keys);
    }
}

#[tokio::test]
async fn i1479_a_body_that_is_not_exactly_the_list_json_ends_the_stage_before_any_call() {
    for (i, body) in [
        br#"{"fetchBranches":"base/pkg-01"}"#.to_vec(),
        br#"{"fetchBranches":["base/pkg-01"],"more":1}"#.to_vec(),
        br#"{"branches":["base/pkg-01"]}"#.to_vec(),
        br#"["base/pkg-01"]"#.to_vec(),
        br#"{"fetchBranches":[1]}"#.to_vec(),
        b"not json".to_vec(),
    ]
    .into_iter()
    .enumerate()
    {
        let w = world();
        with_branches(&w, &packages(1));
        w.gw.blobs.insert(&key(), body.clone());
        let m = invalid(
            w.gw.stage(&req(counted(json!(1), &sha(&body)), repo_target()))
                .await,
        );
        assert!(m.contains(&key()), "{i}: {m}");
        assert!(m.contains("is not the JSON"), "{i}: {m}");
        untouched(&w, &[key()]);
    }
}

#[tokio::test]
async fn i1479_inline_names_beside_a_count_or_half_a_reference_end_the_stage_before_any_call() {
    let names = packages(2);
    let good = body_of(&names);
    let mut both = counted(json!(2), &sha(&good));
    both["fetchBranches"] = json!(names);
    let mut count_only = counted(json!(2), &sha(&good));
    count_only
        .as_object_mut()
        .unwrap()
        .remove("fetchBranchesSha256");
    let mut digest_only = counted(json!(2), &sha(&good));
    digest_only
        .as_object_mut()
        .unwrap()
        .remove("fetchBranchCount");
    for (i, payload) in [both, count_only, digest_only].into_iter().enumerate() {
        let w = world();
        with_branches(&w, &names);
        w.gw.blobs.insert(&key(), good.clone());
        let m = invalid(w.gw.stage(&req(payload, repo_target())).await);
        assert!(m.contains(&key()), "{i}: {m}");
        untouched(&w, &[key()]);
    }
}

#[tokio::test]
async fn i1479_the_list_of_the_object_meets_the_protocols_rules_and_an_s3_only_run_keeps_its_refusal()
 {
    let w = world();
    with_branches(&w, &packages(1));
    let body = body_of(&packages(1));
    w.gw.blobs.insert(&key(), body.clone());
    let m = invalid(
        w.gw.stage(&req(
            counted(json!(1), &sha(&body)),
            StageTarget::Run(RunTarget::S3Only),
        ))
        .await,
    );
    assert_eq!(
        m,
        "--fetch-branch brings in a branch of the run's own repository; an --s3-only run has none (use --repo cc:<name>)"
    );
    untouched(&w, &[key()]);
    // A name twice in the object is refused by the list's own rule, before any call.
    let w = world();
    with_branches(&w, &packages(1));
    let twice = vec!["base/pkg-01".to_string(), "base/pkg-01".to_string()];
    let m = invalid(w.gw.stage(&stored(&w, &twice)).await);
    assert_eq!(
        m,
        "--fetch-branch names base/pkg-01 twice; a run fetches each branch once"
    );
    untouched(&w, &[key()]);
}

#[tokio::test]
async fn i1479_the_branch_check_lists_the_heads_once_with_no_branch_name_on_its_command_line() {
    let w = world();
    let names = packages(18);
    with_branches(&w, &names);
    w.gw.stage(&stored(&w, &names)).await.unwrap();
    let ls = w.ls_remotes();
    assert_eq!(ls.len(), 1, "{ls:?}");
    assert!(ls[0].split(' ').any(|a| a == "--heads"), "{ls:?}");
    assert!(!ls[0].contains("pkg-"), "{ls:?}");
    assert!(!ls[0].contains("refs/heads/"), "{ls:?}");
}

#[tokio::test]
async fn i1479_a_branch_is_found_only_by_its_exact_ref() {
    let w = world();
    with_branches(&w, &["feature-x".to_string(), "feature/y".to_string()]);
    let m = invalid(w.gw.stage(&stored(&w, &["feature".to_string()])).await);
    assert_eq!(
        m,
        format!("--fetch-branch feature: feature does not exist in cc:{FIXTURE}")
    );
    assert_eq!(w.gw.blobs.keys(), vec![key()]);
    // Of several branches the repository lacks, the first in the list is named.
    let w = world();
    with_branches(&w, &packages(2));
    let list = vec![
        "base/pkg-01".to_string(),
        "base/pkg-1".to_string(),
        "base/pkg-02".to_string(),
        "base/pkg-0".to_string(),
    ];
    let m = invalid(w.gw.stage(&stored(&w, &list)).await);
    assert_eq!(
        m,
        format!("--fetch-branch base/pkg-1: base/pkg-1 does not exist in cc:{FIXTURE}")
    );
}

#[tokio::test]
async fn i1479_a_branch_deleted_before_the_fetch_is_named_by_its_exact_ref() {
    let w = world();
    let names = vec!["feat".to_string(), "feat-2".to_string()];
    with_branches(&w, &names);
    w.delete_before_fetch("refs/heads/feat-2");
    let m = invalid(w.gw.stage(&stored(&w, &names)).await);
    assert_eq!(
        m,
        format!("--fetch-branch feat-2: feat-2 does not exist in cc:{FIXTURE}")
    );
    assert!(
        !w.gw
            .blobs
            .keys()
            .iter()
            .any(|k| k.contains("/input/fetch/")),
        "{:?}",
        w.gw.blobs.keys()
    );
}
