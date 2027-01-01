//! Harness-authority events of a direct run.
//!
//! Every id is deterministic, `ulid_from(ms, "<runId>/<event type>/<n>")`, so a Lambda that retries writes the same
//! item again instead of a second one. `ms` is the Turn item's `startedAtMs` for the events of the start, and the
//! delivery plan's `plannedAtMs` plus the row's offset for the events of the end, so the ids sort in the order of the
//! table AND in the order the Lambda writes them. That second order matters: a reader keeps the largest id it has read
//! and asks for the ids above it, so an event written after a larger id was readable, with a smaller id, is never
//! returned to that reader. Two events of one flow must therefore never be ordered by chance. The end events have
//! distinct milliseconds. The two start events share one: `goal.status` takes the lower half of the 80 random bits and
//! `session.started` the upper half ([`Half`]), because their hashes could sort `session.started` below `goal.status`, and a card
//! lost its model name that way. `tests/event_order.rs` pins it
//! for every flow.

use dispatcher::ids::ulid_from;
use dispatcher::items::rfc3339;
use harness_protocol::common::Engine;
use harness_protocol::direct::{DIRECT_AGENT_ID, DIRECT_TASK_ID, DirectModelSpec, DirectOutcome};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::orchestration::{
    DeliveryPrPayload, DeliveryReadyPayload, GoalBlockedPayload, GoalStatusPayload,
    RunCompletedPayload, SessionStartedPayload,
};
use serde::Serialize;
use serde_json::Value;

/// Offsets of the end events from `plannedAtMs` (rows 9 to 13 of the table in section 4.1; blocked: B1 to B3).
pub mod offset {
    /// Issue 1350: the word that the head to be delivered is stored, before `goal.status` delivering ([`super::artifact_ready`]).
    pub const ARTIFACT_READY: u64 = 0;
    pub const GOAL_DELIVERING: u64 = 1;
    pub const DELIVERY_PR: u64 = 2;
    pub const DELIVERY_READY: u64 = 3;
    pub const GOAL_COMPLETE: u64 = 4;
    pub const RUN_COMPLETED: u64 = 5;
    pub const REPORT_ADDED: u64 = 6;
    pub const GOAL_BLOCKED: u64 = 1;
    pub const GOAL_BLOCKED_STATUS: u64 = 2;
    pub const RUN_BLOCKED: u64 = 3;
}

fn value<T: Serialize>(payload: &T) -> Value {
    serde_json::to_value(payload).unwrap_or(Value::Null)
}

/// Which half of the 80 random bits of a ULID an id takes. Of two events of one millisecond that a flow writes one after the other, the
/// first takes [`Half::Lower`] and the second [`Half::Upper`], so they sort in the order they are written whatever their hashes are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Half {
    /// The hash decides (the default: events of different milliseconds need nothing more).
    Any,
    /// The top random bit is 0.
    Lower,
    /// The top random bit is 1.
    Upper,
}

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// `ulid_from(ms, seed)` with the top bit of the 80 random bits forced by `half`. Character 10 of a ULID holds the five highest random
/// bits (characters 0 to 9 hold the 48 bits of time), and its value 16 is the top bit.
fn ordered_ulid(ms: u64, seed: &[u8], half: Half) -> String {
    let id = ulid_from(ms, seed);
    if half == Half::Any {
        return id;
    }
    let mut chars: Vec<u8> = id.into_bytes();
    let v = CROCKFORD
        .iter()
        .position(|c| *c == chars[10])
        .unwrap_or_default();
    let v = match half {
        Half::Lower => v & 0b01111,
        _ => v | 0b10000,
    };
    chars[10] = CROCKFORD[v];
    String::from_utf8(chars).unwrap_or_default()
}

/// A harness event with a deterministic id. `n` tells apart two events of one type (the three `goal.status`).
pub fn harness_event<T: Serialize>(
    run_id: &str,
    ms: u64,
    n: u32,
    event_type: EventType,
    task_id: Option<&str>,
    payload: &T,
) -> Envelope {
    harness_event_in(run_id, ms, n, Half::Any, event_type, task_id, payload)
}

