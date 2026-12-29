//! Issue 1111: when the session summary counts its changed files from another commit than the delivery's Base (the commit the harness
//! made before the first prompt: the DOX starter of a first request, or the commit that took a follow-up's earlier records out), EVIDENCE.md
//! names that commit in a `Measured from` row. The packager reads it from the plan's own record (`evidence/direct.json`,
//! `summary.git.baseSha`). A summary measured from Base, a record without a summary, of another run or that is no JSON adds no row.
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

/// EVIDENCE.md of the zip the packager writes, with `record` as the plan's record in the bucket; `<base>` in it stands for the Base commit.
async fn evidence_md(record: Option<&str>, head_source: HeadSource) -> String {
    let w = world();
    if let Some(r) = record {
        let r = r.replace("<base>", &w.base);
        w.p.blobs
            .insert(&format!("runs/{RUN}/evidence/direct.json"), r.into_bytes());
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

/// The plan's record of this run with a summary measured from `from`.
fn record(from: &str) -> String {
    format!(
        r#"{{"schemaVersion":1,"runId":"{RUN}","headSource":"final","summary":{{"git":{{"baseSha":"{from}"}}}}}}"#
    )
}

#[tokio::test]
async fn i1111_a_summary_measured_from_another_commit_than_base_is_named_in_its_own_row() {
    let from = "4".repeat(40);
    let md = evidence_md(Some(&record(&from)), HeadSource::Final).await;
    let row = format!(
        "| Measured from | `{from}`: the session summary counts its changed files from this commit, not from Base |"
    );
    assert!(md.contains(&row), "{md}");
    // The row stands under the Base row.
    let base_at = md.find("| Base | `").unwrap();
    assert!(md.find(&row).unwrap() > base_at, "{md}");
}

#[tokio::test]
async fn i1111_no_row_for_a_summary_measured_from_base_or_a_record_that_says_nothing_of_it() {
    let other = r#"{"schemaVersion":1,"runId":"01K6A0000000000000000000S7","summary":{"git":{"baseSha":"4444444444444444444444444444444444444444"}}}"#;
    let cases = [
        None,
        Some(record("<base>")),
        Some(format!(r#"{{"schemaVersion":1,"runId":"{RUN}"}}"#)),
        Some(record("not-a-commit")),
        Some(other.to_string()),
        Some("not a record".to_string()),
    ];
    for case in cases {
        let md = evidence_md(case.as_deref(), HeadSource::Final).await;
        assert!(!md.contains("Measured from"), "{case:?}: {md}");
    }
}
