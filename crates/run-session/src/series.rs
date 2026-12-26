//! Row R43: a run that repeats on a clock, on the hold machine of issue 1145 (`hold.rs`, `statemachines/direct-hold.asl.json`).
//!
//! A held run whose Run item carries a schedule (`RunItem.schedule`, which control-api writes from the start request's member) is a run of a
//! series. The series id is the id of its first run; every later run of it names that id in `scheduledFrom`. When the hold's look starts
//! such a run, the one write that launches it comes first (a cancel that came before it leaves the run, and with it the series, ended),
//! and then [`hold_next`] writes the next held run of the series:
//!
//! - its time: the next time on the series' clock (`firstAt + k * everyS`) after now ([`next_on_clock`]), so a run whose time was missed
//!   (the stage was held by a deploy) starts once and the series goes on at its next time; none when that time is past `until`;
//! - its id: a ULID made from that time and the series id, so a second look (a retry of the task, a look after a lost answer) names the same
//!   run, and the create-only writes below find it there and write nothing more;
//! - its request: the current run's stored request object, copied byte for byte (control-api keeps `startWhen` and `schedule` out of it), and
//!   a `run.created` that names its SHA-256, so `prepare` of the next run takes it;
//! - its Run item, root Goal and `run.created` in one create-only write ([`Store::create_series_run`]), then its hold execution, named after
//!   it with the input control-api gives a held run ([`Sessions::start_hold`]).
//!
//! A failure never keeps the current run from starting: the look records one harness event on the current run (`run.waiting`, kind
//! [`SERIES_STOPPED_KIND`], with the reason) and starts it. A next run whose items were written but whose hold could not be started is
//! blocked with the reason, so it is never listed as waiting with nothing to start it. A series whose next time is past `until` records
//! [`SERIES_ENDED_KIND`] once. A cancel of the waiting run ends the series: no look starts it, so none writes a next run.

use crate::error::RunSessionError;
use crate::ops::Deps;
use crate::ports::{Blobs, PackageTokens, Res, Sessions, Store, Tokens};
use harness_protocol::api::v1::{Schedule, StartWhen};
use harness_protocol::common::{parse_utc_unix, rfc3339_of_unix};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::store::{GoalItem, RunItem, s3};
use serde_json::json;
use std::time::Duration;
use worker_api::handler::Minter;

/// The payload kind of the harness's `run.waiting` event on a run of a series whose next run could not be held: the series stopped.
pub const SERIES_STOPPED_KIND: &str = "series-stopped";
/// The payload kind of the harness's `run.waiting` event on the last run of a series: its next time is past `until`.
pub const SERIES_ENDED_KIND: &str = "series-ended";

/// The next time on the clock of `s` after `now_s` (Unix seconds): `firstAt + k * everyS` for the smallest `k >= 1` with a time after
/// `now_s`, or `None` when `firstAt` cannot be read, the interval is 0, or that time is past `until`.
pub fn next_on_clock(s: &Schedule, now_s: i64) -> Option<i64> {
    let first = parse_utc_unix(&s.first_at)?;
    let every = i64::from(s.every_s);
    if every <= 0 {
        return None;
    }
    let k = if now_s < first {
        1
    } else {
        (now_s - first) / every + 1
    };
    let next = first.checked_add(k.checked_mul(every)?)?;
    match s.until.as_deref() {
        Some(until) => {
            let end = parse_utc_unix(until)?;
            (next <= end).then_some(next)
        }
        None => Some(next),
    }
}

/// Row R43 (review): the time on the clock of `s` at which the run that starts at `now_s` was due: `firstAt + k * everyS` for the largest
/// `k >= 0` with a time at or before `now_s`, else `firstAt` (a look before it). Every look of the same start that comes before the next
/// time on the clock names the same time, and it never lies after the start, so a record made from it sorts before the run's own later
/// events. `None` when `firstAt` cannot be read.
pub fn due_on_clock(s: &Schedule, now_s: i64) -> Option<i64> {
    let first = parse_utc_unix(&s.first_at)?;
    let every = i64::from(s.every_s);
    if every <= 0 || now_s <= first {
        return Some(first);
    }
    first.checked_add(((now_s - first) / every).checked_mul(every)?)
}

