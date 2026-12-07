//! Issue 1122: a pull request whose head is the copy the service read back from a lost session's storage says so, and the plan's record
//! (`evidence/direct.json`) keeps the fact as `readBack`, so a script can tell it from a delivery of the last saved snapshot. A delivery of
//! the last saved snapshot keeps its words and its record has no such member.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::s3;
use run_session::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const CANCEL_AT: &str = "2026-10-13T18:55:22Z";
const READ_BACK_PR: &str = "This pull request holds the files the service read back from the session's storage after the session ended, \
                            not Cline's final result.";

fn sha(c: char) -> String {
    c.to_string().repeat(40)
}

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// A repository run whose first session started at `T0`, saved a copy at commit `s` and was stopped by the user's cancel.
async fn started_with_copy(s: &str) -> Mem {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    clear_pauses();
    mem.seed_with_members(
        repo_target(),
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"maxRunS": 8_000}),
    );
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    mem.put_snapshot_t(1, s);
    mem.set_cancel(CANCEL_AT);
    mem
}

fn silence() -> Value {
    json!({"turn": {}, "failure": {"Error": "States.HeartbeatTimeout", "Cause": "heartbeat"}})
}

/// What a worker answers after it stored a copy at commit `head` on top of `parent`.
fn stored(head: &str, parent: &str, sum: &str) -> Value {
    json!({
        "attemptId": "<attempt>", "runId": RUN, "session": 1, "recovered": true,
        "copy": {"headSha": head, "treeSha": sha('7'), "parentSha": parent,
                 "marker": {"schemaVersion": 1, "session": 1, "count": 5, "headSha": parent},
                 "stable": true, "files": 12, "bytes": 3456, "bundleBytes": 60, "bundleSha256": sum},
        "comparison": {"state": "done", "sameAsBaseline": false, "regressed": 0, "rewritten": 0},
        "uptimeS": 41, "tookMs": 2300, "agentdVersion": "0.1.0"
    })
}

/// next-slice, then plan-delivery: the plan.
async fn end_and_plan(mem: &Mem) -> Value {
    let out = call(
        mem,
        json!({"op": "next-slice", "runId": RUN, "staged": staged(), "session": silence(), "loop": {"slice": 1}}),
    )
    .await
    .unwrap();
    assert_eq!(
        out["continue"],
        json!(false),
        "the cancel ends the run: {out}"
    );
    call(
        mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": silence(), "loop": out}),
    )
    .await
    .unwrap()
}

fn evidence_of(mem: &Mem) -> Value {
    serde_json::from_slice(
        &mem.blob(&s3::evidence_key(RUN))
            .expect("evidence/direct.json"),
    )
    .unwrap()
}

#[tokio::test]
async fn i1122_the_pull_request_of_files_read_back_says_so_and_the_record_keeps_it() {
    let (s, r) = (sha('5'), sha('6'));
    let mem = started_with_copy(&s).await;
    let sum = mem.put_recovery_bundle(1, &r);
    mem.recover_answers(&stored(&r, &s, &sum));
    let rec = call(
        &mem,
        json!({"op": "recover", "runId": RUN, "session": silence(), "loop": {"slice": 1}}),
    )
    .await
    .unwrap();
    assert_eq!(
        rec["recovery"], "copied",
        "TRIGGER PRESENT: the files were read back: {rec}"
    );
    let p = end_and_plan(&mem).await;
    assert_eq!(
        p["headSha"],
        json!(r),
        "TRIGGER PRESENT: the files read back are delivered: {p}"
    );
    assert_eq!(p["headSource"], json!("snapshot"));
    let description = p["pushPr"]["description"].as_str().unwrap();
    assert!(description.contains(READ_BACK_PR), "{description}");
    assert!(
        !description.contains("last saved snapshot"),
        "{description}"
    );
    assert_eq!(evidence_of(&mem)["readBack"], json!(true));
}

#[tokio::test]
async fn i1122_a_delivery_of_the_last_saved_snapshot_keeps_its_words_and_no_read_back_member() {
    let s = sha('5');
    let mem = started_with_copy(&s).await;
    let p = end_and_plan(&mem).await;
    assert_eq!(p["headSha"], json!(s), "{p}");
    assert_eq!(p["headSource"], json!("snapshot"));
    let description = p["pushPr"]["description"].as_str().unwrap();
    assert!(
        description.contains("This pull request holds the last saved snapshot of the work"),
        "{description}"
    );
    assert!(!description.contains("read back"), "{description}");
    assert_eq!(evidence_of(&mem).get("readBack"), None);
}

// A retry of plan-delivery reads the stored decision back: the fact that the files were read back comes from the record.
#[tokio::test]
async fn i1122_a_retry_reads_the_fact_back_from_the_stored_decision() {
    let (s, r) = (sha('5'), sha('6'));
    let mem = started_with_copy(&s).await;
    let sum = mem.put_recovery_bundle(1, &r);
    mem.recover_answers(&stored(&r, &s, &sum));
    call(
        &mem,
        json!({"op": "recover", "runId": RUN, "session": silence(), "loop": {"slice": 1}}),
    )
    .await
    .unwrap();
    let out = call(
        &mem,
        json!({"op": "next-slice", "runId": RUN, "staged": staged(), "session": silence(), "loop": {"slice": 1}}),
    )
    .await
    .unwrap();
    let plan = json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": silence(), "loop": out});
    let first = call(&mem, plan.clone()).await.unwrap();
    let again = call(&mem, plan).await.unwrap();
    assert_eq!(
        again["plannedAtMs"], first["plannedAtMs"],
        "TRIGGER PRESENT: the decision is read back: {again}"
    );
    let description = again["pushPr"]["description"].as_str().unwrap();
    assert!(description.contains(READ_BACK_PR), "{description}");
}
