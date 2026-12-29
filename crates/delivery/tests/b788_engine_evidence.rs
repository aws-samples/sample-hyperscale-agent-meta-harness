//! EVIDENCE.md names the engine that ran. A Cline run writes the file it always wrote; an OpenCode run has the same file with `OpenCode` where it says who
//! reported, left, stopped and worked, and the heading of the last message reads `## OpenCode's last message`. The client reads either heading.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use delivery::packager::{
    PackageRequest, PlanFacts, RecordFacts, ZipKind, render_evidence, render_evidence_lockfiles,
};
use harness_protocol::common::Engine;
use harness_protocol::direct::{
    DirectEvidence, DirectOutcome, DirectReview, DirectRuleRef, HeadSource, REVIEW_SKIP_BLOCKED,
    banned_claim_word,
};

const RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6B7";
const HEAD: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn evidence(engine: Engine, message: Option<&str>) -> DirectEvidence {
    DirectEvidence {
        refused_storage_writes: 0,
        message_before_review: None,
        copies: None,
        backend_version: None,
        outcome: DirectOutcome::ReportedDone,
        label: DirectOutcome::ReportedDone.label_for_engine(engine, None),
        detail: None,
        stop_reason: Some("end_turn".into()),
        cline_message: message.map(str::to_string),
        model_id: "us.anthropic.claude-opus-5-5".into(),
        engine_version: Some("9.9.9".into()),
        rules: vec![DirectRuleRef {
            name: "00-my-rules.md".into(),
            sha256: "ab".repeat(32),
            bytes: Some(22),
        }],
        usage: None,
        wall_s: Some(60),
        head_source: HeadSource::Final,
        final_model_id: None,
        model_switches: 0,
        test_report: None,
        review: None,
        flow: None,
        engine: (engine != Engine::CLINE).then_some(engine),
        delivery_note: None,
        placed_attachments: Vec::new(),
    }
}

fn md(d: DirectEvidence) -> String {
    render_evidence(&request(d))
}

fn request(d: DirectEvidence) -> PackageRequest {
    PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: "hamh-e2e-python-calc".into(),
        base_sha: None,
        judged_base_sha: None,
        head_sha: HEAD.into(),
        objective: "Add pct(a, b).".into(),
        target: Default::default(),
        workflow_files: false,
        pr_url: None,
        direct: d,
    }
}

#[test]
fn b788_the_evidence_of_an_opencode_run_differs_from_a_cline_run_only_in_the_name() {
    let cline = md(evidence(Engine::CLINE, Some("Added pct.")));
    let open = md(evidence(Engine::OPENCODE, Some("Added pct.")));
    assert_ne!(cline, open);
    assert_eq!(open.replace("OpenCode", "Cline"), cline);
    assert!(!open.contains("Cline"), "{open}");
}

#[test]
fn b788_the_rows_and_the_heading_of_an_opencode_run_name_opencode() {
    let open = md(evidence(Engine::OPENCODE, Some("Added pct.")));
    assert!(
        open.contains("| Outcome | OpenCode reported done |"),
        "{open}"
    );
    assert!(
        open.contains("| OpenCode stop reason | `end_turn` |"),
        "{open}"
    );
    assert!(open.contains("| OpenCode version | 9.9.9 |"), "{open}");
    assert!(open.contains("\n## OpenCode's last message\n"), "{open}");
    assert!(
        open.contains("The harness hosted the session, scanned the commits"),
        "{open}"
    );
    // The clause about the end commit, from the zip's record (issue 1112), names the engine too.
    let d = evidence(Engine::OPENCODE, Some("Added pct."));
    let facts = RecordFacts {
        summary: true,
        committed_by_harness: Some(true),
        goal_rounds: None,
        not_delivered: Vec::new(),
        ..Default::default()
    };
    let read = render_evidence_lockfiles(
        &request(d),
        None,
        None,
        &PlanFacts::default(),
        Some(&facts),
        ZipKind::Source,
        None,
        None,
        false,
        false,
        None,
        None,
    );
    assert!(
        read.contains("committed what OpenCode left in the tree"),
        "{read}"
    );
}

