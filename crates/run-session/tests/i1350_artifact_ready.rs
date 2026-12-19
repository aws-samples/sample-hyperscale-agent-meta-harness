//! Issue 1350: once `plan-delivery` has checked the head it will deliver, and before it marks the run delivering, run-session writes ONE
//! harness `run.waiting` event whose payload kind is `artifact-ready`: the slice whose work is delivered, the head (40 hex), its source
//! (`final` or `snapshot`), the key of the source bundle under the stage's bucket (no bucket name, no URL), and the digest and version of
//! the bundle only when agentd's pin of it carries them. Its id is made from the plan's `plannedAtMs`, so a retry writes the same id and
//! the same bytes, and it sorts below `goal.status` delivering and every later event of the flow, also when the validator then refuses
//! the delivery. A run that delivers nothing writes none. It is a fact about a stored bundle, never a delivery: it changes no status.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::s3;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::output_pins::OutputPins;
use harness_protocol::target::RunTarget;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

async fn call(mem: &Mem, v: Value) -> Value {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

async fn start(mem: &Mem) {
    call(
        mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await;
}

fn plan_op(session: Value) -> Value {
    json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": session})
}

fn done() -> Value {
    json!({"turn": turn_output(true), "failure": {}})
}

fn lost() -> Value {
    json!({"turn": {}, "failure": {"Error": "States.HeartbeatTimeout", "Cause": "heartbeat"}})
}

/// A run that ended with a summary and its final bundle.
fn delivering() -> Mem {
    let mem = Mem::default();
    mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    mem.put_bundle();
    mem.put_summary(&summary(
        harness_protocol::direct::DirectOutcome::ReportedDone,
        Some("Added pct."),
        true,
    ));
    mem
}

fn inline(e: &Envelope) -> Value {
    match &e.payload {
        Payload::Inline { value } => value.clone(),
        Payload::ClaimCheck { .. } => Value::Null,
    }
}

/// Every harness `run.waiting` whose payload kind is `artifact-ready`.
fn artifact_events(mem: &Mem) -> Vec<Envelope> {
    mem.envelopes()
        .into_iter()
        .filter(|e| {
            e.event_type == EventType::RunWaiting
                && inline(e).get("kind").and_then(Value::as_str) == Some("artifact-ready")
        })
        .collect()
}

fn delivering_status_id(mem: &Mem) -> String {
    mem.envelopes()
        .into_iter()
        .find(|e| {
            e.event_type == EventType::GoalStatus && inline(e)["phase"] == json!("delivering")
        })
        .map(|e| e.event_id)
        .unwrap()
}

#[tokio::test]
async fn i1350_a_run_that_delivers_writes_one_artifact_ready_event_before_it_is_delivering() {
    let mem = delivering();
    start(&mem).await;
    let skip = mem.event_writes().len();
    let p = call(&mem, plan_op(done())).await;
    assert_eq!(p["deliver"], true, "{p}");
    let found = artifact_events(&mem);
    assert_eq!(
        found.len(),
        1,
        "TRIGGER: one artifact-ready event per delivery: {:?}",
        mem.event_types()
    );
    let e = &found[0];
    assert_eq!(e.authority, Authority::Harness);
    assert_eq!(e.agent_id, None);
    let v = inline(e);
    assert_eq!(v["kind"], json!("artifact-ready"), "{v}");
    assert_eq!(v["session"], json!(1), "{v}");
    assert_eq!(v["headSha"], json!(HEAD), "{v}");
    assert_eq!(v["source"], json!("final"), "{v}");
    assert_eq!(v["object"], json!(s3::bundle_key(RUN)), "{v}");
    // A run whose agent item requires no pins has none: no digest and no version.
    assert!(
        v.get("sha256").is_none() && v.get("versionId").is_none(),
        "{v}"
    );
    let text = v.to_string();
    assert!(!text.contains(BUCKET) && !text.contains("s3://"), "{text}");
    // The event is written first and sorts below the delivering status, which it is written before.
    let writes: Vec<(String, String)> = mem.event_writes().into_iter().skip(skip).collect();
    assert_eq!(writes[0], (e.event_id.clone(), "run.waiting".to_string()));
    assert!(e.event_id < delivering_status_id(&mem));
    mem.assert_event_writes_ascend(skip, "plan-delivery with the artifact-ready event");
}

#[tokio::test]
async fn i1350_the_event_sorts_below_every_delivery_event_and_changes_no_status() {
    let mem = delivering();
    start(&mem).await;
    let skip = mem.event_writes().len();
    let plan = call(&mem, plan_op(done())).await;
    call(
        &mem,
        json!({"op": "finalize", "runId": RUN, "plan": plan, "validated": {"pass": true},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
            "prLink": {"prUrl": "https://example.invalid/pr/1"}, "prFailure": {}}),
    )
    .await;
    let types: Vec<String> = mem
        .event_writes()
        .into_iter()
        .skip(skip)
        .map(|(_, t)| t)
        .collect();
    assert_eq!(
        types,
        [
            "run.waiting",
            "goal.status",
            "delivery.pr",
            "delivery.ready",
            "goal.status",
            "run.completed"
        ]
    );
    mem.assert_event_writes_ascend(skip, "plan-delivery and finalize");
}

#[tokio::test]
async fn i1350_a_delivery_the_validator_then_refuses_keeps_the_event_below_its_blocked_events() {
    let mem = delivering();
    start(&mem).await;
    let skip = mem.event_writes().len();
    let plan = call(&mem, plan_op(done())).await;
    assert_eq!(plan["deliver"], true, "{plan}");
    call(
        &mem,
        json!({"op": "mark-blocked", "runId": RUN,
            "state": {"failure": {"Error": "States.TaskFailed", "Cause": "the validator refused the delivery"}}}),
    )
    .await;
    let ready = artifact_events(&mem);
    assert_eq!(ready.len(), 1, "{:?}", mem.event_types());
    // `mark-blocked` writes its events from the plan's `plannedAtMs` (`goal.blocked` at + 1 and on): every one of them, and every event
    // written after the artifact-ready event, has a larger id than it.
    let writes: Vec<(String, String)> = mem.event_writes().into_iter().skip(skip).collect();
    assert_eq!(
        writes[0],
        (ready[0].event_id.clone(), "run.waiting".to_string())
    );
    assert!(
        writes.iter().any(|(_, t)| t == "goal.blocked"),
        "{writes:?}"
    );
    for (id, t) in &writes[1..] {
        assert!(
            ready[0].event_id < *id,
            "{t} {id} sorts above the artifact-ready event"
        );
    }
}

#[tokio::test]
async fn i1350_a_retry_writes_the_same_id_and_the_same_bytes() {
    let mem = delivering();
    start(&mem).await;
    let first = call(&mem, plan_op(done())).await;
    let once = artifact_events(&mem);
    let again = call(&mem, plan_op(done())).await;
    assert_eq!(again["plannedAtMs"], first["plannedAtMs"]);
    let twice = artifact_events(&mem);
    assert_eq!(once.len(), 1, "{:?}", mem.event_types());
    assert_eq!(twice, once, "a retry writes the same event");
    let ids: Vec<String> = mem
        .event_writes()
        .into_iter()
        .filter(|(_, t)| t == "run.waiting")
        .map(|(id, _)| id)
        .collect();
    assert_eq!(ids.len(), 2, "both attempts wrote it: {ids:?}");
    assert_eq!(ids[0], ids[1]);
    assert_eq!(
        serde_json::to_vec(&once[0]).unwrap(),
        serde_json::to_vec(&twice[0]).unwrap()
    );
}

#[tokio::test]
async fn i1350_a_run_that_delivers_nothing_writes_no_artifact_ready_event() {
    let mem = Mem::default();
    mem.seed(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
    );
    start(&mem).await;
    let p = call(&mem, plan_op(lost())).await;
    assert_eq!(p["deliver"], false, "{p}");
    assert!(artifact_events(&mem).is_empty(), "{:?}", mem.event_types());
}

#[tokio::test]
async fn i1350_a_snapshot_names_the_snapshot_bundle_and_no_pin() {
    let mem = Mem::default();
    mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    mem.put_snapshot(HEAD);
    start(&mem).await;
    let p = call(&mem, plan_op(lost())).await;
    assert_eq!(p["deliver"], true, "{p}");
    assert_eq!(p["headSource"], "snapshot", "{p}");
    let found = artifact_events(&mem);
    assert_eq!(found.len(), 1, "{:?}", mem.event_types());
    let v = inline(&found[0]);
    assert_eq!(v["source"], json!("snapshot"), "{v}");
    assert_eq!(v["object"], json!(s3::snapshot_bundle_key(RUN)), "{v}");
    assert_eq!(v["headSha"], json!(HEAD), "{v}");
    assert!(
        v.get("sha256").is_none() && v.get("versionId").is_none(),
        "{v}"
    );
}

#[tokio::test]
async fn i1350_a_pinned_final_bundle_carries_its_digest_and_version() {
    let mem = Mem::default();
    mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    mem.put_pinned_agent();
    let body = serde_json::to_vec(&summary(
        harness_protocol::direct::DirectOutcome::ReportedDone,
        Some("Added pct."),
        true,
    ))
    .unwrap();
    let pins = OutputPins {
        bundle: Some(mem.agentd_writes(&s3::bundle_key(RUN), b"BUNDLE".to_vec())),
        summary: Some(mem.agentd_writes(&s3::summary_key(RUN), body)),
        test_report: None,
    };
    let mut turn = turn_output(true);
    turn["outputPins"] = serde_json::to_value(&pins).unwrap();
    let p = call(&mem, plan_op(json!({"turn": turn, "failure": {}}))).await;
    assert_eq!(p["deliver"], true, "{p}");
    let found = artifact_events(&mem);
    assert_eq!(found.len(), 1, "{:?}", mem.event_types());
    let v = inline(&found[0]);
    let pin = pins.bundle.unwrap();
    assert_eq!(v["sha256"], json!(pin.sha256), "{v}");
    assert_eq!(v["versionId"], json!(pin.version_id.unwrap()), "{v}");
    assert_eq!(v["source"], json!("final"), "{v}");
}
