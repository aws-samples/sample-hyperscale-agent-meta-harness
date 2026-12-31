//! `GET /v1/runs/{runId}/test-report`: the summary of the checked test report run-session stored for the run, which `ham` shows on
//! the card of a run that has no zip. The owner alone reads it. A run without a report, or whose report never became ready, answers 404
//! `no-test-report`; a store that fails is an outage. The steps and their output are never in the answer.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, OTHER, World, deps, get_logged, request, run_item};
use control_api::handler::handle;
use harness_protocol::direct::{
    TestReport, TestReportStatus, TestReportSummary, report_not_ready_reason, s3,
};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";

fn world(report: Option<TestReport>) -> World {
    let w = World::new();
    let target = json!({"mode": "s3-only"});
    w.add_run(run_item(RUN, ME, "blocked", "2026-10-15T13:00:00Z", target));
    if let Some(mut r) = report {
        r.summary = Some(r.summary());
        let key = s3::evidence_test_report_key(RUN);
        w.put_object(&key, serde_json::to_vec(&r).unwrap());
    }
    w
}

fn ran() -> TestReport {
    serde_json::from_value(json!({
        "schemaVersion": 1, "runId": RUN, "headSha": HEAD, "status": "ran", "durationMs": 900,
        "steps": [{"role": "test", "source": "detected", "command": "python3 -m pytest -q", "exitCode": 1, "timedOut": false,
            "durationMs": 800, "outputTail": "the output of the step", "outputTruncated": false}]
    }))
    .unwrap()
}

async fn read(w: &World, caller: &str) -> (u16, Value) {
    let path = format!("/v1/runs/{RUN}/test-report");
    let (status, body, _) = get_logged(w, caller, &path, &[]).await;
    (status, body)
}

#[tokio::test]
async fn i864u_the_owner_reads_the_summary_of_the_stored_report_and_nobody_else() {
    let w = world(Some(ran()));
    let (status, body) = read(&w, ME).await;
    assert_eq!(status, 200, "{body}");
    let got: TestReportSummary = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(got, ran().summary());
    assert!(!body.to_string().contains("the output of the step"));
    let (status, body) = read(&w, OTHER).await;
    assert_eq!((status, &body["code"]), (404, &json!("not-found")));
}

#[tokio::test]
async fn i864u_the_route_is_read_only() {
    let w = world(Some(ran()));
    let path = format!("/v1/runs/{RUN}/test-report");
    let req = request(ME, "POST", &path, &[], "");
    assert_eq!(handle(req, &deps(&w)).await.status, 405);
}

#[tokio::test]
async fn i864u_a_run_without_a_finished_report_has_none() {
    let why = Some(report_not_ready_reason(RUN));
    let waits = TestReport::without_steps(RUN, HEAD, TestReportStatus::NotRun, why);
    for report in [None, Some(waits)] {
        // The role may not list the key, so the store refuses the read of an absent one.
        for refused in [false, true] {
            let w = world(report.clone());
            w.no_list_permission.store(refused, Ordering::SeqCst);
            let (status, body) = read(&w, ME).await;
            assert_eq!((status, &body["code"]), (404, &json!("no-test-report")));
        }
    }
    let w = world(None);
    w.objects_down.store(true, Ordering::SeqCst);
    assert_eq!(read(&w, ME).await.0, 503);
}
