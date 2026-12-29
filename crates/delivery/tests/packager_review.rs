//! `packager` and the review round: EVIDENCE.md carries one section and one sentence about the round when
//! `PackageRequest.direct.review` is set, and renders exactly as before when it is not. The sentence is the protocol's own
//! (`DirectReview::sentence`), so the zip, the card and the summary say the same words, and no text says the harness checked, tested, gated
//! or evaluated the work.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use delivery::packager::{PackageRequest, render_evidence};
use harness_protocol::direct::{
    DirectEvidence, DirectOutcome, DirectReview, DirectRuleRef, HeadSource, REVIEW_COMPLETED,
    REVIEW_FAILED, REVIEW_RAN, REVIEW_SKIP_BLOCKED, banned_claim_word,
};

const RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6B7";
const HEAD: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn evidence(review: Option<DirectReview>) -> DirectEvidence {
    DirectEvidence {
        refused_storage_writes: 0,
        message_before_review: None,
        copies: None,
        backend_version: None,
        outcome: DirectOutcome::ReportedDone,
        label: DirectOutcome::ReportedDone.label().into(),
        detail: None,
        stop_reason: Some("end_turn".into()),
        cline_message: Some("Added pct(a, b).".into()),
        model_id: "us.anthropic.claude-opus-5-5".into(),
        engine_version: None,
        rules: vec![DirectRuleRef {
            name: "00-my-rules.md".into(),
            sha256: "ab".repeat(32),
            bytes: Some(22),
        }],
        usage: None,
        wall_s: Some(3731),
        head_source: HeadSource::Final,
        final_model_id: None,
        model_switches: 0,
        test_report: None,
        review,
        flow: None,
        engine: None,
        delivery_note: None,
        placed_attachments: Vec::new(),
    }
}

fn md(review: Option<DirectReview>) -> String {
    render_evidence(&PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: "hamh-e2e-python-calc-20260925".into(),
        base_sha: None,
        judged_base_sha: None,
        head_sha: HEAD.into(),
        objective: "Add percent_change(a, b)".into(),
        target: Default::default(),
        workflow_files: false,
        pr_url: None,
        direct: evidence(review),
    })
}

fn ran() -> DirectReview {
    DirectReview {
        status: REVIEW_RAN.into(),
        reason: None,
        commit_before: Some("a".repeat(40)),
        commit_after: Some("b".repeat(40)),
        changed_files: Some(true),
        seconds: Some(312),
        input_tokens: Some(4321),
        output_tokens: Some(876),
        cache_read_input_tokens: None,
        cache_write_input_tokens: None,
        result: Some(REVIEW_COMPLETED.into()),
        delivered_changed_path_count: None,
        delivered_changed_paths: None,
    }
}

#[test]
fn a_run_without_the_record_renders_exactly_as_before() {
    let text = md(None);
    assert!(!text.contains("Review round"), "{text}");
    assert!(!text.contains("review"), "{text}");
    assert!(
        text.contains("It ran no test and made no judgment on the work."),
        "{text}"
    );
}

#[test]
fn a_round_that_ran_adds_a_section_with_the_one_sentence() {
    let text = md(Some(ran()));
    assert!(text.contains("## Review round"), "{text}");
    assert!(text.contains(&ran().sentence()), "{text}");
    assert!(text.contains("312 s"), "{text}");
    assert!(
        text.contains("4321 input (not cached) and 876 output tokens"),
        "{text}"
    );
    // The section sits between Cline's message and what the harness did; the outcome row is untouched.
    let (a, b, c) = (
        text.find("## Cline's last message").unwrap(),
        text.find("## Review round").unwrap(),
        text.find("## What the harness did").unwrap(),
    );
    assert!(a < b && b < c, "{text}");
    assert!(text.contains("| Outcome | Cline reported done |"), "{text}");
}

#[test]
fn a_round_that_was_skipped_or_failed_says_so_in_one_sentence() {
    let skipped = md(Some(DirectReview::skipped(REVIEW_SKIP_BLOCKED)));
    assert!(
        skipped.contains(
            "The harness did not ask Cline to review its delivery: Cline ended its message with a BLOCKED line."
        ),
        "{skipped}"
    );
    let mut failed = ran();
    failed.result = Some(REVIEW_FAILED.into());
    // Issue 1378: a failed round on a tree it did not change puts the turn before back (`i1378_` below has the changed tree).
    failed.changed_files = Some(false);
    let text = md(Some(failed));
    assert!(
        text.contains("the outcome of the run is the one the turn before it had"),
        "{text}"
    );
    // The outcome row still names the turn before the round.
    assert!(text.contains("| Outcome | Cline reported done |"), "{text}");
}

