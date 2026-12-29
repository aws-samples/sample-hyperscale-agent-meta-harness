//! Issue 761, guard: the risk report adds two files to each zip (`RISK.md`, `evidence/risk.json`) and two lines to the `## Contents` of each
//! EVIDENCE.md, and changes nothing else in a delivery. The guard packages one change twice, on a base whose policy file switches the report
//! on and on one that switches it off, and compares the two deliveries without those entries. It uses no item of the report's module, so it
//! builds and holds on the base commit too, where neither delivery has a report.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager};
use delivery::validator::DeliveryTarget;
use harness_protocol::direct::{DirectEvidence, DirectOutcome, HeadSource};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use std::io::{Cursor, Read};

const REPO: &str = "calc";
const NEW: [&str; 2] = ["RISK.md", "evidence/risk.json"];
const NEW_LINES: [&str; 2] = ["- `RISK.md`: ", "- `evidence/risk.json`: "];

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
        cline_message: Some("Added pct(a, b).".into()),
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

/// The entry names of a zip under its top folder, and its EVIDENCE.md.
fn open(zip: Vec<u8>) -> (Vec<String>, String) {
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut names = Vec::new();
    let mut md = String::new();
    for i in 0..a.len() {
        let mut f = a.by_index(i).unwrap();
        let name = f.name().unwrap().to_string();
        let rel = name
            .split_once('/')
            .map_or(name.clone(), |(_, r)| r.to_string());
        if rel == "EVIDENCE.md" {
            f.read_to_string(&mut md).unwrap();
        }
        names.push(rel);
    }
    (names, md)
}

/// A delivery with the commits named by words, so two deliveries of the same change on different bases compare.
struct Delivery {
    source: (Vec<String>, Vec<String>),
    evidence: (Vec<String>, Vec<String>),
}

/// Packages a change of `src/calc.py` on a base whose policy file holds `policy`.
async fn package(policy: &str) -> Delivery {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, shas) = work_repo(
        &root,
        "work",
        &[&[
            ("src/calc.py", "def add(a, b):\n    return a + b\n"),
            (".ham/policy/pr-risk.toml", policy),
        ]],
    );
    let head = commit(
        &work,
        &[(
            "src/calc.py",
            Some(
                "def add(a, b):\n    return a + b\n\ndef pct(a, b):\n    return (b - a) / a * 100\n",
            ),
        )],
        "pct",
    );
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
    let base = shas[0].clone();
    p.package(&PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: REPO.into(),
        base_sha: Some(base.clone()),
        judged_base_sha: None,
        head_sha: head.clone(),
        objective: "Add pct(a, b)".into(),
        target: DeliveryTarget::PullRequest,
        workflow_files: false,
        pr_url: None,
        direct: evidence(),
    })
    .await
    .unwrap();
    let sha7 = &head[..7];
    let words = |s: &str| {
        s.replace(&head, "HEAD")
            .replace(&base, "BASE")
            .replace(sha7, "HEAD7")
    };
    let side = |key: String| {
        let (names, md) = open(p.blobs.get(&key).unwrap());
        let names = names
            .into_iter()
            .filter(|n| !NEW.contains(&n.as_str()))
            .map(|n| words(&n))
            .collect();
        let lines = md
            .lines()
            .filter(|l| !NEW_LINES.iter().any(|p| l.starts_with(p)))
            .map(words)
            .collect();
        (names, lines)
    };
    Delivery {
        source: side(s3::deliverable_key(RUN, REPO, sha7)),
        evidence: side(s3::evidence_archive_key(RUN, REPO, sha7)),
    }
}

#[tokio::test]
async fn i761_guard_the_report_changes_no_other_file_and_no_other_evidence_line() {
    let on = package("report = \"on\"\n").await;
    let off = package("report = \"off\"\n").await;
    assert_eq!(on.source.0, off.source.0, "the source zip's other files");
    assert_eq!(
        on.evidence.0, off.evidence.0,
        "the evidence zip's other files"
    );
    assert_eq!(on.source.1, off.source.1, "the source zip's EVIDENCE.md");
    assert_eq!(
        on.evidence.1, off.evidence.1,
        "the evidence zip's EVIDENCE.md"
    );
    assert!(on.source.0.iter().any(|n| n == "EVIDENCE.md"));
}