/// [`harness_event`] with the half of the random bits the id takes.
pub fn harness_event_in<T: Serialize>(
    run_id: &str,
    ms: u64,
    n: u32,
    half: Half,
    event_type: EventType,
    task_id: Option<&str>,
    payload: &T,
) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: ordered_ulid(
            ms,
            format!("{run_id}/{}/{n}", event_type.as_str()).as_bytes(),
            half,
        ),
        run_id: run_id.to_string(),
        task_id: task_id.map(str::to_string),
        agent_id: None,
        seq: 0,
        ts: rfc3339(ms / 1000),
        event_type,
        authority: Authority::Harness,
        payload: Payload::Inline {
            value: value(payload),
        },
    }
}

/// Row 2: Cline is working. The protocol has no "working" phase, and `green` is the one that means it (OQ-7). Written first, so it takes
/// the lower half of the random bits of its millisecond; `session.started` (row 3), written next at the same millisecond, takes the upper.
pub fn goal_active(run_id: &str, ms: u64) -> Envelope {
    goal_status_in(
        run_id,
        ms,
        1,
        Half::Lower,
        GoalStatus::Active,
        GoalPhase::Green,
    )
}

pub fn goal_status(
    run_id: &str,
    ms: u64,
    n: u32,
    status: GoalStatus,
    phase: GoalPhase,
) -> Envelope {
    goal_status_in(run_id, ms, n, Half::Any, status, phase)
}

fn goal_status_in(
    run_id: &str,
    ms: u64,
    n: u32,
    half: Half,
    status: GoalStatus,
    phase: GoalPhase,
) -> Envelope {
    harness_event_in(
        run_id,
        ms,
        n,
        half,
        EventType::GoalStatus,
        None,
        &GoalStatusPayload {
            status,
            phase: Some(phase),
        },
    )
}

/// Row 3, written right after row 2 at the same millisecond: it takes the upper half of the random bits, so it sorts after
/// `goal_active(run_id, ms)` for every run.
pub fn session_started(
    run_id: &str,
    ms: u64,
    engine: Engine,
    model: &DirectModelSpec,
    reads_back: bool,
) -> Envelope {
    harness_event_in(
        run_id,
        ms,
        1,
        Half::Upper,
        EventType::SessionStarted,
        Some(DIRECT_TASK_ID),
        &SessionStartedPayload {
            agent_id: Some(DIRECT_AGENT_ID.to_string()),
            engine,
            model_id: model.id.clone(),
            role: Some(DIRECT_AGENT_ID.to_string()),
            context_tokens: Some(model.context_tokens),
            // Only `true` is written: the service reads a stopped session's storage back for this run.
            storage_read_back: reads_back.then_some(true),
            region: Some(model.region.clone()),
        },
    )
}

/// Row 9.
pub fn goal_delivering(run_id: &str, planned_at_ms: u64) -> Envelope {
    goal_status(
        run_id,
        planned_at_ms + offset::GOAL_DELIVERING,
        2,
        GoalStatus::Active,
        GoalPhase::Delivering,
    )
}

/// Row 10, only when a pull request was opened.
pub fn delivery_pr(run_id: &str, planned_at_ms: u64, url: &str) -> Envelope {
    harness_event(
        run_id,
        planned_at_ms + offset::DELIVERY_PR,
        1,
        EventType::DeliveryPr,
        None,
        &DeliveryPrPayload {
            url: url.to_string(),
        },
    )
}

/// Row 11.
pub fn delivery_ready(run_id: &str, planned_at_ms: u64, ready: &DeliveryReadyPayload) -> Envelope {
    harness_event(
        run_id,
        planned_at_ms + offset::DELIVERY_READY,
        1,
        EventType::DeliveryReady,
        None,
        ready,
    )
}

/// Row 12: written inside the status transaction.
pub fn goal_complete(run_id: &str, planned_at_ms: u64) -> Envelope {
    goal_status(
        run_id,
        planned_at_ms + offset::GOAL_COMPLETE,
        3,
        GoalStatus::Complete,
        GoalPhase::Delivering,
    )
}

/// Row 12 for a run that stopped delivered: the status is `paused` or `stalled`, not `complete`. Written inside the status transaction.
pub fn goal_stopped(run_id: &str, planned_at_ms: u64, status: GoalStatus) -> Envelope {
    goal_status(
        run_id,
        planned_at_ms + offset::GOAL_COMPLETE,
        3,
        status,
        GoalPhase::Delivering,
    )
}

