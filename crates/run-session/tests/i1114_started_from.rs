//! Issue 1114: a run started from another branch than `main` (`--base harness/<runId>`, a release branch) opens its pull request into
//! `main`, so the pull request also lists that branch's commits that `main` does not have. The description names the branch and the commit
//! the run started from, and points to `ham continue <runId>` for a pull request stacked on an earlier run's. A run started from `main`, and a
//! follow-up, whose pull request is aimed by the gateway, get no such sentence.
#![allow(clippy::unwrap_used)]

mod support;

use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{ContinueFrom, DirectOutcome};
use harness_protocol::store::RunItem;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const SOURCE: &str = "01K6A0000000000000000000S7";
const EARLIER: &str = "harness/01K6A0000000000000000000S7";

fn source_run() -> RunItem {
    serde_json::from_value(json!({
        "runId": SOURCE, "ownerPrincipalArn": OWNER, "promptSha256": "cd".repeat(32),
        "target": {"mode": "repo", "repo": "cc:calc"}, "status": "complete", "phase": "green",
        "enginePolicyVersion": 0, "createdAt": "2026-10-13T17:00:00Z", "version": 3
    }))
    .unwrap()
}

/// The plan of a repository run staged from `base_ref`; a follow-up of an earlier run when `follow_up` is set.
async fn plan_from(base_ref: &str, follow_up: bool) -> Value {
    let mem = Mem::default();
    let mut request: StartDirectRunRequest =
        mem.seed(repo_target(), "Raise the version to 0.17", MODEL);
    if follow_up {
        request.continue_from = Some(ContinueFrom {
            run_id: SOURCE.into(),
            head_sha: Some(BASE.into()),
        });
        mem.replace_request(serde_json::to_vec(&request).unwrap());
        mem.0
            .runs
            .lock()
            .unwrap()
            .insert(SOURCE.into(), source_run());
    }
    mem.put_bundle();
    mem.put_summary(&summary(
        DirectOutcome::ReportedDone,
        Some("Raised it."),
        true,
    ));
    let mut staged = staged();
    staged["baseRef"] = json!(base_ref);
    let op: Op = serde_json::from_value(
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged,
        "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

fn sentence(branch: &str) -> String {
    format!(
        "This run started from the branch `{branch}` at `222222222222`. This pull request targets `main`, so it also lists any commits of \
         `{branch}` that `main` does not have. To open a pull request on top of an earlier run's pull request, continue that run with \
         `ham continue <runId>`."
    )
}

#[tokio::test]
async fn i1114_a_run_started_from_an_earlier_runs_branch_names_it_in_the_description() {
    for base_ref in [format!("refs/heads/{EARLIER}"), EARLIER.to_string()] {
        let p = plan_from(&base_ref, false).await;
        let d = p["pushPr"]["description"].as_str().unwrap();
        assert!(d.contains(&sentence(EARLIER)), "{base_ref}: {d}");
        assert!(
            p["pushPr"].get("followUp").is_none(),
            "TRIGGER PRESENT: no follow-up aims this pull request: {p}"
        );
    }
    let p = plan_from("refs/heads/release/2.0", false).await;
    let d = p["pushPr"]["description"].as_str().unwrap();
    assert!(d.contains(&sentence("release/2.0")), "{d}");
}

#[tokio::test]
async fn i1114_a_run_started_from_main_and_a_follow_up_name_no_starting_branch() {
    for base_ref in ["main", "refs/heads/main"] {
        let p = plan_from(base_ref, false).await;
        let d = p["pushPr"]["description"].as_str().unwrap();
        assert!(
            !d.contains("This run started from the branch"),
            "{base_ref}: {d}"
        );
    }
    let p = plan_from(&format!("refs/heads/{EARLIER}"), true).await;
    assert!(p["pushPr"].get("followUp").is_some(), "{p}");
    let d = p["pushPr"]["description"].as_str().unwrap();
    assert!(!d.contains("This run started from the branch"), "{d}");
}
