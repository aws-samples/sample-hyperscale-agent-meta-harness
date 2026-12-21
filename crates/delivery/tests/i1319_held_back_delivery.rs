//! Issue 1319: what a delivery does with the changes a run holds back, and the setting that lets a delivery to a repository take files
//! under `.github/workflows/`.
//!
//! A run asked for a pinned workflow file was delivered as a pull request, which refuses such a file. The engine held the change back in
//! its session's own temporary folder, and the patch was gone with the session. The worker's words now say to keep a held-back change under
//! `.ham/held-back/` in the work tree: the end commit takes it, so the delivered branch, the zip and the saved copy hold it. The delivery
//! names what that folder holds: EVIDENCE.md and the pull request description list the count and the first paths and say the files are in
//! the run's records. The validator's rules match `.github/workflows/` at the root only, so a copy below `.ham/held-back/` is an ordinary
//! file.
//!
//! The setting: a validation request with `workflowFiles: true` (run-session writes it when the stored request holds
//! `deliveryWorkflowFiles: true`) delivers a change under `.github/workflows/` to a repository and reports it under `findings`. The root
//! `buildspec.yml` stays refused, because the pull request check runs it. Without the member a repository delivery refuses the change as
//! before, and the refusal names the setting.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::gateway::{Gateway, PushPrRequest};
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager};
use delivery::validator::{
    DeliveryTarget, Gitleaks, Rule, ValidateOutput, ValidateRequest, Validator,
    WORKFLOW_SETTING_WORDS,
};
use harness_protocol::direct::{DirectEvidence, DirectOutcome, HeadSource};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use serde_json::{Value, json};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

const WORKFLOW: &str = ".github/workflows/codeql.yml";
const WORKFLOW_TEXT: &str =
    "name: codeql\non: [push]\njobs:\n  analyze:\n    runs-on: ubuntu-latest\n";
const BUILDSPEC: &str = "buildspec.yml";
const BUILDSPEC_TEXT: &str = "version: 0.2\nphases:\n  build:\n    commands:\n      - make test\n";
const HELD_WORKFLOW: &str = ".ham/held-back/.github/workflows/codeql.yml";
const HELD_PATCH: &str = ".ham/held-back/workflows.patch";
const PATCH_TEXT: &str = "diff --git a/x b/x\n";
const REPO: &str = "calc";
const CALC: &str = "def add(a, b):\n    return a + b\n";
const HELD_HEADING: &str = "## What the run held back";
const PR_HOLDS: &str = "The pull request holds a workflow file (.github/workflows/codeql.yml); a git host that runs such files runs it once the branch is pushed there.";

/// A work repository with one base commit and one more commit of `files`: (work, base, head).
fn history(root: &Path, files: &[(&str, Option<&str>)]) -> (PathBuf, String, String) {
    let (work, shas) = work_repo(root, "work", &[&[("src/calc.py", CALC)]]);
    let head = commit(&work, files, "agent turn");
    (work, shas[0].clone(), head)
}

fn rules(list: &[delivery::validator::Violation]) -> Vec<(Rule, Option<String>)> {
    list.iter().map(|v| (v.rule, v.path.clone())).collect()
}

// ---- the validator ------------------------------------------------------------------------------------------------------------------

struct VWorld {
    _tmp: tempfile::TempDir,
    base: String,
    head: String,
    v: Validator<MemBlobs, Gitleaks>,
}

fn vworld(files: &[(&str, Option<&str>)]) -> VWorld {
    vworld_of(&|root| history(root, files))
}

/// [`vworld`] over the history `make` writes under the root it is given: (work, base, head).
fn vworld_of(make: &dyn Fn(&Path) -> (PathBuf, String, String)) -> VWorld {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, base, head) = make(&root);
    let f = root.join("verified.bundle");
    verified_bundle(&work, RUN, &f);
    let v = Validator {
        blobs: MemBlobs::default(),
        scanner: Gitleaks {
            bin: common_gitleaks_bin(),
            home: home.clone(),
        },
        git: Git::new("git", &home),
        bucket: BUCKET.into(),
        work_root: root.join("scratch"),
        secret_repair_history: Default::default(),
    };
    v.blobs
        .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
    VWorld {
        _tmp: tmp,
        base,
        head,
        v,
    }
}