#[test]
fn no_text_of_the_section_claims_a_check_of_the_work() {
    for r in [
        ran(),
        DirectReview::skipped(REVIEW_SKIP_BLOCKED),
        DirectReview::skipped("a_reason_of_a_later_build"),
    ] {
        let text = md(Some(r));
        let section = text
            .split("## Review round")
            .nth(1)
            .unwrap()
            .split("## What the harness did")
            .next()
            .unwrap();
        assert_eq!(banned_claim_word(section), None, "{section}");
        assert!(!section.contains('\r'), "{section}");
    }
}

// ---- the message before the review round (issue 1083) ----------------------------------------------------------------------------

fn md_with(before: Option<&str>) -> String {
    let mut direct = evidence(Some(ran()));
    direct.message_before_review = before.map(str::to_string);
    render_evidence(&PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: "hamh-e2e-python-calc-20260925".into(),
        base_sha: None,
        judged_base_sha: None,
        head_sha: HEAD.into(),
        objective: "Add percent_change(a, b)".into(),
        target: Default::default(),
        workflow_files: false,
        pr_url: None,
        direct,
    })
}

#[test]
fn i1083_the_message_before_the_round_has_its_own_section_before_the_last_message() {
    let text = md_with(Some("| A1 | pytest -q | 0 |\n| A2 | ruff check | 0 |"));
    let find = |s: &str| text.find(s).unwrap_or_else(|| panic!("{s:?} in {text}"));
    let (a, a2, b, c) = (
        find("## Cline's message before the review round\n\n> | A1 | pytest -q | 0 |\n"),
        find("> | A2 | ruff check | 0 |"),
        find("## Cline's last message\n\n> Added pct(a, b)."),
        find("## Review round"),
    );
    assert!(a < a2 && a2 < b && b < c, "{text}");
}

// ---- a failed round that changed files (issue 1378) ------------------------------------------------------------------------------

/// The summary of a run whose review round changed files and ended without a message: the outcome is the round's own end, the work turn's
/// report is the message before the round, and there is no last message. EVIDENCE.md shows the label, both message sections and the round's
/// sentence, which says the outcome is the round's own end and that the message before the round does not describe the delivered head.
#[test]
fn i1378_evidence_of_a_failed_round_that_changed_files_shows_its_own_end_and_the_older_report() {
    let mut failed = ran();
    failed.result = Some(REVIEW_FAILED.into());
    let mut direct = evidence(Some(failed.clone()));
    direct.outcome = DirectOutcome::StoppedNoMessage;
    direct.label = DirectOutcome::StoppedNoMessage.label().into();
    direct.cline_message = None;
    direct.message_before_review = Some("Yes, the goal is complete.".into());
    let text = render_evidence(&PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: "hamh-e2e-python-calc-20260925".into(),
        base_sha: None,
        judged_base_sha: None,
        head_sha: HEAD.into(),
        objective: "Add percent_change(a, b)".into(),
        target: Default::default(),
        workflow_files: false,
        pr_url: None,
        direct,
    });
    let find = |s: &str| text.find(s).unwrap_or_else(|| panic!("{s:?} in {text}"));
    find("| Outcome | Cline stopped: it ended its turn without a message |");
    let (a, b, c, d) = (
        find("## Cline's message before the review round\n\n> Yes, the goal is complete.\n"),
        find("## Cline's last message\n\nCline left no final message.\n"),
        find("## Review round"),
        find(
            "The round did not end with a final message from Cline, so the outcome of the run is the round's own end. Cline's message before the round does not describe the delivered head.",
        ),
    );
    assert!(a < b && b < c && c < d, "{text}");
    assert!(text.contains(&failed.sentence()), "{text}");
    assert!(!text.contains("the one the turn before it had"), "{text}");
    assert!(
        !text.contains("| Outcome | Cline reported done |"),
        "{text}"
    );
}

#[test]
fn i1083_without_it_the_evidence_is_what_it_was() {
    let before = md(Some(ran()));
    assert_eq!(md_with(None), before);
    assert_eq!(md_with(Some("  \n")), before);
    assert!(!before.contains("before the review round"), "{before}");
}