/// The id of the run of series `series` at `at_s`: the same series and time give the same id.
pub fn series_run_id(series: &str, at_s: i64) -> String {
    let ms = u64::try_from(at_s).unwrap_or(0).saturating_mul(1_000);
    dispatcher::ids::ulid_from(ms, format!("series/{series}/{at_s}").as_bytes())
}

/// The id of the series `run` belongs to: the run it names in `scheduledFrom`, else its own (the first run of its series).
pub fn series_of(run: &RunItem) -> &str {
    run.scheduled_from.as_deref().unwrap_or(&run.run_id)
}

/// The hold machine of the stage whose run machine is `run_machine_arn` (`<prefix>-run`, `<prefix>-hold`).
fn hold_machine(run_machine_arn: &str) -> Res<String> {
    crate::hold::hold_machine_arn(run_machine_arn).ok_or_else(|| {
        RunSessionError::Unavailable(format!(
            "the run machine {run_machine_arn} has no hold machine beside it"
        ))
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The harness event of kind `kind` with `reason` on run `run_id` (`run.waiting`). `at_s` is the time on the series' clock at which the run was
/// due ([`due_on_clock`]), a time that has passed: it is the event's `ts` and the time part of its id, and the id is made from the run, the kind
/// and that time, so a second look of the same start (at another second) writes the same event.
fn series_event(run_id: &str, kind: &str, at_s: i64, reason: &str) -> Envelope {
    let ms = u64::try_from(at_s).unwrap_or(0).saturating_mul(1_000);
    let mut e = crate::events::harness_event(
        run_id,
        ms,
        0,
        EventType::RunWaiting,
        None,
        &json!({"kind": kind, "reason": reason}),
    );
    e.event_id = dispatcher::ids::ulid_from(ms, format!("{run_id}/{kind}/{at_s}").as_bytes());
    e
}
/// Row R43: the step of the hold's look that starts `held`, a run with a schedule, after the write that launched it (or after a look that
/// found it launched): writes the next held run of the series and starts its hold, or records why the series stopped or ended. Never fails:
/// every failure is recorded as one event on `held` (and one log line when even that write fails), and the look answers `start` as it would
/// without a schedule.
pub async fn hold_next<S, T, M, R, B, P>(deps: &Deps<S, T, M, R, B, P>, held: &RunItem, now_s: i64)
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    let Some(schedule) = held.schedule.as_deref() else {
        return;
    };
    let record = |kind: &'static str, at_s: i64, reason: String| {
        let event = series_event(&held.run_id, kind, at_s, &reason);
        async move {
            if let Err(e) = deps.store.put_event(&event).await {
                println!(
                    "{}",
                    json!({"warning": "series-event", "runId": held.run_id, "kind": kind, "reason": reason, "error": e.to_string()})
                );
            }
        }
    };
    // The time the run was due on the clock: the time of every record of this start, never the next start, which is in the future.
    let due_s = due_on_clock(schedule, now_s).unwrap_or(now_s).min(now_s);
    let Some(at_s) = next_on_clock(schedule, now_s) else {
        let reason = match schedule.until.as_deref() {
            Some(until) => format!(
                "the series ended: its next start would come after its end {until}, so this is its last run"
            ),
            None => format!(
                "the series stopped: its schedule (first start {}, every {} s) names no next start",
                schedule.first_at, schedule.every_s
            ),
        };
        let kind = if schedule.until.is_some() {
            SERIES_ENDED_KIND
        } else {
            SERIES_STOPPED_KIND
        };
        return record(kind, due_s, reason).await;
    };
    match write_next(deps, held, schedule, at_s, due_s).await {
        Ok(()) => {}
        Err(Stop::NotWritten(e)) => {
            record(
                SERIES_STOPPED_KIND,
                due_s,
                format!(
                    "the series stopped: the next run could not be written ({e}); this run starts as planned"
                ),
            )
            .await;
        }
        Err(Stop::NotHeld(next, e)) => {
            // Nothing would start the next run: it is blocked with the reason, never listed as waiting.
            let reason =
                format!("did not start: the stage could not hold this run of the series ({e})");
            let state = json!({
                "failure": {"Error": "HeldRunNotStarted", "Cause": reason},
                "plan": {"result": {"outcome": "stopped_setup_failed", "detail": reason}},
            });
            // Issue 1515: tried twice, since no hold looks at this run; a try goes on where the one before stopped.
            let block = || crate::finalize::mark_blocked_as(deps, &next, &state, true);
            let (min, max) = (Duration::from_millis(200), Duration::from_millis(400));
            if let Err(b) = crate::tag_run::retry_once_after(min, max, block).await {
                println!(
                    "{}",
                    json!({"warning": "series-block", "runId": next, "reason": b.to_string()})
                );
            }
            record(
                SERIES_STOPPED_KIND,
                due_s,
                format!(
                    "the series stopped: its next run {next} was written but its hold could not be started ({e}); this run starts as planned"
                ),
            )
            .await;
        }
    }
}

/// Why [`write_next`] stopped.
enum Stop {
    /// Nothing of the next run is usable: its items were not written.
    NotWritten(RunSessionError),
    /// The next run (its id) was written, and its hold did not start.
    NotHeld(String, RunSessionError),
}

/// Writes the next run of `held`'s series at `at_s`: the request copy, the items, the search item, then the hold. Each step is safe to
/// repeat. `due_s` is the time on the clock at which `held` was due ([`due_on_clock`]), which has passed: the time part of the next run's
/// `run.created` id, so that id names no time after the run's creation and a second look names the same event.
async fn write_next<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    held: &RunItem,
    schedule: &Schedule,
    at_s: i64,
    due_s: i64,
) -> Result<(), Stop>
where
    S: Store,
    R: Sessions,
    B: Blobs,
{
    let series = series_of(held).to_string();
    let next_id = series_run_id(&series, at_s);
    let body = deps
        .blobs
        .get(&s3::request_key(&held.run_id))
        .await
        .map_err(Stop::NotWritten)?
        .ok_or_else(|| {
            Stop::NotWritten(RunSessionError::Invalid(format!(
                "run {} has no stored request",
                held.run_id
            )))
        })?;
    let key = s3::request_key(&next_id);
    if !deps
        .blobs
        .put_if_absent(&key, &body)
        .await
        .map_err(Stop::NotWritten)?
    {
        // An earlier look wrote it: it must be the same bytes, or the next run would not be the same request.
        let there = deps.blobs.get(&key).await.map_err(Stop::NotWritten)?;
        if there.as_deref() != Some(body.as_slice()) {
            return Err(Stop::NotWritten(RunSessionError::Invalid(format!(
                "{key} holds another request"
            ))));
        }
    }
    let at = rfc3339_of_unix(at_s);
    let now = rfc3339_of_unix(i64::try_from(deps.cfg.now_ms() / 1_000).unwrap_or(i64::MAX));
    let mut run = held.clone();
    run.run_id = next_id.clone();
    run.status = GoalStatus::Active;
    run.phase = GoalPhase::Planning;
    run.created_at = now.clone();
    run.version = 1;
    run.start_when = Some(Box::new(StartWhen {
        at: Some(at),
        after_run: None,
    }));
    run.schedule = Some(Box::new(schedule.clone()));
    run.scheduled_from = Some(series);
    // What the current run did since it was written is its own, not the next run's.
    run.update_wait = None;
    run.cancel_requested_at = None;
    run.runtime_version = None;
    run.runtime_endpoint = None;
    run.aborted = None;
    run.status_reason = None;
    run.resume_mode = None;
    run.slice = None;
    run.recovered_copy = None;
    run.watch_acks = Vec::new();
    // The deployment and the backend version that created the current run are its own: the next run is created by this look, on whatever
    // the stage runs now, which run-session does not read. Left out, as for an item written before the members existed; the delivery's
    // evidence then names no backend version for it.
    run.deployment_digest = None;
    run.source_tree = None;
    run.backend_version = None;
    let goal: GoalItem = match deps.store.get_root_goal(&held.run_id).await {
        Ok(Some(g)) => GoalItem {
            run_id: next_id.clone(),
            status: GoalStatus::Active,
            phase: GoalPhase::Planning,
            version: 1,
            ..fresh_goal(g)
        },
        Ok(None) => {
            return Err(Stop::NotWritten(RunSessionError::Invalid(format!(
                "run {} has no root goal",
                held.run_id
            ))));
        }
        Err(e) => return Err(Stop::NotWritten(e)),
    };
    let created = Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: dispatcher::ids::ulid_from(
            u64::try_from(due_s).unwrap_or(0).saturating_mul(1_000),
            format!("{next_id}/run.created").as_bytes(),
        ),
        run_id: next_id.clone(),
        task_id: None,
        agent_id: None,
        seq: 0,
        ts: now,
        event_type: EventType::RunCreated,
        authority: Authority::Harness,
        payload: Payload::Inline {
            value: json!({
                "target": held.target,
                "requestUri": harness_protocol::direct::s3::uri(&deps.cfg.bucket, &key),
                "requestSha256": sha256_hex(&body),
                "mode": "direct",
            }),
        },
    };
    let written = deps
        .store
        .create_series_run(&run, &goal, &created)
        .await
        .map_err(Stop::NotWritten)?;
    // The next run's search item, as control-api's start writes one, so the run list shows the waiting run with its prompt head and model
    // and a search finds it. A failure is one log line and holds nothing back: the backfill (`POST /v1/runs/index`) makes the item later.
    // The Run item that is there is the one to index (an earlier look may have written it with another `createdAt`).
    let indexed = if written {
        run.clone()
    } else {
        deps.store
            .get_run(&next_id)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| run.clone())
    };
    index_next(deps, &indexed, &body).await;
    let started = match hold_machine(&deps.cfg.run_state_machine_arn) {
        Ok(machine) => {
            deps.sessions
                .start_hold(
                    &machine,
                    &next_id,
                    &json!({"runId": next_id, "hold": {"checks": 0}}),
                )
                .await
        }
        Err(e) => Err(e),
    };
    started.map_err(|e| Stop::NotHeld(next_id, e))
}

