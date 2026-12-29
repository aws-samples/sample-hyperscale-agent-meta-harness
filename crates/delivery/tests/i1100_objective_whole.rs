//! Issue 1100: EVIDENCE.md quoted only the first 8,000 characters of the prompt, the part the package request carries through the state.
//! The plan's record (`evidence/direct.json`) now holds the prompt itself (`objective`, up to about 256 KiB), and the packager quotes it
//! when it begins with the package's own copy. A record whose prompt is cut keeps the mark of a cut; one that does not match the package,
//! or of another run, gives the package's quote.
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
    // Numbered items, so the end of the prompt is found nowhere in its first 8,000 characters.
    let mut p: String = (0..1_004).map(|i| format!("Item {i:05}. ")).collect();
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
async fn i1100_the_objective_is_the_whole_prompt_the_record_holds() {
    let p = prompt();
    let record = json_record(&p, 12_046);
    let md = objective_md(Some(&record)).await;
    let section = md
        .split("## Objective")
        .nth(1)
        .unwrap()
        .split("\n## ")
        .next()
        .unwrap();
    let last: String = p.chars().skip(12_000).collect();
    assert!(
        section.contains(last.trim_end()),
        "the end of the prompt is quoted: {section}"
    );
    assert!(!section.contains("cut here"), "{section}");
}

#[tokio::test]
async fn i1100_a_record_that_holds_a_cut_prompt_keeps_the_mark_with_its_own_count() {
    let held: String = prompt().chars().take(10_000).collect();
    let md = objective_md(Some(&json_record(&held, 12_046))).await;
    assert!(md.contains(&mark(10_000, 12_046)), "{md}");
}

#[tokio::test]
async fn i1100_a_record_that_does_not_match_the_package_or_is_another_runs_gives_the_package_quote()
{
    let mut other_prompt = String::from("Something else. ");
    other_prompt.push_str(&prompt());
    let md = objective_md(Some(&json_record(&other_prompt, 12_046))).await;
    assert!(!md.contains("Something else."), "{md}");
    assert!(md.contains(&mark(8_000, 12_046)), "{md}");
    let other_run = json_record(&prompt(), 12_046).replace(RUN, "01K6A0000000000000000000S7");
    let md = objective_md(Some(&other_run)).await;
    assert!(!md.contains("cut here"), "{md}");
    let last: String = prompt().chars().skip(12_000).collect();
    assert!(!md.contains(last.trim_end()), "{md}");
}

/// The plan's record of this run with `objective` and `objectiveChars`.
fn json_record(objective: &str, chars: u64) -> String {
    serde_json::json!({"schemaVersion": 1, "runId": RUN, "objective": objective, "objectiveChars": chars}).to_string()
}
