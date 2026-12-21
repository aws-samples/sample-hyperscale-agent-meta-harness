//! Issue 864 (points C3 and P3): the bundle validator reports each file the head holds under `.ham/held-back/` in its `findings`, with the
//! rule `held-back`, so the run card can name what the run held back.
//!
//! Since issue 1319 the engine of a pull-request run keeps a change it holds back under `.ham/held-back/` in the work tree, and EVIDENCE.md
//! and the pull request description name what that folder holds. The run card reads its delivery sentences from the validator's
//! `findings` (run-session `finalize`), which named no such file, so a user who read only the card learned of it from the engine's last
//! message alone. A held-back file is information: it never fails a validation and never enters `violations`. Its detail says where the
//! file is by the request's target, and never reads as a workflow file the pull request took. A head without the folder gives the
//! answer it gave before.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::git::{Change, Git, TreeEntry};
use delivery::validator::{
    DeliveryTarget, EngineConfigMode, Gitleaks, Limits, Rule, ValidateOutput, ValidateRequest,
    Validator, Violation, evaluate_with,
};
use harness_protocol::store::s3::verified_bundle_key;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const HELD_PATCH: &str = ".ham/held-back/ci.yml.patch";
const HELD_WORKFLOW: &str = ".ham/held-back/.github/workflows/codeql.yml";
const SOURCE: &str = "src/calc.py";
const WORKFLOW: &str = ".github/workflows/ci.yml";
const WORKFLOW_TEXT: &str = "name: ci\non: [push]\njobs:\n  test:\n    runs-on: ubuntu-latest\n";
const PATCH_TEXT: &str = "diff --git a/x b/x\n";
const CALC: &str = "def add(a, b):\n    return a + b\n";

fn blob(path: &str) -> (String, TreeEntry) {
    (
        path.to_string(),
        TreeEntry {
            mode: "100644".into(),
            kind: "blob".into(),
            sha: "5".repeat(40),
            size: Some(64),
            path: path.into(),
        },
    )
}

/// Each path added by the run, and a head tree that holds them all.
fn world(paths: &[&str]) -> (Vec<Change>, BTreeMap<String, TreeEntry>) {
    let changes = paths
        .iter()
        .map(|p| Change {
            status: 'A',
            path: (*p).to_string(),
        })
        .collect();
    let tree = paths.iter().map(|p| blob(p)).collect();
    (changes, tree)
}

fn judge(
    target: DeliveryTarget,
    workflow_files: bool,
    paths: &[&str],
) -> delivery::validator::Evaluated {
    let (changes, tree) = world(paths);
    // The globs and the engine-configuration mode run-session sends for every direct run (`plan_delivery`).
    let globs = vec!["**".to_string(), "!.git/**".to_string()];
    evaluate_with(
        target,
        workflow_files,
        EngineConfigMode::ExecutableOnly,
        &changes,
        &tree,
        &globs,
        &Limits::default(),
    )
}

fn rules(list: &[Violation]) -> Vec<(Rule, Option<String>)> {
    list.iter().map(|v| (v.rule, v.path.clone())).collect()
}

fn held_rows() -> Vec<(Rule, Option<String>)> {
    // Path order: `.ham/held-back/.github/...` sorts before `.ham/held-back/ci.yml.patch`.
    vec![
        (Rule::HeldBack, Some(HELD_WORKFLOW.to_string())),
        (Rule::HeldBack, Some(HELD_PATCH.to_string())),
    ]
}

/// The words `zip_notice` of run-session reads as a workflow file a pull request took or removed.
fn reads_as_a_workflow_file(detail: &str) -> bool {
    detail.contains("the pull request holds it") || detail.contains("the pull request removes it")
}

#[test]
fn i864c3p3_evaluate_with_reports_each_held_back_file_in_path_order_for_a_pull_request() {
    let found = judge(
        DeliveryTarget::PullRequest,
        false,
        &[HELD_PATCH, HELD_WORKFLOW, SOURCE],
    );
    assert!(found.violations.is_empty(), "{:?}", found.violations);
    println!("I864C3P3 TRIGGER PRESENT: findings {:?}", found.findings);
    assert_eq!(rules(&found.findings), held_rows(), "{:?}", found.findings);
    for f in &found.findings {
        let p = f.path.as_deref().unwrap();
        assert!(f.detail.starts_with(p), "{f:?}");
        assert!(f.detail.contains(".ham/held-back/"), "{f:?}");
        assert!(f.detail.contains("held back"), "{f:?}");
        assert!(f.detail.contains("branch"), "{f:?}");
        assert!(!reads_as_a_workflow_file(&f.detail), "{f:?}");
        assert!(!f.detail.contains("zip"), "{f:?}");
    }
}

