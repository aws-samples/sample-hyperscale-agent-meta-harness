//! Issue 864 (points C3 and P3): the run card names what the head keeps under `.ham/held-back/`.
//!
//! The bundle validator reports each file the head holds below the folder under `findings`, with the rule `held-back` (delivery,
//! `tests/i864c3p3_held_back_findings.rs`). `finalize` ends the detail of `run.completed` with one sentence that names the first such file
//! and counts the rest, in the words of a pull request or of a zip, after the sentence on workflow files when both apply. The findings
//! here come from the real `delivery::validator::evaluate_with`, serialized, so the words of the two crates cannot drift apart. A run
//! without such a finding keeps the detail it had.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::git::{Change, TreeEntry};
use delivery::validator::{DeliveryTarget, EngineConfigMode, Limits, evaluate_with};
use harness_protocol::direct::DirectOutcome;
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::finalize::held_back_notice;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const HELD_PATCH: &str = ".ham/held-back/ci.yml.patch";
const HELD_WORKFLOW: &str = ".ham/held-back/.github/workflows/codeql.yml";
const SOURCE: &str = "src/calc.py";
const WORKFLOW: &str = ".github/workflows/ci.yml";
const LAST_MESSAGE: &str = "Added the workflow file.";

// Issue 864, its review: the words say what the delivery holds, not that this run held the files back, and name no pull
// request description (push-pr's answer does not say whether it kept that section).
const PR_TWO: &str = "The branch holds 2 files under .ham/held-back/ (.ham/held-back/.github/workflows/codeql.yml and 1 more), where changes held back from a delivery are kept.";
const PR_ONE: &str = "The branch holds a file under .ham/held-back/ (.ham/held-back/ci.yml.patch), where changes held back from a delivery are kept.";
const PR_HOLDS: &str = "The pull request holds a workflow file (.github/workflows/ci.yml); a git host that runs such files runs it once the branch is pushed there.";
const ZIP_ONE: &str = "The zip holds a file under .ham/held-back/ (.ham/held-back/ci.yml.patch), where changes held back from a delivery are kept.";

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// The answer of the bundle validator of this build over a head that adds `paths`: `evaluate_with`'s findings, serialized.
fn validated(target: DeliveryTarget, workflow_files: bool, paths: &[&str]) -> Value {
    let changes: Vec<Change> = paths
        .iter()
        .map(|p| Change {
            status: 'A',
            path: (*p).to_string(),
        })
        .collect();
    let tree = paths
        .iter()
        .map(|p| {
            (
                (*p).to_string(),
                TreeEntry {
                    mode: "100644".into(),
                    kind: "blob".into(),
                    sha: "5".repeat(40),
                    size: Some(64),
                    path: (*p).to_string(),
                },
            )
        })
        .collect();
    let globs = vec!["**".to_string(), "!.git/**".to_string()];
    let found = evaluate_with(
        target,
        workflow_files,
        EngineConfigMode::ExecutableOnly,
        &changes,
        &tree,
        &globs,
        &Limits::default(),
    );
    assert!(found.violations.is_empty(), "{:?}", found.violations);
    let mut v = json!({"pass": true, "runId": RUN, "headSha": HEAD, "changedFiles": paths.len(), "violations": []});
    if !found.findings.is_empty() {
        v["findings"] = serde_json::to_value(&found.findings).unwrap();
    }
    v
}

/// The detail of `run.completed` of a run with `target` (and the stored request's `extra`) finalized with `validated`.
async fn card(target: RunTarget, extra: Value, validated: Value) -> String {
    let mem = Mem::default();
    let pull_request = !matches!(target, RunTarget::S3Only);
    mem.seed_with_members(target, "Add a pinned CodeQL workflow", MODEL, extra);
    mem.put_bundle();
    mem.put_summary(&summary(
        DirectOutcome::ReportedDone,
        Some(LAST_MESSAGE),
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
    let packaged = json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096});
    let pr_link = if pull_request {
        json!({"prUrl": "https://console.aws.amazon.com/codesuite/codecommit/repositories/r/pull-requests/7"})
    } else {
        json!({})
    };
    call(
        &mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": validated,
            "packaged": packaged, "prLink": pr_link, "prFailure": {}}),
    )
    .await
    .unwrap();
    let c = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1;
    c["detail"].as_str().unwrap_or_default().to_string()
}

