//! Issue 1399, the second review of the start inputs: the words of `startInputs` are open too. A later stage may store a compute mode or a
//! repository scheme this client does not know; the summary that carries it still parses, and the entry keeps the word as the stage wrote
//! it, so the client can say that it left it out. A word the client knows reads as before.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::{RunDetail, RunSummary};
use harness_protocol::direct::ComputeMode;
use harness_protocol::store::RunItem;
use harness_protocol::target::E2E_ACCOUNT;
use serde_json::{Value, json};

const RUN: &str = "01M9ZA0000000000000000Q501";

fn owner() -> String {
    format!("arn:aws:sts::{E2E_ACCOUNT}:assumed-role/Builder/session")
}

fn later_words() -> Value {
    json!({
        "readRepos": [{"repo": "xx:name", "ref": "eval"}, {"repo": "cc:hamh-e2e-data"}],
        "compute": {"mode": "gpu", "containerSignals": ["default"]}
    })
}

#[test]
fn d1399fixfix_a_summary_with_a_compute_mode_and_a_scheme_it_does_not_know_parses() {
    let summary = json!({
        "runId": RUN, "status": "complete", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-16T10:00:00Z", "ownerPrincipalArn": owner(), "startInputs": later_words()
    });
    let parsed: RunSummary = serde_json::from_value(summary.clone())
        .unwrap_or_else(|e| panic!("a summary of a later stage: {e}"));
    let inputs = parsed.start_inputs.as_ref().unwrap();
    let words = serde_json::to_value(inputs).unwrap();
    assert_eq!(words["readRepos"][0]["repo"], "xx:name");
    assert_eq!(
        inputs.read_repos[0].read_repo(),
        None,
        "no repository this client can read"
    );
    assert_eq!(
        inputs.read_repos[1].read_repo().map(|r| r.repo.to_string()),
        Some("cc:hamh-e2e-data".to_string())
    );
    let compute = inputs.compute.as_ref().unwrap();
    assert_eq!(words["compute"]["mode"], "gpu");
    assert_eq!(compute.compute_mode(), None, "no mode this client can read");
    // The words are kept as the stage wrote them: the summary serialises to what it parsed.
    assert_eq!(
        serde_json::to_value(&parsed).unwrap()["startInputs"],
        later_words()
    );
    let detail: RunDetail = serde_json::from_value(json!({
        "summary": summary, "objective": "Add the report", "tokensUsed": 0, "costUsd": 0.0
    }))
    .unwrap_or_else(|e| panic!("the answer of GET /v1/runs/{{id}}: {e}"));
    assert!(detail.summary.start_inputs.is_some());
    let item: RunItem = serde_json::from_value(json!({
        "runId": RUN, "ownerPrincipalArn": owner(), "promptSha256": "cd".repeat(32), "target": {"mode": "s3-only"},
        "status": "active", "phase": "planning", "enginePolicyVersion": 0, "createdAt": "2026-12-16T10:00:00Z", "version": 1,
        "startInputs": later_words()
    }))
    .unwrap_or_else(|e| panic!("a Run item of a later stage: {e}"));
    assert!(item.start_inputs.is_some());
}

#[test]
fn d1399fixfix_a_word_the_client_knows_reads_as_before() {
    let summary: RunSummary = serde_json::from_value(json!({
        "runId": RUN, "status": "complete", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-16T10:00:00Z", "ownerPrincipalArn": owner(),
        "startInputs": {"readRepos": [{"repo": "cc:hamh-e2e-harness", "ref": "eval"}], "compute": {"mode": "instances"}}
    }))
    .unwrap();
    let inputs = summary.start_inputs.unwrap();
    let read = inputs.read_repos[0].read_repo().unwrap();
    assert_eq!(read.repo.to_string(), "cc:hamh-e2e-harness");
    assert_eq!(read.branch.as_deref(), Some("eval"));
    assert_eq!(
        inputs.compute.as_ref().unwrap().compute_mode(),
        Some(ComputeMode::Instances)
    );
}
