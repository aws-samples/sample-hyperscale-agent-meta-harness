//! Issue 1086: the package request carries the first 8,000 characters of the prompt, so the packager could not tell a cut quote from a whole
//! one. `plan-delivery` writes the prompt's whole length in characters into the plan's record (`objectiveChars` of `evidence/direct.json`),
//! which the packager reads for the mark of a cut.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectOutcome, s3};
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

/// The plan of a repository run whose prompt is `prompt`, and the plan's record.
async fn plan_of(prompt: &str) -> (Value, Value) {
    let mem = Mem::default();
    mem.seed(repo_target(), prompt, MODEL);
    mem.put_bundle();
    mem.put_summary(&summary(DirectOutcome::ReportedDone, Some("Done."), true));
    let op: Op = serde_json::from_value(
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .unwrap();
    let p = handle(&mem.deps(), &op).await.unwrap();
    let record = serde_json::from_slice(&mem.blob(&s3::evidence_key(RUN)).unwrap()).unwrap();
    (p, record)
}

#[tokio::test]
async fn i1086_the_plans_record_holds_the_whole_length_of_a_long_prompt() {
    let prompt = "Acceptance A1 to A7 follow. ".repeat(431);
    let (p, record) = plan_of(&prompt).await;
    assert_eq!(
        p["package"]["objective"].as_str().unwrap().chars().count(),
        8_000,
        "TRIGGER PRESENT: the package carries a cut prompt"
    );
    assert_eq!(record["objectiveChars"], json!(12_068));
}

#[tokio::test]
async fn i1086_the_length_counts_characters_and_a_short_prompt_has_its_own() {
    let (_, record) = plan_of(&"é".repeat(9_000)).await;
    assert_eq!(record["objectiveChars"], json!(9_000));
    let (_, record) = plan_of("Add percent_change(a, b) with tests").await;
    assert_eq!(record["objectiveChars"], json!(35));
}
