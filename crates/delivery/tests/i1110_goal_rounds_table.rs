//! Issue 1110: EVIDENCE.md has a section `## Goal-loop rounds` with a row for each round of the goal loop that the summary in the zip's
//! own `evidence/direct.json` lists (`summary.goalRounds`, protocol 1.73.0): the engine process, the round's number, the engine's times of
//! its start and end, the engine's word for its end and its model calls. A run whose summary lists no round has no section, and neither
//! has a file rendered from the request alone.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager, render_evidence};
use delivery::validator::DeliveryTarget;
use harness_protocol::direct::{DirectEvidence, DirectOutcome, HeadSource, banned_claim_word};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use std::io::{Cursor, Read};

const REPO: &str = "calc";
const HEADING: &str = "## Goal-loop rounds";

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
        wall_s: Some(7338),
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

fn req(w: &World) -> PackageRequest {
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
        direct: evidence(),
    }
}

fn record(goal_rounds: Option<serde_json::Value>) -> Vec<u8> {
    let mut summary = serde_json::json!({"clineMessage": "Added pct(a, b).", "git": {"committedByHarness": false, "filesChanged": 1}});
    if let Some(g) = goal_rounds {
        summary["goalRounds"] = g;
    }
    serde_json::to_vec_pretty(&serde_json::json!({
        "schemaVersion": 1, "runId": RUN, "outcome": "reported_done", "label": "Cline reported done", "detail": null,
        "headSource": "final", "plannedAt": "2026-12-03T00:40:00Z", "plannedAtMs": 1_796_258_400_000u64, "failure": null,
        "summary": summary, "slice": 1
    }))
    .unwrap()
}

fn md_of(zip: Vec<u8>) -> String {
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    for i in 0..a.len() {
        let mut f = a.by_index(i).unwrap();
        if f.name().unwrap().ends_with("/EVIDENCE.md") {
            let mut s = String::new();
            f.read_to_string(&mut s).unwrap();
            return s;
        }
    }
    panic!("no EVIDENCE.md");
}

async fn both(w: &World, stored: Vec<u8>) -> [String; 2] {
    w.p.blobs
        .insert(&format!("runs/{RUN}/evidence/direct.json"), stored);
    w.p.package(&req(w)).await.unwrap();
    let sha7 = &w.head[..7];
    [
        md_of(
            w.p.blobs
                .get(&s3::deliverable_key(RUN, REPO, sha7))
                .unwrap(),
        ),
        md_of(
            w.p.blobs
                .get(&s3::evidence_archive_key(RUN, REPO, sha7))
                .unwrap(),
        ),
    ]
}

/// The section, up to the next heading.
fn section(md: &str) -> &str {
    let from = md.find(HEADING).expect("the section");
    let rest = &md[from + HEADING.len()..];
    let to = rest
        .find("\n## ")
        .map_or(md.len(), |i| from + HEADING.len() + i);
    &md[from..to]
}

fn three_rounds() -> serde_json::Value {
    serde_json::json!({"rounds": [
        {"process": 1, "n": 1, "startedAt": "2026-12-02T22:31:52Z", "endedAt": "2026-12-02T23:47:36Z", "status": "completed", "iterations": 120},
        {"process": 1, "n": 2, "startedAt": "2026-12-02T23:47:49Z", "endedAt": "2026-12-03T00:15:32Z", "status": "completed", "iterations": 17},
        {"process": 1, "n": 3, "startedAt": "2026-12-03T00:15:42Z"}
    ]})
}