#[tokio::test]
async fn i864c3p3_the_card_of_a_pull_request_ends_with_the_held_back_sentence_and_counts_the_rest()
{
    let detail = card(
        repo_target(),
        json!({}),
        validated(
            DeliveryTarget::PullRequest,
            false,
            &[SOURCE, HELD_PATCH, HELD_WORKFLOW],
        ),
    )
    .await;
    println!("I864C3P3 TRIGGER PRESENT: the run card's detail: {detail}");
    assert!(detail.ends_with(PR_TWO), "{detail}");
    assert!(detail.contains("and 1 more"), "{detail}");
    assert!(!detail.contains("The zip holds"), "{detail}");
    assert!(!detail.contains("The pull request holds"), "{detail}");
}

#[tokio::test]
async fn i864c3p3_the_card_of_a_pull_request_with_one_held_back_file_uses_the_singular() {
    let detail = card(
        repo_target(),
        json!({}),
        validated(DeliveryTarget::PullRequest, false, &[SOURCE, HELD_PATCH]),
    )
    .await;
    assert!(detail.ends_with(PR_ONE), "{detail}");
    assert!(!detail.contains("more)"), "{detail}");
}

#[tokio::test]
async fn i864c3p3_a_pull_request_that_took_a_workflow_file_and_held_another_back_says_both_in_order()
 {
    let detail = card(
        repo_target(),
        json!({"deliveryWorkflowFiles": true}),
        validated(
            DeliveryTarget::PullRequest,
            true,
            &[WORKFLOW, SOURCE, HELD_PATCH],
        ),
    )
    .await;
    assert!(
        detail.ends_with(&format!("{PR_HOLDS} {PR_ONE}")),
        "{detail}"
    );
}

#[tokio::test]
async fn i864c3p3_the_card_of_a_zip_run_uses_the_zip_words() {
    let detail = card(
        RunTarget::S3Only,
        json!({}),
        validated(DeliveryTarget::Zip, false, &[SOURCE, HELD_PATCH]),
    )
    .await;
    assert!(detail.ends_with(ZIP_ONE), "{detail}");
    assert!(!detail.contains("pull request"), "{detail}");
    // A zip that also holds a workflow file: the zip's workflow sentence comes first.
    let detail = card(
        RunTarget::S3Only,
        json!({}),
        validated(DeliveryTarget::Zip, false, &[WORKFLOW, HELD_PATCH]),
    )
    .await;
    assert!(
        detail.ends_with(&format!(
            "The zip holds a workflow file (.github/workflows/ci.yml); it runs only if the code is pushed to a git host that runs such files. {ZIP_ONE}"
        )),
        "{detail}"
    );
}

/// Guard (green on the base too): a run without held-back findings keeps the detail of the base, for a pull request and for a zip.
#[tokio::test]
async fn i864c3p3_a_run_without_held_back_findings_keeps_the_detail_of_the_base() {
    let pr = card(
        repo_target(),
        json!({}),
        validated(DeliveryTarget::PullRequest, false, &[SOURCE]),
    )
    .await;
    // The engine's last message is no part of this detail: a run with no delivery sentence has none.
    assert_eq!(pr, "");
    let took = card(
        repo_target(),
        json!({"deliveryWorkflowFiles": true}),
        validated(DeliveryTarget::PullRequest, true, &[WORKFLOW, SOURCE]),
    )
    .await;
    assert_eq!(took, PR_HOLDS);
    let zip = card(
        RunTarget::S3Only,
        json!({}),
        validated(DeliveryTarget::Zip, false, &[WORKFLOW, SOURCE]),
    )
    .await;
    assert_eq!(
        zip,
        "The zip holds a workflow file (.github/workflows/ci.yml); it runs only if the code is pushed to a git host that runs such files."
    );
}