impl VWorld {
    /// The request run-session sends for a repository run, with `extra` members.
    async fn validate(&self, extra: Value) -> ValidateOutput {
        let mut v = json!({
            "runId": RUN, "headSha": self.head, "baseSha": self.base,
            "allowedGlobs": ["**", "!.git/**"], "engineConfig": "executable-only",
        });
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        let r: ValidateRequest = serde_json::from_value(v).unwrap();
        self.v.validate(&r).await.unwrap()
    }
}

/// Off, a repository delivery refuses the change; the refusal keeps the words of the release before (`crates/delivery/tests/b847_delivery_word.rs`
/// pins that it ends with the kind of change, `b821_zip_target.rs` its two phrases) and names the setting for one run and for the backend.
#[tokio::test]
async fn i1319_off_a_repository_delivery_refuses_a_workflow_file_and_the_text_names_the_setting() {
    let w = vworld(&[(WORKFLOW, Some(WORKFLOW_TEXT))]);
    let out = w.validate(json!({})).await;
    assert!(!out.pass, "{out:?}");
    assert_eq!(
        rules(&out.violations),
        vec![(Rule::WorkflowFile, Some(WORKFLOW.to_string()))]
    );
    let detail = &out.violations[0].detail;
    println!("I1319 TRIGGER PRESENT: the refusal reads: {detail}");
    // The words of the release before stay, and the setting stands between them.
    assert!(
        detail.starts_with(&format!(
            "{WORKFLOW} is a workflow file, which a git host runs; "
        )),
        "{detail}"
    );
    assert!(
        detail.ends_with("a delivery to a repository refuses the change (A)"),
        "{detail}"
    );
    assert!(
        detail.contains("ham config set run.delivery_workflow_files true"),
        "the refusal names the client setting: {detail}"
    );
    assert!(
        detail.contains("HAMH_DELIVERY_WORKFLOW_FILES"),
        "the refusal names the stage setting: {detail}"
    );
    assert!(detail.contains(WORKFLOW_SETTING_WORDS), "{detail}");
}

#[tokio::test]
async fn i1319_on_a_repository_delivery_takes_a_workflow_file_and_reports_it() {
    let w = vworld(&[(WORKFLOW, Some(WORKFLOW_TEXT))]);
    let out = w.validate(json!({"workflowFiles": true})).await;
    assert!(
        out.pass,
        "the setting lets the pull request take the file: {:?}",
        out.violations
    );
    assert_eq!(
        rules(&out.findings),
        vec![(Rule::WorkflowFile, Some(WORKFLOW.to_string()))],
        "the file is reported, not hidden"
    );
    assert!(
        out.findings[0].detail.contains("the pull request holds it"),
        "{}",
        out.findings[0].detail
    );
}

/// Guard: the root build specification stays refused with the setting on; the pull request check runs it.
#[tokio::test]
async fn i1319_on_the_root_buildspec_stays_refused() {
    let w = vworld(&[
        (WORKFLOW, Some(WORKFLOW_TEXT)),
        (BUILDSPEC, Some(BUILDSPEC_TEXT)),
    ]);
    let out = w.validate(json!({"workflowFiles": true})).await;
    assert!(!out.pass, "{out:?}");
    assert_eq!(
        rules(&out.violations),
        vec![(Rule::Buildspec, Some(BUILDSPEC.to_string()))]
    );
    assert!(
        !out.violations[0]
            .detail
            .contains("run.delivery_workflow_files"),
        "no setting lets the build specification through: {}",
        out.violations[0].detail
    );
}

