//! Issue 1122: a delivery of the files the service read back from the session's storage after the session ended says so in the
//! `Delivered from` row of EVIDENCE.md. The packager reads the fact from the plan's own record (`evidence/direct.json`, member
//! `readBack`), which it zips. A record without the member, of another run, or that is no JSON keeps the words it had.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager, top_dir};
use harness_protocol::direct::{DirectEvidence, DirectOutcome, HeadSource};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use std::io::{Cursor, Read};

const REPO: &str = "calc";

struct World {
    _tmp: tempfile::TempDir,
    base: String,
    head: String,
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
        &[("src/calc.py", Some("def add(a, b):\n    return b + a\n"))],
        "swap",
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

fn evidence(head_source: HeadSource) -> DirectEvidence {
    let outcome = DirectOutcome::StoppedSessionLost;
    DirectEvidence {
        refused_storage_writes: 0,
        message_before_review: None,
        copies: None,
        backend_version: None,
        outcome,
        label: outcome.label().to_string(),
        detail: None,
        stop_reason: None,
        cline_message: None,
        model_id: "us.anthropic.claude-opus-5-5".into(),
        engine_version: None,
        rules: vec![],
        usage: None,
        wall_s: Some(61),
        head_source,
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

/// EVIDENCE.md of the zip the packager writes, with `record` as the plan's record in the bucket.
async fn evidence_md(record: Option<&str>, head_source: HeadSource) -> String {
    let w = world();
    if let Some(r) = record {
        w.p.blobs.insert(
            &format!("runs/{RUN}/evidence/direct.json"),
            r.as_bytes().to_vec(),
        );
    }
    let r = PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: REPO.into(),
        base_sha: Some(w.base.clone()),
        judged_base_sha: None,
        head_sha: w.head.clone(),
        objective: "Swap the operands".into(),
        target: Default::default(),
        workflow_files: false,
        pr_url: None,
        direct: evidence(head_source),
    };
    w.p.package(&r).await.unwrap();
    let zip =
        w.p.blobs
            .get(&s3::deliverable_key(RUN, REPO, &w.head[..7]))
            .unwrap();
    let name = top_dir(REPO, RUN, &w.head) + "/EVIDENCE.md";
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut f = a.by_name(&name).unwrap();
    let mut md = String::new();
    f.read_to_string(&mut md).unwrap();
    md
}

fn record(member: &str) -> String {
    format!(r#"{{"schemaVersion":1,"runId":"{RUN}","headSource":"snapshot"{member}}}"#)
}

#[tokio::test]
async fn i1122_files_read_back_are_named_so_in_the_delivered_from_row() {
    let md = evidence_md(Some(&record(r#","readBack":true"#)), HeadSource::Snapshot).await;
    assert!(md.contains("| Delivered from | files read back |"), "{md}");
    assert!(!md.contains("last snapshot"), "{md}");
}

#[tokio::test]
async fn i1122_a_record_without_the_member_or_not_of_this_run_keeps_the_snapshot_words() {
    let other = r#"{"schemaVersion":1,"runId":"01K6A0000000000000000000S7","headSource":"snapshot","readBack":true}"#;
    let cases = [
        None,
        Some(record("")),
        Some(record(r#","readBack":false"#)),
        Some(other.to_string()),
        Some("not a record".to_string()),
    ];
    for case in cases {
        let md = evidence_md(case.as_deref(), HeadSource::Snapshot).await;
        assert!(
            md.contains("| Delivered from | last snapshot |"),
            "{case:?}: {md}"
        );
    }
}

#[tokio::test]
async fn i1122_a_final_bundle_stays_the_final_bundle() {
    let md = evidence_md(Some(&record(r#","readBack":true"#)), HeadSource::Final).await;
    assert!(md.contains("| Delivered from | final bundle |"), "{md}");
}

// A record larger than the packager reads for its facts gives the row it had.
#[tokio::test]
async fn i1122_a_record_larger_than_the_packager_reads_keeps_the_snapshot_words() {
    let pad = "x".repeat(16 * 1024 * 1024);
    let big = record(&format!(r#","readBack":true,"pad":"{pad}""#));
    let md = evidence_md(Some(&big), HeadSource::Snapshot).await;
    assert!(md.contains("| Delivered from | last snapshot |"), "the row");
}
