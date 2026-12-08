//! Issue 883: `ham watch --json` keeps `cancelRequestedAt` in the last object of a run that ended after a recorded cancel, also for a
//! cancel that arrived while the run was delivering. Before, the member left the view when the run ended, and the time stood only in the
//! line `Cancel recorded at ...`. A run without a recorded cancel carries no member.
#![allow(clippy::unwrap_used)]

use ham::watch::view_json;
use ham_core::state::RunState;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01JABCDEFGHJKMNPQRSTVWXYZ0";

fn at(secs: i64) -> String {
    format!("2026-11-17T07:{:02}:{:02}Z", secs / 60, secs % 60)
}

fn h(n: u64, secs: i64, t: EventType, value: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: format!("01J9ZZZZZZ00000000000000{n:02}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: n,
        ts: at(secs),
        event_type: t,
        authority: Authority::Harness,
        payload: Payload::Inline { value },
    }
}

fn status(n: u64, secs: i64, status: &str, phase: &str) -> Envelope {
    h(
        n,
        secs,
        EventType::GoalStatus,
        json!({"status": status, "phase": phase}),
    )
}

fn json_of(events: Vec<Envelope>) -> Value {
    let mut s = RunState::new(RUN);
    for e in events {
        s.apply(e);
    }
    view_json(&s.view())
}

#[test]
fn i883_an_ended_run_keeps_the_time_of_its_recorded_cancel() {
    let events = vec![
        h(1, 188, EventType::RunCreated, json!({"target": "s3-only"})),
        status(2, 189, "active", "green"),
        h(
            3,
            322,
            EventType::RunWaiting,
            json!({"kind": "cancel-recorded", "requestedAt": at(322), "session": 1, "sessionLive": true,
                   "lastHeartbeatAt": at(310), "lostAfter": at(910)}),
        ),
        status(4, 400, "complete", "delivering"),
    ];
    let v = json_of(events);
    assert_eq!(v["cancelRequestedAt"], json!(at(322)), "{v}");
}

#[test]
fn i883_a_cancel_during_delivery_keeps_its_time_after_the_run_ended() {
    let events = vec![
        h(1, 188, EventType::RunCreated, json!({"target": "s3-only"})),
        status(2, 189, "active", "delivering"),
        h(
            3,
            330,
            EventType::RunWaiting,
            json!({"kind": "cancel-recorded", "requestedAt": at(330), "session": 1, "sessionLive": false,
                   "delivering": true}),
        ),
        status(4, 420, "complete", "delivering"),
    ];
    let v = json_of(events);
    assert_eq!(v["cancelRequestedAt"], json!(at(330)), "{v}");
}

#[test]
fn i883_an_ended_run_without_a_cancel_carries_no_cancel_time() {
    let events = vec![
        h(1, 188, EventType::RunCreated, json!({"target": "s3-only"})),
        status(2, 189, "active", "green"),
        status(3, 400, "complete", "delivering"),
    ];
    assert!(json_of(events).get("cancelRequestedAt").is_none());
}
