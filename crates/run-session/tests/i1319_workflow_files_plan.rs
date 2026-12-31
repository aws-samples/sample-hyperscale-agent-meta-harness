//! Issue 1319: run-session's part of the setting that lets a delivery to a repository take files under `.github/workflows/`, and of the
//! changes a run holds back.
//!
//! `plan-delivery` reads the stored request, where control-api wrote `deliveryWorkflowFiles: true` from the run's member or the stage's
//! setting. It tells the bundle validator, the repo-gateway and the packager (`workflowFiles: true`), so the check of the work, the pull
//! request description and EVIDENCE.md read the same fact the worker's words read. A run without the member sends the payloads of the
//! release before. A delivery refused for a workflow file keeps today's route and its reason names the setting and the saved copy.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectOutcome, WORKFLOW_SETTING_WORDS};
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const WORKFLOW: &str = ".github/workflows/codeql.yml";

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// A repository run whose stored request holds `extra`, planned for delivery.
async fn plan_of(target: RunTarget, extra: Value) -> Value {
    let mem = Mem::default();
    mem.seed_with_members(target, "Add a pinned CodeQL workflow", MODEL, extra);
    mem.put_bundle();
    mem.put_summary(&summary(
        DirectOutcome::ReportedDone,
        Some("Added the workflow file."),
        true,
    ));
    call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
            "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn i1319_a_run_whose_stored_request_takes_workflow_files_tells_the_validator_the_gateway_and_the_packager()
 {
    let p = plan_of(repo_target(), json!({"deliveryWorkflowFiles": true})).await;
    assert_eq!(p["deliver"], true, "{p}");
    println!(
        "I1319 TRIGGER PRESENT: the validate payload: {}",
        p["validate"]
    );
    assert_eq!(p["validate"]["workflowFiles"], json!(true), "{p}");
    assert_eq!(p["pushPr"]["workflowFiles"], json!(true), "{p}");
    assert_eq!(p["package"]["workflowFiles"], json!(true), "{p}");
    // Review: the packager reads the workflow files from the commit the validator judges from, as push-pr reads them from `workflowBase`.
    assert_eq!(
        p["package"]["judgedBaseSha"], p["validate"]["baseSha"],
        "{p}"
    );
    assert_eq!(p["pushPr"]["workflowBase"], p["validate"]["baseSha"], "{p}");
    // The delivery Lambdas of this build read the payloads: what they write back keeps the member.
    let v: delivery::validator::ValidateRequest =
        serde_json::from_value(p["validate"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&v).unwrap()["workflowFiles"],
        json!(true)
    );
    let k: delivery::packager::PackageRequest =
        serde_json::from_value(p["package"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&k).unwrap()["workflowFiles"],
        json!(true)
    );
}

/// Issue 762: the gateway makes the risk report of its one line from the commit the packager makes `RISK.md` from.
#[tokio::test]
async fn i762_the_gateway_is_told_the_base_of_the_packagers_risk_report() {
    for extra in [json!({}), json!({"deliveryWorkflowFiles": true})] {
        let p = plan_of(repo_target(), extra).await;
        let of = &p["package"];
        let base = of.get("judgedBaseSha").unwrap_or(&of["baseSha"]);
        assert!(base.is_string(), "TRIGGER PRESENT: {p}");
        assert_eq!(&p["pushPr"]["riskBase"], base, "{p}");
    }
}

/// Guard: a run without the member sends the payloads of the release before.
#[tokio::test]
async fn i1319_a_run_without_the_member_sends_no_member() {
    let p = plan_of(repo_target(), json!({})).await;
    for payload in ["validate", "pushPr", "package"] {
        assert!(p[payload].get("workflowFiles").is_none(), "{payload}: {p}");
    }
}

/// A zip run takes such files by its target: the member is not sent with it.
#[tokio::test]
async fn i1319_a_zip_run_sends_no_member() {
    let p = plan_of(RunTarget::S3Only, json!({"deliveryWorkflowFiles": true})).await;
    assert_eq!(p["validate"]["target"], "zip", "{p}");
    assert!(p["validate"].get("workflowFiles").is_none(), "{p}");
    assert!(p["package"].get("workflowFiles").is_none(), "{p}");
}

/// Off, a delivery refused for a workflow file keeps its route back (the follow-up as a zip), and its reason names the setting and the saved
/// copy.
#[tokio::test]
async fn i1319_the_blocked_reason_of_a_refused_workflow_file_names_the_setting_and_the_saved_copy()
{
    let mem = Mem::default();
    mem.seed(repo_target(), "Add a pinned CodeQL workflow", MODEL);
    mem.put_snapshot("9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b");
    let state = json!({"runId": RUN, "validated": {"result": {"pass": false, "violations": [{
        "rule": "workflow-file", "path": WORKFLOW,
        // The refusal as the bundle validator of this build words it (`crates/delivery/src/validator.rs`, `evaluate_with`).
        "detail": format!("{WORKFLOW} is a workflow file, which a git host runs; {WORKFLOW_SETTING_WORDS}, and until then a delivery to a repository refuses the change (A)")
    }]}}});
    let out = call(
        &mem,
        json!({"op": "mark-blocked", "runId": RUN, "state": state}),
    )
    .await
    .unwrap();
    let reason = out["reason"].as_str().unwrap();
    println!("I1319 TRIGGER PRESENT: the blocked reason: {reason}");
    assert!(
        reason.contains(&format!("ham continue {RUN} --s3-only")),
        "the route of the release before stays: {reason}"
    );
    assert!(
        reason.contains(&format!("ham pull {RUN} --snapshot")),
        "the saved copy: {reason}"
    );
    assert!(
        reason.contains("ham config set run.delivery_workflow_files true"),
        "the client setting: {reason}"
    );
    assert!(
        reason.contains("HAMH_DELIVERY_WORKFLOW_FILES"),
        "the stage setting: {reason}"
    );
}

/// On, a repository run whose pull request took a workflow file ends complete, and its card names the file in the words of the pull
/// request description (`harness_protocol::direct::pull_request_holds`), not the words of a zip.
#[tokio::test]
async fn i1319_the_run_card_of_a_pull_request_that_took_a_workflow_file_names_it() {
    let mem = Mem::default();
    mem.seed_with_members(
        repo_target(),
        "Add a pinned CodeQL workflow",
        MODEL,
        json!({"deliveryWorkflowFiles": true}),
    );
    mem.put_bundle();
    mem.put_summary(&summary(
        DirectOutcome::ReportedDone,
        Some("Added the workflow file."),
        true,
    ));
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    mem.clear_events();
    let p = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
            "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .await
    .unwrap();
    // The finding as the bundle validator of this build words it (`evaluate_with`).
    let validated = json!({"pass": true, "runId": RUN, "headSha": HEAD, "changedFiles": 1, "violations": [],
        "findings": [{"rule": "workflow-file", "path": WORKFLOW,
            "detail": format!("{WORKFLOW} is a workflow file; the pull request holds it, and a git host that runs such files runs it once the branch is pushed there")}]});
    let packaged = json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096});
    call(
        &mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": validated,
            "packaged": packaged, "prLink": {"prUrl": "https://console.aws.amazon.com/codesuite/codecommit/repositories/r/pull-requests/7"}, "prFailure": {}}),
    )
    .await
    .unwrap();
    let c = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1;
    let detail = c["detail"].as_str().unwrap_or_default();
    println!("I1319 TRIGGER PRESENT: the run card's detail: {detail}");
    assert!(
        detail.contains("The pull request holds a workflow file (.github/workflows/codeql.yml); a git host that runs such files runs it once the branch is pushed there."),
        "{c}"
    );
    assert!(!detail.contains("The zip holds"), "{c}");
}

