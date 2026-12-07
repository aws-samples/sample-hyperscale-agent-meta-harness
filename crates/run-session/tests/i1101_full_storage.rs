//! A lost session whose storage the service read back nearly full starts no further session (`next-slice`).
//!
//! Each session of a run gets a storage of its own, and the next session clones the same repository and restores the same files into
//! it. A repository that fills the storage therefore fills the next one too: a run lost three sessions in a row that way, each 944 MiB
//! used against a stop mark of 960 MiB, and ended after about 40 minutes with no work saved (issue 1101). The worker that reads a lost
//! session's storage back says how full it is by its own disk rule; when it says nearly full, the run ends after that session with the
//! end it would have after the last allowed loss (`session_lost`), and the event says why no new session starts. A reading with room,
//! and an answer without a reading (a worker of an earlier release), leave the restart as it was. A session that never worked on the files
//! read back costs one start, as the guide says, whatever its storage holds: the session after it starts from the saved copy.
//!
//! Item: issue 1101.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::s3;
use harness_protocol::goal::GoalStatus;
use harness_protocol::target::RunTarget;
use run_session::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

fn sha(c: char) -> String {
    c.to_string().repeat(40)
}

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// A run whose first session started and saved a copy at commit `s`.
async fn started_with_copy(s: &str) -> Mem {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    clear_pauses();
    mem.seed_with_members(
        RunTarget::S3Only,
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
    mem
}

fn silence() -> Value {
    json!({"turn": {}, "failure": {"Error": "States.HeartbeatTimeout", "Cause": "heartbeat"}})
}

async fn recover(mem: &Mem) -> Value {
    call(
        mem,
        json!({"op": "recover", "runId": RUN, "session": silence(), "loop": {"slice": 1}}),
    )
    .await
    .unwrap()
}

async fn next_slice(mem: &Mem) -> Value {
    call(
        mem,
        json!({"op": "next-slice", "runId": RUN, "staged": staged(), "session": silence(), "loop": {"slice": 1}}),
    )
    .await
    .unwrap()
}

fn record(mem: &Mem, key: &str) -> Option<Value> {
    mem.blob(key).map(|b| serde_json::from_slice(&b).unwrap())
}

fn end_of(mem: &Mem) -> Value {
    record(mem, &format!("runs/{RUN}/slices/1-end.json")).expect("the end record of session 1")
}

fn lost_events(mem: &Mem) -> Vec<Value> {
    mem.events()
        .into_iter()
        .filter(|(t, v)| t == "run.waiting" && v["kind"] == "session-lost")
        .map(|(_, v)| v)
        .collect()
}

/// The answer of a worker that stored a copy at `head` on top of `parent` and read the storage as `storage` (absent when `None`).
fn stored(head: &str, parent: &str, sum: &str, storage: Option<Value>) -> Value {
    let mut v = json!({
        "attemptId": "<attempt>", "runId": RUN, "session": 1, "recovered": true,
        "copy": {"headSha": head, "treeSha": sha('7'), "parentSha": parent,
                 "marker": {"schemaVersion": 1, "session": 1, "count": 5, "headSha": parent},
                 "stable": true, "files": 12, "bytes": 3456, "bundleBytes": 60, "bundleSha256": sum},
        "comparison": {"state": "done", "sameAsBaseline": false, "regressed": 0, "rewritten": 0},
        "uptimeS": 41, "tookMs": 2300, "agentdVersion": "0.1.0"
    });
    if let Some(s) = storage {
        v["storage"] = s;
    }
    v
}

/// Session 1 saved a copy, was lost, and its storage was read back with `storage`.
async fn lost_and_read(storage: Option<Value>) -> Mem {
    let (s, r) = (sha('5'), sha('6'));
    let mem = started_with_copy(&s).await;
    let sum = mem.put_recovery_bundle(1, &r);
    mem.recover_answers(&stored(&r, &s, &sum, storage));
    assert_eq!(recover(&mem).await["recovery"], "copied");
    mem
}

fn full() -> Value {
    json!({"usedMib": 944, "partial": false, "stopMarkMib": 960, "nearlyFull": true})
}

#[tokio::test]
async fn i1101_a_session_lost_on_a_nearly_full_storage_is_followed_by_no_new_session() {
    let mem = lost_and_read(Some(full())).await;
    let invoked = mem.invocations().len();
    let out = next_slice(&mem).await;
    assert_eq!(out["continue"], json!(false), "no new session: {out}");
    assert_eq!(out["lost"], json!(1), "{out}");
    assert_eq!(out["endReason"], "session_lost", "{out}");
    assert!(record(&mem, &s3::slice_record_key(RUN, 2)).is_none());
    assert_eq!(mem.invocations().len(), invoked, "no session was invoked");
    let end = end_of(&mem);
    assert_eq!(end["endReason"], "session_lost");
    assert_eq!(
        end["storageFull"],
        json!({"usedMib": 944, "stopMarkMib": 960})
    );
    // The decision about the files read back is made as before: the run delivers them.
    assert_eq!(end["recovery"]["used"], true);
    let events = lost_events(&mem);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["then"], "end");
    assert_eq!(events[0]["lostInARow"], 1);
    assert_eq!(events[0]["delivers"], "copy");
    assert_eq!(
        events[0]["storageFull"],
        json!({"usedMib": 944, "stopMarkMib": 960})
    );
    // The reading is kept with what came of the read.
    let result = record(&mem, &s3::recovery_result_key(RUN, 1)).unwrap();
    assert_eq!(result["worker"]["storage"], full());
}

