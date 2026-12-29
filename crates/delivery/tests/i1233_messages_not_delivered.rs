//! Issue 1233: EVIDENCE.md has a section `## Messages not delivered` with a line for each message of the user that the summary in the zip's
//! own `evidence/direct.json` names as not delivered (`summary.observations` of kind `message_not_delivered`, protocol 1.82.0): the message's
//! id, the state and the reason the control plane stored. A run whose summary names none has no section.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager};
use delivery::validator::DeliveryTarget;
use harness_protocol::direct::{DirectEvidence, DirectOutcome, HeadSource, banned_claim_word};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use std::io::{Cursor, Read};

const REPO: &str = "calc";
const HEADING: &str = "## Messages not delivered";
const MID: &str = "01M9AWGV9P6RPC7Y1PF66S6JJQ";

fn evidence() -> DirectEvidence {
    DirectEvidence {
        refused_storage_writes: 0,
        message_before_review: None,
        copies: None,
        backend_version: None,
        outcome: DirectOutcome::StoppedTimeout,
        label: "Cline stopped: time limit".into(),
        detail: None,
        stop_reason: None,
        cline_message: Some("Working on it.".into()),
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
            Some("def add(a, b):\n    return a + b\n\ndef sub(a, b):\n    return a - b\n"),
        )],
        "sub",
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
        objective: "Add sub(a, b)".into(),
        target: DeliveryTarget::PullRequest,
        workflow_files: false,
        pr_url: None,
        direct: evidence(),
    }
}

fn record(observations: serde_json::Value) -> Vec<u8> {
    let summary = serde_json::json!({"clineMessage": "Working on it.", "git": {"committedByHarness": false, "filesChanged": 1},
        "observations": observations});
    serde_json::to_vec_pretty(&serde_json::json!({
        "schemaVersion": 1, "runId": RUN, "outcome": "stopped_timeout", "label": "Cline stopped: time limit", "detail": null,
        "headSource": "final", "plannedAt": "2026-12-08T19:50:20Z", "plannedAtMs": 1_796_759_420_000u64, "failure": null,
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

fn sealed() -> serde_json::Value {
    serde_json::json!([{"kind": "message_not_delivered",
        "text": format!("Message {MID} was not delivered: the run ended before it went out, and the control plane holds it rejected (run-sealed)."),
        "messageId": MID, "messageState": "rejected", "messageReason": "run-sealed"}])
}

#[tokio::test]
async fn i1233_evidence_names_the_message_the_run_end_rejected() {
    let w = world();
    for md in both(&w, record(sealed())).await {
        let from = md
            .find(HEADING)
            .unwrap_or_else(|| panic!("no section:\n{md}"));
        let rest = &md[from..];
        let s = &rest[..rest[HEADING.len()..]
            .find("\n## ")
            .map_or(rest.len(), |i| i + HEADING.len())];
        assert!(
            s.contains(&format!("- `{MID}`: rejected (run-sealed)")),
            "{s}"
        );
        assert_eq!(banned_claim_word(s), None);
    }
}

#[tokio::test]
async fn evidence_without_such_a_message_has_no_section() {
    let w = world();
    let red = serde_json::json!([{"kind": "last_log_entry_red", "text": "The last test run in the run log is red: exit 1.", "exit": "1"}]);
    for md in both(&w, record(red)).await {
        assert!(!md.contains(HEADING), "{md}");
    }
}
