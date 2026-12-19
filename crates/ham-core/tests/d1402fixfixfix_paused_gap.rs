//! Issue 1420, the review of run D1402fixfix, finding 3: a run that waits a pause after a start that never ran reads as paused, never as
//! a lost session. The newest word of the service about the run carries `pauseS` and `startFailure`; while the next session has not
//! started, the run screen's title, the Runs screen's STATUS cell and the `sessionGap` of `ham runs --json` say the pause. A row of the
//! run list that carries the service's `pause` member (the session the pause comes before and when it ends) says it from its own facts.
//! A lost session that was invoked keeps the words it had.
#![allow(clippy::unwrap_used)]

use ham_core::lost_session::SessionLost;
use ham_core::state::{RunState, SessionGap};
use harness_protocol::api::v1::RunSummary;
use harness_protocol::common::parse_utc_unix;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01JQ421ABCDEFGHJKMNPQRSTVW";
const VCPU: &str = "no EC2 capacity or vCPU limit";
const DECIDED: &str = "2026-12-17T08:20:00Z";

fn waiting(seq: u64, ts: &str, payload: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: format!("01JQ421ZZZ00000000000000{seq:02}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq,
        ts: ts.into(),
        event_type: EventType::RunWaiting,
        authority: Authority::Harness,
        payload: Payload::Inline { value: payload },
    }
}

/// The word of the service about session `n`, whose start never ran: session n+1 starts after `pause_s` seconds.
fn paused(n: u32, pause_s: u32) -> Value {
    json!({
        "kind": "session-lost", "session": n, "decidedAt": DECIDED, "cause": "no-result", "silenceS": 600,
        "lostInARow": n, "then": "restart", "nextSession": n + 1, "from": "start",
        "pauseS": pause_s, "startFailure": VCPU
    })
}

/// The word about a session that was invoked and then lost.
fn lost(n: u32) -> Value {
    json!({
        "kind": "session-lost", "session": n, "decidedAt": DECIDED, "lastHeartbeatAt": "2026-12-17T08:10:00Z",
        "cause": "no-heartbeat", "silenceS": 600, "lostInARow": 1, "then": "restart", "nextSession": n + 1, "from": "start"
    })
}

fn gap_of(payload: Value) -> Option<SessionGap> {
    let mut s = RunState::new(RUN);
    s.apply(waiting(1, DECIDED, payload));
    let now = parse_utc_unix("2026-12-17T08:20:10Z");
    s.view_at(now).session_gap_at(now)
}

#[test]
fn d1402fixfixfix_a_run_in_a_pause_after_a_start_that_never_ran_reads_as_paused() {
    let gap = gap_of(paused(1, 900)).expect("the run goes on without a session that answers");
    assert_eq!(gap.code(), "paused", "{gap:?}");
    assert_eq!(gap.cell(), "session paused", "{gap:?}");
    assert_eq!(gap.words(), "paused before session 2", "{gap:?}");
    assert!(gap.cell().chars().count() <= 14);
    assert!(!gap.cell().contains("lost") && !gap.words().contains("waiting for"));
}

#[test]
fn d1402fixfixfix_an_invoked_session_that_was_lost_keeps_its_words() {
    let gap = gap_of(lost(1)).expect("the service starts session 2");
    assert_eq!(
        (gap.code(), gap.cell(), gap.words()),
        (
            "awaiting",
            "session lost",
            "waiting for session 2".to_string()
        )
    );
    // A word that lacks either member is no pause.
    let mut half = paused(1, 30);
    half.as_object_mut().unwrap().remove("startFailure");
    assert_eq!(gap_of(half).unwrap().code(), "awaiting");
    assert!(SessionLost::parse(&waiting(1, DECIDED, paused(1, 30))).is_some());
}

/// A row of the run list for `RUN`, with the service's members in `extra`.
fn row(extra: Value) -> RunSummary {
    let mut v = json!({"runId": RUN, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-17T08:00:00Z", "ownerPrincipalArn": "arn:aws:sts::111122223333:assumed-role/Admin/tester"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn d1402fixfixfix_a_row_that_carries_the_pause_reads_as_paused_from_its_own_facts() {
    let r = row(json!({"session": 1, "pause": {"session": 2, "endsAt": "2026-12-17T08:35:00Z"}}));
    let gap = SessionGap::of_summary(&r).expect("the row says the pause");
    assert_eq!((gap.code(), gap.cell()), ("paused", "session paused"));
    assert_eq!(
        ham_core::cancel_note::row_trailer(&r).as_deref(),
        Some("paused before session 2 until 08:35 UTC")
    );
    // A recorded cancel wins over the pause, and a run that has ended says nothing.
    let cancelled = row(
        json!({"pause": {"session": 2, "endsAt": "2026-12-17T08:35:00Z"}, "cancelRequestedAt": "2026-12-17T08:30:00Z"}),
    );
    assert_eq!(
        SessionGap::of_summary(&cancelled).unwrap().code(),
        "cancelling"
    );
    let ended = row(
        json!({"status": "blocked", "pause": {"session": 2, "endsAt": "2026-12-17T08:35:00Z"}}),
    );
    assert_eq!(SessionGap::of_summary(&ended), None);
    // A row without the member reads as before.
    assert_eq!(SessionGap::of_summary(&row(json!({"session": 1}))), None);
}
