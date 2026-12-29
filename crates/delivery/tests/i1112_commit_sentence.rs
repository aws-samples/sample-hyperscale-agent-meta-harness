//! Issue 1112: "What the harness did" in EVIDENCE.md names a commit of the harness's own only when the session's summary says the
//! end of the session made one (`summary.git.committedByHarness`). The packager reads the fact from the zip's own copy of the plan's
//! record, `evidence/direct.json`, so EVIDENCE.md and that file agree:
//!
//! * `committedByHarness` true: the sentence that names the commit, as before.
//! * false: the harness made no commit at the end of the session.
//! * a record with no summary (`"summary": null`, as after a lost session): the sentence names no commit.
//!
//! `plan-delivery` writes the record before the packager runs. Without a record the packager can read, and from the renderer called with
//! the request alone, EVIDENCE.md is the file of earlier releases.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager, render_evidence};
use delivery::validator::DeliveryTarget;
use harness_protocol::direct::{
    DirectEvidence, DirectOutcome, HeadSource, TestReport, TestReportStatus, banned_claim_word,
};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use std::io::{Cursor, Read};

const REPO: &str = "calc";

const COMMITTED: &str = "The harness hosted the session, committed what Cline left in the tree, scanned the commits for secrets and packaged this zip. It ran no test and made no judgment on the work.";
const NO_END_COMMIT: &str = "The harness hosted the session, made no commit at the end of the session, scanned the commits for secrets and packaged this zip. It ran no test and made no judgment on the work.";
const NO_CLAIM: &str = "The harness hosted the session, scanned the commits for secrets and packaged this zip. It ran no test and made no judgment on the work.";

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
        cline_message: Some("Added pct(a, b) and committed it.".into()),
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

/// A repository whose session committed one change, bundled as the validator leaves it.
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

/// `evidence/direct.json` as `plan-delivery` writes it, with `summary` as given.
fn record(summary: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec_pretty(&serde_json::json!({
        "schemaVersion": 1, "runId": RUN, "outcome": "reported_done", "label": "Cline reported done", "detail": null,
        "headSource": "final", "plannedAt": "2026-12-02T23:00:00Z", "plannedAtMs": 1_796_252_400_000u64, "failure": null,
        "summary": summary,
        "slice": 1
    }))
    .unwrap()
}

fn summary_with(committed: bool) -> serde_json::Value {
    serde_json::json!({
        "clineMessage": "Added pct(a, b) and committed it.",
        "git": {"baseSha": "b".repeat(40), "committedByHarness": committed, "filesChanged": 1}
    })
}

fn read_md(zip: Vec<u8>) -> String {
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    for i in 0..a.len() {
        let mut f = a.by_index(i).unwrap();
        if f.name().unwrap().ends_with("/EVIDENCE.md") {
            let mut s = String::new();
            f.read_to_string(&mut s).unwrap();
            return s;
        }
    }
    panic!("the zip has no EVIDENCE.md");
}

/// EVIDENCE.md of the source zip and of the evidence zip the packager stored, with `stored` as the plan's record.
async fn both_md(w: &World, d: DirectEvidence, stored: Option<Vec<u8>>) -> (String, String) {
    if let Some(bytes) = stored {
        w.p.blobs
            .insert(&format!("runs/{RUN}/evidence/direct.json"), bytes);
    }
    w.p.package(&req(w, d)).await.unwrap();
    let sha7 = &w.head[..7];
    let zip =
        w.p.blobs
            .get(&s3::deliverable_key(RUN, REPO, sha7))
            .expect("the zip is stored");
    let ev =
        w.p.blobs
            .get(&s3::evidence_archive_key(RUN, REPO, sha7))
            .expect("the evidence zip is stored");
    (read_md(zip), read_md(ev))
}

fn no_banned_word(md: &str) {
    assert!(banned_claim_word(md).is_none(), "{md}");
}

#[tokio::test]
async fn i1112_a_session_whose_end_made_no_commit_does_not_say_the_harness_committed() {
    let w = world();
    let (src, ev) = both_md(&w, evidence(), Some(record(summary_with(false)))).await;
    println!("{src}");
    for md in [&src, &ev] {
        assert!(md.contains(NO_END_COMMIT), "{md}");
        assert!(!md.contains("committed what Cline left"), "{md}");
        no_banned_word(md);
    }
}

#[tokio::test]
async fn i1112_a_session_whose_end_made_a_commit_keeps_the_sentence_that_names_it() {
    let w = world();
    let (src, ev) = both_md(&w, evidence(), Some(record(summary_with(true)))).await;
    for md in [&src, &ev] {
        assert!(md.contains(COMMITTED), "{md}");
    }
}

#[tokio::test]
async fn i1112_a_record_without_a_summary_names_no_commit() {
    let w = world();
    let mut d = evidence();
    d.head_source = HeadSource::Snapshot;
    let (src, ev) = both_md(&w, d, Some(record(serde_json::Value::Null))).await;
    for md in [&src, &ev] {
        assert!(md.contains(NO_CLAIM), "{md}");
        assert!(!md.contains("committed what Cline left"), "{md}");
        no_banned_word(md);
    }
}

/// The review of issue 1112: without a record the packager can read, nothing says whether the end of the session made a commit, so the
/// sentence names none (as for a record without a summary).
#[tokio::test]
async fn i1112_without_a_record_it_can_read_the_packager_names_no_commit() {
    for stored in [None, Some(b"{ not json".to_vec()), Some(b"[1, 2]".to_vec())] {
        let w = world();
        let (src, ev) = both_md(&w, evidence(), stored).await;
        for md in [&src, &ev] {
            assert!(md.contains(NO_CLAIM), "{md}");
            assert!(!md.contains("committed what Cline left"), "{md}");
            assert!(!md.contains("made no commit"), "{md}");
            no_banned_word(md);
        }
    }
}

#[tokio::test]
async fn i1112_the_sentence_after_a_clean_checkout_report_follows_the_same_fact() {
    let w = world();
    let mut d = evidence();
    d.test_report = Some(
        TestReport {
            schema_version: 1,
            run_id: RUN.into(),
            head_sha: w.head.clone(),
            status: TestReportStatus::Ran,
            reason: None,
            started_at: None,
            duration_ms: 1_000,
            steps: vec![],
            summary: None,
        }
        .summary(),
    );
    let (src, _) = both_md(&w, d, Some(record(summary_with(false)))).await;
    assert!(
        src.contains("The harness hosted the session, made no commit at the end of the session, scanned the commits for secrets and packaged this zip. It made no judgment on the work. It also ran the repository's own test commands in a clean checkout of the delivered head"),
        "{src}"
    );
}

#[test]
fn i1112_the_renderer_given_the_request_alone_names_no_commit() {
    let w = world();
    let md = render_evidence(&req(&w, evidence()));
    assert!(md.contains(NO_CLAIM), "{md}");
    assert!(!md.contains("committed what Cline left"), "{md}");
}