/// A copy of a workflow file below `.ham/held-back/` is an ordinary file: the rules match `.github/workflows/` at the root only. Issue 864:
/// the answer names each such file under `findings` with the rule `held-back`, as information, and none as a workflow file or a build
/// specification.
#[tokio::test]
async fn i1319_a_held_back_copy_is_delivered_as_an_ordinary_file() {
    let w = vworld(&[
        (HELD_WORKFLOW, Some(WORKFLOW_TEXT)),
        (HELD_PATCH, Some(PATCH_TEXT)),
    ]);
    let out = w.validate(json!({})).await;
    assert!(out.pass, "{:?}", out.violations);
    assert_eq!(
        rules(&out.findings),
        vec![
            (Rule::HeldBack, Some(HELD_WORKFLOW.to_string())),
            (Rule::HeldBack, Some(HELD_PATCH.to_string())),
        ],
        "{:?}",
        out.findings
    );
    assert!(
        !out.findings
            .iter()
            .any(|f| matches!(f.rule, Rule::WorkflowFile | Rule::Buildspec)),
        "{:?}",
        out.findings
    );
}

/// Guard: a request without the member reads as the request of the release before.
#[test]
fn i1319_the_validate_member_is_off_the_wire_when_off() {
    let v = json!({"runId": RUN, "headSha": "a".repeat(40), "allowedGlobs": ["**"]});
    let r: ValidateRequest = serde_json::from_value(v.clone()).unwrap();
    let back = serde_json::to_value(&r).unwrap();
    assert!(back.get("workflowFiles").is_none(), "{back}");
    let on: ValidateRequest = serde_json::from_value(
        json!({"runId": RUN, "headSha": "a".repeat(40), "allowedGlobs": ["**"], "workflowFiles": true}),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&on).unwrap()["workflowFiles"],
        json!(true),
        "TRIGGER: the validator reads and writes the member"
    );
}

// ---- the packager -------------------------------------------------------------------------------------------------------------------

struct PWorld {
    _tmp: tempfile::TempDir,
    base: String,
    head: String,
    p: Packager<MemBlobs, FakeArtifacts>,
}

fn pworld(files: &[(&str, Option<&str>)]) -> PWorld {
    pworld_of(&|root| history(root, files))
}

/// [`pworld`] over the history `make` writes under the root it is given: (work, base, head).
fn pworld_of(make: &dyn Fn(&Path) -> (PathBuf, String, String)) -> PWorld {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, base, head) = make(&root);
    let f = root.join("verified.bundle");
    verified_bundle(&work, RUN, &f);
    let p = Packager {
        blobs: MemBlobs::default(),
        artifacts: FakeArtifacts::default(),
        git: Git::new("git", &home),
        bucket: BUCKET.into(),
        work_root: root.join("scratch"),
        gitleaks_bin: common_gitleaks_bin(),
    };
    p.blobs
        .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
    PWorld {
        _tmp: tmp,
        base,
        head,
        p,
    }
}

fn evidence() -> DirectEvidence {
    DirectEvidence {
        refused_storage_writes: 0,
        message_before_review: None,
        copies: None,
        backend_version: None,
        outcome: DirectOutcome::ReportedDone,
        label: "Cline reported done".into(),
        detail: None,
        stop_reason: Some("end_turn".into()),
        cline_message: Some("I kept the workflow file under .ham/held-back/.".into()),
        model_id: "us.anthropic.claude-sonnet-5-5".into(),
        engine_version: Some("3.0.71".into()),
        rules: vec![],
        usage: None,
        wall_s: Some(190),
        head_source: HeadSource::Final,
        final_model_id: None,
        model_switches: 0,
        test_report: None,
        review: None,
        flow: None,
        engine: None,
        delivery_note: None,
        placed_attachments: Vec::new(),
    }
}

