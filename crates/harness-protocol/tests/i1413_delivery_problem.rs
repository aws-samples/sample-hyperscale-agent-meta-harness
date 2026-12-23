//! Issue 1413 (protocol 1.90.0): a run whose push-pr failed stays `complete` with its zip and says why the repository part of its delivery
//! failed, in the optional member `deliveryProblem` (`step`, `reason`, `pushedBranch`) of the Run item, the run summary and the
//! `delivery.ready` event. A body without the member is byte for byte one of 1.89.0, so an older `ham` reads every answer and event.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::RunSummary;
use harness_protocol::orchestration::DeliveryReadyPayload;
use harness_protocol::store::RunItem;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const RUN: &str = "01K6A0000000000000000014Q3";

fn item_body() -> Value {
    json!({
        "runId": RUN, "ownerPrincipalArn": format!("arn:aws:sts::{}:assumed-role/Admin/me", harness_protocol::target::E2E_ACCOUNT),
        "promptSha256": "ab".repeat(32), "target": {"mode": "repo", "repo": "cc:hamh-e2e-app"}, "baseRef": "main",
        "status": "complete", "phase": "delivering", "enginePolicyVersion": 0,
        "createdAt": "2026-12-16T13:35:00Z", "version": 4
    })
}

fn summary_body() -> Value {
    json!({
        "runId": RUN, "status": "complete", "phase": "delivering",
        "target": {"mode": "repo", "repo": "cc:hamh-e2e-app"}, "createdAt": "2026-12-16T13:35:00Z",
        "ownerPrincipalArn": format!("arn:aws:sts::{}:assumed-role/Admin/me", harness_protocol::target::E2E_ACCOUNT),
        "baseRef": "main"
    })
}

fn ready_body() -> Value {
    json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096})
}

fn problem(step: &str, branch: Option<&str>) -> Value {
    let mut p = json!({"step": step, "reason": "unavailable: CodeCommit CreatePullRequest: ThrottlingException: Rate exceeded"});
    if let Some(b) = branch {
        p["pushedBranch"] = json!(b);
    }
    p
}

/// A 1.89.0 body: it parses, writes back the same members and, written again, the same bytes.
fn unchanged<T: DeserializeOwned + Serialize>(body: Value) {
    let parsed: T = serde_json::from_value(body.clone()).unwrap();
    let back = serde_json::to_value(&parsed).unwrap();
    assert_eq!(back, body);
    let bytes = serde_json::to_string(&parsed).unwrap();
    assert!(!bytes.contains("deliveryProblem"), "{bytes}");
    let again: T = serde_json::from_str(&bytes).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), bytes);
}

/// A body with the member keeps it whole when it is read and written back.
fn kept<T: DeserializeOwned + Serialize>(mut body: Value, p: Value) {
    body["deliveryProblem"] = p.clone();
    let parsed: T = serde_json::from_value(body).unwrap();
    let back = serde_json::to_value(&parsed).unwrap();
    assert_eq!(back["deliveryProblem"], p, "{back}");
}

#[test]
fn i1413_a_1_89_0_body_of_the_run_item_the_summary_and_delivery_ready_is_unchanged() {
    unchanged::<RunItem>(item_body());
    unchanged::<RunSummary>(summary_body());
    unchanged::<DeliveryReadyPayload>(ready_body());
    let mut with_pr = ready_body();
    with_pr["prUrl"] = json!("https://example.invalid/pr/1");
    unchanged::<DeliveryReadyPayload>(with_pr);
}

#[test]
fn i1413_the_three_types_carry_delivery_problem_with_its_wire_words() {
    let branch = format!("harness/{RUN}");
    for p in [
        problem("pull-request", Some(&branch)),
        problem("push", None),
    ] {
        kept::<RunItem>(item_body(), p.clone());
        kept::<RunSummary>(summary_body(), p.clone());
        kept::<DeliveryReadyPayload>(ready_body(), p);
    }
}

#[test]
fn i1413_pushed_branch_is_left_out_when_absent() {
    let mut body = summary_body();
    body["deliveryProblem"] = problem("push", None);
    let parsed: RunSummary = serde_json::from_value(body).unwrap();
    let bytes = serde_json::to_string(&parsed).unwrap();
    assert!(bytes.contains("\"deliveryProblem\""), "{bytes}");
    assert!(!bytes.contains("pushedBranch"), "{bytes}");
}

// ---- of_failure: the note of a pushed branch, read back -----------------------------------------------------------------------

use harness_protocol::delivery_problem::{
    DeliveryProblem, DeliveryStep, of_failure, of_failure_or, pushed_note, run_branch,
};

fn note() -> String {
    pushed_note(&run_branch(RUN))
}

#[test]
fn i1413_the_note_is_fixed_text_that_names_the_branch() {
    assert_eq!(run_branch(RUN), format!("harness/{RUN}"));
    assert_eq!(note(), format!("the branch harness/{RUN} was pushed; "));
}

#[test]
fn i1413_the_note_after_each_prefix_of_the_error_text_is_the_step_pull_request() {
    for prefix in ["unavailable: ", "invalid input: ", "access denied: ", ""] {
        let reason = format!(
            "{prefix}{}CodeCommit CreatePullRequest: MaximumOpenPullRequestsExceededException",
            note()
        );
        let p = of_failure(RUN, &reason);
        assert_eq!(
            p,
            DeliveryProblem {
                step: DeliveryStep::PullRequest,
                reason: format!(
                    "{prefix}CodeCommit CreatePullRequest: MaximumOpenPullRequestsExceededException"
                ),
                pushed_branch: Some(format!("harness/{RUN}")),
            },
            "{prefix:?}"
        );
    }
}

