//! Issue 864, point N5: an unseen last session leaves no event. `start-session` writes the Turn item's `invokedAt` only after the invoke
//! was accepted, so a session whose invoke was accepted and whose `invokedAt` write failed did run. When the user's cancel ends the run
//! after it, `next-slice` announces the lost session when a record written by the session itself says it ran: its heartbeat on the Agent
//! item (which `start-session` clears when it binds the slice, so a heartbeat `next-slice` reads for the slice is its own) or the worker's
//! notice that the session is being ended. With neither, the rule stands: a slice of a cancelled run that no record shows running is
//! not announced. The decision reads the stored end record, so a repeated `next-slice` writes the same event.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham_core::lost_session::{CAUSE_END_REQUESTED, DELIVERS_COPY, KIND, SessionLost, THEN_END};
use harness_protocol::envelope::{Authority, Envelope, EventType};
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::ops::{Op, SessionState, StatesFailure, handle};
use run_session::slices::LoopState;
use serde_json::{Value, json};
use support::fakes::*;

const COPY_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
/// The fake store records every invoke at 2026-10-13T18:00:01Z. This cancel comes after it.
const CANCEL_AT: &str = "2026-10-13T18:55:22Z";
/// The last heartbeat of session 2, as worker-api records it on the Agent item.
const HEARTBEAT_AT: &str = "2026-10-13T18:54:40Z";
/// The time of the worker's notice that session 2 is being ended.
const NOTICE_AT: &str = "2026-10-13T18:55:30Z";

async fn op(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

async fn start(mem: &Mem, slice: u32) -> Result<Value, RunSessionError> {
    op(
        mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": format!("t{slice}"), "staged": staged(), "slice": slice}),
    )
    .await
}

fn failed(error: &str) -> SessionState {
    SessionState {
        turn: None,
        failure: Some(StatesFailure {
            error: Some(error.into()),
            cause: None,
        }),
    }
}

/// The worker's notice that session `n` is being ended: worker-api completes the task with `sessionEnded`.
fn notice(n: u32, at: &str) -> SessionState {
    SessionState {
        turn: Some(json!({"sessionEnded": {"session": n, "cause": "end-requested", "at": at}})),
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

fn loop_of(v: &Value) -> LoopState {
    serde_json::from_value(v.clone()).unwrap()
}

/// Every `run.waiting` event the run holds, in id order.
fn waiting(mem: &Mem) -> Vec<Envelope> {
    mem.envelopes()
        .into_iter()
        .filter(|e| e.event_type == EventType::RunWaiting)
        .collect()
}

/// The one `run.waiting` event of the run, read as the client reads a lost session.
fn one_lost(mem: &Mem) -> (String, SessionLost) {
    let events = waiting(mem);
    assert_eq!(events.len(), 1, "{events:?}");
    let e = &events[0];
    assert_eq!(e.authority, Authority::Harness);
    assert!(
        ham_core::session_end::SessionEnded::parse(e).is_none(),
        "the word is a lost session, not an end: {e:?}"
    );
    let lost = SessionLost::parse(e).expect("the client reads the payload");
    (e.event_id.clone(), lost)
}

fn set_heartbeat(mem: &Mem, at: &str) {
    mem.0
        .agents
        .lock()
        .unwrap()
        .get_mut("direct")
        .unwrap()
        .heartbeat_at = Some(at.into());
}

/// A run whose session 1 started at `T0` was lost with a saved copy, so that session 2 is planned from it. Returns the loop state.
async fn session_1_lost() -> (Mem, Value) {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"maxRunS": 8_000}),
    );
    start(&mem, 1).await.unwrap();
    mem.clear_events();
    mem.put_snapshot_t(1, COPY_A);
    mem.set_now_ms(T0 + 700_000);
    let first = next_slice(
        &mem,
        failed("States.HeartbeatTimeout"),
        LoopState::default(),
    )
    .await;
    assert_eq!(first["continue"], json!(true), "{first}");
    mem.clear_events();
    (mem, first)
}

/// The run of `b853_a_session_whose_invoke_was_never_recorded_is_refused_and_stopped`: the invoke of session 2 was accepted and both
/// tries of the `invokedAt` write failed; the cancel is recorded and the retry of the start is refused. Returns the loop state after
/// session 1.
async fn session_2_ran_unrecorded() -> (Mem, Value) {
    let (mem, first) = session_1_lost().await;
    for _ in 0..2 {
        mem.fail(
            "mark_turn_invoked",
            RunSessionError::Unavailable("the function ended".into()),
        );
    }
    start(&mem, 2)
        .await
        .expect_err("the start ends in an error");
    assert_eq!(
        mem.invocations().len(),
        2,
        "TRIGGER PRESENT: session 2 runs"
    );
    assert!(mem.turn_n(2).unwrap().invoked_at.is_none());
    assert_eq!(mem.agent().unwrap().session_generation, Some(2));
    assert_eq!(
        mem.agent().unwrap().heartbeat_at,
        None,
        "the bind of slice 2 cleared the heartbeat of session 1"
    );
    mem.set_cancel(CANCEL_AT);
    let e = start(&mem, 2).await.expect_err("the retry is refused");
    assert!(
        matches!(&e, RunSessionError::Invalid(m) if m.contains("was cancelled")),
        "{e:?}"
    );
    assert_eq!(mem.invocations().len(), 2);
    mem.set_now_ms(T0 + 800_000);
    (mem, first)
}

