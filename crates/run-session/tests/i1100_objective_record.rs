//! Issue 1100: the package request carries the first 8,000 characters of the prompt through the state, so EVIDENCE.md quoted no more.
//! `plan-delivery` writes the prompt into the plan's record (`objective` of `evidence/direct.json`), at most 256 KiB of JSON text, so that the
//! readers of the record, which read at most 2 MiB of it beside a summary of at most 1 MiB, keep reading it.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectOutcome, json_len, s3};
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
async fn i1100_the_plans_record_holds_the_whole_prompt() {
    let prompt = "Acceptance A1 to A7 follow.\n".repeat(431);
    let (p, record) = plan_of(&prompt).await;
    assert_eq!(
        p["package"]["objective"].as_str().unwrap().chars().count(),
        8_000,
        "TRIGGER PRESENT: the package carries a cut prompt"
    );
    assert_eq!(record["objective"], json!(prompt));
}

#[tokio::test]
async fn i1100_a_prompt_longer_than_256_kib_of_json_text_is_cut_at_a_character_and_its_length_stays_whole()
 {
    // Each line is 5 characters and 6 bytes of JSON text: the cut comes before the 256 KiB of the prompt's own bytes.
    let prompt = "line\n".repeat(60_000);
    let (_, record) = plan_of(&prompt).await;
    let held = record["objective"].as_str().unwrap();
    assert!(prompt.starts_with(held), "a prefix of the prompt");
    assert!(json_len(held) <= 256 * 1024, "{}", json_len(held));
    assert!(json_len(held) > 256 * 1024 - 6, "{}", json_len(held));
    assert_eq!(record["objectiveChars"], json!(300_000));
}
