//! Issue 1116: each of the two zips gets its own EVIDENCE.md, whose `## Contents` lists what that zip holds.
//!
//! * The source zip `<repo>-<runId>-<sha7>.zip` lists `src/`, `repo.bundle`, `evidence/`, the test report when there is one and
//!   `MANIFEST.sha256`, as before.
//! * The evidence zip `<repo>-<runId>-<sha7>-evidence.zip` holds no source: its list names `EVIDENCE.md`, `evidence/`, the test report
//!   when there is one and `MANIFEST.sha256`, and says that `src/` and `repo.bundle` are in the source zip, by its name.
//! * "among them the session summary" stands in either list only when the zip's own copy of the plan's record holds the worker's summary.
//!   `plan-delivery` writes the record before the packager runs; without a record the packager can read, the lists name it as earlier
//!   releases did, and the evidence zip still lists only what it holds.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager, render_evidence};
use delivery::validator::DeliveryTarget;
use harness_protocol::direct::{
    DirectEvidence, DirectOutcome, HeadSource, TestReport, TestReportStatus,
};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use std::io::{Cursor, Read};

const REPO: &str = "calc";
const SUMMARY_PHRASE: &str = "among them the session summary";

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

struct World {
    _tmp: tempfile::TempDir,
    head: String,
    base: String,
    p: Packager<MemBlobs, FakeArtifacts>,
}

fn world() -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, shas) = work_repo(
        &root,
        "work",
        &[&[("src/calc.py", "def add(a, b):\n    return a + b\n")]],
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
    World {
        _tmp: tmp,
        base: shas[0].clone(),
        head,
        p,
    }
}

fn req(w: &World, d: DirectEvidence) -> PackageRequest {
    PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: REPO.into(),
        base_sha: Some(w.base.clone()),
        judged_base_sha: None,
        head_sha: w.head.clone(),
        objective: "Add pct(a, b)".into(),
        target: DeliveryTarget::PullRequest,
        workflow_files: false,
        pr_url: None,
        direct: d,
    }
}

fn record(summary: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec_pretty(&serde_json::json!({
        "schemaVersion": 1, "runId": RUN, "outcome": "reported_done", "label": "Cline reported done", "detail": null,
        "headSource": "final", "plannedAt": "2026-12-02T23:00:00Z", "plannedAtMs": 1_796_252_400_000u64, "failure": null,
        "summary": summary,
        "slice": 1
    }))
    .unwrap()
}

fn a_summary() -> serde_json::Value {
    serde_json::json!({"clineMessage": "Added pct(a, b).", "git": {"committedByHarness": false, "filesChanged": 1}})
}

/// The entry names of a zip (under its top folder) and its EVIDENCE.md.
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

struct Zips {
    source: (Vec<String>, String),
    evidence: (Vec<String>, String),
    source_name: String,
}

async fn package(w: &World, d: DirectEvidence, stored: Option<Vec<u8>>, report: bool) -> Zips {
    if let Some(bytes) = stored {
        w.p.blobs
            .insert(&format!("runs/{RUN}/evidence/direct.json"), bytes);
    }
    if report {
        w.p.blobs.insert(
            &format!("runs/{RUN}/evidence/test-report.json"),
            b"{\"schemaVersion\":1}".to_vec(),
        );
    }
    w.p.package(&req(w, d)).await.unwrap();
    let sha7 = &w.head[..7];
    let source =
        w.p.blobs
            .get(&s3::deliverable_key(RUN, REPO, sha7))
            .unwrap();
    let evidence =
        w.p.blobs
            .get(&s3::evidence_archive_key(RUN, REPO, sha7))
            .unwrap();
    Zips {
        source: open(source),
        evidence: open(evidence),
        source_name: format!("{REPO}-{RUN}-{sha7}.zip"),
    }
}

/// The `## Contents` section of an EVIDENCE.md, to its end.
fn contents(md: &str) -> &str {
    &md[md.find("## Contents\n").expect("a Contents section")..]
}

/// The names the Contents list gives as its entries: the first code span of each bullet.
fn listed(md: &str) -> Vec<String> {
    contents(md)
        .lines()
        .filter_map(|l| l.strip_prefix("- `"))
        .filter_map(|l| l.split_once('`').map(|(n, _)| n.to_string()))
        .collect()
}

fn held(names: &[String], entry: &str) -> bool {
    if let Some(dir) = entry.strip_suffix('/') {
        names.iter().any(|n| n.starts_with(&format!("{dir}/")))
    } else {
        names.iter().any(|n| n == entry)
    }
}