/// The package request of a repository run, as JSON the way run-session sends it, with `extra` members.
fn preq(w: &PWorld, extra: Value) -> PackageRequest {
    let mut v = json!({
        "runId": RUN, "repo": REPO, "baseSha": w.base, "headSha": w.head, "objective": "Add a pinned CodeQL workflow",
        "direct": serde_json::to_value(evidence()).unwrap(),
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

/// The entries of the source zip (each path below its top folder) and its EVIDENCE.md.
async fn packaged(w: &PWorld, r: &PackageRequest) -> (Vec<String>, String) {
    w.p.package(r).await.unwrap();
    let zip =
        w.p.blobs
            .get(&s3::deliverable_key(RUN, REPO, &w.head[..7]))
            .expect("the zip is stored");
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut names = Vec::new();
    let mut md = String::new();
    for i in 0..a.len() {
        let mut f = a.by_index(i).unwrap();
        let name = f.name().unwrap().to_string();
        if name.ends_with("/EVIDENCE.md") {
            f.read_to_string(&mut md).unwrap();
        }
        names.push(
            name.split_once('/')
                .map_or(name.clone(), |(_, rest)| rest.to_string()),
        );
    }
    (names, md)
}

/// The section of `text` under `heading`, to the next heading of its level or the end.
fn section<'a>(text: &'a str, heading: &str) -> &'a str {
    let at = text
        .find(heading)
        .unwrap_or_else(|| panic!("no section {heading}: {text}"));
    let rest = &text[at..];
    let end = rest[heading.len()..]
        .find("\n## ")
        .map_or(rest.len(), |i| i + heading.len());
    &rest[..end]
}

#[tokio::test]
async fn i1319_the_zip_keeps_ham_held_back_and_evidence_lists_it() {
    let w = pworld(&[
        (HELD_WORKFLOW, Some(WORKFLOW_TEXT)),
        (HELD_PATCH, Some(PATCH_TEXT)),
    ]);
    let (names, md) = packaged(&w, &preq(&w, json!({}))).await;
    for held in [HELD_WORKFLOW, HELD_PATCH] {
        assert!(
            names.contains(&format!("src/{held}")),
            "the zip's src/ holds {held}: {names:?}"
        );
    }
    println!(
        "I1319 TRIGGER PRESENT: EVIDENCE.md has the section: {}",
        md.contains(HELD_HEADING)
    );
    let s = section(&md, HELD_HEADING);
    assert!(s.contains("2 files under `.ham/held-back/`"), "{s}");
    assert!(s.contains(&format!("- {HELD_WORKFLOW}")), "{s}");
    assert!(s.contains(&format!("- {HELD_PATCH}")), "{s}");
    assert!(s.contains("in the run's records"), "{s}");
    // Before the list of what the zip holds.
    assert!(md.find(HELD_HEADING) < md.find("## Contents"), "{md}");
}

#[tokio::test]
async fn i1319_without_held_back_files_evidence_has_no_such_section() {
    let w = pworld(&[("src/calc.py", Some("def add(a, b):\n    return b + a\n"))]);
    let (_, md) = packaged(&w, &preq(&w, json!({}))).await;
    assert!(!md.contains(HELD_HEADING), "{md}");
    assert!(!md.contains("files under `.ham/held-back/`"), "{md}");
}

#[tokio::test]
async fn i1319_with_the_setting_on_evidence_names_each_workflow_file_the_pull_request_holds() {
    let w = pworld(&[(WORKFLOW, Some(WORKFLOW_TEXT))]);
    let (names, md) = packaged(&w, &preq(&w, json!({"workflowFiles": true}))).await;
    assert!(names.contains(&format!("src/{WORKFLOW}")), "{names:?}");
    assert!(
        md.contains(PR_HOLDS),
        "TRIGGER: EVIDENCE.md names the workflow file: {md}"
    );
    // Off, the same history names nothing of the kind: the sentence is the setting's.
    let off_world = pworld(&[(WORKFLOW, Some(WORKFLOW_TEXT))]);
    let (_, off) = packaged(&off_world, &preq(&off_world, json!({}))).await;
    assert!(!off.contains(PR_HOLDS), "{off}");
}

/// Guard: a package request without the member is the request of the release before.
#[test]
fn i1319_the_package_member_is_off_the_wire_when_off() {
    let v = json!({
        "runId": RUN, "repo": REPO, "baseSha": null, "headSha": "a".repeat(40), "objective": "x",
        "prUrl": null, "direct": serde_json::to_value(evidence()).unwrap(),
    });
    let r: PackageRequest = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(r.target, DeliveryTarget::PullRequest);
    assert_eq!(serde_json::to_value(&r).unwrap(), v);
}

// ---- the pull request: the delivered branch and its description --------------------------------------------------------------------

struct GwWorld {
    _tmp: tempfile::TempDir,
    bare: PathBuf,
    base: String,
    head: String,
    gw: Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>,
}

fn gw_world(files: &[(&str, Option<&str>)]) -> GwWorld {
    gw_world_of(&|root| history(root, files))
}

/// [`gw_world`] over the history `make` writes under the root it is given: (work, base, head).
fn gw_world_of(make: &dyn Fn(&Path) -> (PathBuf, String, String)) -> GwWorld {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let remotes_dir = root.join("codecommit");
    let scratch = root.join("scratch");
    let home = root.join("home");
    for d in [&remotes_dir, &scratch, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let (work, base, head) = make(&root);
    let bare = publish(&work, &remotes_dir, FIXTURE);
    git(&bare, &["update-ref", "refs/heads/main", &base]);
    let f = root.join("verified.bundle");
    verified_bundle(&work, RUN, &f);
    // The remote holds main at the base only; the run's branch reaches it through the push.
    let _ = std::process::Command::new("git")
        .current_dir(&bare)
        .args(["update-ref", "-d", &format!("refs/heads/harness/{RUN}")])
        .output();
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes_dir),
        allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes_dir),
        git: Git::new("git", &home),
        stage: "live".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: scratch,
        gitleaks_bin: common_gitleaks_bin(),
        clock: || 1_796_842_800,
        repo_names: Default::default(),
        throttle: Default::default(),
    };
    gw.blobs
        .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
    GwWorld {
        _tmp: tmp,
        bare,
        base,
        head,
        gw,
    }
}