#[test]
fn i864c3p3_evaluate_with_reports_each_held_back_file_in_path_order_for_a_zip() {
    let found = judge(
        DeliveryTarget::Zip,
        false,
        &[SOURCE, HELD_WORKFLOW, HELD_PATCH],
    );
    assert!(found.violations.is_empty(), "{:?}", found.violations);
    assert_eq!(rules(&found.findings), held_rows(), "{:?}", found.findings);
    for f in &found.findings {
        let p = f.path.as_deref().unwrap();
        assert!(f.detail.starts_with(p), "{f:?}");
        assert!(f.detail.contains(".ham/held-back/"), "{f:?}");
        assert!(f.detail.contains("the zip holds it"), "{f:?}");
        assert!(!reads_as_a_workflow_file(&f.detail), "{f:?}");
    }
}

/// The held-back rows come after the findings of the changes, and a held-back file the head holds from an earlier run (no change of
/// this range) is reported too: the folder is read from the head tree.
#[test]
fn i864c3p3_held_back_findings_follow_the_findings_of_the_changes_and_read_the_head_tree() {
    let (changes, mut tree) = world(&[WORKFLOW, SOURCE]);
    tree.extend([blob(HELD_PATCH), blob(HELD_WORKFLOW)]);
    // A gitlink below the folder is no file the run kept, and a path that only starts like the folder is not in it.
    let mut link = blob(".ham/held-back/sub");
    link.1.kind = "commit".into();
    link.1.size = None;
    tree.extend([link, blob(".ham/held-backup.txt")]);
    let globs = vec!["**".to_string()];
    let found = evaluate_with(
        DeliveryTarget::PullRequest,
        true,
        EngineConfigMode::ExecutableOnly,
        &changes,
        &tree,
        &globs,
        &Limits::default(),
    );
    assert!(found.violations.is_empty(), "{:?}", found.violations);
    let mut want = vec![(Rule::WorkflowFile, Some(WORKFLOW.to_string()))];
    want.extend(held_rows());
    assert_eq!(rules(&found.findings), want, "{:?}", found.findings);
    assert!(
        found.findings[0]
            .detail
            .contains("the pull request holds it")
    );
}

/// Guard (green on the base too): a head without the folder gives the findings of the base.
#[test]
fn i864c3p3_a_head_without_the_folder_gives_the_findings_of_the_base() {
    let zip = judge(DeliveryTarget::Zip, false, &[WORKFLOW, SOURCE]);
    assert!(zip.violations.is_empty(), "{:?}", zip.violations);
    assert_eq!(
        zip.findings,
        vec![Violation {
            rule: Rule::WorkflowFile,
            path: Some(WORKFLOW.to_string()),
            detail: format!(
                "{WORKFLOW} is a workflow file; the zip holds it, and it runs only if the code is pushed to a git host that runs such files"
            ),
        }]
    );
    let pr = judge(DeliveryTarget::PullRequest, false, &[SOURCE]);
    assert_eq!(pr, delivery::validator::Evaluated::default());
}

/// `n` held-back files with paths of `len` characters each, in path order.
fn many_held(n: usize, len: usize) -> Vec<String> {
    (0..n)
        .map(|i| {
            let name = format!("f{i:05}.patch");
            let pad = len.saturating_sub(delivery::held_back::FOLDER.len() + name.len());
            format!("{}{}{name}", delivery::held_back::FOLDER, "d".repeat(pad))
        })
        .collect()
}