fn report() -> harness_protocol::direct::TestReportSummary {
    TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: "c".repeat(40),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: None,
        duration_ms: 1_000,
        steps: vec![],
        summary: None,
    }
    .summary()
}

#[tokio::test]
async fn i1116_the_evidence_zip_lists_only_what_it_holds_and_names_the_source_zip() {
    let w = world();
    let mut d = evidence();
    d.test_report = Some(report());
    let z = package(&w, d, Some(record(a_summary())), true).await;
    let (names, md) = &z.evidence;
    println!("{}", contents(md));
    let entries = listed(md);
    assert!(!entries.is_empty(), "{md}");
    for e in &entries {
        assert!(
            held(names, e),
            "the evidence zip lists {e} but holds {names:?}\n{md}"
        );
    }
    for e in [
        "EVIDENCE.md",
        "evidence/",
        "evidence/test-report.json",
        "MANIFEST.sha256",
    ] {
        assert!(entries.iter().any(|x| x == e), "{e} is not listed\n{md}");
    }
    assert!(
        !names
            .iter()
            .any(|n| n.starts_with("src/") || n == "repo.bundle"),
        "{names:?}"
    );
    let c = contents(md);
    assert!(
        c.contains(&format!("are in the source zip `{}`", z.source_name)),
        "{c}"
    );
    assert!(c.contains("`src/`") && c.contains("`repo.bundle`"), "{c}");
}

#[tokio::test]
async fn i1116_the_source_zip_keeps_its_list() {
    let w = world();
    let z = package(&w, evidence(), Some(record(a_summary())), false).await;
    let (names, md) = &z.source;
    let entries = listed(md);
    for e in &entries {
        assert!(
            held(names, e),
            "the source zip lists {e} but holds {names:?}\n{md}"
        );
    }
    // Issue 761: the zip also holds the risk report, listed before the manifest.
    assert_eq!(
        entries,
        [
            "src/",
            "repo.bundle",
            "evidence/",
            "RISK.md",
            "evidence/risk.json",
            "MANIFEST.sha256"
        ],
        "{md}"
    );
    assert!(!contents(md).contains("source zip"), "{md}");
}

#[tokio::test]
async fn i1116_a_record_without_a_summary_names_no_session_summary_in_either_zip() {
    let w = world();
    let mut d = evidence();
    d.head_source = HeadSource::Snapshot;
    let z = package(&w, d, Some(record(serde_json::Value::Null)), false).await;
    for md in [&z.source.1, &z.evidence.1] {
        assert!(!md.contains(SUMMARY_PHRASE), "{md}");
        assert!(
            contents(md).contains("- `evidence/`: the run's evidence objects\n"),
            "{md}"
        );
    }
}

#[tokio::test]
async fn i1116_without_a_record_it_can_read_the_lists_keep_the_words_of_earlier_releases() {
    let w = world();
    let z = package(&w, evidence(), None, false).await;
    for md in [&z.source.1, &z.evidence.1] {
        assert!(md.contains(SUMMARY_PHRASE), "{md}");
    }
    let (names, md) = &z.evidence;
    assert!(
        !listed(md).iter().any(|e| e == "src/" || e == "repo.bundle"),
        "{md}"
    );
    assert!(
        !names
            .iter()
            .any(|n| n.starts_with("src/") || n == "repo.bundle"),
        "{names:?}"
    );
}

#[tokio::test]
async fn i1116_a_record_with_a_summary_names_it_in_both_zips() {
    let w = world();
    let z = package(&w, evidence(), Some(record(a_summary())), false).await;
    for md in [&z.source.1, &z.evidence.1] {
        assert!(
            contents(md).contains(
                "- `evidence/`: the run's evidence objects, among them the session summary\n"
            ),
            "{md}"
        );
    }
}

#[tokio::test]
async fn i1116_the_two_zips_differ_only_in_their_contents_list() {
    let w = world();
    let z = package(&w, evidence(), Some(record(a_summary())), false).await;
    let (s, e) = (&z.source.1, &z.evidence.1);
    let head = |md: &str| md[..md.find("## Contents\n").unwrap()].to_string();
    assert_eq!(head(s), head(e));
    assert_ne!(contents(s), contents(e));
}

#[test]
fn i1116_the_renderer_given_the_request_alone_writes_the_source_list_it_wrote() {
    let w = world();
    let md = render_evidence(&req(&w, evidence()));
    assert_eq!(
        listed(&md),
        ["src/", "repo.bundle", "evidence/", "MANIFEST.sha256"]
    );
    assert!(md.contains(SUMMARY_PHRASE), "{md}");
}
