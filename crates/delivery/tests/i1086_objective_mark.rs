//! Issue 1086: the objective in EVIDENCE.md is the prompt as the package request carries it, its first 8,000 characters, and a cut was not
//! marked. The plan's record (`evidence/direct.json`) now holds the prompt's whole length (`objectiveChars`); when the quote holds fewer
//! characters, a last quoted line says how many of how many, and where the whole prompt is. A record that says nothing of it adds no line.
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

/// EVIDENCE.md of the zip the packager writes for `objective`, with `record` as the plan's record in the bucket; `<base>` in it stands for
/// the Base commit.
async fn evidence_md_with(record: Option<&str>, objective: String) -> String {
    let head_source = HeadSource::Final;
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
        objective,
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

/// The prompt of 12,046 characters the package request carries as its first 8,000.
fn prompt() -> String {
    let mut p = "Acceptance A1 to A7 follow. ".repeat(431);
    p.truncate(12_046);
    p
}

/// EVIDENCE.md for a package request that carries the first 8,000 characters of [`prompt`], with `record` as the plan's record.
async fn objective_md(record: Option<&str>) -> String {
    evidence_md_with(record, prompt().chars().take(8_000).collect()).await
}

fn mark(held: u64, total: u64) -> String {
    format!(
        "> … (cut here: the quote holds the first {held} of {total} characters of the prompt; the chat that `ham watch {RUN}` opens in a \
         terminal starts with the whole prompt)"
    )
}

#[tokio::test]
async fn i1086_a_cut_objective_says_so_with_both_counts_and_where_the_whole_prompt_is() {
    let record = format!(r#"{{"schemaVersion":1,"runId":"{RUN}","objectiveChars":12046}}"#);
    let md = objective_md(Some(&record)).await;
    let section = md
        .split("## Objective")
        .nth(1)
        .unwrap()
        .split("\n## ")
        .next()
        .unwrap();
    assert!(section.contains(&mark(8_000, 12_046)), "{section}");
    // The mark comes after the quote.
    assert!(
        section.trim_end().ends_with(&mark(8_000, 12_046)),
        "{section}"
    );
}

#[tokio::test]
async fn i1086_no_mark_for_a_whole_objective_or_a_record_that_says_nothing_of_its_length() {
    let whole = format!(r#"{{"schemaVersion":1,"runId":"{RUN}","objectiveChars":8000}}"#);
    let other =
        r#"{"schemaVersion":1,"runId":"01K6A0000000000000000000S7","objectiveChars":12046}"#;
    let cases = [
        None,
        Some(whole),
        Some(format!(r#"{{"schemaVersion":1,"runId":"{RUN}"}}"#)),
        Some(other.to_string()),
        Some("not a record".to_string()),
    ];
    for case in cases {
        let md = objective_md(case.as_deref()).await;
        assert!(!md.contains("cut here"), "{case:?}: {md}");
    }
}