/// The sentence alone: no path gives none, a long or unprintable path is shown as the harness shows a path, and the count is exact.
#[test]
fn i864c3p3_the_held_back_sentence_names_the_first_path_as_shown_and_counts_the_rest() {
    assert_eq!(held_back_notice(&[], true), None);
    assert_eq!(held_back_notice(&[], false), None);
    let paths = |v: &[&str]| v.iter().map(|p| (*p).to_string()).collect::<Vec<_>>();
    assert_eq!(
        held_back_notice(&paths(&[HELD_PATCH]), true).as_deref(),
        Some(PR_ONE)
    );
    assert_eq!(
        held_back_notice(&paths(&[HELD_PATCH]), false).as_deref(),
        Some(ZIP_ONE)
    );
    assert_eq!(
        held_back_notice(&paths(&[HELD_WORKFLOW, HELD_PATCH, "c", "d"]), false).as_deref(),
        Some(
            "The zip holds 4 files under .ham/held-back/ (.ham/held-back/.github/workflows/codeql.yml and 3 more), where changes held back from a delivery are kept."
        )
    );
    let long = format!(".ham/held-back/{}\n.patch", "x".repeat(200));
    let s = held_back_notice(std::slice::from_ref(&long), true).unwrap();
    let shown = harness_protocol::direct::shown_path(&long);
    assert!(shown.ends_with("..."), "{shown}");
    assert!(s.contains(&format!("({shown})")), "{s}");
    assert!(!s.contains('\n'), "{s}");
}

/// `n` held-back paths in path order, from `.ham/held-back/f00000.patch` on.
fn many_held(n: usize) -> Vec<String> {
    (0..n)
        .map(|i| format!(".ham/held-back/f{i:05}.patch"))
        .collect()
}

/// The detail of `run.completed` of a pull-request run over a head that adds `held`, finalized with `pr_failure` (`{}` when the pull
/// request opened, and then with the gateway's link).
async fn pr_card(held: &[String], pr_failure: Value) -> String {
    pr_card_with(held, pr_failure, None).await
}

/// [`pr_card`] with the plan's `noPrReason` set to `no_pr_reason` (a run that left the repository unchanged pushes no branch).
async fn pr_card_with(held: &[String], pr_failure: Value, no_pr_reason: Option<&str>) -> String {
    let mut paths: Vec<&str> = vec![SOURCE];
    paths.extend(held.iter().map(String::as_str));
    let validated = validated(DeliveryTarget::PullRequest, false, &paths);
    let opened = pr_failure
        .as_object()
        .is_some_and(serde_json::Map::is_empty);
    let mem = Mem::default();
    mem.seed_with_members(
        repo_target(),
        "Add a pinned CodeQL workflow",
        MODEL,
        json!({}),
    );
    mem.put_bundle();
    mem.put_summary(&summary(
        DirectOutcome::ReportedDone,
        Some(LAST_MESSAGE),
        true,
    ));
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    mem.clear_events();
    let mut p = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
            "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .await
    .unwrap();
    if let Some(reason) = no_pr_reason {
        p["noPrReason"] = json!(reason);
    }
    let opened = opened && no_pr_reason.is_none();
    let packaged = json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096});
    let pr_link = if opened {
        json!({"prUrl": "https://console.aws.amazon.com/codesuite/codecommit/repositories/r/pull-requests/7"})
    } else {
        json!({})
    };
    call(
        &mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": validated,
            "packaged": packaged, "prLink": pr_link, "prFailure": pr_failure}),
    )
    .await
    .unwrap();
    let c = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1;
    c["detail"].as_str().unwrap_or_default().to_string()
}