/// Review of issue 1319: a pull request that removed a workflow file reports the removal under `findings`, and the run card says that the
/// pull request removes the file, never that it holds it.
#[tokio::test]
async fn i1319_the_run_card_of_a_pull_request_that_removed_a_workflow_file_names_the_removal() {
    let mem = Mem::default();
    mem.seed_with_members(
        repo_target(),
        "Remove the old CodeQL workflow",
        MODEL,
        json!({"deliveryWorkflowFiles": true}),
    );
    mem.put_bundle();
    mem.put_summary(&summary(
        DirectOutcome::ReportedDone,
        Some("Removed the workflow file."),
        true,
    ));
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    mem.clear_events();
    let p = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
            "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .await
    .unwrap();
    // The finding as the bundle validator of this build words it (`evaluate_with`).
    let validated = json!({"pass": true, "runId": RUN, "headSha": HEAD, "changedFiles": 1, "violations": [],
        "findings": [{"rule": "workflow-file", "path": WORKFLOW,
            "detail": format!("{WORKFLOW} is a workflow file; the pull request removes it, and a git host that runs such files no longer runs it once the branch is merged there")}]});
    let packaged = json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096});
    call(
        &mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": validated,
            "packaged": packaged, "prLink": {"prUrl": "https://console.aws.amazon.com/codesuite/codecommit/repositories/r/pull-requests/8"}, "prFailure": {}}),
    )
    .await
    .unwrap();
    let c = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1;
    let detail = c["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains("The pull request removes a workflow file (.github/workflows/codeql.yml)."),
        "{c}"
    );
    assert!(!detail.contains("The pull request holds"), "{c}");
    assert!(!detail.contains("The zip holds"), "{c}");
}
