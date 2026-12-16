//! Issue 1368: every session end that is no loss is told to the run's events. When `next-slice` decides how a session ended (a hand-over at
//! the session time limit, the engine's own stop, the run's time, no progress, the user's cancel), the service writes one `run.waiting`
//! event of the harness whose payload kind is `session-ended`: the session, when it started and ended, why it ended, and what follows. A
//! lost session keeps its own `session-lost` event and gets no second one; a start that was refused ran no session and gets neither. The
//! event is built from the stored records alone, so a repeated `next-slice` writes the same event with the same id.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::envelope::{Authority, EventType, Payload};
use harness_protocol::goal::GoalStatus;
use harness_protocol::target::RunTarget;
use run_session::ops::{Op, SessionState, StatesFailure, handle};
use run_session::slices::LoopState;
use serde_json::{Value, json};
use support::fakes::*;

const HEAD: &str = "3333333333333333333333333333333333333333";
/// The run's total: room for a first session of the full session time limit and a second one after it.
const TOTAL_S: u32 = 60_000;
/// The session time limit of a stage without a shorter test limit (`MAX_DIRECT_TIMEOUT_S`).
const LIMIT_S: u32 = harness_protocol::direct::MAX_DIRECT_TIMEOUT_S;
/// The clock when the state machine reports the hand-over: a minute past the session time limit.
const AT_LIMIT_MS: u64 = T0 + LIMIT_S as u64 * 1000 + 60_000;

async fn call(mem: &Mem, v: Value) -> Value {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

/// A run whose first session started at `T0` and was invoked; its Turn item names the times worker-api would have written.
async fn started() -> Mem {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"maxRunS": TOTAL_S}),
    );
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await;
    {
        let mut turns = mem.0.turns.lock().unwrap();
        let turn = turns.get_mut(&("direct".to_string(), 1)).unwrap();
        turn.invoked_at = Some("2026-09-21T12:00:01Z".into());
        turn.ended_at = Some("2026-09-21T19:45:02Z".into());
    }
    mem.clear_events();
    mem
}

fn turn(finish: &str, handoff: bool) -> SessionState {
    let mut v = json!({
        "summary": "Worked.", "runId": RUN, "agentId": "direct", "turn": 1,
        "finishReason": finish, "outcome": "completed",
        "bundleUri": format!("s3://{BUCKET}/{}", harness_protocol::direct::s3::bundle_key_t(RUN, 1)),
        "lastCommitSha": HEAD,
    });
    if handoff {
        v["handoff"] = json!(true);
    }
    SessionState {
        turn: Some(v),
        failure: None,
    }
}

async fn next_slice(mem: &Mem, session: SessionState, state: LoopState) -> Value {
    handle(
        &mem.deps(),
        &Op::NextSlice {
            run_id: RUN.to_string(),
            staged: staged(),
            session,
            loop_state: state,
        },
    )
    .await
    .unwrap()
}

/// The service's `run.waiting` events of `kind`, as `(eventId, payload)`.
fn waiting_of(mem: &Mem, kind: &str) -> Vec<(String, Value)> {
    mem.envelopes()
        .into_iter()
        .filter(|e| e.event_type == EventType::RunWaiting)
        .filter_map(|e| {
            assert_eq!(e.authority, Authority::Harness);
            assert!(e.task_id.is_none() && e.agent_id.is_none(), "{e:?}");
            let Payload::Inline { value } = e.payload else {
                return None;
            };
            (value["kind"] == json!(kind)).then_some((e.event_id, value))
        })
        .collect()
}

fn ended(mem: &Mem) -> Vec<(String, Value)> {
    waiting_of(mem, "session-ended")
}

