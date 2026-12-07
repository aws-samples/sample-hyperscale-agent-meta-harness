//! Issue 1151: a run the model provider stopped is not shown as finished work. It ends `stalled` with a reason of the harness's own words, its
//! pull request's title and description say that the provider stopped it and quote the provider's text, and its work is still delivered.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectOutcome, banned_claim_word};
use harness_protocol::goal::{GoalStatus, ResumeMode};
use run_session::error::RunSessionError;
use run_session::finalize::run_stop;
use run_session::ops::{Op, handle};
use run_session::plan_delivery::PlannedDelivery;
use serde_json::{Value, json};
use support::fakes::*;

/// The detail of the run of issue 1151 (Cline, Claude Opus 5.5).
const I1151_DETAIL: &str = "engine error -32603: Internal error: Model returned no content because the response was blocked by a content filter. Retrying is unlikely to help — try rephrasing the request.";
const PROMPT: &str = "Repair the parser and its tests";

fn planned(outcome: DirectOutcome, detail: &str, end_reason: Option<&str>) -> PlannedDelivery {
    let mut v = json!({
        "deliver": true, "outcome": outcome.as_str(), "label": outcome.label(), "detail": detail, "plannedAtMs": 1,
    });
    if let Some(r) = end_reason {
        v["endReason"] = json!(r);
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn i1151_a_run_the_model_provider_stopped_ends_stalled_with_the_harness_s_reason() {
    let stop = run_stop(
        &planned(DirectOutcome::StoppedProviderError, I1151_DETAIL, None),
        "Cline",
    )
    .expect("the run must not end complete");
    assert_eq!(stop.status, GoalStatus::Stalled);
    assert_eq!(stop.mode, ResumeMode::FollowUp);
    assert_eq!(
        stop.reason,
        "provider_error: the model provider stopped the run before Cline finished (its content filter blocked a response)"
    );

    // Another provider failure gets the sentence alone, with the name of the engine that ran.
    let stop = run_stop(
        &planned(
            DirectOutcome::StoppedProviderError,
            "engine error -32603: Internal error: Service unavailable",
            None,
        ),
        "OpenCode",
    )
    .unwrap();
    assert_eq!(
        stop.reason,
        "provider_error: the model provider stopped the run before OpenCode finished"
    );
}

#[test]
fn i1151_the_user_s_cancel_and_the_time_limit_keep_their_end() {
    assert_eq!(
        run_stop(
            &planned(
                DirectOutcome::StoppedProviderError,
                I1151_DETAIL,
                Some("cancelled")
            ),
            "Cline"
        ),
        None
    );
    let paused = run_stop(
        &planned(
            DirectOutcome::StoppedProviderError,
            I1151_DETAIL,
            Some("total_time"),
        ),
        "Cline",
    )
    .unwrap();
    assert_eq!(paused.status, GoalStatus::Paused);
    // A run someone else ended keeps the status it has (finalize reads it), and a run Cline ended itself keeps `complete`, as before.
    assert_eq!(
        run_stop(
            &planned(
                DirectOutcome::StoppedProviderError,
                I1151_DETAIL,
                Some("run_ended")
            ),
            "Cline"
        ),
        None
    );
    assert_eq!(
        run_stop(&planned(DirectOutcome::ReportedDone, "", None), "Cline"),
        None
    );
}

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

async fn plan_stopped_by_the_provider(outcome: DirectOutcome, detail: Option<&str>) -> Value {
    let mem = Mem::default();
    mem.seed(repo_target(), PROMPT, MODEL);
    mem.put_bundle();
    let mut s = summary(outcome, Some("Wrote the plan in .ham/research."), true);
    s.detail = detail.map(str::to_string);
    mem.put_summary(&s);
    call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn i1151_the_pull_request_of_a_provider_stop_says_so_and_quotes_the_provider() {
    let p =
        plan_stopped_by_the_provider(DirectOutcome::StoppedProviderError, Some(I1151_DETAIL)).await;
    assert_eq!(p["deliver"], true, "the work is still delivered: {p}");
    let title = p["pushPr"]["title"].as_str().unwrap();
    assert_eq!(title, format!("ham: [provider error] {PROMPT}"));
    let description = p["pushPr"]["description"].as_str().unwrap();
    assert!(
        description.starts_with("Cline stopped: the model provider failed\n"),
        "{description}"
    );
    for words in [
        "The model provider stopped the run before Cline finished. This pull request keeps the work so far; it is not finished work.",
        "The provider's text:\n> engine error -32603: Internal error: Model returned no content because the response was blocked by a content filter.",
        &format!("`ham continue {RUN}` goes on from this work; `--model` picks another model."),
    ] {
        assert!(description.contains(words), "{words:?} in {description}");
    }
    assert_eq!(banned_claim_word(description), None, "{description}");
}

#[tokio::test]
async fn i1151_a_run_cline_ended_itself_keeps_its_title_and_has_no_provider_paragraph() {
    let p = plan_stopped_by_the_provider(DirectOutcome::ReportedDone, None).await;
    assert_eq!(p["pushPr"]["title"], json!(format!("ham: {PROMPT}")));
    let description = p["pushPr"]["description"].as_str().unwrap();
    assert!(
        !description.contains("model provider stopped"),
        "{description}"
    );
}
