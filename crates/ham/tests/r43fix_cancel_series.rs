//! Review of row R43, finding 6: what `ham cancel` says about a series. The JSON line of a cancel that ended the waiting run of a series
//! carries `seriesStopped: true`, as the plain output carries `ham_core::series::stopped_line`. Both rest on the run as it is after the cancel,
//! not on a read before it: the waiting run that the cancel ended is `cleared` and still holds its condition (only the write that launches a
//! run takes it off). If the hold launched the run between a read and the cancel, the hold has already held the next run, the cleared run holds
//! no condition, and neither output says that the series stopped.
#![allow(clippy::unwrap_used)]

use ham::api::Api;
use ham::http::{ControlPlane, Response, TransportError};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const RUN: &str = "01K6A0000000000000000000S7";
const SERIES: &str = "01K6A0000000000000000000S1";

/// A stage scripted by path: `GET /v1/runs/<id>` answers `before` until the cancel was posted and `after` from then on, the cancel answers
/// `status`, and every other call (the look for a saved copy) is a 404.
struct CancelStage {
    before: Value,
    after: Value,
    status: &'static str,
    cancelled: AtomicBool,
}

impl ControlPlane for CancelStage {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let (status, body) = if method == "GET" && path == format!("/v1/runs/{RUN}") {
            let d = if self.cancelled.load(Ordering::SeqCst) {
                &self.after
            } else {
                &self.before
            };
            (200, d.clone())
        } else if method == "POST" && path.starts_with(&format!("/v1/runs/{RUN}/cancel")) {
            self.cancelled.store(true, Ordering::SeqCst);
            (200, json!({"runId": RUN, "status": self.status}))
        } else {
            (
                404,
                json!({"code": "no-snapshot", "message": "no saved copy"}),
            )
        };
        Ok(Response {
            status,
            headers: BTreeMap::new(),
            body: body.to_string().into_bytes(),
        })
    }
    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("not used".into()))
    }
}

/// The detail of a run of a series with `status`, holding its condition when `held` (it never started).
fn detail(status: &str, held: bool) -> Value {
    let mut summary = json!({
        "runId": RUN, "status": status, "phase": "planning", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-04T00:00:00Z", "ownerPrincipalArn": "arn:aws:iam::123456789012:role/dev",
        "schedule": {"firstAt": "2026-12-04T09:00:00Z", "everyS": 86_400}, "scheduledFrom": SERIES,
    });
    if held {
        summary["startWhen"] = json!({"at": "2026-12-05T09:00:00Z"});
    }
    json!({"summary": summary, "tokensUsed": 0, "costUsd": 0.0})
}

/// The lines `ham cancel` prints on standard output: the run reads `before` until the cancel and `after` once it was sent, and the cancel
/// answers `status`.
async fn cancel(
    before: Value,
    after: Value,
    status: &'static str,
    discard: bool,
    json: bool,
) -> Vec<String> {
    let api = Api::new(Arc::new(CancelStage {
        before,
        after,
        status,
        cancelled: AtomicBool::new(false),
    }));
    let out = ham::output::Output::capture();
    let code = ham::commands::cmd_cancel(&api, RUN, discard, json, &out).await;
    let done = out.finish(code);
    assert_eq!(code, 0, "{}", done.stderr_text());
    done.stdout_text().lines().map(str::to_string).collect()
}

fn one_json(lines: &[String]) -> Value {
    assert_eq!(lines.len(), 1, "{lines:?}");
    serde_json::from_str(&lines[0]).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r43fix_ham_cancel_json_of_the_waiting_run_says_the_series_stopped() {
    let waiting = detail("active", true);
    let v = one_json(&cancel(waiting, detail("cleared", true), "cleared", false, true).await);
    assert_eq!(v["seriesStopped"], json!(true), "{v}");
    assert_eq!(v["status"], json!("cleared"), "{v}");
    // A keep-the-work cancel of a run of the series that already works stops no series: the line says nothing of one.
    let working = detail("active", false);
    let v = one_json(&cancel(working.clone(), working, "active", false, true).await);
    assert!(v.get("seriesStopped").is_none(), "{v}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r43fix_ham_cancel_says_the_series_stopped_only_when_the_cancel_ended_the_waiting_run() {
    // The client read the waiting run; the hold launched it (the condition came off and the next run was held) before the `--discard` cancel
    // cleared it. No output may say that the series stopped: its next run waits.
    let raced = || (detail("active", true), detail("cleared", false));
    let (before, after) = raced();
    let lines = cancel(before, after, "cleared", true, false).await;
    assert!(!lines.iter().any(|l| l.contains("series")), "{lines:?}");
    let (before, after) = raced();
    let v = one_json(&cancel(before, after, "cleared", true, true).await);
    assert!(v.get("seriesStopped").is_none(), "{v}");
    // The `--discard` cancel that ended the waiting run before its launch: the line is there.
    let lines = cancel(
        detail("active", true),
        detail("cleared", true),
        "cleared",
        true,
        false,
    )
    .await;
    assert!(
        lines
            .iter()
            .any(|l| l == &ham_core::series::stopped_line(RUN)),
        "{lines:?}"
    );
}
