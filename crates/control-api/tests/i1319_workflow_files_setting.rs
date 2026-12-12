//! Issue 1319: control-api decides whether a run's delivery to a repository takes files under `.github/workflows/`, and writes the answer
//! into the stored request, which the worker's words and the delivery plan both read (as they read the target). The request's own
//! `deliveryWorkflowFiles: true` (the user's `run.delivery_workflow_files`) turns it on for the run; else the stage's setting
//! `HAMH_DELIVERY_WORKFLOW_FILES` (`on` or `off`, the function's variable of the same name) turns it on for every run of the backend. Off
//! is stored as no member, so the stored request of a run that keeps the default is byte for byte the one of the release before. A zip run
//! stores no member either: a zip takes such files whatever the setting says.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use control_api::direct::workflow_files_from_lookup;
use harness_protocol::store::s3;
use serde_json::{Value, json};

const REPO: &str = "cc:hamh-e2e-python-calc";

fn body(extra: Value) -> Value {
    let mut b = json!({
        "prompt": "Add a pinned CodeQL workflow",
        "target": {"mode": "repo", "repo": REPO},
        "model": SONNET,
        "rules": []
    });
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    b
}

/// Starts a run on a stage whose setting is `stage` (`None`: the stage holds no setting).
async fn start(w: &World, key: &str, b: &Value, stage: Option<bool>) -> (u16, Value) {
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let mut d = deps(w);
    if let Some(on) = stage {
        d.workflow_files = on;
    }
    let out = control_api::handler::handle(r, &d).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

fn stored_bytes(w: &World, run_id: &str) -> Vec<u8> {
    w.objects.lock().unwrap()[&s3::request_key(run_id)].clone()
}

fn stored(w: &World, run_id: &str) -> Value {
    serde_json::from_slice(&stored_bytes(w, run_id)).unwrap()
}

async fn stored_of(b: &Value, stage: Option<bool>) -> Value {
    let w = World::new();
    w.allow(REPO);
    let (status, v) = start(&w, "k-1", b, stage).await;
    assert_eq!(status, 201, "{v}");
    stored(&w, v["runId"].as_str().unwrap())
}

#[tokio::test]
async fn i1319_the_runs_member_is_stored_as_true() {
    let kept = stored_of(&body(json!({"deliveryWorkflowFiles": true})), None).await;
    assert_eq!(kept["deliveryWorkflowFiles"], json!(true), "{kept}");
}

#[tokio::test]
async fn i1319_the_backends_setting_alone_is_stored_as_true() {
    let kept = stored_of(&body(json!({})), Some(true)).await;
    assert_eq!(
        kept["deliveryWorkflowFiles"],
        json!(true),
        "TRIGGER: the stage's setting reaches the stored request: {kept}"
    );
}

/// Guard: without the member and the stage's setting, and with `false` said out loud, the stored request is the one of the release before.
#[tokio::test]
async fn i1319_off_is_stored_as_no_member_byte_for_byte() {
    let w = World::new();
    w.allow(REPO);
    let (_, plain) = start(&w, "k-2", &body(json!({})), None).await;
    let (_, said) = start(
        &w,
        "k-3",
        &body(json!({"deliveryWorkflowFiles": false})),
        Some(false),
    )
    .await;
    let a = stored_bytes(&w, plain["runId"].as_str().unwrap());
    let b = stored_bytes(&w, said["runId"].as_str().unwrap());
    assert!(
        !String::from_utf8(a.clone())
            .unwrap()
            .contains("deliveryWorkflowFiles"),
        "no member for the default"
    );
    assert_eq!(a, b, "`false` is the default and is stored as no member");
}

/// A zip run takes such files whatever the setting: no member is stored for it.
#[tokio::test]
async fn i1319_a_zip_run_stores_no_member() {
    let kept = stored_of(
        &body(json!({"target": {"mode": "s3-only"}, "deliveryWorkflowFiles": true})),
        Some(true),
    )
    .await;
    assert!(kept.get("deliveryWorkflowFiles").is_none(), "{kept}");
}

#[test]
fn i1319_the_stage_setting_is_the_variable_hamh_delivery_workflow_files() {
    let read = |v: Option<&str>| {
        workflow_files_from_lookup(|k| {
            (k == "HAMH_DELIVERY_WORKFLOW_FILES")
                .then(|| v.map(str::to_string))
                .flatten()
        })
    };
    assert_eq!(read(None), Ok(false), "unset is off");
    assert_eq!(read(Some("")), Ok(false), "empty is off");
    assert_eq!(read(Some("off")), Ok(false));
    assert_eq!(read(Some("on")), Ok(true));
    assert_eq!(read(Some(" ON ")), Ok(true), "trimmed, any letter case");
    assert!(
        read(Some("yes")).is_err(),
        "another word stops the start of the function"
    );
}
