//! The words and the limits of the pull request and the package request (review of the run machine, S5: the
//! mutants `description_sentence`, `desc_cut`, `objective_uncut` and `wall_time_units` survived).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::common::Engine;
use harness_protocol::direct::{
    DirectAttempt, DirectAttemptKind, DirectAttemptResult, DirectOutcome, DirectSwitch,
    DirectSwitchKind,
};
use run_session::ops::{Op, handle};
use run_session::text::{self, PrFacts};
use serde_json::{Value, json};
use support::fakes::*;

fn facts<'a>(message: Option<&'a str>, wall_s: Option<u64>) -> PrFacts<'a> {
    PrFacts {
        run_id: RUN,
        engine: Engine::CLINE,
        outcome: DirectOutcome::ReportedDone,
        model_id: MODEL,
        wall_s,
        sessions: None,
        last_session_s: None,
        message,
        message_before_review: None,
        detail: None,
        from_snapshot: false,
        read_back: false,
        snapshot_at: None,
        continues: None,
        starter: None,
        records_commit: None,
        started_from: None,
        review: None,
        switched: None,
        committed_by_harness: false,
    }
}

#[test]
fn the_wall_time_names_every_unit_it_shows() {
    assert_eq!(text::wall_time(5), "5s");
    assert_eq!(text::wall_time(59), "59s");
    assert_eq!(text::wall_time(60), "1m 0s");
    assert_eq!(text::wall_time(131), "2m 11s");
    assert_eq!(text::wall_time(3_599), "59m 59s");
    assert_eq!(text::wall_time(3_600), "1h 0m 0s");
    assert_eq!(text::wall_time(3_731), "1h 2m 11s");
    assert_eq!(text::wall_time(90_061), "25h 1m 1s");
}

#[test]
fn the_description_is_the_label_the_facts_the_message_and_the_one_sentence_about_checking() {
    let d = text::description(&facts(Some("Added pct.\nTwo tests."), Some(3_731)));
    assert_eq!(
        d,
        "Cline reported done\nRun 01M4X3Q7R9S0V1W2X3Y4Z5A6B7. Model us.anthropic.claude-opus-5-5. Wall time 1h 2m 11s.\n\n\
         Cline's last message:\n> Added pct.\n> Two tests.\n\n\
         Nothing in this pull request was checked by the harness. The zip carries what Cline reported (EVIDENCE.md)."
    );
    // no wall time, no message
    let d = text::description(&facts(None, None));
    assert_eq!(
        d,
        "Cline reported done\nRun 01M4X3Q7R9S0V1W2X3Y4Z5A6B7. Model us.anthropic.claude-opus-5-5.\n\n\
         Cline left no final message.\n\n\
         Nothing in this pull request was checked by the harness. The zip carries what Cline reported (EVIDENCE.md)."
    );
    let d = text::description(&facts(Some("   \n"), None));
    assert!(d.contains("Cline left no final message."), "{d}");
}

#[test]
fn a_message_of_exactly_six_thousand_characters_goes_whole_into_the_description() {
    let m = "a".repeat(6_000);
    let d = text::description(&facts(Some(&m), None));
    assert!(d.contains(&format!("> {m}")), "the whole message is quoted");
    assert!(!d.contains("cut here"), "{}", &d[d.len() - 300..]);
    assert!(text::comments(Some(&m)).is_empty());
    // one more character cuts it at 6,000 and moves the whole message to a comment
    let m = "a".repeat(6_001);
    let d = text::description(&facts(Some(&m), None));
    assert!(d.contains(&format!("> {}\n> … (cut here", "a".repeat(6_000))));
    assert!(!d.contains(&"a".repeat(6_001)));
    let c = text::comments(Some(&m));
    assert_eq!(c.len(), 1);
    assert!(c[0].contains(&"a".repeat(6_001)));
}

#[test]
fn the_title_and_the_comment_keep_their_limits_to_the_character() {
    assert_eq!(
        text::title(&"x".repeat(120)),
        format!("ham: {}", "x".repeat(120))
    );
    assert_eq!(
        text::title(&"x".repeat(121)),
        format!("ham: {}…", "x".repeat(120))
    );
    assert_eq!(text::title("  \n\t "), "ham: direct run");
    let long = format!("{}\n", "word ".repeat(3_000));
    let c = text::comments(Some(&long));
    assert_eq!(c[0].chars().count(), 10_240);
}

#[tokio::test]
async fn the_objective_of_the_package_is_the_prompt_cut_at_eight_thousand_characters() {
    for (len, want) in [
        (7_999usize, 7_999usize),
        (8_000, 8_000),
        (8_001, 8_000),
        (20_000, 8_000),
    ] {
        let mem = Mem::default();
        mem.seed(repo_target(), &"p".repeat(len), MODEL);
        mem.put_bundle();
        mem.put_summary(&summary(DirectOutcome::ReportedDone, Some("m"), true));
        let op: Op = serde_json::from_value(
            json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
            "session": {"turn": turn_output(true), "failure": {}}}),
        )
        .unwrap();
        let p: Value = handle(&mem.deps(), &op).await.unwrap();
        assert_eq!(
            p["package"]["objective"].as_str().unwrap().chars().count(),
            want,
            "prompt of {len} characters"
        );
    }
}

