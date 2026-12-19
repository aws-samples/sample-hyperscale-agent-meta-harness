//! Issue 1402: no count of lost sessions ends a run. A lost session, or a session whose restore failed, is always followed by a new
//! session while the run has time left; the run ends after a lost session only when no time is left (or `MAX_SLICES` is reached, or its
//! storage was read back nearly full, or the user cancelled it). The loop still counts the lost sessions in a row for the event's
//! `lostInARow`, and the event that announces a lost session leaves out `limit`, the count at which runs of earlier releases ended.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham_core::lost_session::{SessionLost, THEN_RESTART};
use harness_protocol::envelope::{Authority, EventType};
use harness_protocol::goal::GoalStatus;
use harness_protocol::target::RunTarget;
use run_session::ops::{Op, SessionState, StatesFailure, handle};
use run_session::slices::{EndKind, EndReason, LoopState, Verdict, decide};
use serde_json::{Value, json};
use support::fakes::*;

const HEAD: &str = "4444444444444444444444444444444444444444";

/// The loop state after `lost` sessions in a row were lost.
fn after_lost(lost: u32) -> LoopState {
    LoopState {
        slice: lost.max(1),
        lost,
        ..LoopState::default()
    }
}

#[test]
fn i1402_a_fourth_and_a_tenth_lost_session_in_a_row_with_time_left_start_a_new_session() {
    for before in [3, 9] {
        assert_eq!(
            decide(&after_lost(before), EndKind::Lost, false, true),
            Verdict::Next {
                lost: before + 1,
                empty: 0
            },
            "lost session {} in a row with time left",
            before + 1
        );
    }
}

#[test]
fn i1402_every_lost_session_in_a_row_with_time_left_goes_on_and_is_counted() {
    let mut s = LoopState::default();
    for n in 1..=12 {
        match decide(&s, EndKind::Lost, false, true) {
            Verdict::Next { lost, empty } => {
                assert_eq!((lost, empty), (n, 0), "lost session {n} in a row");
                s.lost = lost;
            }
            other => panic!("lost session {n} in a row with time left ended the run: {other:?}"),
        }
    }
}

#[test]
fn i1402_a_failed_restore_after_lost_sessions_with_time_left_starts_a_new_session() {
    for before in [2, 3, 9] {
        assert_eq!(
            decide(&after_lost(before), EndKind::RestoreFailed, false, true),
            Verdict::Next {
                lost: before + 1,
                empty: 0
            },
            "a failed restore after {before} lost sessions in a row"
        );
    }
}

#[test]
fn i1402_a_lost_session_or_a_failed_restore_with_no_time_left_ends_the_run() {
    for before in [0, 2, 3, 9] {
        assert_eq!(
            decide(&after_lost(before), EndKind::Lost, false, false),
            Verdict::Deliver {
                lost: before + 1,
                empty: 0,
                reason: Some(EndReason::SessionLost)
            }
        );
        assert_eq!(
            decide(&after_lost(before), EndKind::RestoreFailed, false, false),
            Verdict::Deliver {
                lost: before + 1,
                empty: 0,
                reason: Some(EndReason::RestoreFailed)
            }
        );
    }
}

async fn call(mem: &Mem, v: Value) -> Value {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

/// A run with time left whose first session started at `T0`.
async fn started() -> Mem {
    let mem = Mem::default();
    mem.set_now_ms(T0);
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
    .await;
    mem.clear_events();
    mem
}

fn missed_heartbeat() -> SessionState {
    SessionState {
        turn: None,
        failure: Some(StatesFailure {
            error: Some("States.Timeout".into()),
            cause: None,
        }),
    }
}

/// The payloads of the service's `session-lost` events.
fn lost_payloads(mem: &Mem) -> Vec<Value> {
    mem.envelopes()
        .into_iter()
        .filter(|e| e.event_type == EventType::RunWaiting && e.authority == Authority::Harness)
        .filter(|e| SessionLost::parse(e).is_some())
        .map(|e| match e.payload {
            harness_protocol::envelope::Payload::Inline { value } => value,
            other => panic!("{other:?}"),
        })
        .collect()
}

#[tokio::test]
async fn i1402_the_third_lost_session_in_a_row_with_time_left_is_announced_as_a_restart_without_a_limit()
 {
    let mem = started().await;
    mem.put_snapshot_t(1, HEAD);
    // Sessions 1, 2 and 3 are lost in a row, each 700 s after the one before it started; the run of 8,000 s has time left after each.
    let mut state = LoopState::default();
    for n in 1..=3u32 {
        mem.set_now_ms(T0 + u64::from(n) * 700_000);
        let out = handle(
            &mem.deps(),
            &Op::NextSlice {
                run_id: RUN.to_string(),
                staged: staged(),
                session: missed_heartbeat(),
                loop_state: state.clone(),
            },
        )
        .await
        .unwrap();
        assert_eq!(out["continue"], json!(true), "lost session {n}: {out}");
        assert_eq!(out["lost"], json!(n), "lost session {n}: {out}");
        state = serde_json::from_value(out).unwrap();
        if n < 3 {
            mem.clear_events();
            call(
                &mem,
                json!({"op": "start-session", "runId": RUN, "taskToken": format!("t{}", n + 1), "staged": staged(), "slice": n + 1}),
            )
            .await;
        }
    }
    let payloads = lost_payloads(&mem);
    assert_eq!(payloads.len(), 1, "{payloads:?}");
    let word = &payloads[0];
    assert_eq!(word["session"], json!(3), "{word}");
    assert_eq!(word["then"], json!(THEN_RESTART), "{word}");
    assert_eq!(word["nextSession"], json!(4), "{word}");
    assert_eq!(word["lostInARow"], json!(3), "{word}");
    assert!(
        word.get("limit").is_none(),
        "a new event carries no limit: {word}"
    );
    // The run goes on: the event changes no status.
    assert_eq!(mem.run().status, GoalStatus::Active);
}