#[tokio::test]
async fn i864n5_a_session_that_ran_unrecorded_and_sent_a_heartbeat_is_announced_once_when_the_cancel_ends_the_run()
 {
    let (mem, first) = session_2_ran_unrecorded().await;
    set_heartbeat(&mem, HEARTBEAT_AT);
    let out = next_slice(&mem, failed("RunSessionInvalid"), loop_of(&first)).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    assert_eq!(out["endReason"], json!("cancelled"), "{out}");
    let (id, e) = one_lost(&mem);
    assert_eq!(e.kind, KIND);
    assert_eq!(e.session, 2, "{e:?}");
    assert_eq!(e.then, THEN_END, "{e:?}");
    assert_eq!(e.next_session, None, "{e:?}");
    assert_eq!(e.last_heartbeat_at.as_deref(), Some(HEARTBEAT_AT), "{e:?}");
    assert_eq!(e.ended_at, None, "{e:?}");
    assert_eq!(e.cancelled_at.as_deref(), Some(CANCEL_AT), "{e:?}");
    assert_eq!(
        e.delivers.as_deref(),
        Some(DELIVERS_COPY),
        "the copy session 2 started from: {e:?}"
    );

    // Asked again later (a retry of the state): the same decision and the same event, and no second one.
    let before = mem.envelopes();
    mem.set_now_ms(T0 + 900_000);
    let again = next_slice(&mem, failed("RunSessionInvalid"), loop_of(&first)).await;
    assert_eq!(again, out);
    let (again_id, _) = one_lost(&mem);
    assert_eq!(again_id, id);
    assert_eq!(mem.envelopes(), before);
}

#[tokio::test]
async fn i864n5_a_session_that_ran_unrecorded_and_gave_notice_is_announced_once_when_the_cancel_ends_the_run()
 {
    let (mem, first) = session_2_ran_unrecorded().await;
    // No heartbeat was recorded; the worker gave notice that session 2 is being ended.
    let out = next_slice(&mem, notice(2, NOTICE_AT), loop_of(&first)).await;
    assert_eq!(out["continue"], json!(false), "{out}");
    assert_eq!(out["endReason"], json!("cancelled"), "{out}");
    let (id, e) = one_lost(&mem);
    assert_eq!(e.session, 2, "{e:?}");
    assert_eq!(e.then, THEN_END, "{e:?}");
    assert_eq!(e.cause, CAUSE_END_REQUESTED, "{e:?}");
    assert_eq!(e.ended_at.as_deref(), Some(NOTICE_AT), "{e:?}");
    assert_eq!(e.last_heartbeat_at, None, "{e:?}");
    assert_eq!(e.cancelled_at.as_deref(), Some(CANCEL_AT), "{e:?}");

    let before = mem.envelopes();
    mem.set_now_ms(T0 + 900_000);
    let again = next_slice(&mem, notice(2, NOTICE_AT), loop_of(&first)).await;
    assert_eq!(again, out);
    let (again_id, _) = one_lost(&mem);
    assert_eq!(again_id, id);
    assert_eq!(mem.envelopes(), before);
}

#[tokio::test]
async fn i864n5_a_session_with_no_record_of_its_own_is_not_announced() {
    let (mem, first) = session_2_ran_unrecorded().await;
    // Nothing of session 2's own was recorded: no invokedAt, no heartbeat, no notice.
    let out = next_slice(&mem, failed("RunSessionInvalid"), loop_of(&first)).await;
    assert_eq!(out["endReason"], json!("cancelled"), "{out}");
    assert!(waiting(&mem).is_empty(), "{:?}", waiting(&mem));
    mem.set_now_ms(T0 + 900_000);
    next_slice(&mem, failed("RunSessionInvalid"), loop_of(&first)).await;
    assert!(waiting(&mem).is_empty(), "{:?}", waiting(&mem));
}

/// A heartbeat on an Agent item that still names the earlier session is that session's, and never says that a refused slice ran.
#[tokio::test]
async fn i864n5_the_heartbeat_of_the_earlier_session_never_announces_a_slice_whose_start_was_refused()
 {
    let (mem, first) = session_1_lost().await;
    set_heartbeat(&mem, HEARTBEAT_AT);
    mem.set_cancel(CANCEL_AT);
    start(&mem, 2).await.expect_err("the start is refused");
    assert_eq!(mem.invocations().len(), 1, "session 2 never ran");
    assert_eq!(mem.agent().unwrap().session_generation, Some(1));
    mem.set_now_ms(T0 + 800_000);
    let out = next_slice(&mem, failed("RunSessionInvalid"), loop_of(&first)).await;
    assert_eq!(out["endReason"], json!("cancelled"), "{out}");
    assert!(waiting(&mem).is_empty(), "{:?}", waiting(&mem));
}
