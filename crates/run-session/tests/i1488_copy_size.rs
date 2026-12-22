//! Issue 1488: the checked copy of the clean-checkout test report that `plan-delivery` writes to `evidence/test-report.json` is never over
//! `MAX_REPORT_BYTES`, the most `ham pull` reads from the zip. The copy is pretty JSON when that fits, else compact JSON. A worker report whose
//! compact JSON with the summary set is exactly the bound has a pretty form over it: the copy is the compact form.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{
    MAX_REPORT_BYTES, MAX_REPORT_TAIL_BYTES, TestCommandSource, TestCounts, TestReport,
    TestReportStatus, TestStep, TestStepRole, s3,
};
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

async fn plan(mem: &Mem) -> Value {
    let op: Op = serde_json::from_value(json!({
        "op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}}
    }))
    .unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

fn seeded() -> Mem {
    let mem = Mem::default();
    mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    mem.put_bundle();
    mem.put_summary(&summary(
        harness_protocol::direct::DirectOutcome::ReportedDone,
        Some("Added pct(a, b)."),
        true,
    ));
    mem
}

fn step(n: u32) -> TestStep {
    TestStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: format!("python3 -m pytest -q tests/part_{n}"),
        exit_code: Some(0),
        timed_out: false,
        duration_ms: 900,
        limit_s: Some(300),
        counts: Some(TestCounts {
            passed: n,
            failed: 0,
            skipped: 0,
        }),
        counts_from: Some("pytest".into()),
        output_tail: String::new(),
        output_truncated: false,
        logged: None,
    }
}

fn report(steps: Vec<TestStep>) -> TestReport {
    TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: Some("2026-12-21T21:00:00Z".into()),
        duration_ms: 1_200,
        steps,
        summary: None,
    }
}

/// The copy the service makes of `r`: cut to its bounds, with the summary computed from its steps.
fn as_copied(r: &TestReport) -> TestReport {
    let mut c = r.clone().bounded();
    c.summary = Some(c.summary());
    c
}

/// Five steps whose tails are single-byte letters, spread so the compact JSON of the copy (the summary set) is exactly `MAX_REPORT_BYTES`.
fn at_the_bound() -> TestReport {
    let mut r = report((1..=5).map(step).collect());
    let empty = serde_json::to_vec(&as_copied(&r)).unwrap().len();
    let mut left = MAX_REPORT_BYTES - empty;
    let each = left.div_ceil(r.steps.len());
    assert!(each < MAX_REPORT_TAIL_BYTES, "{each}");
    let pad = "a".repeat(each);
    for s in &mut r.steps {
        let n = each.min(left);
        s.output_tail = pad[..n].to_string();
        left -= n;
    }
    r
}

#[tokio::test]
async fn i1488_a_copy_whose_pretty_form_is_over_the_bound_is_written_compact_within_it() {
    let r = at_the_bound();
    let want = as_copied(&r);
    let compact = serde_json::to_vec(&want).unwrap();
    // The report the test means: compact exactly at the bound, pretty over it.
    assert_eq!(compact.len(), MAX_REPORT_BYTES);
    assert!(serde_json::to_vec_pretty(&want).unwrap().len() > MAX_REPORT_BYTES);
    drop(compact);
    let mem = seeded();
    mem.put_blob(&s3::test_report_key(RUN), serde_json::to_vec(&r).unwrap());
    drop(r);
    let p = plan(&mem).await;
    assert_eq!(p["deliver"], true);
    let copy = mem
        .blob(&s3::evidence_test_report_key(RUN))
        .expect("the zip's evidence/ gets test-report.json");
    assert!(
        copy.len() <= MAX_REPORT_BYTES,
        "the copy is {} bytes, over the {MAX_REPORT_BYTES} that ham pull reads",
        copy.len()
    );
    let back: TestReport = serde_json::from_slice(&copy).unwrap();
    assert!(back.summary.is_some(), "the summary is set");
    assert_eq!(back, want);
}

#[tokio::test]
async fn i1488_control_a_small_copy_keeps_its_pretty_bytes() {
    let mut r = report(vec![step(12)]);
    r.steps[0].output_tail = "12 passed in 0.31s\n".into();
    let mem = seeded();
    mem.put_blob(&s3::test_report_key(RUN), serde_json::to_vec(&r).unwrap());
    plan(&mem).await;
    let copy = mem.blob(&s3::evidence_test_report_key(RUN)).unwrap();
    assert_eq!(copy, serde_json::to_vec_pretty(&as_copied(&r)).unwrap());
}