#[tokio::test]
async fn i1368_a_hand_over_at_the_session_time_limit_writes_one_session_ended_event_and_a_repeat_writes_the_same_id()
 {
    let mem = started().await;
    mem.put_bundle_t(1);
    // The session reached its time limit with time left in the run: agentd bundled the work and said `handoff`.
    mem.set_now_ms(AT_LIMIT_MS);
    let out = next_slice(&mem, turn("stopped_timeout", true), LoopState::default()).await;
    assert_eq!(out["continue"], json!(true), "session 2 starts: {out}");
    let events = ended(&mem);
    assert_eq!(events.len(), 1, "{events:?}");
    let (id, e) = &events[0];
    assert_eq!(e["session"], json!(1), "{e}");
    assert_eq!(e["reason"], json!("time-limit"), "{e}");
    assert_eq!(
        e["limitS"],
        json!(LIMIT_S),
        "the slice's engine seconds: {e}"
    );
    assert_eq!(e["startedAt"], json!("2026-09-21T12:00:01Z"), "{e}");
    assert_eq!(e["endedAt"], json!("2026-09-21T19:45:02Z"), "{e}");
    assert!(
        e["decidedAt"].as_str().is_some_and(|t| t.ends_with('Z')),
        "{e}"
    );
    assert_eq!(e["then"], json!("restart"), "{e}");
    assert_eq!(e["nextSession"], json!(2), "{e}");
    assert_eq!(e["from"], json!("copy"), "{e}");
    assert_eq!(
        e["head"],
        json!(HEAD),
        "the commit session 2 starts from: {e}"
    );
    assert!(
        waiting_of(&mem, "session-lost").is_empty(),
        "a hand-over is no lost session"
    );
    // The event changes no status.
    assert_eq!(mem.run().status, GoalStatus::Active);

    // Asked again, later and with nothing in the session state: the stored decision, the same event under the same id, and no second one.
    let first = mem.envelopes();
    mem.set_now_ms(AT_LIMIT_MS + 240_000);
    let again = next_slice(&mem, SessionState::default(), LoopState::default()).await;
    assert_eq!(again, out);
    assert_eq!(mem.envelopes(), first);
    assert_eq!(ended(&mem)[0].0, *id);
}

#[tokio::test]
async fn i1368_the_session_ended_id_never_equals_the_session_lost_id_of_the_same_session_and_time()
{
    let mem = started().await;
    mem.put_bundle_t(1);
    mem.set_now_ms(AT_LIMIT_MS);
    next_slice(&mem, turn("stopped_timeout", true), LoopState::default()).await;
    let events = ended(&mem);
    assert_eq!(events.len(), 1, "{events:?}");
    // The word about a lost session of the same session at the same millisecond (a hand-over is decided without a wait) takes the id
    // made from its type and session; the session-ended event's id is made from the run, its kind and the session, so the two never meet.
    let lost =
        run_session::events::session_lost(RUN, AT_LIMIT_MS, 1, &json!({"kind": "session-lost"}));
    assert_ne!(events[0].0, lost.event_id);
    assert_eq!(
        &events[0].0[..10],
        &lost.event_id[..10],
        "the time part is the decision's"
    );
}

#[tokio::test]
async fn i1368_the_end_the_engine_made_writes_engine_stop_and_the_end_of_the_run() {
    let mem = started().await;
    mem.put_bundle_t(1);
    mem.set_now_ms(T0 + 700_000);
    let out = next_slice(&mem, turn("reported_done", false), LoopState::default()).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    let events = ended(&mem);
    assert_eq!(events.len(), 1, "{events:?}");
    let e = &events[0].1;
    assert_eq!(e["session"], json!(1));
    assert_eq!(e["reason"], json!("engine-stop"), "{e}");
    assert_eq!(e["then"], json!("end"), "{e}");
    assert!(e.get("nextSession").is_none(), "{e}");
    assert!(e.get("from").is_none(), "{e}");
    assert!(
        e.get("limitS").is_none(),
        "only a time-limit end names the limit: {e}"
    );
    assert_eq!(e["startedAt"], json!("2026-09-21T12:00:01Z"), "{e}");
}

#[tokio::test]
async fn i1368_a_session_that_ran_to_the_runs_total_time_writes_run_time() {
    let mem = started().await;
    mem.put_bundle_t(1);
    mem.set_now_ms(T0 + 700_000);
    // The last session's deadline: the same end as a hand-over, without the flag.
    let out = next_slice(&mem, turn("stopped_timeout", false), LoopState::default()).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    let events = ended(&mem);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].1["reason"], json!("run-time"), "{}", events[0].1);
    assert_eq!(events[0].1["then"], json!("end"));
}

