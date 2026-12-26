//! Issue 1512: what the service makes of a run the user cancelled. A session that says the user stopped the run is delivered as that: no
//! provider's text, no `[provider error]` in the title, and the run ends `complete`. A session that ended on a failure before the cancel keeps
//! its label and its words. These tests pin the readers; the label is chosen in agentd (`crates/agentd/tests/i1512_cancel_before_the_error.rs`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::DirectOutcome;
use run_session::finalize::run_stop;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const PROMPT: &str = "Repair the parser and its tests";
const ERROR: &str = "engine error -32603: Internal error: Service unavailable";
const CANCEL_AT: &str = "2026-12-24T07:05:22Z";

/// The delivery plan of a cancelled run whose session left `outcome` and `detail`.
async fn planned(outcome: DirectOutcome, detail: Option<&str>) -> Value {
    let mem = Mem::default();
    mem.seed(repo_target(), PROMPT, MODEL);
    mem.put_bundle();
    let mut s = summary(outcome, Some("Working."), true);
    s.detail = detail.map(str::to_string);
    mem.put_summary(&s);
    mem.set_cancel(CANCEL_AT);
    let op: Op = serde_json::from_value(json!({
        "op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}},
    }))
    .unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

fn title_and_text(p: &Value) -> (&str, &str) {
    let pr = &p["pushPr"];
    (
        pr["title"].as_str().unwrap(),
        pr["description"].as_str().unwrap(),
    )
}

/// A session that ended on a failure keeps its label and its words, which name a cancel that followed when the session had read one.
#[tokio::test]
async fn i1512_a_failure_before_the_cancel_keeps_the_sessions_words() {
    let said = format!("{ERROR}; the user's cancel followed this failure");
    let p = planned(DirectOutcome::StoppedProviderError, Some(&said)).await;
    let (title, text) = title_and_text(&p);
    assert_eq!(p["detail"], said);
    assert_eq!(title, format!("ham: [provider error] {PROMPT}"));
    assert!(text.contains(&format!("> {said}")), "{text}");
}

/// What stays: the engine had ended its work when the cancel came, so the run keeps what the engine said.
#[tokio::test]
async fn i1512_a_finished_run_says_nothing_of_a_late_cancel() {
    let p = planned(DirectOutcome::ReportedDone, None).await;
    assert_eq!(p["detail"], Value::Null);
}

/// The pull request and the status of the same run, as the session labels it now and as it did before.
#[tokio::test]
async fn i1512_the_users_stop_reads_as_the_users_stop_in_the_pull_request_and_the_status() {
    let words = format!("the user's cancel came first; the run then ended: {ERROR}");
    let p = planned(DirectOutcome::StoppedByUser, Some(&words)).await;
    let (title, text) = title_and_text(&p);
    assert_eq!(title, format!("ham: {PROMPT}"));
    assert!(
        text.starts_with("Cline stopped: you stopped the run\n"),
        "{text}"
    );
    assert!(!text.contains("provider"), "{text}");
    assert_eq!(p["detail"], words);
    assert_eq!(
        run_stop(&serde_json::from_value(p).unwrap(), "Cline"),
        None,
        "the run ends complete"
    );
}
