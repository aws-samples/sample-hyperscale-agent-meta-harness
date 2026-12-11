//! Review of row R43, finding 1: a series cannot carry files that `ham` uploads before a run starts. The files sit under the first run's
//! own input (`runs/<run>/input/upload/<name>`), the next run of the series copies the request with its `uploads` list, and the worker of
//! that run reads them under its own id, where none exists, so every later run would fail before its prompt. The start and its check
//! refuse a `schedule` beside a non-empty `uploads` with the 409 `uploads-not-carried` of the retry and the resume, and write nothing.
//! A schedule without uploads and uploads without a schedule are answered as before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use ham_core::attachments::UPLOADS_NOT_CARRIED;
use serde_json::{Value, json};

/// The SHA-256 of the seven bytes `launch!`.
const SHA: &str = "304ee9ca05b8865f152893529c76c724d8fc06e3e5b8fb3403ad85e285663efd";

fn in_days(days: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    harness_protocol::common::rfc3339_of_unix(i64::try_from(now / 60 * 60).unwrap() + days * 86_400)
}

fn body(schedule: bool, uploads: bool) -> Value {
    let mut b = json!({
        "prompt": "Run the nightly dependency audit",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": []
    });
    if schedule {
        b["schedule"] = json!({"firstAt": in_days(1), "everyS": 86_400});
    }
    if uploads {
        b["uploads"] = json!([{"name": "launch.tgz", "size": 7, "sha256": SHA}]);
    }
    b
}

async fn post(w: &World, path: &str, key: &str, b: &Value) -> (u16, Value) {
    let mut r = request(ME, "POST", path, &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

fn untouched(w: &World) {
    assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
    assert!(w.started.lock().unwrap().is_empty(), "no execution started");
    assert!(w.held.lock().unwrap().is_empty(), "no hold started");
    assert!(
        w.presigned_puts.lock().unwrap().is_empty(),
        "no upload was signed"
    );
    assert!(w.idem.lock().unwrap().is_empty(), "no key was claimed");
    assert_eq!(w.count("blob_put"), 0, "no blob was written");
}

#[tokio::test]
async fn r43fix_a_start_with_a_schedule_and_uploads_is_refused_with_uploads_not_carried() {
    let w = World::new();
    let (status, v) = post(&w, "/v1/direct/runs", "k-r43fix-1", &body(true, true)).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some(UPLOADS_NOT_CARRIED)),
        "{v}"
    );
    let message = v["message"].as_str().unwrap();
    assert!(message.contains("--every"), "{message}");
    assert!(
        message.contains("which a series cannot bring to its next run"),
        "{message}"
    );
    untouched(&w);
}

#[tokio::test]
async fn r43fix_the_check_of_a_start_with_a_schedule_and_uploads_answers_like_the_start() {
    let w = World::new();
    let (status, v) = post(&w, "/v1/direct/runs/check", "k-r43fix-2", &body(true, true)).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some(UPLOADS_NOT_CARRIED)),
        "{v}"
    );
    untouched(&w);
}

#[tokio::test]
async fn r43fix_a_schedule_alone_and_uploads_alone_are_answered_as_before() {
    let w = World::new();
    let (status, v) = post(&w, "/v1/direct/runs", "k-r43fix-3", &body(true, false)).await;
    assert_eq!(status, 201, "{v}");
    let w = World::new();
    let (status, v) = post(&w, "/v1/direct/runs", "k-r43fix-4", &body(false, true)).await;
    assert_eq!(status, 202, "the stage waits for the file: {v}");
}