#[tokio::test]
async fn i1101_a_walk_cut_short_above_the_mark_ends_the_run_and_says_at_least() {
    let mem = lost_and_read(Some(
        json!({"usedMib": 870, "partial": true, "stopMarkMib": 960, "nearlyFull": true}),
    ))
    .await;
    let out = next_slice(&mem).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    assert_eq!(
        lost_events(&mem)[0]["storageFull"],
        json!({"usedMib": 870, "stopMarkMib": 960, "partial": true})
    );
}

#[tokio::test]
async fn i1101_a_storage_with_room_and_an_answer_without_a_reading_restart_as_before() {
    for storage in [
        Some(json!({"usedMib": 500, "partial": false, "stopMarkMib": 960, "nearlyFull": false})),
        None,
    ] {
        let mem = lost_and_read(storage.clone()).await;
        let out = next_slice(&mem).await;
        assert_eq!(
            (out["continue"].clone(), out["lost"].clone()),
            (json!(true), json!(1)),
            "{storage:?}: {out}"
        );
        assert!(end_of(&mem).get("storageFull").is_none(), "{storage:?}");
        let events = lost_events(&mem);
        assert_eq!(events[0]["then"], "restart", "{storage:?}");
        assert!(events[0].get("storageFull").is_none(), "{storage:?}");
    }
}

#[tokio::test]
async fn i1101_a_cancel_or_a_discard_decided_first_keeps_its_own_end_and_names_no_full_storage() {
    // The user's keep-the-work cancel is recorded before the decision: the run ends for the cancel.
    let mem = lost_and_read(Some(full())).await;
    mem.0
        .runs
        .lock()
        .unwrap()
        .get_mut(RUN)
        .unwrap()
        .cancel_requested_at = Some("2026-12-02T23:20:00Z".to_string());
    let out = next_slice(&mem).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    assert_eq!(out["endReason"], "cancelled", "{out}");
    assert!(
        end_of(&mem).get("storageFull").is_none(),
        "{}",
        end_of(&mem)
    );
    assert!(lost_events(&mem)[0].get("storageFull").is_none());
    // The run was discarded before the decision: it keeps the end of a discard.
    let mem = lost_and_read(Some(full())).await;
    mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().status = GoalStatus::Cleared;
    let out = next_slice(&mem).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    assert_eq!(out["endReason"], "run_ended", "{out}");
    assert!(
        end_of(&mem).get("storageFull").is_none(),
        "{}",
        end_of(&mem)
    );
}

/// A session planned from the files read back that saved no copy of its own and was read back the same as those files never worked on
/// them. It costs one start (the guide, "Your work is kept"), also when its storage was read back nearly full: the session after it
/// starts from the saved copy, and no end names a full storage.
#[tokio::test]
async fn i1101_a_session_that_never_worked_on_the_files_read_back_costs_one_start_also_on_a_nearly_full_storage()
 {
    let room = json!({"usedMib": 500, "partial": false, "stopMarkMib": 960, "nearlyFull": false});
    let mem = lost_and_read(Some(room)).await;
    let (r, again) = (sha('6'), sha('9'));
    let out = next_slice(&mem).await;
    assert_eq!(
        (out["continue"].clone(), out["lost"].clone()),
        (json!(true), json!(1)),
        "{out}"
    );
    let plan2 = record(&mem, &s3::slice_record_key(RUN, 2)).unwrap();
    assert_eq!(
        plan2["recovery"]["head"], r,
        "TRIGGER PRESENT: session 2 is planned from the files read back: {plan2}"
    );
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t2", "staged": staged(), "slice": 2}),
    )
    .await
    .unwrap();
    mem.clear_events();
    let loop2 = json!({"slice": 2, "lost": 1, "empty": 0, "continue": true});
    let sum2 = mem.put_recovery_bundle(2, &again);
    let mut answer2 = stored(&again, &r, &sum2, Some(full()));
    answer2["session"] = json!(2);
    answer2["copy"].as_object_mut().unwrap().remove("marker");
    answer2["comparison"]["sameAsBaseline"] = json!(true);
    mem.recover_answers(&answer2);
    let rec2 = call(
        &mem,
        json!({"op": "recover", "runId": RUN, "session": silence(), "loop": loop2}),
    )
    .await
    .unwrap();
    assert_eq!(rec2["recovery"], "copied", "{rec2}");
    let out2 = call(
        &mem,
        json!({"op": "next-slice", "runId": RUN, "staged": staged(), "session": silence(), "loop": loop2}),
    )
    .await
    .unwrap();
    let end2 = record(&mem, &format!("runs/{RUN}/slices/2-end.json"))
        .expect("the end record of session 2");
    assert_eq!(
        (out2["continue"].clone(), out2["lost"].clone()),
        (json!(true), json!(1)),
        "the session that never worked costs one start: {out2}\n{end2}"
    );
    assert!(end2.get("storageFull").is_none(), "{end2}");
    let events = lost_events(&mem);
    assert!(
        events.iter().all(|e| e.get("storageFull").is_none()),
        "{events:?}"
    );
}