#[tokio::test]
async fn i1368_a_hand_over_after_the_users_cancel_writes_cancel_and_starts_nothing() {
    let mem = started().await;
    mem.put_bundle_t(1);
    mem.set_cancel("2026-09-21T19:40:00Z");
    mem.set_now_ms(AT_LIMIT_MS);
    let out = next_slice(&mem, turn("stopped_timeout", true), LoopState::default()).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    let events = ended(&mem);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].1["reason"], json!("cancel"), "{}", events[0].1);
    assert_eq!(events[0].1["then"], json!("end"));
    assert!(events[0].1.get("nextSession").is_none());
}

/// Issue 1368, the first finding of its review: a hand-over whose run names no base commit (an empty repository) cannot start the next session, so
/// the run ends stalled with `session_lost`. Its word says so (`session-lost`, the end of the run), never the session time limit.
#[tokio::test]
async fn d1368fix_a_hand_over_with_no_base_commit_says_session_lost() {
    let mut no_base = staged();
    no_base["baseSha"] = Value::Null;
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"maxRunS": TOTAL_S}),
    );
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": no_base.clone()}),
    )
    .await;
    {
        let mut turns = mem.0.turns.lock().unwrap();
        let turn = turns.get_mut(&("direct".to_string(), 1)).unwrap();
        turn.invoked_at = Some("2026-09-21T12:00:01Z".into());
        turn.ended_at = Some("2026-09-21T19:45:02Z".into());
    }
    mem.clear_events();
    mem.put_bundle_t(1);
    mem.set_now_ms(AT_LIMIT_MS);
    let out = handle(
        &mem.deps(),
        &Op::NextSlice {
            run_id: RUN.to_string(),
            staged: no_base,
            session: turn("stopped_timeout", true),
            loop_state: LoopState::default(),
        },
    )
    .await
    .unwrap();
    assert_eq!(out["continue"], json!(false), "no session can start: {out}");
    assert_eq!(out["endReason"], json!("session_lost"), "{out}");
    let events = ended(&mem);
    assert_eq!(events.len(), 1, "{events:?}");
    let e = &events[0].1;
    assert_eq!(e["session"], json!(1), "{e}");
    assert_eq!(
        e["reason"],
        json!("session-lost"),
        "the run ends because no next session could start, not at a session time limit: {e}"
    );
    assert_eq!(e["then"], json!("end"), "{e}");
    assert!(e.get("limitS").is_none(), "{e}");
    assert!(e.get("nextSession").is_none(), "{e}");
    assert!(e.get("from").is_none(), "{e}");
}

#[tokio::test]
async fn i1368_a_lost_slice_writes_its_session_lost_event_and_no_session_ended_event() {
    let mem = started().await;
    mem.put_snapshot_t(1, HEAD);
    mem.set_now_ms(T0 + 700_000);
    let missed = SessionState {
        turn: None,
        failure: Some(StatesFailure {
            error: Some("States.Timeout".into()),
            cause: None,
        }),
    };
    let out = next_slice(&mem, missed, LoopState::default()).await;
    assert_eq!(out["continue"], json!(true), "{out}");
    assert_eq!(waiting_of(&mem, "session-lost").len(), 1);
    assert!(ended(&mem).is_empty(), "{:?}", ended(&mem));
    // Asked again: still only the word about the lost session.
    next_slice(&mem, SessionState::default(), LoopState::default()).await;
    assert_eq!(waiting_of(&mem, "session-lost").len(), 1);
    assert!(ended(&mem).is_empty());
}

#[tokio::test]
async fn i1368_a_start_that_was_refused_writes_neither_event() {
    let mem = started().await;
    // The stored decision of a start refused for its machine (issue 1206): no session ran.
    mem.put_blob(
        &format!("runs/{RUN}/slices/1-end.json"),
        serde_json::to_vec(
            &json!({"slice": 1, "kind": "lost", "continue": false, "lost": 0, "empty": 0,
            "decidedAtMs": T0 + 30_000, "refusedStart": true}),
        )
        .unwrap(),
    );
    mem.set_now_ms(T0 + 60_000);
    let out = next_slice(&mem, SessionState::default(), LoopState::default()).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    assert!(waiting_of(&mem, "session-lost").is_empty());
    assert!(ended(&mem).is_empty(), "{:?}", ended(&mem));
}