#[test]
fn i1413_a_text_without_the_note_is_the_step_push_with_no_branch() {
    let p = of_failure(
        RUN,
        "unavailable: git push: RPC failed; HTTP 429 curl 22 The requested URL returned error: 429",
    );
    assert_eq!(p.step, DeliveryStep::Push);
    assert_eq!(p.pushed_branch, None);
    assert_eq!(
        p.reason,
        "unavailable: git push: RPC failed; HTTP 429 curl 22 The requested URL returned error: 429"
    );
}

#[test]
fn i1413_the_note_in_the_middle_of_a_text_or_for_another_run_does_not_count() {
    let middle = format!("unavailable: CodeCommit said: {}nothing", note());
    assert_eq!(of_failure(RUN, &middle).step, DeliveryStep::Push);
    let doubled = format!("unavailable: unavailable: {}x", note());
    assert_eq!(of_failure(RUN, &doubled).step, DeliveryStep::Push);
    let other = format!(
        "unavailable: {}x",
        pushed_note("harness/01K6A00000000000000000OTHR")
    );
    let p = of_failure(RUN, &other);
    assert_eq!(p.step, DeliveryStep::Push);
    assert_eq!(p.pushed_branch, None);
    assert!(
        p.reason.contains("was pushed"),
        "the text stays whole: {}",
        p.reason
    );
    // A prefix of the branch is not the branch.
    let short = format!(
        "unavailable: {}x",
        pushed_note(&format!("harness/{}", &RUN[..20]))
    );
    assert_eq!(of_failure(RUN, &short).step, DeliveryStep::Push);
}

#[test]
fn i1413_a_long_reason_is_cut_at_a_word_and_a_long_word_hard() {
    let words = format!("unavailable: {}", "throttled again ".repeat(100));
    let p = of_failure(RUN, &words);
    assert!(
        p.reason.chars().count() <= 1_000,
        "{}",
        p.reason.chars().count()
    );
    assert!(
        p.reason.chars().count() > 980,
        "{}",
        p.reason.chars().count()
    );
    assert!(
        p.reason.ends_with("throttled") || p.reason.ends_with("again"),
        "{}",
        &p.reason[p.reason.len() - 20..]
    );
    let word = format!("{}{}", note(), "x".repeat(1_500));
    let p = of_failure(RUN, &word);
    assert_eq!(p.step, DeliveryStep::PullRequest);
    assert_eq!(p.reason, "x".repeat(1_000));
}

#[test]
fn i1413_the_reason_is_one_line_without_control_characters_and_never_empty() {
    let p = of_failure(
        RUN,
        "unavailable: git push:\n  remote:\terror\u{1b}[31m red\u{7}\r\n",
    );
    assert_eq!(p.reason, "unavailable: git push: remote: error[31m red");
    assert!(!p.reason.chars().any(char::is_control));
    assert_eq!(
        of_failure(RUN, "").reason,
        "the delivery call gave no reason"
    );
    assert_eq!(
        of_failure(RUN, " \n\u{1b}").reason,
        "the delivery call gave no reason"
    );
    assert_eq!(
        of_failure_or(RUN, "", Some("Unavailable")).reason,
        "Unavailable"
    );
    let bare = of_failure(RUN, &note());
    assert_eq!(bare.step, DeliveryStep::PullRequest);
    assert_eq!(bare.reason, "the delivery call gave no reason");
}

#[test]
fn i1413_an_unknown_step_reads_as_other() {
    let p: DeliveryProblem =
        serde_json::from_value(json!({"step": "merge", "reason": "later server"})).unwrap();
    assert_eq!(p.step, DeliveryStep::Other);
    for (step, word) in [
        (DeliveryStep::Push, "push"),
        (DeliveryStep::PullRequest, "pull-request"),
    ] {
        assert_eq!(serde_json::to_value(step).unwrap(), json!(word));
        assert_eq!(
            serde_json::from_value::<DeliveryStep>(json!(word)).unwrap(),
            step
        );
    }
}

#[test]
fn i1413_the_contract_files_name_the_member() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.92.0");
    let v1 = &docs["openapi-v1.json"]["components"]["schemas"];
    assert!(
        v1["RunSummary"]["properties"]
            .get("deliveryProblem")
            .is_some(),
        "{}",
        v1["RunSummary"]
    );
    assert!(v1.get("DeliveryProblem").is_some());
    let items = &docs["items.schema.json"];
    assert!(items.to_string().contains("deliveryProblem"));
    let orchestration = &docs["orchestration.schema.json"];
    assert!(orchestration.to_string().contains("deliveryProblem"));
    // The run's start, the invocation and the slice gain no member, so no image row reports one.
    for name in ["DirectInvocationRequest", "DirectSlice"] {
        assert!(
            !docs["runtime.schema.json"]["$defs"][name]
                .to_string()
                .contains("deliveryProblem"),
            "{name}"
        );
    }
    assert!(
        !v1["StartDirectRunRequest"]
            .to_string()
            .contains("deliveryProblem")
    );
}
