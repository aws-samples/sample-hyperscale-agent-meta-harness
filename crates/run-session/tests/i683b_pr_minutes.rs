//! Issue 683 in the pull request (review of 2026-12-13): the comment with the clean-checkout test report of a run whose guessed
//! `cargo test` was stopped at its 60 s limit while still building names the number of minutes and the command that raises the limit.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::gateway::GatewayRequest;
use harness_protocol::direct::{
    DirectOutcome, NOT_RUN_MARK, NOT_RUN_PREFIX, TestCommandSource, TestReport, TestReportStatus,
    TestStep, TestStepRole, banned_claim_word, s3,
};
use run_session::ops::{Op, handle};
use serde_json::json;
use support::fakes::*;

const REASON: &str = "still building after 60 s; name a narrower test command in .ham/test-command or raise run.report_command_minutes";

fn report() -> TestReport {
    TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: Some("2026-12-13T10:00:00Z".into()),
        duration_ms: 61_000,
        steps: vec![TestStep {
            role: TestStepRole::Test,
            source: TestCommandSource::Detected,
            command: "cargo test".into(),
            exit_code: None,
            timed_out: false,
            duration_ms: 60_000,
            limit_s: Some(60),
            counts: None,
            counts_from: Some(NOT_RUN_MARK.into()),
            output_tail: format!("{NOT_RUN_PREFIX}{REASON}\n   Compiling a v0.1.0 (/w/a)\n"),
            output_truncated: false,
            logged: None,
        }],
        summary: None,
    }
}

#[tokio::test]
async fn i683b_the_pull_request_comment_names_the_minutes_and_the_command() {
    let mem = Mem::default();
    mem.seed(repo_target(), "Add a member to the workspace", MODEL);
    mem.put_bundle();
    mem.put_summary(&summary(
        DirectOutcome::ReportedDone,
        Some("Added the member."),
        true,
    ));
    mem.put_blob(
        &s3::test_report_key(RUN),
        serde_json::to_vec(&report()).unwrap(),
    );
    let op: Op = serde_json::from_value(json!({
        "op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}}
    }))
    .unwrap();
    let p = handle(&mem.deps(), &op).await.unwrap();
    let GatewayRequest::PushPr(pr) = serde_json::from_value(p["pushPr"].clone()).unwrap() else {
        panic!("push-pr expected");
    };
    let comment = pr
        .comments
        .iter()
        .find(|c| c.starts_with("Clean-checkout test report: "))
        .unwrap_or_else(|| panic!("no report comment: {:?}", pr.comments));
    assert!(
        comment.contains(&format!(
            "Clean-checkout test report: NOT RUN: `cargo test` ({REASON}). Raise the limit with `ham config set run.report_command_minutes 10`.\n"
        )),
        "{comment}"
    );
    assert_eq!(comment.matches("ham config set").count(), 1, "{comment}");
    assert_eq!(banned_claim_word(comment), None, "{comment}");
}
