//! Issue 1489: a review round that stops before it finishes. In the recorded run the work turn ended with a report (a table of checks and a
//! NOT DONE item); the review round wrote working notes ("Next I'll look for defects. Candidates I'm suspicious of:"), made one more tool call
//! and the engine ended the prompt `end_turn` with no text after that call. The harness read the notes as the round's final message, so the run's
//! last message was the unfinished notes and the report was gone from `ham watch` and the pull request.
//!
//! A round ends with its own finished result only when its turn ended `end_turn` with a message that the engine wrote after the round's last
//! tool call; any other end is `failed`, and a failed round that changed no file puts back the turn before it (issue 1378). These tests run the
//! real stage loop over the scripted engine of `direct_review.rs` (paused clock).
#![allow(clippy::unwrap_used)]

use crate::direct_review::{
    Ran, Setup, Step, UNCHANGED, chunk, end_turn, label, prompts_sent, review_events, run,
};
use agentd::BoxFuture;
use agentd::direct::hooks::{DirectHook, TurnEnd, TurnVote};
use harness_protocol::direct::{
    DirectOutcome, REVIEW_COMPLETED, REVIEW_FAILED, REVIEW_RAN, ReviewOptions,
};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// The work turn's report: a table of the checks and one NOT DONE item after it.
const REPORT: &str = "Goal marked complete; all nine checks were run again.\n\n\
| # | Check | Result |\n| --- | --- | --- |\n| 1 | cargo nextest run | PASS |\n| 2 | cargo clippy | PASS |\n| 9 | the repository check script | PASS |\n\n\
NOT DONE: the live deploy of the stage - it needs the stage's AWS account; a maintainer must run it.";
/// The round's working notes, written before its last tool call; they name the candidates the round had not checked yet.
const NOTES: &str = "Next I'll look for defects. Candidates I'm suspicious of:\n\
9. the README wording of the setting,\n10. the count pin of the review tests,\n11. the doc line of the user guide.\n\
Let me check whether the README wording over";
/// The text a finished round writes after its last tool call.
const CLOSING: &str = "Reviewed the delivery; no defect found. NOT RUN: none.";

/// A read-only tool call of the round and its end, as the engine sends them.
fn read_call(id: &str) -> Vec<Step> {
    vec![
        Step::Update(json!({
            "sessionUpdate": "tool_call", "toolCallId": id, "title": "Read README.md", "kind": "read", "status": "pending"
        })),
        Step::Update(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed"}),
        ),
    ]
}

/// The round of the recorded run: notes, one read-only tool call, then `end_turn` with `after` as the only text after the call.
fn unfinished_round(after: &[&str]) -> Vec<Step> {
    let mut steps = vec![chunk(NOTES)];
    steps.extend(read_call("call-9"));
    steps.extend(after.iter().map(|t| chunk(t)));
    steps.push(Step::Finish("end_turn", None));
    steps
}

/// A module that would send one more prompt at its second seal: asked about the round's turn as about any turn, it sends a prompt after the
/// round; never asked (a failed round), it sends none.
struct WouldPrompt {
    turn_ends: AtomicU32,
    seals: AtomicU32,
}

impl DirectHook for WouldPrompt {
    fn name(&self) -> &'static str {
        "would-prompt"
    }
    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        self.turn_ends.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { TurnVote::Done })
    }
    fn on_seal<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        let n = self.seals.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move {
            if n == 2 {
                TurnVote::Prompt("A prompt after the round.".to_string())
            } else {
                TurnVote::Done
            }
        })
    }
}

fn end_text(r: &Ran) -> String {
    review_events(&r.events)
        .iter()
        .find(|e| e["phase"] == "end")
        .and_then(|e| e["text"].as_str())
        .unwrap_or_default()
        .to_string()
}

/// The run of the issue on a tree the round did not change: the round is failed, the run keeps the work turn's end and report.
async fn unfinished_on_unchanged_tree(after: &[&str]) -> Ran {
    let hook = Arc::new(WouldPrompt {
        turn_ends: AtomicU32::new(0),
        seals: AtomicU32::new(0),
    });
    let mut s = Setup::new(vec![
        end_turn(REPORT),
        unfinished_round(after),
        // A third answer exists, and nothing may ask for it.
        end_turn("never asked for"),
    ]);
    s.fingerprints = UNCHANGED.to_vec();
    s.hooks = vec![hook.clone()];
    let r = run(s).await;
    let at = format!("after the tool call: {after:?}");
    let rec = r.end.review.as_ref().expect("a record");
    assert_eq!(rec.status, REVIEW_RAN, "{at}");
    assert_eq!(rec.result.as_deref(), Some(REVIEW_FAILED), "{at}: {rec:?}");
    assert_eq!(rec.changed_files, Some(false), "{at}: {rec:?}");
    assert_eq!(label(&r.end, 3), DirectOutcome::ReportedDone, "{at}");
    assert_eq!(r.end.raw.message, REPORT, "{at}: the run's last message");
    assert!(
        r.end.raw.message.contains("NOT DONE: the live deploy"),
        "{at}"
    );
    assert_eq!(r.end.message_before_review, None, "{at}");
    assert_eq!(
        prompts_sent(&r.received).len(),
        2,
        "{at}: no prompt after the round"
    );
    assert_eq!(hook.turn_ends.load(Ordering::SeqCst), 1, "{at}");
    let text = end_text(&r);
    assert!(
        text.contains("did not end with a final message"),
        "{at}: {text}"
    );
    assert!(
        text.contains("the one the turn before it had"),
        "{at}: {text}"
    );
    r
}