/// Issue 864, its review (the cap and the neutral words): a head with 25 held-back files gives the validator 20 named rows and one count row, and the card
/// counts all 25 exactly. The sentence says what the branch holds, never that this run held the files back.
#[tokio::test]
async fn d864c3p3fix_the_card_counts_every_held_back_file_past_the_cap_in_neutral_words() {
    let detail = pr_card(&many_held(25), json!({})).await;
    println!("I864 REVIEW the run card's detail: {detail}");
    assert!(
        detail.ends_with(
            "The branch holds 25 files under .ham/held-back/ (.ham/held-back/f00000.patch and 24 more), where changes held back from a delivery are kept."
        ),
        "{detail}"
    );
    assert!(!detail.contains("The run held back"), "{detail}");
    // push-pr's answer does not say whether the description kept its section on these files, so the card never names it.
    assert!(!detail.contains("description"), "{detail}");
    // One past the cap: the count row adds one.
    let detail = pr_card(&many_held(21), json!({})).await;
    assert!(
        detail.contains(
            "The branch holds 21 files under .ham/held-back/ (.ham/held-back/f00000.patch and 20 more)"
        ),
        "{detail}"
    );
}

/// Issue 864, its review (no pull request): when the pull request was not opened the branch may not exist (a failed push, or `noPrReason`: the
/// run left the repository unchanged and `harness/<runId>` is never pushed), so the sentence names the zip, which is packaged on both
/// paths, never a branch and never the pull request description.
#[tokio::test]
async fn d864c3p3fix_a_pull_request_that_did_not_open_names_the_zip() {
    // A Step Functions failure as a Catch writes it (`StatesFailure`: PascalCase keys).
    let failure =
        json!({"Error": "Unavailable", "Cause": "{\"errorMessage\":\"codecommit: throttled\"}"});
    let detail = pr_card(&many_held(2), failure.clone()).await;
    println!("I864 REVIEW the run card's detail: {detail}");
    // The pull request part leads this detail, so it keeps its own first letter (`push_part`).
    assert!(
        detail.starts_with("pull request not opened: codecommit: throttled."),
        "{detail}"
    );
    assert!(
        detail.ends_with(
            "The zip holds 2 files under .ham/held-back/ (.ham/held-back/f00000.patch and 1 more), where changes held back from a delivery are kept."
        ),
        "{detail}"
    );
    assert!(!detail.contains("description"), "{detail}");
    assert!(!detail.contains("branch holds"), "{detail}");
    let detail = pr_card(&many_held(1), failure).await;
    assert!(
        detail.ends_with(
            "The zip holds a file under .ham/held-back/ (.ham/held-back/f00000.patch), where changes held back from a delivery are kept."
        ),
        "{detail}"
    );
    // A run that left the repository unchanged: no pull request, no pushed branch.
    let detail = pr_card_with(
        &many_held(2),
        json!({}),
        Some("Cline left the repository unchanged"),
    )
    .await;
    println!("I864 REVIEW the run card's detail with noPrReason: {detail}");
    assert!(
        detail.starts_with("no pull request: Cline left the repository unchanged."),
        "{detail}"
    );
    assert!(
        detail.ends_with(
            "The zip holds 2 files under .ham/held-back/ (.ham/held-back/f00000.patch and 1 more), where changes held back from a delivery are kept."
        ),
        "{detail}"
    );
    assert!(!detail.contains("branch holds"), "{detail}");
}

/// Issue 864, its review (the cap and the neutral words): a zip run past the cap counts every file too, in neutral words.
#[tokio::test]
async fn d864c3p3fix_a_zip_past_the_cap_counts_every_held_back_file() {
    let held = many_held(30);
    let mut paths: Vec<&str> = vec![SOURCE];
    paths.extend(held.iter().map(String::as_str));
    let detail = card(
        RunTarget::S3Only,
        json!({}),
        validated(DeliveryTarget::Zip, false, &paths),
    )
    .await;
    assert!(
        detail.ends_with(
            "The zip holds 30 files under .ham/held-back/ (.ham/held-back/f00000.patch and 29 more), where changes held back from a delivery are kept."
        ),
        "{detail}"
    );
}
