//! Issue 1196: when the pull request description is too long for CodeCommit and the paragraph about the switches is cut, the pull request
//! still holds the whole failure the last switch followed: one comment carries the whole paragraph. A description that fits takes no such
//! comment. Pull request 678 stopped at "followed this failure: engine error -32603: Internal error: ".
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{
    DirectAttempt, DirectAttemptKind, DirectAttemptResult, DirectOutcome, DirectSwitch,
    DirectSwitchKind,
};
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const OPUS_GLOBAL: &str = "global.anthropic.claude-opus-5-5";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const FAILURE: &str = "engine error -32603: Internal error: The operation timed out. The engine gives this text when its own time limit ends one model request; the harness set no such limit, and the provider returned no error. The text names no value.";

fn attempt(n: u32, model: &str, ok: bool) -> DirectAttempt {
    DirectAttempt {
        n,
        kind: if n == 1 {
            DirectAttemptKind::Prompt
        } else {
            DirectAttemptKind::Resume
        },
        started_at: "2026-12-07T04:27:48Z".into(),
        ended_at: "2026-12-07T05:48:08Z".into(),
        result: if ok {
            DirectAttemptResult::Ok
        } else {
            DirectAttemptResult::ProviderError
        },
        retry_class: (!ok).then(|| "transient".to_string()),
        detail: (!ok).then(|| FAILURE.to_string()),
        backoff_s: None,
        model_id: Some(model.to_string()),
    }
}

/// A run that switched from Opus to Sonnet after `tries - 1` failed tries on as many routes, with a last message of `message_chars`.
async fn planned(tries: u32, message_chars: usize) -> Value {
    let mem = Mem::default();
    mem.seed(repo_target(), "Repair the parser and its tests", MODEL);
    mem.put_bundle();
    let message = "w".repeat(message_chars);
    let mut s = summary(DirectOutcome::ReportedDone, Some(&message), true);
    // The failed tries each ran on a route of its own, so the paragraph lists every one of them.
    let routes: Vec<String> = (1..tries)
        .map(|i| format!("global.vendor.route-{i:02}-{}", "r".repeat(48)))
        .collect();
    s.attempts = routes
        .iter()
        .enumerate()
        .map(|(i, m)| attempt(u32::try_from(i).unwrap() + 1, m, false))
        .chain([attempt(tries, SONNET, true)])
        .collect();
    s.switches = vec![DirectSwitch {
        n: 1,
        at: "2026-12-07T05:48:09Z".into(),
        from: OPUS_GLOBAL.into(),
        to: SONNET.into(),
        kind: DirectSwitchKind::Model,
        class: "transient".into(),
        detail: Some(FAILURE.into()),
    }];
    s.final_model = Some(SONNET.into());
    s.detail = Some(format!("Ran on {SONNET} after 1 switch."));
    mem.put_summary(&s);
    let op: Op = serde_json::from_value(
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

fn last_switch_sentence() -> String {
    format!("The last switch, from {OPUS_GLOBAL} to {SONNET}, followed this failure: {FAILURE}")
}

#[tokio::test]
async fn i1196_a_description_cut_for_length_keeps_the_whole_last_switch_failure_in_a_comment() {
    let p = planned(96, 9_000).await;
    let d = p["pushPr"]["description"].as_str().unwrap();
    assert!(d.chars().count() <= 10_240);
    assert!(
        !d.contains(&last_switch_sentence()),
        "the description must be cut for this test: {} characters",
        d.chars().count()
    );
    let comments: Vec<&str> = p["pushPr"]["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    for c in &comments {
        assert!(c.chars().count() <= 10_240);
    }
    assert!(
        comments.iter().any(|c| c.contains(&last_switch_sentence())),
        "TRIGGER PRESENT: no comment holds the whole failure the last switch followed: {comments:?}"
    );
}

#[tokio::test]
async fn i1196_a_description_that_fits_takes_no_switch_comment() {
    let p = planned(6, 100).await;
    let d = p["pushPr"]["description"].as_str().unwrap();
    assert!(d.contains(&last_switch_sentence()), "{d}");
    assert_eq!(p["pushPr"]["comments"], json!([]), "{p}");
}