#[test]
fn b788_a_cline_run_keeps_the_cline_heading_and_the_cline_rows() {
    let cline = md(evidence(Engine::CLINE, Some("Added pct.")));
    assert!(cline.contains("\n## Cline's last message\n"), "{cline}");
    assert!(
        cline.contains("| Cline stop reason | `end_turn` |"),
        "{cline}"
    );
    assert!(cline.contains("| Cline version | 9.9.9 |"), "{cline}");
    // An old evidence file has no engine member and renders as Cline.
    let mut d = evidence(Engine::CLINE, Some("Added pct."));
    d.engine = None;
    assert_eq!(md(d), cline);
}

#[test]
fn b788_a_run_with_no_message_says_which_engine_left_none() {
    let open = md(evidence(Engine::OPENCODE, None));
    assert!(open.contains("OpenCode left no final message."), "{open}");
    let cline = md(evidence(Engine::CLINE, None));
    assert!(cline.contains("Cline left no final message."), "{cline}");
}

#[test]
fn b788_the_review_sentence_names_the_engine_and_claims_nothing() {
    let mut d = evidence(Engine::OPENCODE, Some("m"));
    d.review = Some(DirectReview::skipped(REVIEW_SKIP_BLOCKED));
    let open = md(d);
    assert!(
        open.contains("The harness did not ask OpenCode to review its delivery: OpenCode ended its message with a BLOCKED line."),
        "{open}"
    );
    assert!(!open.contains("Cline"), "{open}");
    assert_eq!(banned_claim_word(&open), None, "{open}");
    // The protocol's one sentence for Cline is what it was.
    assert_eq!(
        DirectReview::skipped(REVIEW_SKIP_BLOCKED).sentence(),
        DirectReview::skipped(REVIEW_SKIP_BLOCKED).sentence_for("Cline")
    );
}

#[test]
fn b788_the_evidence_of_a_cline_run_has_no_engine_member() {
    let v = serde_json::to_value(evidence(Engine::CLINE, Some("m"))).unwrap();
    assert!(v.get("engine").is_none());
    let v = serde_json::to_value(evidence(Engine::OPENCODE, Some("m"))).unwrap();
    assert_eq!(v["engine"], "opencode");
}

/// The heading of the message before the review round names the engine that ran.
#[test]
fn i1083_the_heading_of_the_message_before_the_round_names_the_engine() {
    let mut d = evidence(Engine::OPENCODE, Some("Added pct."));
    d.message_before_review = Some("| A1 | pytest -q | 0 |".into());
    let open = md(d);
    assert!(
        open.contains("\n## OpenCode's message before the review round\n"),
        "{open}"
    );
    assert!(
        !open.contains("Cline's message before the review round"),
        "{open}"
    );
}

/// The review round's sentence about the delivered head describes the session's final head: EVIDENCE.md of a delivered snapshot leaves it
/// out, as the pull request's line does, and EVIDENCE.md of the final head keeps it.
#[test]
fn i1102_the_evidence_of_a_snapshot_head_has_no_sentence_about_the_delivered_head() {
    let review: harness_protocol::direct::DirectReview =
        serde_json::from_value(serde_json::json!({
            "status": "ran",
            "commitBefore": "a1b2c3d4e5f6a7b8c9d0a1b2c3d4e5f6a7b8c9d0",
            "commitAfter": "b2c3d4e5f6a7b8c9d0e1b2c3d4e5f6a7b8c9d0e1",
            "changedFiles": true,
            "result": "completed",
            "deliveredChangedPathCount": 1,
            "deliveredChangedPaths": ["src/app.py"],
        }))
        .unwrap();
    let mut d = evidence(Engine::CLINE, Some("Added pct."));
    d.review = Some(review);
    let final_head = md(d.clone());
    assert!(
        final_head.contains("The delivered head differs from a1b2c3d4e5f6"),
        "{final_head}"
    );
    d.head_source = HeadSource::Snapshot;
    let snapshot = md(d);
    assert!(snapshot.contains("## Review round"), "{snapshot}");
    assert!(
        !snapshot.contains("The delivered head differs from"),
        "{snapshot}"
    );
}