/// Row 13: the run is complete, and the label says how the engine of the run stopped.
pub fn run_completed(
    run_id: &str,
    planned_at_ms: u64,
    engine: Engine,
    outcome: DirectOutcome,
    detail: Option<String>,
    observations: Vec<harness_protocol::direct::DirectObservation>,
) -> Envelope {
    let label = outcome.label_for_engine(engine, detail.as_deref());
    run_completed_as(
        run_id,
        planned_at_ms,
        GoalStatus::Complete,
        outcome,
        label,
        detail,
        observations,
    )
}

/// Row 13 with the status the run ends in: `complete`, or `paused` and `stalled` for a run that stopped delivered. The label is
/// the caller's: `finalize` passes the label of the delivery plan. The detail it passes holds more than the plan's own (a note
/// about the test report, the sessions, the pull request, what the zip holds) and is built so that the label rule gives that same label
/// for it: a stop by the harness leads the detail.
pub fn run_completed_as(
    run_id: &str,
    planned_at_ms: u64,
    status: GoalStatus,
    outcome: DirectOutcome,
    label: String,
    detail: Option<String>,
    observations: Vec<harness_protocol::direct::DirectObservation>,
) -> Envelope {
    run_completed_with_stop(
        run_id,
        planned_at_ms,
        status,
        outcome,
        label,
        detail,
        observations,
        None,
    )
}

/// Issue 1235: [`run_completed_as`] with the goal loop's stop the plan carries (`goalStop`), so `ham watch --json` and `ham pull --json`
/// can show it; `None` writes the event of [`run_completed_as`].
#[allow(clippy::too_many_arguments)]
pub fn run_completed_with_stop(
    run_id: &str,
    planned_at_ms: u64,
    status: GoalStatus,
    outcome: DirectOutcome,
    label: String,
    detail: Option<String>,
    observations: Vec<harness_protocol::direct::DirectObservation>,
    goal_stop: Option<harness_protocol::direct::DirectGoalStop>,
) -> Envelope {
    harness_event(
        run_id,
        planned_at_ms + offset::RUN_COMPLETED,
        1,
        EventType::RunCompleted,
        None,
        &RunCompletedPayload {
            status: Some(status),
            outcome: Some(outcome),
            label: Some(label),
            detail,
            observations,
            goal_stop,
        },
    )
}

/// Issue 1515: the last event of a run in `status` of whose delivery nothing is stored that can be read: it names no outcome.
pub fn run_completed_unknown(
    run_id: &str,
    base_ms: u64,
    status: GoalStatus,
    observations: Vec<harness_protocol::direct::DirectObservation>,
) -> Envelope {
    harness_event(
        run_id,
        base_ms + offset::RUN_COMPLETED,
        1,
        EventType::RunCompleted,
        None,
        &RunCompletedPayload {
            status: Some(status),
            outcome: None,
            label: None,
            detail: None,
            observations,
            goal_stop: None,
        },
    )
}

/// B1.
pub fn goal_blocked(run_id: &str, base_ms: u64, reason: &str) -> Envelope {
    harness_event(
        run_id,
        base_ms + offset::GOAL_BLOCKED,
        1,
        EventType::GoalBlocked,
        None,
        &GoalBlockedPayload {
            reason: reason.to_string(),
            fingerprint: None,
            needs: Vec::new(),
        },
    )
}

/// B2: written inside the status transaction.
pub fn goal_blocked_status(run_id: &str, base_ms: u64, phase: GoalPhase) -> Envelope {
    goal_status(
        run_id,
        base_ms + offset::GOAL_BLOCKED_STATUS,
        4,
        GoalStatus::Blocked,
        phase,
    )
}

/// Issue 1507: the service's word that the start of session `session` could not reach the message ledger, so admission stays as it was until
/// the next session starts (`run.waiting`, harness authority). It changes no status; a client that does not know the kind shows nothing.
pub fn messages_closed(run_id: &str, at_ms: u64, session: u32) -> Envelope {
    harness_event(
        run_id,
        at_ms,
        // Apart from the word about a lost session (the session's own number) and the one about an older worker (one past the last).
        harness_protocol::direct::MAX_SLICES + 1 + session,
        EventType::RunWaiting,
        None,
        &serde_json::json!({
            "kind": ham_core::session_end::MESSAGES_CLOSED_KIND,
            "session": session,
            "decidedAt": rfc3339(at_ms / 1000),
        }),
    )
}