/// The search item of `run`, the next run of a series whose stored request is `body`: the prompt and the model of that request, the target
/// of the run. Never fails: an error is one log line.
async fn index_next<S, T, M, R, B, P>(deps: &Deps<S, T, M, R, B, P>, run: &RunItem, body: &[u8])
where
    S: Store,
{
    let warn = |why: String| {
        println!(
            "{}",
            json!({"warning": "series-index", "runId": run.run_id, "reason": why})
        );
    };
    let request: harness_protocol::api::v1::StartDirectRunRequest =
        match serde_json::from_slice(body) {
            Ok(r) => r,
            Err(e) => return warn(format!("the stored request cannot be read: {e}")),
        };
    let item = ham_core::run_index::RunIndexItem::at_start(
        &run.run_id,
        &run.created_at,
        &request.prompt,
        Some(&request.model),
        &run.target,
    );
    if let Err(e) = deps
        .store
        .put_run_index_start(&run.owner_principal_arn, &item)
        .await
    {
        warn(e.to_string());
    }
}

/// The root goal of a new run of the series: the objective of the current run's, and none of what that run counted.
fn fresh_goal(g: GoalItem) -> GoalItem {
    GoalItem {
        run_id: g.run_id,
        task_id: None,
        objective: g.objective,
        requirements: g.requirements,
        spec_sha256: g.spec_sha256,
        acceptance_sha256: g.acceptance_sha256,
        status: GoalStatus::Active,
        phase: GoalPhase::Planning,
        last_blocker_fingerprint: None,
        same_blocker_streak: 0,
        empty_turn_streak: 0,
        exec_failure_streak: 0,
        ladder_rung: 0,
        evaluator_verdicts: Vec::new(),
        token_budget: g.token_budget,
        tokens_used: 0,
        wall_clock_budget_s: g.wall_clock_budget_s,
        time_used_s: 0,
        turn_count: 0,
        version: 1,
    }
}
