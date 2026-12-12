//! Issue 1324: the harness ended a goal loop under the rule `unfinished-claim` because the round that followed the goal-complete call ended
//! `failed`, and its stop said only "its round ended failed". The round record (`RoundEnd`) carries the round's own error; the stop names it.
//!
//! * A round that ended with a status other than `completed` and an error names that error in the first sentence, the one the run's
//!   label carries: one line, secret shapes hidden, at most 200 characters (a longer error is cut at a word with an ellipsis); a sentence
//!   break inside it reads "; ", so the label rule and the `Rule:` sentence still find the end of the first sentence.
//! * A round that ended so with no error (or a blank one) names its status, as before.
//! * A round that ended `completed` with no message keeps its text byte for byte.
#![allow(clippy::unwrap_used)]

use agentd::direct::goal::machine::{Brake, Decision, Fp, Limits, Machine, Obs, Rule};
use agentd::direct::goal::rounds::RoundEnd;
use harness_protocol::direct::{DirectOutcome, MAX_DIRECT_DETAIL_CHARS};
use std::time::{Duration, Instant};

/// The most characters of the round's error the stop quotes (the observer plugin writes at most 300).
const ROUND_ERROR_CHARS: usize = 200;

fn at(c: Instant, s: u64) -> Instant {
    c + Duration::from_secs(s)
}

fn limits() -> Limits {
    Limits {
        who: "Cline",
        ..Limits::default()
    }
}

/// The brake of a loop whose first round completed with a message and whose second round, the one after the goal-complete call, ended
/// with `status`, `text` and `error`.
fn claimed_then(status: &str, text: &str, error: Option<&str>) -> Brake {
    let c = Instant::now();
    let mut m = Machine::new(limits());
    m.observe(at(c, 0), Obs::Start { n: 1 });
    m.observe(
        at(c, 0),
        Obs::End {
            end: RoundEnd {
                n: 1,
                status: "completed".into(),
                iterations: 4,
                text: "I did the work.".into(),
                error: None,
            },
            fp: Fp::Is("t1".into()),
        },
    );
    m.observe(at(c, 1), Obs::Start { n: 2 });
    m.observe(at(c, 2), Obs::Candidate { summary: None });
    m.observe(
        at(c, 3),
        Obs::End {
            end: RoundEnd {
                n: 2,
                status: status.into(),
                iterations: 5,
                text: text.into(),
                error: error.map(str::to_string),
            },
            fp: Fp::Same,
        },
    );
    match m.decide(at(c, 4)) {
        Decision::Brake(b) => b,
        other => panic!("expected a brake, got {other:?}"),
    }
}

#[test]
fn i1324_a_round_that_ended_failed_with_an_error_names_the_error() {
    let b = claimed_then(
        "failed",
        "Goal marked complete.",
        Some("Bedrock answered 503: the model is overloaded"),
    );
    assert_eq!(b.rule, Rule::Unfinished);
    assert_eq!(
        b.detail,
        "The harness ended the run: Cline called the goal-complete tool, but its round ended failed with the error \"Bedrock answered 503: the model is overloaded\". Rule: unfinished-claim."
    );
    // The label carries the first sentence, so the run list and the watch name the error too.
    let label = DirectOutcome::StoppedOther.label_for(Some(&b.detail));
    assert!(
        label.contains("with the error \"Bedrock answered 503"),
        "{label}"
    );
}

#[test]
fn i1324_a_round_that_ended_failed_without_an_error_names_its_status() {
    for error in [None, Some(""), Some("  \n\t ")] {
        let b = claimed_then("failed", "Goal marked complete.", error);
        assert_eq!(b.rule, Rule::Unfinished);
        assert_eq!(
            b.detail,
            "The harness ended the run: Cline called the goal-complete tool, but its round ended failed. Rule: unfinished-claim.",
            "{error:?}"
        );
    }
}

