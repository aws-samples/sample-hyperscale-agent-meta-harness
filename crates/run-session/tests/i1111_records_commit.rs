//! Issue 1111: before the first prompt of a follow-up the harness commits the removal of the earlier request's records on top of the
//! delivered commit, and the session summary counts its changed files from that commit. The pull request names the commit, says
//! that the pull request holds those removals, and that the summary counts from it, as it names the DOX starter of a first request.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{ContinueFrom, DirectOutcome};
use harness_protocol::store::RunItem;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const SOURCE: &str = "01K6A0000000000000000000S7";
/// The commit the source run delivered: the base of this run.
const SOURCE_HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
/// The commit that took the earlier request's records out of the work tree.
const RECORDS: &str = "4444444444444444444444444444444444444444";

fn source_run() -> RunItem {
    serde_json::from_value(json!({
        "runId": SOURCE, "ownerPrincipalArn": OWNER, "promptSha256": "cd".repeat(32),
        "target": {"mode": "repo", "repo": "cc:calc"}, "status": "complete", "phase": "green",
        "enginePolicyVersion": 0, "createdAt": "2026-10-13T17:00:00Z", "version": 3
    }))
    .unwrap()
}

/// A repository run that continues `SOURCE`, whose session summary counts its files from `measured_from`.
fn seeded(measured_from: &str) -> Mem {
    let mem = Mem::default();
    let mut request: StartDirectRunRequest =
        mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    request.continue_from = Some(ContinueFrom {
        run_id: SOURCE.into(),
        head_sha: Some(SOURCE_HEAD.into()),
    });
    mem.replace_request(serde_json::to_vec(&request).unwrap());
    mem.0
        .runs
        .lock()
        .unwrap()
        .insert(SOURCE.into(), source_run());
    mem.put_bundle();
    let mut s = summary(DirectOutcome::ReportedDone, Some("Added pct(a, b)."), true);
    s.git.base_sha = Some(measured_from.into());
    s.git.head_sha = Some(HEAD.into());
    mem.put_summary(&s);
    mem
}

async fn description(mem: &Mem) -> Result<String, RunSessionError> {
    let mut staged = staged();
    staged["baseSha"] = json!(SOURCE_HEAD);
    let op: Op = serde_json::from_value(json!({
        "op": "plan-delivery", "runId": RUN, "staged": staged,
        "session": {"turn": turn_output(true), "failure": {}}
    }))
    .unwrap();
    let p: Value = handle(&mem.deps(), &op).await?;
    Ok(p["pushPr"]["description"].as_str().unwrap().to_string())
}

#[tokio::test]
async fn i1111_a_follow_up_measured_from_the_records_commit_names_it_in_the_pull_request() {
    let d = description(&seeded(RECORDS)).await.unwrap();
    let want = "Before the first prompt the harness committed `444444444444` on top of `9d2f1a7c4b8e`: it took the earlier request's records \
                out of the work tree, and this pull request holds those removals. The session summary counts its changed files from \
                `444444444444`; `git show --stat 444444444444` lists the files the commit removed.";
    assert!(d.contains(want), "{d}");
    assert!(!d.contains("DOX starter"), "{d}");
    // It stands before the closing sentence.
    assert!(
        d.find(want).unwrap() < d.find("Nothing in this pull request was checked").unwrap(),
        "{d}"
    );
}

#[tokio::test]
async fn i1111_a_follow_up_measured_from_its_base_names_no_harness_commit() {
    let d = description(&seeded(SOURCE_HEAD)).await.unwrap();
    assert!(!d.contains("Before the first prompt"), "{d}");
}
