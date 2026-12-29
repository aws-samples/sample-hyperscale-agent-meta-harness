//! Issue 1196: EVIDENCE.md lists every try of the prompt that the summary in the zip's own `evidence/direct.json` records
//! (`summary.attempts`): its kind (prompt, resume, instruction, fresh_session), start, end, model and result, and a failed try's detail. It
//! also names the model of each round of the goal loop, which the rounds log does not record: the model the run was on when the round
//! started, read from the summary's model and the times and targets of its switches. The table of the goal-loop rounds keeps its columns
//! and words.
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
const TRIES: &str = "## Tries of the prompt";
const ROUND_MODELS: &str = "## Models of the goal-loop rounds";
const ROUNDS: &str = "## Goal-loop rounds";
const OPUS_US: &str = "us.anthropic.claude-opus-5-5";
const OPUS_GLOBAL: &str = "global.anthropic.claude-opus-5-5";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const FAILURE: &str = "engine error -32603: Internal error: The operation timed out.";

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

fn record(extra: serde_json::Value) -> Vec<u8> {
    let mut summary = serde_json::json!({"clineMessage": "Added pct(a, b).", "git": {"committedByHarness": false, "filesChanged": 1},
        "model": {"id": OPUS_US, "region": "us-east-1", "pinned": OPUS_US}});
    for (k, v) in extra.as_object().unwrap() {
        summary[k] = v.clone();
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

/// The section under `heading`, up to the next heading; `None` when EVIDENCE.md has no such section.
fn section<'a>(md: &'a str, heading: &str) -> Option<&'a str> {
    let from = md.find(&format!("\n{heading}\n"))? + 1;
    let rest = &md[from + heading.len()..];
    let to = rest
        .find("\n## ")
        .map_or(md.len(), |i| from + heading.len() + i);
    Some(&md[from..to])
}

fn attempt(
    n: u32,
    kind: &str,
    start: &str,
    end: &str,
    model: Option<&str>,
    result: &str,
) -> serde_json::Value {
    let mut a = serde_json::json!({"n": n, "kind": kind, "startedAt": start, "endedAt": end, "result": result});
    if let Some(m) = model {
        a["modelId"] = serde_json::json!(m);
    }
    if result != "ok" {
        a["retryClass"] = serde_json::json!("transient");
        a["detail"] = serde_json::json!(FAILURE);
    }
    a
}

fn pr678() -> serde_json::Value {
    let mut attempts = vec![
        attempt(
            1,
            "prompt",
            "2026-12-07T04:27:48Z",
            "2026-12-07T04:44:00Z",
            Some(OPUS_US),
            "provider_error",
        ),
        attempt(
            2,
            "resume",
            "2026-12-07T04:44:30Z",
            "2026-12-07T05:00:00Z",
            Some(OPUS_GLOBAL),
            "provider_error",
        ),
        attempt(
            3,
            "resume",
            "2026-12-07T05:00:30Z",
            "2026-12-07T05:16:00Z",
            Some(OPUS_US),
            "provider_error",
        ),
        attempt(
            4,
            "resume",
            "2026-12-07T05:16:30Z",
            "2026-12-07T05:32:00Z",
            Some(OPUS_GLOBAL),
            "provider_error",
        ),
        attempt(
            5,
            "resume",
            "2026-12-07T05:32:30Z",
            "2026-12-07T05:48:08Z",
            Some(OPUS_US),
            "provider_error",
        ),
        attempt(
            6,
            "resume",
            "2026-12-07T05:48:09Z",
            "2026-12-07T07:38:22Z",
            Some(SONNET),
            "ok",
        ),
    ];
    for n in 7..=11u32 {
        attempts.push(attempt(
            n,
            "instruction",
            "2026-12-07T07:38:23Z",
            "2026-12-07T07:38:24Z",
            None,
            "ok",
        ));
    }
    serde_json::json!({
        "attempts": attempts,
        "switches": [{"n": 1, "at": "2026-12-07T05:48:09Z", "from": OPUS_US, "to": SONNET, "kind": "model", "class": "transient", "detail": FAILURE}],
        "finalModel": SONNET,
        "goalRounds": {"rounds": [
            {"process": 1, "n": 1, "startedAt": "2026-12-07T04:27:49Z", "endedAt": "2026-12-07T07:38:22Z", "status": "completed", "iterations": 300},
            {"process": 1, "n": 2, "startedAt": "2026-12-07T07:38:25Z", "endedAt": "2026-12-07T09:40:00Z", "status": "completed", "iterations": 120, "changedFiles": 3},
            {"process": 1, "n": 3, "startedAt": "2026-12-07T09:40:10Z", "endedAt": "2026-12-07T12:12:31Z", "status": "aborted", "iterations": 80}
        ]}
    })
}