const GIVEN: &str = "Cline reported done\nRun x.";

/// The description of the pull request `push-pr` opened, for a request with `extra` members.
async fn description(w: &GwWorld, extra: Value) -> String {
    let mut v = json!({
        "runId": RUN, "target": format!("cc:{FIXTURE}"), "headSha": w.head, "title": "Add a pinned CodeQL workflow",
        "description": GIVEN,
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    let r: PushPrRequest = serde_json::from_value(v).unwrap();
    w.gw.push_pr(&r).await.unwrap();
    let prs = w.gw.codecommit.prs.lock().unwrap().clone();
    assert_eq!(prs.len(), 1);
    prs[0].0.description.clone()
}

#[tokio::test]
async fn i1319_the_delivered_branch_keeps_ham_held_back_and_the_description_lists_it() {
    let w = gw_world(&[
        (HELD_WORKFLOW, Some(WORKFLOW_TEXT)),
        (HELD_PATCH, Some(PATCH_TEXT)),
    ]);
    let d = description(&w, json!({})).await;
    println!("I1319 TRIGGER PRESENT: the pull request description: {d}");
    assert!(d.starts_with(GIVEN), "{d}");
    let s = section(&d, HELD_HEADING);
    assert!(s.contains("2 files under `.ham/held-back/`"), "{s}");
    assert!(s.contains(&format!("- {HELD_WORKFLOW}")), "{s}");
    assert!(s.contains(&format!("- {HELD_PATCH}")), "{s}");
    assert!(s.contains("in the run's records"), "{s}");
    // The branch the pull request was opened from holds the files.
    let listed = git(
        &w.bare,
        &[
            "ls-tree",
            "-r",
            "--name-only",
            &format!("refs/heads/harness/{RUN}"),
        ],
    );
    for held in [HELD_WORKFLOW, HELD_PATCH] {
        assert!(listed.lines().any(|l| l == held), "{held} in: {listed}");
    }
}

#[tokio::test]
async fn i1319_with_the_setting_on_the_description_names_each_workflow_file() {
    let w = gw_world(&[(WORKFLOW, Some(WORKFLOW_TEXT))]);
    let d = description(&w, json!({"workflowFiles": true, "workflowBase": w.base})).await;
    assert!(
        d.contains(PR_HOLDS),
        "TRIGGER: the description names the workflow file: {d}"
    );
}

/// Review of issue 1319: with the setting on, a pull request that removes a file under `.github/workflows/` names the removal too. The
/// validator reports it under `findings` ("the pull request removes it"), and the pull request description and EVIDENCE.md say that the
/// pull request removes the file, read from the judged base (`workflowBase`, `judgedBaseSha`) as the files it holds are.
#[tokio::test]
async fn i1319_with_the_setting_on_a_removed_workflow_file_is_named() {
    const REMOVES: &str =
        "The pull request removes a workflow file (.github/workflows/codeql.yml).";
    // The base holds the workflow file and the run's commit removes it.
    let removed = |root: &Path| {
        let (work, shas) = work_repo(
            root,
            "work",
            &[&[("src/calc.py", CALC), (WORKFLOW, WORKFLOW_TEXT)]],
        );
        let head = commit(&work, &[(WORKFLOW, None)], "agent turn");
        (work, shas[0].clone(), head)
    };
    let out = vworld_of(&removed)
        .validate(json!({"workflowFiles": true}))
        .await;
    assert!(out.pass, "{:?}", out.violations);
    assert_eq!(
        rules(&out.findings),
        vec![(Rule::WorkflowFile, Some(WORKFLOW.to_string()))],
        "TRIGGER: the removal is reported, not hidden: {:?}",
        out.findings
    );
    assert!(
        out.findings[0]
            .detail
            .contains("the pull request removes it"),
        "{}",
        out.findings[0].detail
    );
    // EVIDENCE.md, read from the judged base.
    let w = pworld_of(&removed);
    let r = preq(&w, json!({"workflowFiles": true, "judgedBaseSha": w.base}));
    let (_, md) = packaged(&w, &r).await;
    assert!(md.contains(REMOVES), "EVIDENCE.md names the removal: {md}");
    assert!(!md.contains(PR_HOLDS), "{md}");
    // The pull request description, read from `workflowBase`.
    let w = gw_world_of(&removed);
    let d = description(&w, json!({"workflowFiles": true, "workflowBase": w.base})).await;
    assert!(
        d.contains(REMOVES),
        "the description names the removal: {d}"
    );
    assert!(!d.contains(PR_HOLDS), "{d}");
}

/// Guard: without held-back files and with the setting off, the description is the one the plan sent.
#[tokio::test]
async fn i1319_without_held_back_files_and_off_the_description_is_as_sent() {
    let w = gw_world(&[("src/calc.py", Some("def add(a, b):\n    return b + a\n"))]);
    let d = description(&w, json!({})).await;
    assert_eq!(d, GIVEN);
}

/// Review of issue 1319: EVIDENCE.md names the workflow files the validator reported, read from the commit the validator judged from
/// (`judgedBaseSha`), as push-pr reads them from `workflowBase`. For a follow-up of a run that was not delivered the staged base (`baseSha`)
/// is that run's head, which already holds the file; the judged base is where that run started.
#[tokio::test]
async fn i1319_evidence_names_the_workflow_files_from_the_judged_base_not_the_staged_base() {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, shas) = work_repo(&root, "work", &[&[("src/calc.py", CALC)]]);
    let staged = commit(&work, &[(WORKFLOW, Some(WORKFLOW_TEXT))], "earlier run");
    let head = commit(
        &work,
        &[("src/calc.py", Some("def add(a, b):\n    return b + a\n"))],
        "agent turn",
    );
    let f = root.join("verified.bundle");
    verified_bundle(&work, RUN, &f);
    let w = PWorld {
        _tmp: tmp,
        base: staged,
        head,
        p: Packager {
            blobs: MemBlobs::default(),
            artifacts: FakeArtifacts::default(),
            git: Git::new("git", &home),
            bucket: BUCKET.into(),
            work_root: root.join("scratch"),
            gitleaks_bin: common_gitleaks_bin(),
        },
    };
    w.p.blobs
        .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
    let r = preq(&w, json!({"workflowFiles": true, "judgedBaseSha": shas[0]}));
    let (_, md) = packaged(&w, &r).await;
    assert!(
        md.contains(PR_HOLDS),
        "the file judged from the judged base is named: {md}"
    );
}