/// Issue 864, its review (the cap): a head with more held-back files than `held_back::MOST_NAMES` gives that many named rows, in path order,
/// then one held-back row without a path whose detail opens with the exact count of the rest. No detail says that this run
/// held the file back.
#[test]
fn d864c3p3fix_more_than_twenty_held_back_files_give_twenty_named_rows_and_one_count_row() {
    let most = delivery::held_back::MOST_NAMES;
    assert_eq!(most, 20);
    let held = many_held(most + 5, 40);
    for target in [DeliveryTarget::PullRequest, DeliveryTarget::Zip] {
        let mut paths: Vec<&str> = vec![SOURCE];
        paths.extend(held.iter().map(String::as_str));
        let found = judge(target, false, &paths);
        assert!(found.violations.is_empty(), "{:?}", found.violations);
        assert_eq!(
            found.findings.len(),
            most + 1,
            "{target:?}: {:?}",
            found.findings
        );
        assert!(found.findings.iter().all(|f| f.rule == Rule::HeldBack));
        let named: Vec<String> = found.findings[..most]
            .iter()
            .map(|f| f.path.clone().unwrap())
            .collect();
        assert_eq!(named, held[..most].to_vec());
        let rest = &found.findings[most];
        assert_eq!(rest.path, None, "{rest:?}");
        assert!(
            rest.detail
                .starts_with("5 more files under .ham/held-back/"),
            "{rest:?}"
        );
        for f in &found.findings {
            assert!(!f.detail.contains("the run held back"), "{f:?}");
            assert!(!reads_as_a_workflow_file(&f.detail), "{f:?}");
            match target {
                DeliveryTarget::PullRequest => {
                    assert!(f.detail.contains("the delivered branch keeps"), "{f:?}")
                }
                _ => assert!(f.detail.contains("the zip holds"), "{f:?}"),
            }
        }
    }
    // One past the cap: the count row is in the singular.
    let held = many_held(most + 1, 40);
    let paths: Vec<&str> = held.iter().map(String::as_str).collect();
    let found = judge(DeliveryTarget::PullRequest, false, &paths);
    assert_eq!(found.findings.len(), most + 1, "{:?}", found.findings);
    assert!(
        found.findings[most]
            .detail
            .starts_with("1 more file under .ham/held-back/"),
        "{:?}",
        found.findings[most]
    );
    // Exactly at the cap: every file is named and there is no count row.
    let held = many_held(most, 40);
    let paths: Vec<&str> = held.iter().map(String::as_str).collect();
    let found = judge(DeliveryTarget::PullRequest, false, &paths);
    assert_eq!(found.findings.len(), most);
    assert!(found.findings.iter().all(|f| f.path.is_some()));
}

/// The bound the cap serves: the validator's answer sits in the Step Functions state at `$.validated`, whose payload quota is 256 KiB,
/// and `States.ALL` cannot catch `States.DataLimitExceeded`. The serialized answer for 10,000 held-back files with paths of 200
/// characters stays below 32 KiB, an eighth of the quota.
#[test]
fn d864c3p3fix_the_answer_for_ten_thousand_held_back_files_stays_under_32_kib() {
    const BOUND: usize = 32 * 1024;
    let held = many_held(10_000, 200);
    // The head tree holds the files (the validator reads the folder from the tree); the range changes one source file, so the test
    // does not spend its time on judging 10,000 changes against the globs.
    let (changes, mut tree) = world(&[SOURCE]);
    tree.extend(held.iter().map(|p| blob(p)));
    let globs = vec!["**".to_string(), "!.git/**".to_string()];
    let found = evaluate_with(
        DeliveryTarget::PullRequest,
        false,
        EngineConfigMode::ExecutableOnly,
        &changes,
        &tree,
        &globs,
        &Limits::default(),
    );
    assert!(found.violations.is_empty());
    let out = ValidateOutput {
        pass: true,
        run_id: RUN.into(),
        base_sha: Some("a".repeat(40)),
        head_sha: "b".repeat(40),
        changed_files: changes.len() as u64,
        violations: found.violations,
        findings: found.findings,
        secret_findings: Vec::new(),
        export: None,
        verified_bundle_uri: Some(format!("s3://{BUCKET}/{}", verified_bundle_key(RUN))),
    };
    let bytes = serde_json::to_vec(&out).unwrap().len();
    println!("I864 REVIEW answer bytes for 10000 held-back files: {bytes}");
    assert!(
        bytes < BOUND,
        "the answer is {bytes} bytes; the bound is {BOUND}"
    );
    assert!(
        out.findings[out.findings.len() - 1]
            .detail
            .starts_with("9980 more files")
    );
}
/// The same bound for the longest paths Linux gives a program (`PATH_MAX`, 4,096 bytes): the 20 named rows carry each path once in
/// `path` and its shown form (at most 120 characters, `harness_protocol::direct::shown_path`) in the detail, so 10,000 such files stay
/// below 96 KiB, under three eighths of the 256 KiB quota.
#[test]
fn d864c3p3fix_the_answer_for_held_back_files_with_linux_length_paths_stays_under_96_kib() {
    const BOUND: usize = 96 * 1024;
    let held = many_held(10_000, 4096);
    assert!(held.iter().all(|p| p.len() == 4096));
    let (changes, mut tree) = world(&[SOURCE]);
    tree.extend(held.iter().map(|p| blob(p)));
    let globs = vec!["**".to_string(), "!.git/**".to_string()];
    let found = evaluate_with(
        DeliveryTarget::PullRequest,
        false,
        EngineConfigMode::ExecutableOnly,
        &changes,
        &tree,
        &globs,
        &Limits::default(),
    );
    assert_eq!(found.findings.len(), delivery::held_back::MOST_NAMES + 1);
    let bytes = serde_json::to_vec(&found.findings).unwrap().len();
    println!("I864 REVIEW findings bytes for 10000 held-back files of 4096 bytes: {bytes}");
    assert!(
        bytes < BOUND,
        "the findings are {bytes} bytes; the bound is {BOUND}"
    );
    for f in &found.findings[..delivery::held_back::MOST_NAMES] {
        let p = f.path.as_deref().unwrap();
        assert_eq!(p.len(), 4096, "the row keeps the whole path");
        let shown = harness_protocol::direct::shown_path(p);
        assert!(f.detail.starts_with(&shown), "{}", &f.detail[..200]);
        assert!(
            !f.detail.contains(p),
            "the detail names the shown path, not the whole one"
        );
    }
}

