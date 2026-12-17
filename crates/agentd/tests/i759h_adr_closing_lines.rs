//! Issue 759, the review of run D759h: the section `ADRs consulted` of the lifecycle pack's on-call skill `lifecycle-adr` stands in every
//! message that ends a prompt, and the harness reads the last line of such a message twice: the review round is skipped when it ends with a
//! question mark (`review::asks_the_user`, the `question` reason of `review::skip_reason`), and the goal loop's brake compares the `BLOCKED:`
//! line of two rounds (`goal::rounds::blocked_line`, the last non-empty line only). These tests feed a closing message in the form the skill
//! and the user guide give through the worker's own readers:
//!
//! * a message that ends on the section (its `Missing knowledge:` line last) does not skip the review round, because the skill writes a gap
//!   as a statement with no question mark and the user guide's example does too;
//! * the skill places the section before the closing lines the contract or the prompt names, so a `BLOCKED:` line stays the very last line
//!   and the brake still reads it, and the claim line of the goal loop the harness drives stays last too; the reverse order is shown to lose
//!   both.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::acp::Watched;
use agentd::direct::classify::{PromptDone, RawEnd};
use agentd::direct::goal::harness::{CLAIM_WORD, claim_in, new_nonce, verification_prompt};
use agentd::direct::goal::rounds::blocked_line;
use agentd::direct::review::{Gate, asks_the_user, says_blocked, skip_reason};
use common::repo_root;
use harness_protocol::direct::{REVIEW_SKIP_BLOCKED, ReviewMode};
use std::time::Duration;

fn skill() -> String {
    std::fs::read_to_string(
        repo_root().join("lifecycle/pack/.agents/skills/lifecycle-adr/SKILL.md"),
    )
    .unwrap()
}

/// The text on one line: the skill wraps its sentences.
fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The example section of the user guide's part "Architecture decision records": the lines of the first `text` block whose first line is one
/// of the two heading forms the skill allows.
fn guide_example() -> String {
    let guide = std::fs::read_to_string(repo_root().join("docs/user-guide.md")).unwrap();
    guide
        .split("```text\n")
        .skip(1)
        .filter_map(|block| block.split_once("\n```").map(|(body, _)| body))
        .find(|body| {
            let first = body.lines().next().unwrap_or_default().trim();
            first == "ADRs consulted:" || first == "## ADRs consulted"
        })
        .expect("the user guide shows the section in a text block")
        .to_string()
}

fn done(message: &str) -> RawEnd {
    RawEnd {
        watched: Watched::Done(Ok(PromptDone {
            stop_reason: "end_turn".into(),
            usage: None,
        })),
        cancel_sent: false,
        message: message.to_string(),
        setup_error: None,
    }
}

fn gate(raw: &RawEnd) -> Gate<'_> {
    Gate {
        mode: ReviewMode::Auto,
        hook_stop: false,
        cancelled: false,
        stop_message: false,
        raw,
        files: Some(3),
        left: Duration::from_secs(3600),
        guard: Duration::from_secs(1200),
    }
}

#[test]
fn d759hfix_a_work_message_that_ends_on_the_section_does_not_skip_the_review_round() {
    let section = guide_example();
    assert!(section.contains("Missing knowledge:"), "{section}");
    // The worst case for the review gate: nothing follows the section, so its last line is the message's last line.
    let message = format!("Changed the payment client and its tests.\n\n{section}\n");
    assert!(
        !asks_the_user(&message),
        "the section's last line reads as a question to the user:\n{message}"
    );
    assert_eq!(
        skip_reason(&gate(&done(&message))),
        None,
        "the review round runs for a finished work turn"
    );
    // Every gap line of the guide states the gap; none ends with a question mark.
    for line in section
        .lines()
        .filter(|l| l.trim_start().starts_with("Missing knowledge:"))
    {
        assert!(!line.trim_end().ends_with('?'), "{line}");
    }
    // The skill asks for the same: the gap as a statement with no question mark.
    let text = flat(&skill());
    assert!(
        text.contains("as a statement with no question mark"),
        "the skill's gap form"
    );
}

#[test]
fn d759hfix_the_section_comes_before_the_closing_lines_and_a_blocked_line_stays_last() {
    let text = flat(&skill());
    for needle in [
        "Repeat the section in every message that ends a prompt",
        "the reply to a review of the delivery included",
        "before the closing lines the contract or the prompt names",
        "a BLOCKED: line stays the very last line",
    ] {
        assert!(text.contains(needle), "the skill says: {needle}");
    }
    assert!(
        !text.contains("ends every message that ends a prompt"),
        "the section no longer claims the last line"
    );

    // A blocked round in the skill's order: the report, the section, then the BLOCKED: line the contract ends a stalled run with.
    let section = guide_example();
    let stop = "BLOCKED: the retry budget of the payment client has no owner in this checkout";
    let first = format!("Tried three fixes.\n\n{section}\n\n{stop}\n");
    let again = format!("Tried a fourth fix.\n\n{section}\n\n{stop}\n");
    let (a, b) = (blocked_line(&first).unwrap(), blocked_line(&again).unwrap());
    assert_eq!(a.shown, stop);
    assert_eq!(
        a.key, b.key,
        "two rounds with the same BLOCKED: line give the brake the same key"
    );
    assert!(says_blocked(&first));
    assert_eq!(skip_reason(&gate(&done(&first))), Some(REVIEW_SKIP_BLOCKED));

    // Why the order matters: the section after the BLOCKED: line hides it from the brake.
    let reversed = format!("Tried three fixes.\n\n{stop}\n\n{section}\n");
    assert!(blocked_line(&reversed).is_none());
}

/// The goal loop the harness drives (`goal::harness`) asks, in its own prompt, for a claim line that is the message's last line; it is a
/// closing line the prompt names, not the contract. The skill puts the section before it too, so the claim is still read.
#[test]
fn d759hfix_a_closing_line_the_prompt_asks_for_stays_last_after_the_section() {
    let text = flat(&skill());
    assert!(
        text.contains("before the closing lines the contract or the prompt names"),
        "the skill places the section before the closing lines a prompt asks for as well"
    );
    let nonce = new_nonce();
    let claim = format!("{CLAIM_WORD} {nonce}: fixed the payment client");
    // The question the claim line answers is the harness's own prompt; it asks for that line as the last one.
    assert!(
        verification_prompt("the goal", &nonce, false)
            .contains("end your final message with one last line")
    );
    let section = guide_example();
    let ordered = format!("All checks pass.\n\n{section}\n\n{claim}\n");
    assert_eq!(
        claim_in(&ordered, &nonce),
        Some(Some("fixed the payment client".to_string()))
    );
    // The section after the claim line hides the claim from the harness.
    let reversed = format!("All checks pass.\n\n{claim}\n\n{section}\n");
    assert_eq!(claim_in(&reversed, &nonce), None);
}
