//! Issue 1516: `plan-delivery` counts the commands of the plan only when the worker that made the report lists them all. A run pinned to a worker up
//! to release 5.78 can be delivered by a newer stage; the session's summary names the protocol of its worker.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{
    DirectOutcome, TestCommandSource, TestReport, TestReportStatus, TestStep, TestStepRole, s3,
};
use run_session::ops::{Op, handle};
use serde_json::json;
use support::fakes::*;

const COUNT: &str = "0 of 2 test commands had ended";

/// The sentence of the zip's report for a run whose worker speaks `protocol`: the deadline stopped the last command the report lists.
async fn delivered(protocol: &str) -> String {
    let mem = Mem::default();
    mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    mem.put_bundle();
    let done = DirectOutcome::ReportedDone;
    let mut of_the_session = summary(done, Some("Added pct(a, b)."), true);
    of_the_session.versions.protocol = protocol.into();
    mem.put_summary(&of_the_session);
    let not_run = |command: &str, why: &str| {
        let from = TestCommandSource::TestCommandFile;
        TestStep::not_run(TestStepRole::Test, from, command, why, None)
    };
    let mut slow = not_run("make slow", "");
    slow.timed_out = true;
    slow.limit_s = Some(300);
    slow.counts_from = None;
    slow.output_tail = String::new();
    let report = TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status: TestReportStatus::TimedOut,
        reason: Some("a command was stopped at the run's deadline".into()),
        started_at: None,
        duration_ms: 1_200,
        steps: vec![
            not_run("./mvnw verify", "the session has no container runtime"),
            slow,
        ],
        summary: None,
    };
    mem.put_blob(
        &s3::test_report_key(RUN),
        serde_json::to_vec(&report).unwrap(),
    );
    let op: Op = serde_json::from_value(json!({
        "op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}}
    }))
    .unwrap();
    let plan = handle(&mem.deps(), &op).await.unwrap();
    let copy = mem.blob(&s3::evidence_test_report_key(RUN)).unwrap();
    let copy: TestReport = serde_json::from_slice(&copy).unwrap();
    let line = copy.summary.unwrap().sentence();
    assert!(line.contains("`./mvnw verify` has no result: "), "{line}");
    let package = plan["package"].to_string();
    assert_eq!(package.contains(COUNT), line.contains(COUNT), "{package}");
    line
}

#[tokio::test]
async fn i1516_p3_the_report_of_an_older_worker_is_delivered_without_a_count() {
    let line = delivered("1.92.0").await;
    assert!(!line.contains(COUNT), "{line}");
}

/// A guard, green before the change too.
#[tokio::test]
async fn i1516_guard_the_report_of_this_worker_keeps_its_count() {
    let line = delivered(harness_protocol::PROTOCOL_VERSION).await;
    assert!(line.contains(COUNT), "{line}");
}