#[tokio::test]
async fn i1110_evidence_has_a_row_for_each_round_the_summary_lists() {
    let w = world();
    for md in both(&w, record(Some(three_rounds()))).await {
        let s = section(&md);
        println!("{s}");
        assert!(
            s.contains("| Process | Round | Started | Ended | Ended as | Model calls |"),
            "{s}"
        );
        assert!(
            s.contains(
                "| 1 | 1 | 2026-12-02T22:31:52Z | 2026-12-02T23:47:36Z | `completed` | 120 |"
            ),
            "{s}"
        );
        assert!(
            s.contains(
                "| 1 | 2 | 2026-12-02T23:47:49Z | 2026-12-03T00:15:32Z | `completed` | 17 |"
            ),
            "{s}"
        );
        assert!(
            s.contains("| 1 | 3 | 2026-12-03T00:15:42Z | no end line | - | - |"),
            "{s}"
        );
        assert_eq!(
            s.lines().filter(|l| l.starts_with("| 1 |")).count(),
            3,
            "{s}"
        );
        // The review of issue 1110: the sentence does not say that the list holds a round the goal plugin started by itself.
        assert!(
            s.contains(
                "The runs of Cline in the goal loop, as the loop's rounds log recorded them, with Cline's own times (UTC) and words. Rounds the goal plugin started by itself, if any, are among them; they have no prompt of the harness."
            ),
            "{s}"
        );
        assert!(banned_claim_word(&md).is_none(), "{md}");
        // the section stands before what the harness did
        assert!(md.find(HEADING).unwrap() < md.find("## What the harness did").unwrap());
    }
}

// Protocol 1.75.0: the last column is the count of files each round changed, as the worker counted them, or `not measured`.
#[tokio::test]
async fn i1110_the_files_each_round_changed_are_in_the_last_column() {
    let w = world();
    let rounds = serde_json::json!({"rounds": [
        {"process": 1, "n": 1, "startedAt": "2026-12-02T22:31:52Z", "endedAt": "2026-12-02T23:47:36Z", "status": "completed",
         "iterations": 120, "changedFiles": 4},
        {"process": 1, "n": 2, "startedAt": "2026-12-02T23:47:49Z", "endedAt": "2026-12-03T00:15:32Z", "status": "completed",
         "iterations": 17, "changedFiles": 0},
        {"process": 1, "n": 3, "startedAt": "2026-12-03T00:15:42Z"}
    ]});
    for md in both(&w, record(Some(rounds))).await {
        let s = section(&md);
        assert!(
            s.contains(
                "| Process | Round | Started | Ended | Ended as | Model calls | Files changed |"
            ),
            "{s}"
        );
        assert!(s.contains("| `completed` | 120 | 4 |"), "{s}");
        assert!(s.contains("| `completed` | 17 | 0 |"), "{s}");
        assert!(s.contains("| no end line | - | - | not measured |"), "{s}");
        assert!(
            s.contains("The last column is how many files of the work changed"),
            "{s}"
        );
    }
}

#[tokio::test]
async fn i1110_the_rounds_left_out_are_counted_under_the_table() {
    let w = world();
    let mut g = three_rounds();
    g["leftOut"] = serde_json::json!(104);
    let [md, _] = both(&w, record(Some(g))).await;
    assert!(
        section(&md).contains("104 rounds in the middle of the loop are left out of this list."),
        "{md}"
    );
}

#[tokio::test]
async fn i1110_a_summary_without_rounds_has_no_section() {
    let w = world();
    for md in both(&w, record(None)).await {
        assert!(!md.contains(HEADING), "{md}");
    }
}

#[tokio::test]
async fn i1110_a_word_with_a_bar_stays_in_its_cell() {
    let w = world();
    let g = serde_json::json!({"rounds": [{"process": 1, "n": 1, "startedAt": "2026-12-02T22:31:52Z",
        "endedAt": "2026-12-02T23:47:36Z", "status": "fail|ed", "iterations": 2}]});
    let [md, _] = both(&w, record(Some(g))).await;
    assert!(section(&md).contains("| `fail\\|ed` | 2 |"), "{md}");
}

#[test]
fn i1110_the_renderer_given_the_request_alone_has_no_section() {
    let w = world();
    assert!(!render_evidence(&req(&w)).contains(HEADING));
}