#[tokio::test]
async fn i1196_evidence_lists_every_try_with_its_kind_start_end_model_and_result() {
    let w = world();
    for md in both(&w, record(pr678())).await {
        let s = section(&md, TRIES)
            .unwrap_or_else(|| panic!("TRIGGER PRESENT: EVIDENCE.md lists no try: {md}"));
        assert!(
            s.contains("| Try | Kind | Started | Ended | Model | Result | Detail |"),
            "{s}"
        );
        assert!(
            s.contains(&format!(
                "| 1 | prompt | 2026-12-07T04:27:48Z | 2026-12-07T04:44:00Z | {OPUS_US} | provider_error | {FAILURE} |"
            )),
            "{s}"
        );
        assert!(
            s.contains(&format!(
                "| 6 | resume | 2026-12-07T05:48:09Z | 2026-12-07T07:38:22Z | {SONNET} | ok | - |"
            )),
            "{s}"
        );
        // An instruction whose record names no model shows the model the run was on when it started: Sonnet, after the switch.
        assert!(
            s.contains(&format!(
                "| 11 | instruction | 2026-12-07T07:38:23Z | 2026-12-07T07:38:24Z | {SONNET} | ok | - |"
            )),
            "{s}"
        );
        assert_eq!(
            s.lines()
                .filter(|l| l.starts_with("| ")
                    && !l.starts_with("| Try")
                    && !l.starts_with("| ---"))
                .count(),
            11,
            "{s}"
        );
        assert!(banned_claim_word(&md).is_none(), "{md}");
        assert!(md.find(TRIES).unwrap() < md.find("## What the harness did").unwrap());
    }
}

#[tokio::test]
async fn i1196_evidence_names_the_model_of_each_goal_loop_round() {
    let w = world();
    for md in both(&w, record(pr678())).await {
        let s = section(&md, ROUND_MODELS).unwrap_or_else(|| {
            panic!("TRIGGER PRESENT: EVIDENCE.md names no model of a round: {md}")
        });
        assert!(
            s.contains(
                "| Process | Round | Started | Model when it started | Switches during the round |"
            ),
            "{s}"
        );
        assert!(
            s.contains(&format!(
                "| 1 | 1 | 2026-12-07T04:27:49Z | {OPUS_US} | to {SONNET} at 2026-12-07T05:48:09Z |"
            )),
            "{s}"
        );
        assert!(
            s.contains(&format!(
                "| 1 | 2 | 2026-12-07T07:38:25Z | {SONNET} | none |"
            )),
            "{s}"
        );
        assert!(
            s.contains(&format!(
                "| 1 | 3 | 2026-12-07T09:40:10Z | {SONNET} | none |"
            )),
            "{s}"
        );
        // The rounds table keeps its columns, and both sections stand before what the harness did.
        let rounds = section(&md, ROUNDS).unwrap();
        assert!(
            rounds.contains(
                "| Process | Round | Started | Ended | Ended as | Model calls | Files changed |"
            ),
            "{rounds}"
        );
        assert!(md.find(ROUNDS).unwrap() < md.find(ROUND_MODELS).unwrap());
        assert!(md.find(ROUND_MODELS).unwrap() < md.find("## What the harness did").unwrap());
    }
}

#[tokio::test]
async fn i1196_a_summary_without_tries_or_rounds_has_neither_section() {
    let w = world();
    for md in both(&w, record(serde_json::json!({}))).await {
        assert!(section(&md, TRIES).is_none(), "{md}");
        assert!(section(&md, ROUND_MODELS).is_none(), "{md}");
    }
}