#[tokio::test]
async fn the_pull_request_description_carries_the_wall_time_of_the_run() {
    let mem = Mem::default();
    mem.seed(repo_target(), "p", MODEL);
    mem.put_bundle();
    mem.put_summary(&summary(DirectOutcome::ReportedDone, Some("m"), true));
    let op: Op = serde_json::from_value(
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .unwrap();
    let p: Value = handle(&mem.deps(), &op).await.unwrap();
    let d = p["pushPr"]["description"].as_str().unwrap();
    assert!(d.contains("Wall time 1h 2m 11s."), "{d}");
}

#[test]
fn the_description_of_a_stop_by_the_harness_says_so_in_its_label_line() {
    let mut f = facts(Some("Still working."), Some(60));
    f.outcome = DirectOutcome::StoppedOther;
    f.detail = Some(
        "The harness ended the run: 3 rounds in a row changed no file. Its words: \"BLOCKED: x\"",
    );
    let d = text::description(&f);
    assert_eq!(
        d.lines().next(),
        Some("Cline stopped: the harness ended the run (3 rounds in a row changed no file)")
    );
    assert!(!d.contains("unknown stop reason"), "{d}");
    // another detail keeps the frozen label
    f.detail = Some("silence 900 s");
    assert_eq!(
        text::description(&f).lines().next(),
        Some(DirectOutcome::StoppedOther.label())
    );
}

// ---- a follow-up run ------------------------------------------------------------------------------------------

const OLD_RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6B8";
const OLD_PR: &str = "https://us-east-1.console.aws.amazon.com/codesuite/codecommit/repositories/hamh-e2e-python-calc/pull-requests/7/details";

#[test]
fn a_follow_up_description_names_the_run_it_continues_and_its_pull_request() {
    let mut f = facts(Some("Added pct."), Some(5));
    f.continues = Some(text::Continues {
        run_id: OLD_RUN,
        pull_request_url: Some(OLD_PR),
    });
    let d = text::description(&f);
    assert!(
        d.contains(&format!(
            "Follow-up of run {OLD_RUN}; it continues the pull request {OLD_PR}."
        )),
        "{d}"
    );
    // The sentence sits between the run line and Cline's message; the rest of the description is what it was.
    let plain = text::description(&facts(Some("Added pct."), Some(5)));
    assert_eq!(
        d.replace(
            &format!("Follow-up of run {OLD_RUN}; it continues the pull request {OLD_PR}.\n\n"),
            ""
        ),
        plain
    );
    assert!(!d.to_lowercase().contains("verified") && !d.to_lowercase().contains("tested"));
    assert!(d.chars().count() <= text::PR_DESCRIPTION_MAX_CHARS);
}

#[test]
fn a_follow_up_of_a_run_that_opened_no_pull_request_says_so() {
    let mut f = facts(None, None);
    f.continues = Some(text::Continues {
        run_id: OLD_RUN,
        pull_request_url: None,
    });
    let d = text::description(&f);
    assert!(
        d.contains(&format!(
            "Follow-up of run {OLD_RUN}; that run opened no pull request."
        )),
        "{d}"
    );
}

#[test]
fn a_description_at_its_longest_still_fits_with_the_follow_up_sentence() {
    let long = "x".repeat(20_000);
    let mut f = facts(Some(&long), Some(5));
    f.continues = Some(text::Continues {
        run_id: OLD_RUN,
        pull_request_url: Some(OLD_PR),
    });
    let d = text::description(&f);
    assert!(
        d.chars().count() <= text::PR_DESCRIPTION_MAX_CHARS,
        "{}",
        d.chars().count()
    );
    assert!(
        d.contains("Follow-up of run"),
        "the sentence is not the part that is cut"
    );
}

// ---- the message before the review round (issue 1083) ----------------------------------------------------------------------------

fn facts_both<'a>(before: &'a str, last: Option<&'a str>) -> PrFacts<'a> {
    let mut f = facts(last, Some(2_324));
    f.message_before_review = Some(before);
    f
}

#[test]
fn i1083_the_description_quotes_the_message_before_the_round_first_then_the_last_message() {
    let d = text::description(&facts_both(
        "| A1 | pytest -q | 0 |",
        Some("I fixed one defect."),
    ));
    let first = d
        .find("Cline's message before the review round:\n> | A1 | pytest -q | 0 |\n\n")
        .unwrap_or_else(|| panic!("{d}"));
    let second = d
        .find("Cline's last message:\n> I fixed one defect.\n\n")
        .unwrap_or_else(|| panic!("{d}"));
    assert!(first < second, "{d}");
}

#[test]
fn i1083_a_run_without_it_keeps_the_description_it_had() {
    let one = facts(Some("Added pct."), Some(5));
    let mut blank = facts(Some("Added pct."), Some(5));
    blank.message_before_review = Some("  \n ");
    assert_eq!(text::description(&blank), text::description(&one));
    assert!(!text::description(&one).contains("before the review round"));
}

#[test]
fn i1083_two_long_messages_share_the_room_of_one_and_each_goes_whole_into_its_comment() {
    let before = "\u{2460}".repeat(9_000);
    let last = "\u{2461}".repeat(9_000);
    let d = text::description(&facts_both(&before, Some(&last)));
    assert!(
        d.chars().count() <= text::PR_DESCRIPTION_MAX_CHARS,
        "{}",
        d.chars().count()
    );
    assert_eq!(
        d.matches('\u{2460}').count(),
        text::DESCRIPTION_MESSAGE_CHARS / 2
    );
    assert_eq!(
        d.matches('\u{2461}').count(),
        text::DESCRIPTION_MESSAGE_CHARS / 2
    );
    assert_eq!(
        d.matches("(cut here; the whole message is in a comment below and in EVIDENCE.md)")
            .count(),
        2,
        "{d}"
    );
    let c = text::comments_for_run(Engine::CLINE, Some(&before), Some(&last), None);
    assert_eq!(c.len(), 2, "{c:?}");
    assert!(c[0].starts_with("Cline's message before the review round, whole:\n> "));
    assert_eq!(c[0].matches('\u{2460}').count(), 9_000);
    assert!(c[1].starts_with("Cline's last message, whole:\n> "));
    assert_eq!(c[1].matches('\u{2461}').count(), 9_000);
}

#[test]
fn i1083_a_short_last_message_leaves_the_rest_of_the_room_to_the_message_before() {
    let before = "\u{2460}".repeat(7_000);
    let last = "I fixed one defect.";
    let d = text::description(&facts_both(&before, Some(last)));
    assert_eq!(
        d.matches('\u{2460}').count(),
        text::DESCRIPTION_MESSAGE_CHARS - last.chars().count()
    );
    assert!(
        d.contains("Cline's last message:\n> I fixed one defect."),
        "{d}"
    );
    let c = text::comments_for_run(Engine::CLINE, Some(&before), Some(last), None);
    assert_eq!(c.len(), 1, "{c:?}");
    assert!(c[0].starts_with("Cline's message before the review round, whole:\n"));
}

#[test]
fn i1083_the_shorter_text_takes_what_it_needs_up_to_half_and_the_longer_the_rest() {
    assert_eq!(text::share_room(100, 9_000, 6_000), (100, 5_900));
    assert_eq!(text::share_room(9_000, 100, 6_000), (5_900, 100));
    assert_eq!(text::share_room(9_000, 9_000, 6_000), (3_000, 3_000));
    assert_eq!(text::share_room(0, 9_000, 6_000), (0, 6_000));
    assert_eq!(text::share_room(9_000, 0, 6_000), (6_000, 0));
}

#[tokio::test]
async fn i1083_the_pull_request_of_a_run_with_a_review_round_quotes_both_messages() {
    let mem = Mem::default();
    mem.seed(repo_target(), "p", MODEL);
    mem.put_bundle();
    let mut s = summary(
        DirectOutcome::ReportedDone,
        Some("I fixed one defect."),
        true,
    );
    s.message_before_review = Some("| A1 | pytest -q | 0 |".into());
    mem.put_summary(&s);
    let op: Op = serde_json::from_value(
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .unwrap();
    let p: Value = handle(&mem.deps(), &op).await.unwrap();
    let d = p["pushPr"]["description"].as_str().unwrap();
    assert!(
        d.contains("Cline's message before the review round:\n> | A1 | pytest -q | 0 |"),
        "{d}"
    );
    assert!(
        d.contains("Cline's last message:\n> I fixed one defect."),
        "{d}"
    );
    assert_eq!(
        p["package"]["direct"]["messageBeforeReview"],
        "| A1 | pytest -q | 0 |"
    );
}

#[tokio::test]
async fn i1083_a_long_message_before_the_round_goes_whole_into_the_first_comment() {
    let mem = Mem::default();
    mem.seed(repo_target(), "p", MODEL);
    mem.put_bundle();
    let before = "\u{2460}".repeat(7_000);
    let mut s = summary(
        DirectOutcome::ReportedDone,
        Some("I fixed one defect."),
        true,
    );
    s.message_before_review = Some(before.clone());
    mem.put_summary(&s);
    let op: Op = serde_json::from_value(
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .unwrap();
    let p: Value = handle(&mem.deps(), &op).await.unwrap();
    let first = p["pushPr"]["comments"][0].as_str().unwrap_or_default();
    assert!(
        first.starts_with("Cline's message before the review round, whole:\n> "),
        "{}",
        p["pushPr"]["comments"]
    );
    assert_eq!(first.matches('\u{2460}').count(), 7_000);
}

#[test]
fn i1083_a_blank_message_before_the_round_leaves_the_comments_as_they_were() {
    let long = "x".repeat(7_000);
    assert_eq!(
        text::comments_for_run(Engine::CLINE, Some("  \n"), Some(&long), Some("3 passed.")),
        text::comments_for(Engine::CLINE, Some(&long), Some("3 passed."))
    );
    assert_eq!(
        text::comments_for_run(Engine::CLINE, None, Some(&long), None),
        text::comments_for(Engine::CLINE, Some(&long), None)
    );
}

// Issue 1102 of the tracker: the header line about the review round.

fn changed_round(count: u32, paths: Vec<String>) -> harness_protocol::direct::DirectReview {
    serde_json::from_value(json!({
        "status": "ran",
        "commitBefore": "a1b2c3d4e5f6a7b8c9d0a1b2c3d4e5f6a7b8c9d0",
        "commitAfter": "b2c3d4e5f6a7b8c9d0e1b2c3d4e5f6a7b8c9d0e1",
        "changedFiles": true,
        "result": "completed",
        "deliveredChangedPathCount": count,
        "deliveredChangedPaths": paths,
    }))
    .unwrap()
}

#[test]
fn i1102_the_review_line_names_the_engine_and_never_shows_for_a_snapshot() {
    let r = changed_round(1, vec!["src/app.py".to_string()]);
    let mut f = facts(Some("m"), Some(61));
    f.review = Some(&r);
    assert_eq!(
        text::review_line(&f).as_deref(),
        Some(
            "After Cline's work turn, the review round changed files. The delivered head differs from a1b2c3d4e5f6, the head when the round began, in 1 path outside .ham/: src/app.py."
        )
    );
    f.engine = Engine::new("opencode").unwrap();
    assert!(
        text::review_line(&f)
            .unwrap()
            .starts_with("After OpenCode's work turn")
    );
    f.from_snapshot = true;
    assert_eq!(text::review_line(&f), None);
    let skipped = harness_protocol::direct::DirectReview::skipped("off");
    let mut g = facts(Some("m"), None);
    g.review = Some(&skipped);
    assert_eq!(text::review_line(&g), None);
}

#[test]
fn i1102_a_long_review_line_leaves_the_closing_sentence_in_the_description() {
    // The longest line the record allows: twelve paths of 160 characters and a count beyond them, beside the longest message the description
    // quotes and a follow-up sentence.
    let paths: Vec<String> = (0..12)
        .map(|i| format!("src/{i:02}{}", "z".repeat(154)))
        .collect();
    assert!(paths.iter().all(|p| p.chars().count() == 160));
    let r = changed_round(500, paths);
    let message = "w".repeat(9_000);
    let mut f = facts(Some(&message), Some(3_731));
    f.review = Some(&r);
    f.continues = Some(text::Continues {
        run_id: RUN,
        pull_request_url: Some("https://example.com/pull/1"),
    });
    let d = text::description_with(&f, true);
    assert!(d.chars().count() <= text::PR_DESCRIPTION_MAX_CHARS);
    assert!(d.contains(", and 488 more."), "{d}");
    assert!(
        d.ends_with("a comment below gives the report's result."),
        "{d}"
    );
}

/// The heading of the message before the review round in the pull request description names the engine that ran.
#[test]
fn i1083_the_description_names_the_engine_in_the_heading_of_the_message_before_the_round() {
    let mut f = facts_both("| A1 | pytest -q | 0 |", Some("I fixed one defect."));
    f.engine = Engine::OPENCODE;
    let d = text::description(&f);
    assert!(
        d.contains("OpenCode's message before the review round:\n> | A1 | pytest -q | 0 |"),
        "{d}"
    );
    assert!(
        !d.contains("Cline's message before the review round"),
        "{d}"
    );
}

/// A message before the review round and no last message (a cancel during the round): the description quotes the message before the
/// round, then says that the engine left no final message.
#[test]
fn i1083_a_message_before_the_round_and_no_last_message() {
    let d = text::description(&facts_both("| A1 | pytest -q | 0 |", None));
    let first = d
        .find("Cline's message before the review round:\n> | A1 | pytest -q | 0 |")
        .unwrap_or_else(|| panic!("{d}"));
    let second = d
        .find("Cline left no final message.")
        .unwrap_or_else(|| panic!("{d}"));
    assert!(first < second, "{d}");
}

// ---- issue 1131: the pull request of a run that switched route or model ---------------------------------------------------------------

const I1131_OPUS_US: &str = "us.anthropic.claude-opus-5-5";
const I1131_OPUS_GLOBAL: &str = "global.anthropic.claude-opus-5-5";
const I1131_SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const I1131_TIMEOUT: &str = "engine error -32603: Internal error: The operation timed out.";

fn i1131_attempt(n: u32, model: &str, ok: bool) -> DirectAttempt {
    DirectAttempt {
        n,
        kind: if n == 1 {
            DirectAttemptKind::Prompt
        } else {
            DirectAttemptKind::Resume
        },
        started_at: "2026-12-01T06:53:49Z".into(),
        ended_at: "2026-12-01T07:04:51Z".into(),
        result: if ok {
            DirectAttemptResult::Ok
        } else {
            DirectAttemptResult::ProviderError
        },
        retry_class: (!ok).then(|| "transient".to_string()),
        detail: (!ok).then(|| I1131_TIMEOUT.to_string()),
        backoff_s: None,
        model_id: Some(model.to_string()),
    }
}

fn i1131_switch(
    n: u32,
    from: &str,
    to: &str,
    kind: DirectSwitchKind,
    detail: Option<&str>,
) -> DirectSwitch {
    DirectSwitch {
        n,
        at: "2026-12-01T07:41:32Z".into(),
        from: from.into(),
        to: to.into(),
        kind,
        class: "transient".into(),
        detail: detail.map(str::to_string),
    }
}

/// The run line names the chosen model as chosen and the model the run ended on; a paragraph says which attempts ran on which model and the
/// failure the last switch followed. No sentence says which model wrote the work.
#[test]
fn i1131_a_switched_run_names_the_chosen_model_the_model_it_ran_on_and_the_last_switch() {
    let models = [
        I1131_OPUS_US,
        I1131_OPUS_US,
        I1131_OPUS_US,
        I1131_OPUS_US,
        I1131_OPUS_GLOBAL,
        I1131_OPUS_GLOBAL,
        I1131_OPUS_US,
        I1131_SONNET,
        I1131_SONNET,
    ];
    let attempts: Vec<DirectAttempt> = (1..=9u32)
        .zip(models)
        .map(|(n, m)| i1131_attempt(n, m, n >= 8))
        .collect();
    let switches = vec![
        i1131_switch(
            1,
            I1131_OPUS_US,
            I1131_OPUS_GLOBAL,
            DirectSwitchKind::Route,
            Some(I1131_TIMEOUT),
        ),
        i1131_switch(
            2,
            I1131_OPUS_GLOBAL,
            I1131_OPUS_US,
            DirectSwitchKind::Return,
            Some(I1131_TIMEOUT),
        ),
        i1131_switch(
            3,
            I1131_OPUS_US,
            I1131_SONNET,
            DirectSwitchKind::Model,
            Some(I1131_TIMEOUT),
        ),
    ];
    let mut f = facts(Some("Done."), Some(10_202));
    f.switched = Some(text::Switched {
        final_model: I1131_SONNET,
        switches: &switches,
        attempts: &attempts,
    });
    assert_eq!(
        text::description(&f),
        "Cline reported done\nRun 01M4X3Q7R9S0V1W2X3Y4Z5A6B7. Chosen model us.anthropic.claude-opus-5-5. Ran on \
         global.anthropic.claude-sonnet-5-5 after 3 switches. Wall time 2h 50m 2s.\n\n\
         Attempts 1 to 7 ran on us.anthropic.claude-opus-5-5 and global.anthropic.claude-opus-5-5; attempts 8 to 9 ran on \
         global.anthropic.claude-sonnet-5-5. The last switch, from us.anthropic.claude-opus-5-5 to global.anthropic.claude-sonnet-5-5, \
         followed this failure: engine error -32603: Internal error: The operation timed out.\n\n\
         Cline's last message:\n> Done.\n\n\
         Nothing in this pull request was checked by the harness. The zip carries what Cline reported (EVIDENCE.md)."
    );
}

/// One switch and single attempts read in the singular; a switch with no detail names its class; attempts with no model id leave the last
/// switch alone; attempts all on the model the run ended on name that model only.
#[test]
fn i1131_singular_words_a_switch_without_detail_and_attempts_without_models() {
    let attempts = vec![
        i1131_attempt(1, I1131_OPUS_US, false),
        i1131_attempt(2, I1131_SONNET, true),
    ];
    let switches = vec![i1131_switch(
        1,
        I1131_OPUS_US,
        I1131_SONNET,
        DirectSwitchKind::Model,
        None,
    )];
    let mut f = facts(None, None);
    f.switched = Some(text::Switched {
        final_model: I1131_SONNET,
        switches: &switches,
        attempts: &attempts,
    });
    assert_eq!(
        text::description(&f),
        "Cline reported done\nRun 01M4X3Q7R9S0V1W2X3Y4Z5A6B7. Chosen model us.anthropic.claude-opus-5-5. Ran on \
         global.anthropic.claude-sonnet-5-5 after 1 switch.\n\n\
         Attempt 1 ran on us.anthropic.claude-opus-5-5; attempt 2 ran on global.anthropic.claude-sonnet-5-5. The last switch, from \
         us.anthropic.claude-opus-5-5 to global.anthropic.claude-sonnet-5-5, followed a transient failure.\n\n\
         Cline left no final message.\n\n\
         Nothing in this pull request was checked by the harness. The zip carries what Cline reported (EVIDENCE.md)."
    );
    let bare: Vec<DirectAttempt> = attempts
        .iter()
        .cloned()
        .map(|mut a| {
            a.model_id = None;
            a
        })
        .collect();
    f.switched = Some(text::Switched {
        final_model: I1131_SONNET,
        switches: &switches,
        attempts: &bare,
    });
    let d = text::description(&f);
    assert!(
        d.contains("after 1 switch.\n\nThe last switch, from us.anthropic.claude-opus-5-5 to"),
        "{d}"
    );
    let on_final = vec![
        i1131_attempt(1, I1131_SONNET, false),
        i1131_attempt(2, I1131_SONNET, true),
    ];
    f.switched = Some(text::Switched {
        final_model: I1131_SONNET,
        switches: &switches,
        attempts: &on_final,
    });
    let d = text::description(&f);
    assert!(
        d.contains(
            "\n\nAttempts 1 to 2 ran on global.anthropic.claude-sonnet-5-5. The last switch,"
        ),
        "{d}"
    );
}

/// A model the user picked, with a message (`requested`) or as the answer to a question (`user`), followed no failure.
#[test]
fn i1538_a_switch_the_user_asked_for_was_at_their_request() {
    for class in ["requested", "user"] {
        let mut switch = i1131_switch(
            1,
            I1131_OPUS_US,
            I1131_SONNET,
            DirectSwitchKind::Model,
            None,
        );
        switch.class = class.into();
        let p = text::switch_paragraph(&text::Switched {
            final_model: I1131_SONNET,
            switches: &[switch],
            attempts: &[],
        });
        assert_eq!(
            p,
            format!(
                "The last switch, from {I1131_OPUS_US} to {I1131_SONNET}, was at your request."
            )
        );
    }
}

/// The comment that holds the whole paragraph of a cut description names no failure either when the user picked the model.
#[test]
fn i1538_the_comment_of_a_cut_description_names_no_failure_for_a_picked_model() {
    let long = format!("us.vendor.{}", "m".repeat(9_000));
    let mut switch = i1131_switch(1, &long, I1131_SONNET, DirectSwitchKind::Model, None);
    switch.class = "requested".into();
    let switches = [switch];
    let message = "w".repeat(9_000);
    let mut f = facts(Some(&message), None);
    f.switched = Some(text::Switched {
        final_model: I1131_SONNET,
        switches: &switches,
        attempts: &[],
    });
    let c = text::switch_comment(&f, false).expect("TRIGGER PRESENT: the paragraph is cut");
    assert!(c.ends_with(", was at your request."), "{c}");
    assert!(!c.contains("failure"), "{c}");
}

/// The longest paragraph the record allows (96 attempts over nine models, 95 switches, a detail of the protocol's longest) beside the longest
/// review line, message and follow-up sentence: the paragraph gives up its end, and the closing sentence stays.
#[test]
fn i1131_the_longest_switch_paragraph_leaves_the_closing_sentence() {
    let models: Vec<String> = (0..9)
        .map(|i| format!("global.vendor.model-{i}-{}", "m".repeat(40)))
        .collect();
    let attempts: Vec<DirectAttempt> = (1..=96u32)
        .map(|n| i1131_attempt(n, &models[n as usize % 9], n == 96))
        .collect();
    let detail = "d".repeat(harness_protocol::direct::MAX_DIRECT_DETAIL_CHARS);
    let switches: Vec<DirectSwitch> = (1..=95u32)
        .map(|n| {
            i1131_switch(
                n,
                &models[n as usize % 9],
                &models[(n as usize + 1) % 9],
                DirectSwitchKind::Model,
                Some(&detail),
            )
        })
        .collect();
    let paths: Vec<String> = (0..12)
        .map(|i| format!("src/{i:02}{}", "z".repeat(154)))
        .collect();
    let r = changed_round(500, paths);
    let message = "w".repeat(9_000);
    let mut f = facts(Some(&message), Some(3_731));
    f.review = Some(&r);
    f.continues = Some(text::Continues {
        run_id: RUN,
        pull_request_url: Some("https://example.com/pull/1"),
    });
    f.switched = Some(text::Switched {
        final_model: &models[96 % 9],
        switches: &switches,
        attempts: &attempts,
    });
    let d = text::description_with(&f, true);
    assert!(d.chars().count() <= text::PR_DESCRIPTION_MAX_CHARS);
    assert!(
        d.ends_with("a comment below gives the report's result."),
        "{d}"
    );
    assert!(
        d.contains(". Chosen model us.anthropic.claude-opus-5-5. Ran on global.vendor.model-6-"),
        "{d}"
    );
    assert!(
        d.contains("Attempts 1 to 95 ran on global.vendor.model-1-"),
        "{d}"
    );
    assert!(
        d.contains("…\n\nAfter Cline's work turn"),
        "the paragraph is cut where its room ends: {d}"
    );
}

/// Issue 1131, the edge of the cut: the switch paragraph and the blank line after it take its length plus 2 characters. With exactly that
/// room the paragraph stays whole; with one character less it is cut and ends with `…`. Either way the description is as long as the limit
/// allows and its closing sentence stays whole. The message's length sets the room (every other part stays the same).
#[test]
fn i1131_the_switch_paragraph_at_its_exact_room_stays_whole_and_one_less_is_cut() {
    let models: Vec<String> = (0..30)
        .map(|i| format!("global.vendor.model-{i:02}-{}", "m".repeat(48)))
        .collect();
    let attempts: Vec<DirectAttempt> = (1..=60u32)
        .map(|n| i1131_attempt(n, &models[n as usize % 30], n == 60))
        .collect();
    let detail = "d".repeat(harness_protocol::direct::MAX_DIRECT_DETAIL_CHARS);
    let switches: Vec<DirectSwitch> = (1..=59u32)
        .map(|n| {
            i1131_switch(
                n,
                &models[n as usize % 30],
                &models[(n as usize + 1) % 30],
                DirectSwitchKind::Model,
                Some(&detail),
            )
        })
        .collect();
    let paths: Vec<String> = (0..12)
        .map(|i| format!("src/{i:02}{}", "z".repeat(154)))
        .collect();
    let r = changed_round(500, paths);
    let switched = text::Switched {
        final_model: &models[0],
        switches: &switches,
        attempts: &attempts,
    };
    let p = text::switch_paragraph(&switched);
    let p_len = p.chars().count();
    let at = |len: usize| {
        let message = "w".repeat(len);
        let mut f = facts(Some(&message), Some(3_731));
        f.review = Some(&r);
        f.switched = Some(switched);
        text::description_with(&f, true)
    };
    let short = at(1);
    let short_len = short.chars().count();
    assert!(short_len <= text::PR_DESCRIPTION_MAX_CHARS, "{short_len}");
    assert!(short.contains(&format!("{p}\n\n")), "{short}");
    let closing = short.rsplit("\n\n").next().unwrap().to_string();
    // A message one character longer makes the description one character longer, so these lengths leave the paragraph exactly
    // `p_len + 2` and `p_len + 1` characters of room.
    let exact = text::PR_DESCRIPTION_MAX_CHARS + 1 - short_len;
    let one_less = exact + 1;
    assert!(one_less <= text::DESCRIPTION_MESSAGE_CHARS, "{one_less}");
    let d = at(exact);
    assert_eq!(d.chars().count(), text::PR_DESCRIPTION_MAX_CHARS);
    assert!(d.contains(&format!("{p}\n\n")), "{d}");
    assert!(d.ends_with(&closing), "{d}");
    let d = at(one_less);
    assert_eq!(d.chars().count(), text::PR_DESCRIPTION_MAX_CHARS);
    assert!(!d.contains(&p), "{d}");
    let head: String = p.chars().take(p_len - 2).collect();
    assert!(d.contains(&format!("{head}…\n\n")), "{d}");
    assert!(d.ends_with(&closing), "{d}");
}

/// Issue 1131: the end of the switch paragraph reads as a sentence. A failure class that begins with a vowel takes `an` (the ladder
/// writes `unavailable` and `engine_stop`), and a detail with no full stop at its end gets one.
#[test]
fn i1131_the_last_switch_reads_an_unavailable_failure_and_ends_with_a_full_stop() {
    let attempts = vec![
        i1131_attempt(1, I1131_OPUS_US, false),
        i1131_attempt(2, I1131_SONNET, true),
    ];
    let paragraph = |class: &str, detail: Option<&str>| {
        let mut switch = i1131_switch(
            1,
            I1131_OPUS_US,
            I1131_SONNET,
            DirectSwitchKind::Model,
            detail,
        );
        switch.class = class.into();
        let switches = [switch];
        text::switch_paragraph(&text::Switched {
            final_model: I1131_SONNET,
            switches: &switches,
            attempts: &attempts,
        })
    };
    let cases = [
        ("unavailable", None, "followed an unavailable failure."),
        ("engine_stop", None, "followed an engine_stop failure."),
        ("transient", None, "followed a transient failure."),
        ("permanent", None, "followed a permanent failure."),
        (
            "transient",
            Some("engine error -32603: the route refused the request"),
            "followed this failure: engine error -32603: the route refused the request.",
        ),
        (
            "transient",
            Some(I1131_TIMEOUT),
            "followed this failure: engine error -32603: Internal error: The operation timed out.",
        ),
    ];
    for (class, detail, end) in cases {
        let p = paragraph(class, detail);
        assert!(p.ends_with(end), "{class} {detail:?}: {p}");
        assert!(!p.ends_with(".."), "{p}");
    }
}

// Issue 1081: a prompt that began with a Markdown heading gave the pull request the title "ham: # Issue 211 — Test order dependency".
#[test]
fn i1081_the_title_drops_the_heading_marks_of_the_prompt_s_first_line() {
    assert_eq!(
        text::title("# Issue 211 — Test order dependency\n\nThe tests fail in another order."),
        "ham: Issue 211 — Test order dependency"
    );
    assert_eq!(
        text::title("### Fix the parser ###\n"),
        "ham: Fix the parser"
    );
    assert_eq!(
        text::title("## Use `#` in a title #  "),
        "ham: Use `#` in a title"
    );
    assert_eq!(text::title("# Keep C#"), "ham: Keep C#");
    // A heading with no text is passed over like a blank line.
    assert_eq!(text::title("#\n\n## The real title"), "ham: The real title");
    assert_eq!(text::title("# \n##"), "ham: direct run");
    assert_eq!(text::title("## ##\nNext line"), "ham: Next line");
    // What is not a heading opener stays as written.
    assert_eq!(text::title("#hashtag first"), "ham: #hashtag first");
    assert_eq!(
        text::title("####### seven marks"),
        "ham: ####### seven marks"
    );
    assert_eq!(text::title("- a bullet"), "ham: - a bullet");
    assert_eq!(text::title("> a quote"), "ham: > a quote");
    // The cut counts the characters after the marks.
    assert_eq!(
        text::title(&format!("# {}", "x".repeat(121))),
        format!("ham: {}…", "x".repeat(120))
    );
}

// Issue 1321: the pull request header carries the review round's goal-check line (`DirectReview::goal_checks_sentence`), as EVIDENCE.md does:
// a paragraph of its own right after the review line, under exactly the conditions of that line. The review line itself stays as it was
// (the assertions of issues 1102 and 1137 above).

#[test]
fn i1321_the_goal_check_line_follows_the_review_line_in_the_description() {
    let r = changed_round(1, vec!["src/app.py".to_string()]);
    let goal = r.goal_checks_sentence().unwrap();
    assert_eq!(
        goal,
        "Goal checks that ran before the round ran on an earlier head: the delivered head differs, outside .ham/, from the head the round began at. A VERIFY table for the final commit, if the round gave one, is in the round's last message."
    );
    let mut f = facts(Some("m"), Some(61));
    f.review = Some(&r);
    let review = text::review_line(&f).unwrap();
    let d = text::description(&f);
    assert!(d.contains(&format!("\n\n{review}\n\n{goal}\n\n")), "{d}");
    assert_eq!(d.matches(&goal).count(), 1, "{d}");
    let lines: Vec<&str> = d.lines().collect();
    assert_eq!(lines[3], review, "{d}");
    assert_eq!(lines[4], "", "{d}");
    assert_eq!(lines[5], goal, "{d}");
    // With the harness's end commit the review line ends with its sentence, and the goal-check line still follows it.
    f.committed_by_harness = true;
    let d = text::description(&f);
    assert_eq!(d.lines().nth(5), Some(goal.as_str()), "{d}");
    // A failed round: the goal-check line ends after its first part, as in EVIDENCE.md.
    let mut failed = r.clone();
    failed.result = Some("failed".to_string());
    let failed_goal = failed.goal_checks_sentence().unwrap();
    assert!(!failed_goal.contains("VERIFY"));
    f.review = Some(&failed);
    let d = text::description(&f);
    assert_eq!(d.lines().nth(5), Some(failed_goal.as_str()), "{d}");
    // OpenCode's run carries the same line: it names no engine.
    f.review = Some(&r);
    f.engine = Engine::new("opencode").unwrap();
    let d = text::description(&f);
    assert_eq!(d.lines().nth(5), Some(goal.as_str()), "{d}");
}

#[test]
fn i1321_no_goal_check_line_for_a_snapshot_a_count_of_zero_or_a_round_without_changes() {
    let r = changed_round(2, vec!["a.py".to_string(), "b.py".to_string()]);
    let mut f = facts(Some("m"), Some(61));
    f.review = Some(&r);
    f.from_snapshot = true;
    assert!(!text::description(&f).contains("Goal checks"));
    let zero = changed_round(0, Vec::new());
    let mut unchanged = changed_round(2, vec!["a.py".to_string(), "b.py".to_string()]);
    unchanged.changed_files = Some(false);
    let skipped = harness_protocol::direct::DirectReview::skipped("off");
    for review in [&zero, &unchanged, &skipped] {
        let mut g = facts(Some("m"), Some(61));
        g.review = Some(review);
        let d = text::description(&g);
        assert!(!d.contains("Goal checks"), "{review:?}: {d}");
        g.review = None;
        assert_eq!(text::description(&g), d, "{review:?}: today's header");
    }
}
