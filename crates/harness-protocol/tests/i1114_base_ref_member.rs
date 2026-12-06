//! The branch a run started from, in the run's summary, and the switch of where its pull request points (issue 1114, protocol 1.75.0).
//!
//! `RunSummary.baseRef` is the branch the start request named (`baseRef`), as the service stores it; it is left out when the request named
//! none, so the summary of such a run carries no `baseRef`, as before 1.75.0, in the run list and in the answer about one run.
//! `StartDirectRunRequest.prIntoBase` is sent only as `false`: the pull request of a run that started from another branch than `main` then
//! targets `main`, as before 1.75.0; absent, it targets the branch the run started from.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::{ListRunsResponse, RunDetail, RunSummary, StartDirectRunRequest};
use serde_json::{Value, json};

const RUN: &str = "01K6A0000000000000000000S7";
const BRANCH: &str = "harness/01K6A0000000000000000000T8";

/// A row of the run list as protocol 1.74.0 wrote it.
fn summary_1_74() -> Value {
    json!({
        "runId": RUN, "status": "complete", "phase": "delivering", "target": {"mode": "repo", "repo": "cc:hamh-e2e-sample"},
        "createdAt": "2026-12-05T07:00:00Z", "ownerPrincipalArn": "arn:aws:sts::123456789012:assumed-role/Admin/me"
    })
}

fn docs() -> std::collections::BTreeMap<&'static str, Value> {
    harness_protocol::export::all_schemas()
        .into_iter()
        .collect()
}

#[test]
fn i1114_a_summary_without_the_branch_reads_and_writes_as_in_1_74_0() {
    let old: RunSummary = serde_json::from_value(summary_1_74()).unwrap();
    assert_eq!(old.base_ref, None);
    assert_eq!(serde_json::to_value(&old).unwrap(), summary_1_74());
    let detail = json!({"summary": summary_1_74(), "tokensUsed": 0, "costUsd": 0.0, "links": {}});
    let back: RunDetail = serde_json::from_value(detail.clone()).unwrap();
    assert_eq!(serde_json::to_value(&back).unwrap(), detail);
}

#[test]
fn i1114_the_summary_carries_the_branch_as_base_ref_in_the_list_and_in_the_detail() {
    let mut row = summary_1_74();
    row["baseRef"] = json!(BRANCH);
    let s: RunSummary = serde_json::from_value(row.clone()).unwrap();
    assert_eq!(s.base_ref.as_deref(), Some(BRANCH));
    let list: ListRunsResponse = serde_json::from_value(json!({"runs": [row.clone()]})).unwrap();
    assert_eq!(
        serde_json::to_value(&list).unwrap()["runs"][0]["baseRef"],
        BRANCH
    );
    let detail: RunDetail = serde_json::from_value(
        json!({"summary": row, "tokensUsed": 0, "costUsd": 0.0, "links": {}}),
    )
    .unwrap();
    assert_eq!(detail.summary.base_ref.as_deref(), Some(BRANCH));
}

fn request(extra: Value) -> Value {
    let mut v = json!({"prompt": "p", "target": {"mode": "repo", "repo": "cc:hamh-e2e-sample"}, "baseRef": BRANCH, "model": "m"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

#[test]
fn i1114_a_request_carries_the_target_switch_only_when_it_is_off() {
    let plain: StartDirectRunRequest = serde_json::from_value(request(json!({}))).unwrap();
    assert_eq!(plain.pr_into_base, None);
    assert!(
        serde_json::to_value(&plain)
            .unwrap()
            .get("prIntoBase")
            .is_none()
    );
    let off: StartDirectRunRequest =
        serde_json::from_value(request(json!({"prIntoBase": false}))).unwrap();
    assert_eq!(off.pr_into_base, Some(false));
    assert_eq!(serde_json::to_value(&off).unwrap()["prIntoBase"], false);
}

#[test]
fn i1114_the_openapi_document_names_both_members_as_optional() {
    let docs = docs();
    let schemas = &docs["openapi-v1.json"]["components"]["schemas"];
    for (schema, member) in [
        ("RunSummary", "baseRef"),
        ("StartDirectRunRequest", "prIntoBase"),
    ] {
        let s = &schemas[schema];
        assert!(
            s["properties"].get(member).is_some(),
            "{schema}.{member}: {s}"
        );
        let required: Vec<&Value> = s["required"]
            .as_array()
            .map(|a| a.iter().collect())
            .unwrap_or_default();
        assert!(!required.iter().any(|r| *r == member), "{schema}.{member}");
    }
}
