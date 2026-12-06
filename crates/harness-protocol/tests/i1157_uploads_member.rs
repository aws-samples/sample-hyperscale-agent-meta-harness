//! The number of files a run was started with that `ham` uploaded before it started (`RunSummary.uploads`).
// Issue 1157, point 3 (protocol 1.76.0): a client can tell such a run from its row, because a retry or a resume of it is refused.
#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::{RunDetail, RunSummary};
use serde_json::{Value, json};

fn summary(uploads: Option<u32>) -> Value {
    let mut v = json!({
        "runId": "01K6A0000000000000000000S7", "status": "paused", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-05T08:00:00Z", "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/A/b",
    });
    if let Some(n) = uploads {
        v["uploads"] = json!(n);
    }
    v
}

#[test]
fn i1157_a_summary_carries_the_number_of_uploaded_files_both_ways() {
    let s: RunSummary = serde_json::from_value(summary(Some(2))).unwrap();
    assert_eq!(s.uploads, Some(2));
    assert_eq!(serde_json::to_value(&s).unwrap(), summary(Some(2)));
}

#[test]
fn i1157_a_summary_without_uploads_is_the_summary_of_1_75_0() {
    let s: RunSummary = serde_json::from_value(summary(None)).unwrap();
    assert_eq!(s.uploads, None);
    let back = serde_json::to_value(&s).unwrap();
    assert!(back.get("uploads").is_none(), "{back}");
    assert_eq!(back, summary(None));
}

#[test]
fn i1157_the_detail_carries_the_member_in_its_summary() {
    let d: RunDetail = serde_json::from_value(json!({
        "summary": summary(Some(1)), "tokensUsed": 0, "costUsd": 0.0
    }))
    .unwrap();
    assert_eq!(d.summary.uploads, Some(1));
}

// Issue 1157, point 6: `keepUploads: true` in a start request keeps the files ham uploaded after the run's end; without it the stage
// deletes them when the run ends. A request without it is byte for byte the request of 1.75.0.
#[test]
fn i1157_the_start_request_carries_keep_uploads_only_when_it_is_given() {
    let base = json!({"prompt": "Read the data", "target": {"mode": "s3-only"}, "model": "us.anthropic.claude-sonnet-5-5", "rules": []});
    let plain: harness_protocol::api::v1::StartDirectRunRequest =
        serde_json::from_value(base.clone()).unwrap();
    assert!(
        serde_json::to_value(&plain)
            .unwrap()
            .get("keepUploads")
            .is_none()
    );
    let mut kept = base;
    kept["keepUploads"] = json!(true);
    let r: harness_protocol::api::v1::StartDirectRunRequest = serde_json::from_value(kept).unwrap();
    assert_eq!(
        serde_json::to_value(&r).unwrap()["keepUploads"],
        json!(true)
    );
}