/// The word about a session end never changes what the run does: the decision and the plan of the next session are stored before the
/// event is written, so an event that cannot be written leaves the answered state as it is, and asking again writes the event.
#[tokio::test]
async fn i1368_a_session_ended_event_that_cannot_be_written_leaves_the_answered_state_unchanged() {
    use run_session::error::RunSessionError;
    // The reference run: the same end with every write working.
    let reference = started().await;
    reference.put_bundle_t(1);
    reference.set_now_ms(AT_LIMIT_MS);
    let expected = next_slice(
        &reference,
        turn("stopped_timeout", true),
        LoopState::default(),
    )
    .await;
    assert_eq!(
        ended(&reference).len(),
        1,
        "the reference run writes the event"
    );

    let mem = started().await;
    mem.put_bundle_t(1);
    mem.set_now_ms(AT_LIMIT_MS);
    // An error that is never tried again.
    mem.fail(
        "put_event",
        RunSessionError::Invalid("the event was refused".into()),
    );
    let out = handle(
        &mem.deps(),
        &Op::NextSlice {
            run_id: RUN.to_string(),
            staged: staged(),
            session: turn("stopped_timeout", true),
            loop_state: LoopState::default(),
        },
    )
    .await
    .expect("the stored decision is returned although its word could not be written");
    assert_eq!(
        out, expected,
        "the answered state is the one of a run whose event was written"
    );
    assert!(
        ended(&mem).is_empty(),
        "TRIGGER PRESENT: the event write failed"
    );
    let again = next_slice(&mem, SessionState::default(), LoopState::default()).await;
    assert_eq!(again, out);
    assert_eq!(ended(&mem).len(), 1, "asked again, the event is written");
}

/// Issue 1368, the fixes of its review: the hand-over arms of the exhaustive `ended_reason` that end the run keep the loop's reason.
/// A hand-over with too little of the run's time left for another session says `run-time`, never the session time limit.
#[tokio::test]
async fn d1368fix_a_hand_over_with_no_time_left_in_the_run_says_run_time() {
    let mem = started().await;
    mem.put_bundle_t(1);
    // 59,000 of the run's 60,000 seconds are gone: less than a reserve and a shortest session remain.
    mem.set_now_ms(T0 + 59_000_000);
    let out = next_slice(&mem, turn("stopped_timeout", true), LoopState::default()).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    assert_eq!(out["endReason"], json!("total_time"), "{out}");
    let events = ended(&mem);
    assert_eq!(events.len(), 1, "{events:?}");
    let e = &events[0].1;
    assert_eq!(e["reason"], json!("run-time"), "{e}");
    assert_eq!(e["then"], json!("end"), "{e}");
    assert!(e.get("limitS").is_none(), "{e}");
}

/// The third hand-over in a row that left the work as it found it ends the run for no progress, and its word says so.
#[tokio::test]
async fn d1368fix_a_hand_over_that_changed_nothing_the_third_time_says_no_progress() {
    let mem = started().await;
    mem.put_bundle_t(1);
    mem.set_now_ms(AT_LIMIT_MS);
    // The session ends on the commit it started from (the run's base): no progress, after two such sessions before it.
    let mut session = turn("stopped_timeout", true);
    if let Some(t) = session.turn.as_mut() {
        t["lastCommitSha"] = json!(BASE);
    }
    let state = LoopState {
        empty: 2,
        ..LoopState::default()
    };
    let out = next_slice(&mem, session, state).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    assert_eq!(out["endReason"], json!("no_progress"), "{out}");
    let events = ended(&mem);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(
        events[0].1["reason"],
        json!("no-progress"),
        "{}",
        events[0].1
    );
    assert_eq!(events[0].1["then"], json!("end"));
}