/// B3.
pub fn run_blocked(
    run_id: &str,
    base_ms: u64,
    engine: Engine,
    outcome: Option<DirectOutcome>,
    detail: Option<String>,
) -> Envelope {
    run_blocked_naming(run_id, base_ms, engine, outcome, detail, Vec::new())
}

/// Issue 1507: [`run_blocked`] with the messages of the user that the run's end rejected.
pub fn run_blocked_naming(
    run_id: &str,
    base_ms: u64,
    engine: Engine,
    outcome: Option<DirectOutcome>,
    detail: Option<String>,
    observations: Vec<harness_protocol::direct::DirectObservation>,
) -> Envelope {
    let label = outcome.map(|o| o.label_for_engine(engine, detail.as_deref()));
    harness_event(
        run_id,
        base_ms + offset::RUN_BLOCKED,
        1,
        EventType::RunCompleted,
        None,
        &RunCompletedPayload {
            status: Some(GoalStatus::Blocked),
            outcome,
            label,
            detail,
            observations,
            goal_stop: None,
        },
    )
}

/// The service's word that session `slice` of the run was lost and what follows (`run.waiting`, harness authority; the payload is
/// `ham_core::lost_session::SessionLost`). It changes no status and shows no link, and a client older than the payload accepts the event
/// and shows nothing for it. The id is made from the time of the decision and the number of the session, so a repeated `next-slice`
/// writes the same event again.
pub fn session_lost<T: Serialize>(
    run_id: &str,
    decided_at_ms: u64,
    slice: u32,
    payload: &T,
) -> Envelope {
    harness_event(
        run_id,
        decided_at_ms,
        slice,
        EventType::RunWaiting,
        None,
        payload,
    )
}

/// Issue 1368: the service's word that session `slice` of the run ended without being lost, and what follows (`run.waiting`, harness
/// authority; the payload is `ham_core::session_end::SessionEnded`). It changes no status and shows no link, and a client older than the
/// payload accepts the event and shows nothing for it. The id is made from the run, the kind and the session (as `series_event` makes
/// its id from the run, the kind and the time), so a repeated `next-slice` writes the same event again and its id never equals that of
/// [`session_lost`], whose seed is the event type and the session.
pub fn session_ended<T: Serialize>(
    run_id: &str,
    decided_at_ms: u64,
    slice: u32,
    payload: &T,
) -> Envelope {
    let mut e = harness_event(
        run_id,
        decided_at_ms,
        slice,
        EventType::RunWaiting,
        None,
        payload,
    );
    e.event_id = ulid_from(
        decided_at_ms,
        format!("{run_id}/{}/{slice}", ham_core::session_end::KIND).as_bytes(),
    );
    e
}

/// Issue 1350: the service's word that the head the run delivers is stored, from session `slice` (`run.waiting`, harness authority; the
/// payload is `ham_core::artifact_ready::ArtifactReady`). `plan-delivery` writes it once it has checked the head, before `goal.status`
/// delivering, at `plannedAtMs` plus [`offset::ARTIFACT_READY`], so it sorts below every delivery event of the flow and below the blocked
/// events of a delivery the validator then refuses (`base_ms + 1` and on, where `base_ms` is the time of `mark-blocked`). It changes no
/// status and shows no link, and a client older than the payload accepts the event and shows nothing for it. The id is made from the run,
/// the kind and the session (as [`session_ended`] makes its own), so a retry, which keeps `plannedAtMs`, writes the same event again.
pub fn artifact_ready<T: Serialize>(
    run_id: &str,
    planned_at_ms: u64,
    slice: u32,
    payload: &T,
) -> Envelope {
    let ms = planned_at_ms + offset::ARTIFACT_READY;
    let mut e = harness_event(run_id, ms, slice, EventType::RunWaiting, None, payload);
    e.event_id = ulid_from(
        ms,
        format!("{run_id}/{}/{slice}", ham_core::artifact_ready::KIND).as_bytes(),
    );
    e
}
