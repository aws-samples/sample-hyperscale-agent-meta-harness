//! Issue 1489, the run level: the whole agent in process with the fake engine and the scenario `i1489_review_ends_after_a_tool_call`, which is
//! modelled on the facts of the recorded run (the run's own transcript is in the stage's storage and is not read here). The work turn edits two
//! files and ends with a report (a table of checks and a NOT DONE item); the review round writes working notes that name candidates 9 to 11,
//! makes one read-only tool call and ends `end_turn` with no text after it, changing no file. `summary.clineMessage`, which `ham watch` shows,
//! holds the report; the round is `failed`; the round's end event says that it did not end with a final message.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::config::Config;
use direct_support::{CfgEdit, Direct, Opts};
use harness_protocol::direct::{DirectOutcome, REVIEW_FAILED, REVIEW_RAN};
use harness_protocol::envelope::EventType;
use std::time::Duration;

/// The stage's round on, with the least guard the setting allows (the test world's run has minutes).
fn stage_on() -> Option<CfgEdit> {
    Some(Box::new(|cfg: &mut Config| {
        cfg.direct.review_round = true;
        cfg.direct.review_guard = Duration::from_secs(60);
    }))
}

#[tokio::test(flavor = "multi_thread")]
async fn i1489_the_summary_keeps_the_report_when_the_round_ends_after_a_tool_call() {
    let d = Direct::start(Opts {
        scenario: "i1489_review_ends_after_a_tool_call",
        edit_cfg: stage_on(),
        timeout_s: 900,
        ..Opts::default()
    })
    .await;
    d.invoke().await;
    let sent = d.prompts_received();
    assert_eq!(
        sent.len(),
        2,
        "the round ran once and nothing followed: {sent:?}"
    );
    let s = d.summary();
    s.validate().unwrap();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{:?}", s.review);
    assert_eq!(s.label, "Cline reported done");
    let message = s.cline_message.clone().unwrap_or_default();
    assert!(
        message.starts_with("Goal marked complete; all nine checks were run again."),
        "{message}"
    );
    assert!(
        message.contains("NOT DONE: the release upload"),
        "{message}"
    );
    assert!(
        !message.contains("Candidates I'm suspicious of"),
        "{message}"
    );
    let v = serde_json::to_value(&s).unwrap();
    assert!(v.get("messageBeforeReview").is_none(), "{v}");
    let r = s.review.expect("the summary records the round");
    assert_eq!(r.status, REVIEW_RAN);
    assert_eq!(r.result.as_deref(), Some(REVIEW_FAILED), "{r:?}");
    assert_eq!(r.changed_files, Some(false), "{r:?}");
    let end = d
        .events_of(EventType::TurnProgress)
        .into_iter()
        .find(|v| v["kind"] == "review-round" && v["phase"] == "end")
        .expect("the round's end event");
    assert_eq!(end["result"], REVIEW_FAILED);
    let text = end["text"].as_str().unwrap();
    assert!(text.contains("did not end with a final message"), "{text}");
    assert!(text.contains("the one the turn before it had"), "{text}");
}
