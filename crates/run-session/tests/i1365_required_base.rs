//! Issue 1365: a run pinned to its start commit. `prepare` copies the stored request's `requiredBaseSha` into the repo-gateway's stage
//! payload beside `baseRef`, and leaves the member out when the request names none, so that payload is the one of 1.88.0 byte for byte.
//! `prepare` runs when a run really starts, also for a held run once its hold took the condition off, so the gateway compares the branch
//! tip then. `start-session` refuses a staged base other than the required commit before anything is invoked: a repo-gateway that
//! predates the member ignores it and stages the tip, and the run must not start from a commit it did not ask for.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::gateway::{GatewayRequest, StageRequest};
use harness_protocol::api::v1::StartWhen;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

/// The commit the run requires: the base the fake gateway stages ([`BASE`]).
const PINNED: &str = BASE;
/// A commit the branch tip had moved to.
const MOVED: &str = "3333333333333333333333333333333333333333";

async fn prepare(mem: &Mem) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(json!({"op": "prepare", "runId": RUN})).unwrap();
    handle(&mem.deps(), &op).await
}

async fn start(mem: &Mem, staged: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged}),
    )
    .unwrap();
    handle(&mem.deps(), &op).await
}

/// A repository run on `main` whose stored request requires `sha` (none for `None`).
fn pinned(sha: Option<&str>) -> Mem {
    let mem = Mem::default();
    let mut extra = json!({});
    if let Some(s) = sha {
        extra["requiredBaseSha"] = json!(s);
    }
    mem.seed_with(
        repo_target(),
        "Add percent_change(a, b) with tests",
        MODEL,
        Some("main"),
    );
    if !extra.as_object().unwrap().is_empty() {
        let mut v: Value = serde_json::from_slice(
            &mem.blob(&harness_protocol::store::s3::request_key(RUN))
                .unwrap(),
        )
        .unwrap();
        v["requiredBaseSha"] = extra["requiredBaseSha"].clone();
        mem.replace_request(serde_json::to_vec(&v).unwrap());
    }
    mem
}

fn invalid(r: Result<Value, RunSessionError>) -> String {
    match r {
        Err(RunSessionError::Invalid(m)) => m,
        other => panic!("expected an invalid run, got {other:?}"),
    }
}

#[tokio::test]
async fn i1365_the_stage_payload_carries_the_required_commit_beside_the_branch() {
    let mem = pinned(Some(PINNED));
    let out = prepare(&mem).await.unwrap();
    assert_eq!(out["stage"]["baseRef"], "main", "{out}");
    assert_eq!(out["stage"]["requiredBaseSha"], PINNED, "{out}");
    let GatewayRequest::Stage(StageRequest {
        required_base_sha, ..
    }) = serde_json::from_value::<GatewayRequest>(out["stage"].clone()).unwrap()
    else {
        panic!("a stage request")
    };
    assert_eq!(required_base_sha.as_deref(), Some(PINNED));
}

#[tokio::test]
async fn i1365_a_request_without_the_member_gives_the_payload_before_byte_for_byte() {
    let mem = pinned(None);
    let out = prepare(&mem).await.unwrap();
    assert!(out["stage"].get("requiredBaseSha").is_none(), "{out}");
    assert_eq!(
        serde_json::to_string(&out["stage"]).unwrap(),
        serde_json::to_string(&json!({"operation": "stage", "runId": RUN,
            "target": "cc:hamh-e2e-python-calc",
            "containerSignals": ["rust-repository", "default", "rust-repository"], "baseRef": "main"}))
        .unwrap()
    );
}

#[tokio::test]
async fn i1365_a_held_run_carries_the_member_into_the_stage_once_its_hold_lets_it_start() {
    let mem = pinned(Some(PINNED));
    mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().start_when = Some(Box::new(StartWhen {
        at: Some("2026-12-04T00:00:00Z".into()),
        after_run: None,
    }));
    let m = invalid(prepare(&mem).await);
    assert!(m.contains("waits for its start condition"), "{m}");
    // The hold's launch takes the condition off; the stage of the real start then names the required commit.
    mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().start_when = None;
    let out = prepare(&mem).await.unwrap();
    assert_eq!(out["stage"]["requiredBaseSha"], PINNED, "{out}");
}

#[tokio::test]
async fn i1365_start_session_refuses_a_staged_base_other_than_the_required_commit() {
    let mem = pinned(Some(PINNED));
    let mut st = staged();
    st["baseSha"] = json!(MOVED);
    let m = invalid(start(&mem, st).await);
    assert!(
        m.contains("requiredBaseSha") && m.contains(&MOVED[..12]) && m.contains(&PINNED[..12]),
        "{m}"
    );
    assert!(mem.invocations().is_empty(), "the microVM was not invoked");
    assert!(mem.agent().is_none(), "no agent was bound");
    let mut none = staged();
    none.as_object_mut().unwrap().remove("baseSha");
    let m = invalid(start(&mem, none).await);
    assert!(m.contains("requiredBaseSha"), "{m}");
    assert!(mem.invocations().is_empty());
}

#[tokio::test]
async fn i1365_start_session_starts_a_run_staged_on_its_required_commit() {
    let mem = pinned(Some(PINNED));
    start(&mem, staged()).await.unwrap();
    assert_eq!(mem.invocations().len(), 1);
    assert_eq!(mem.turn().unwrap().base_sha.as_deref(), Some(PINNED));
    // The run list records the commit the run started from beside the required one (issue 1161's `baseSha`).
    assert_eq!(mem.search_item().unwrap()["baseSha"], PINNED);
}
