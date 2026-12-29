//! Issue 1489: EVIDENCE.md of a run whose review round stopped before it finished. The round ended with no text after its last tool call and
//! changed no file, so the summary keeps the work turn's report as the last message and no message before the round; the round's notes, which
//! name the candidates it left unchecked (9 to 11), come from the run's stored conversation as an earlier message. "Cline's last message"
//! quotes the report with its NOT DONE item, the earlier messages quote the notes, and "Review round" says the round did not end with a final
//! message. The packager's code does not change; this pins what it renders from the new sentence.
#![allow(clippy::unwrap_used)]

use delivery::packager::{PackageRequest, PlanFacts, render_evidence_for};
use harness_protocol::direct::{
    DirectEvidence, DirectOutcome, DirectReview, HeadSource, REVIEW_FAILED, REVIEW_RAN,
};

const RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6B7";
const HEAD: &str = "cccccccccccccccccccccccccccccccccccccccc";
const REPORT: &str = "Goal marked complete; all nine checks were run again.\n\n\
| # | Check | Result |\n| --- | --- | --- |\n| 1 | pytest -q | PASS |\n\n\
NOT DONE: the release upload - it needs the package index account; a maintainer must publish it.";
const NOTES: &str = "Next I'll look for defects. Candidates I'm suspicious of:\n\
9. the README wording,\n10. the count pin,\n11. the doc line.\nLet me check whether the README wording over";

fn evidence() -> DirectEvidence {
    DirectEvidence {
        refused_storage_writes: 0,
        message_before_review: None,
        copies: None,
        backend_version: None,
        outcome: DirectOutcome::ReportedDone,
        label: DirectOutcome::ReportedDone.label().into(),
        detail: None,
        stop_reason: Some("end_turn".into()),
        cline_message: Some(REPORT.into()),
        model_id: "us.anthropic.claude-opus-5-5".into(),
        engine_version: None,
        rules: Vec::new(),
        usage: None,
        wall_s: Some(3731),
        head_source: HeadSource::Final,
        final_model_id: None,
        model_switches: 0,
        test_report: None,
        review: Some(DirectReview {
            status: REVIEW_RAN.into(),
            reason: None,
            commit_before: Some(HEAD.into()),
            commit_after: Some(HEAD.into()),
            changed_files: Some(false),
            seconds: Some(96),
            input_tokens: None,
            output_tokens: Some(8792),
            cache_read_input_tokens: None,
            cache_write_input_tokens: None,
            result: Some(REVIEW_FAILED.into()),
            delivered_changed_path_count: None,
            delivered_changed_paths: None,
        }),
        flow: None,
        engine: None,
        delivery_note: None,
        placed_attachments: Vec::new(),
    }
}

#[test]
fn i1489_evidence_quotes_the_report_the_notes_and_the_sentence_of_the_unfinished_round() {
    let record = serde_json::json!({
        "runId": RUN,
        "earlierMessages": {"messages": [NOTES], "cut": 0, "read": "whole"},
    });
    let plan = PlanFacts::from_record(record.to_string().as_bytes(), RUN);
    let md = render_evidence_for(
        &PackageRequest {
            with_report: false,
            run_id: RUN.into(),
            repo: "hamh-e2e-python-calc-20260925".into(),
            base_sha: None,
            judged_base_sha: None,
            head_sha: HEAD.into(),
            objective: "Fix issue 1489".into(),
            target: Default::default(),
            workflow_files: false,
            pr_url: None,
            direct: evidence(),
        },
        None,
        None,
        &plan,
    );
    let find = |s: &str| md.find(s).unwrap_or_else(|| panic!("{s:?} in {md}"));
    let last = find("## Cline's last message\n\n> Goal marked complete");
    let not_done = find("> NOT DONE: the release upload");
    let earlier = find("## Cline's earlier messages");
    let notes = find("> Next I'll look for defects. Candidates I'm suspicious of:");
    let eleven = find("> 11. the doc line.");
    let review = find("## Review round");
    let sentence = find(
        "The round did not end with a final message from Cline, so the outcome of the run is the one the turn before it had, and the run's last message is Cline's message from before the round; Cline's words in the round are kept in the run's conversation.",
    );
    assert!(last < not_done && not_done < earlier, "{md}");
    assert!(earlier < notes && notes < eleven, "{md}");
    assert!(review < sentence, "{md}");
    assert!(!md.contains("message before the review round"), "{md}");
    assert!(md.contains("| Outcome | Cline reported done |"), "{md}");
    let section = &md[review..];
    let section = section.split("\n## ").next().unwrap();
    assert_eq!(
        harness_protocol::direct::banned_claim_word(section),
        None,
        "{section}"
    );
}