// ---- through `Validator::validate` --------------------------------------------------------------------------------------------------

/// A validator over a work repository with one base commit and one more commit of `files`, as `i1319_held_back_delivery.rs` builds it.
async fn validate(files: &[(&str, Option<&str>)], extra: Value) -> ValidateOutput {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, shas) = work_repo(&root, "work", &[&[(SOURCE, CALC)]]);
    let head = commit(&work, files, "agent turn");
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
    let mut req = json!({
        "runId": RUN, "headSha": head, "baseSha": shas[0],
        "allowedGlobs": ["**", "!.git/**"], "engineConfig": "executable-only",
    });
    for (k, x) in extra.as_object().unwrap() {
        req[k] = x.clone();
    }
    let r: ValidateRequest = serde_json::from_value(req).unwrap();
    v.validate(&r).await.unwrap()
}

#[tokio::test]
async fn i864c3p3_validate_passes_and_reports_the_held_back_files_as_held_back_on_the_wire() {
    let out = validate(
        &[
            (HELD_PATCH, Some(PATCH_TEXT)),
            (HELD_WORKFLOW, Some(WORKFLOW_TEXT)),
        ],
        json!({}),
    )
    .await;
    assert!(out.pass, "{:?}", out.violations);
    assert!(out.violations.is_empty(), "{:?}", out.violations);
    assert_eq!(rules(&out.findings), held_rows(), "{:?}", out.findings);
    let wire = serde_json::to_value(&out).unwrap();
    let rows = wire["findings"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{wire}");
    for (row, path) in rows.iter().zip([HELD_WORKFLOW, HELD_PATCH]) {
        assert_eq!(row["rule"], "held-back", "{row}");
        assert_eq!(row["path"], path, "{row}");
        assert!(
            !reads_as_a_workflow_file(row["detail"].as_str().unwrap()),
            "{row}"
        );
    }
    // The answer reads back as it was written.
    let back: ValidateOutput = serde_json::from_value(wire).unwrap();
    assert_eq!(back, out);
}

#[tokio::test]
async fn i864c3p3_validate_of_a_zip_reports_the_held_back_files_in_zip_words() {
    let out = validate(&[(HELD_PATCH, Some(PATCH_TEXT))], json!({"target": "zip"})).await;
    assert!(out.pass, "{:?}", out.violations);
    assert_eq!(
        rules(&out.findings),
        vec![(Rule::HeldBack, Some(HELD_PATCH.to_string()))]
    );
    assert!(
        out.findings[0].detail.contains("the zip holds it"),
        "{:?}",
        out.findings
    );
}