#[test]
fn i1324_an_error_longer_than_the_bound_is_cut_and_kept_on_one_line() {
    // A key-shaped value, built here so that no such value is stored in the repository.
    let key_id = format!("AKIA{}", "Q7".repeat(8));
    let long = format!(
        "Stream ended.\nCaused by:\r\n  request {key_id} failed: {}",
        "the connection was reset by the peer ".repeat(30)
    );
    let b = claimed_then("failed", "", Some(&long));
    assert_eq!(b.rule, Rule::Unfinished);
    assert!(!b.detail.contains(['\n', '\r', '\t']), "{:?}", b.detail);
    assert!(!b.detail.contains(&key_id), "{}", b.detail);
    assert!(b.detail.contains("<redacted>"), "{}", b.detail);
    let head = "The harness ended the run: Cline called the goal-complete tool, but its round ended failed with the error \"";
    let tail = "\". Rule: unfinished-claim.";
    assert!(b.detail.starts_with(head), "{}", b.detail);
    assert!(b.detail.ends_with(tail), "{}", b.detail);
    let quoted = &b.detail[head.len()..b.detail.len() - tail.len()];
    assert!(
        quoted.chars().count() <= ROUND_ERROR_CHARS,
        "{} characters: {quoted}",
        quoted.chars().count()
    );
    assert!(quoted.ends_with('…'), "{quoted}");
    assert!(
        quoted.starts_with("Stream ended; Caused by: request"),
        "{quoted}"
    );
    assert!(b.detail.chars().count() <= MAX_DIRECT_DETAIL_CHARS);
}

#[test]
fn i1324_a_completed_round_with_no_message_keeps_todays_text() {
    for error in [None, Some("an error the engine wrote anyway")] {
        let b = claimed_then("completed", "   \n  ", error);
        assert_eq!(b.rule, Rule::Unfinished);
        assert_eq!(
            b.detail,
            "The harness ended the run: Cline called the goal-complete tool, but its round ended with no message. Rule: unfinished-claim.",
            "{error:?}"
        );
    }
}

#[test]
fn i1324_an_error_with_a_claim_word_names_the_status_alone() {
    // The label drops a reason that holds a word the product never uses for a run, so such an error is left out and the status stays.
    let b = claimed_then("failed", "", Some("the build was tested and failed"));
    assert_eq!(
        b.detail,
        "The harness ended the run: Cline called the goal-complete tool, but its round ended failed. Rule: unfinished-claim."
    );
    assert!(
        DirectOutcome::StoppedOther
            .label_for(Some(&b.detail))
            .contains("its round ended failed")
    );
}

#[test]
fn i1324_a_double_quote_in_the_error_does_not_end_the_quote() {
    let b = claimed_then("aborted", "", Some("tool \"bash\" exited 2."));
    assert_eq!(
        b.detail,
        "The harness ended the run: Cline called the goal-complete tool, but its round ended aborted with the error \"tool 'bash' exited 2\". Rule: unfinished-claim."
    );
}

// The run's label keeps 120 characters of the reason, so it cuts an error of the stop after about 40 of them. The cut closes the quote,
// with the ellipsis inside it; the summary's detail (and the run's statusReason) keeps the whole error.
#[test]
fn i1324_the_label_closes_the_quote_where_it_cuts_the_error() {
    let b = claimed_then(
        "failed",
        "",
        Some("Bedrock answered 503: the model is overloaded right now, try again later"),
    );
    assert!(
        b.detail.contains(
            "\"Bedrock answered 503: the model is overloaded right now, try again later\""
        ),
        "{}",
        b.detail
    );
    let label = DirectOutcome::StoppedOther.label_for(Some(&b.detail));
    assert!(label.ends_with("…\")"), "{label}");
    assert!(label.matches('"').count().is_multiple_of(2), "{label}");
    assert!(
        label.contains("with the error \"Bedrock answered 503"),
        "{label}"
    );
    assert!(
        label.chars().count() <= "Cline stopped: the harness ended the run ()".len() + 120 + 1,
        "{label}"
    );
}