#[tokio::test(start_paused = true)]
async fn i1489_a_round_of_notes_one_tool_call_and_end_turn_is_failed_and_keeps_the_report() {
    unfinished_on_unchanged_tree(&[]).await;
}

/// The whole stage loop with a blank or control-only suffix: the round is failed and the report stays. Such a suffix also leaves the final
/// message blank, so this test cannot tell whether the collector cleans the suffix; `i1489_collector_closing.rs` pins that alone.
#[tokio::test(start_paused = true)]
async fn i1489_blanks_or_control_characters_after_the_last_tool_call_are_not_closing_text() {
    for after in [
        &[" \n\t "][..],
        &["\n", "  "][..],
        &["\u{7}\u{1b}"][..],
        &[" \u{0}\r\n"][..],
    ] {
        unfinished_on_unchanged_tree(after).await;
    }
}

/// Pins today's behaviour (passes at the base): a round with text after its last tool call is completed, its closing text is the last
/// message and the work turn's report is kept beside it.
#[tokio::test(start_paused = true)]
async fn i1489_a_round_with_closing_text_after_its_last_tool_call_is_completed() {
    let mut steps = vec![chunk(NOTES)];
    steps.extend(read_call("call-9"));
    steps.push(chunk(CLOSING));
    steps.push(Step::Finish("end_turn", None));
    let mut s = Setup::new(vec![end_turn(REPORT), steps]);
    s.fingerprints = UNCHANGED.to_vec();
    let r = run(s).await;
    let rec = r.end.review.as_ref().expect("a record");
    assert_eq!(rec.result.as_deref(), Some(REVIEW_COMPLETED), "{rec:?}");
    assert_eq!(label(&r.end, 3), DirectOutcome::ReportedDone);
    assert_eq!(r.end.raw.message, CLOSING);
    assert_eq!(r.end.message_before_review.as_deref(), Some(REPORT));
    assert!(!end_text(&r).contains("did not end with a final message"));
}

/// The unfinished round on a tree it changed keeps the shape of issue 1378: its own end (the classifier of its stop: `end_turn` with the words
/// before its last tool call reads reported done), its own words as the last message and the report as the message before the round.
#[tokio::test(start_paused = true)]
async fn i1489_an_unfinished_round_that_changed_files_keeps_the_issue_1378_shape() {
    let s = Setup::new(vec![end_turn(REPORT), unfinished_round(&[])]);
    let r = run(s).await;
    let rec = r.end.review.as_ref().expect("a record");
    assert_eq!(rec.result.as_deref(), Some(REVIEW_FAILED), "{rec:?}");
    assert_eq!(rec.changed_files, Some(true), "{rec:?}");
    assert_eq!(label(&r.end, 3), DirectOutcome::ReportedDone);
    assert_eq!(r.end.raw.message, NOTES);
    assert_eq!(r.end.message_before_review.as_deref(), Some(REPORT));
    let text = end_text(&r);
    assert!(
        text.contains("so the outcome of the run is the round's own end"),
        "{text}"
    );
    assert_eq!(prompts_sent(&r.received).len(), 2);
}

/// Pins today's behaviour (passes at the base): a work turn, with no round, that ends with a tool call is reported done with the words before
/// that call. The closing rule is the review round's alone.
#[tokio::test(start_paused = true)]
async fn i1489_a_work_turn_that_ends_with_a_tool_call_is_still_reported_done() {
    let mut work = vec![chunk(REPORT)];
    work.extend(read_call("call-1"));
    work.push(Step::Finish("end_turn", None));
    let mut s = Setup::new(vec![work]);
    s.review = Some(ReviewOptions::off());
    let r = run(s).await;
    assert_eq!(label(&r.end, 3), DirectOutcome::ReportedDone);
    assert_eq!(r.end.raw.message, REPORT);
    assert_eq!(prompts_sent(&r.received).len(), 1);
}
