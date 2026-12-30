//! Issue 1145: one look of the stage's hold machine (`statemachines/direct-hold.asl.json`) at a held run, the op `hold-check`.
//!
//! A held run is `active` and holds a start condition (`RunItem::start_when`): a time, or a run of the same caller that it waits for. The
//! look answers `wait` with the time of the next look, `start` once the one conditional write has taken the condition off the Run item
//! (the machine then starts the run machine itself, named after the run), or `done`: the run no longer waits, or the run it waits for has
//! ended without delivering and the held run is blocked with the reason, never started. A chain needs nothing more: a held run that never
//! started is a run that ended without delivering for the run that waits for it.
//!
//! Once the run's own condition holds, the look reads the stage's deploy lock ([`gate`]): while a deploy holds the stage the run
//! looks again at the next shared moment ([`next_update_look`]) and is not started, and a run the stage queued during the update (a
//! condition that is the time of its request, a time already reached, and `updateWait`; [`queued_for_update`]) starts only after the run
//! queued before it has left the queue.

use crate::error::RunSessionError;
use crate::ops::Deps;
use crate::ports::{Blobs, PackageTokens, Res, Sessions, StageLock, Store, Tokens};
use harness_protocol::common::{Engine, parse_utc_unix, rfc3339_of_unix};
use harness_protocol::direct::{HOLD_LOOK_AGAIN_S, QUEUE_LOOK_AGAIN_S, next_update_look};
use harness_protocol::goal::GoalStatus;
use harness_protocol::orchestration::RunCompletedPayload;
use harness_protocol::store::RunItem;
use serde::Serialize;
use serde_json::{Value, json};
use worker_api::handler::Minter;

/// The answer the machine stores at `$.hold`: `state` is `wait` (with `next`), `start` or `done` (with `reason` when the look blocked
/// the run); `checks` counts the looks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HoldAnswer {
    pub state: &'static str,
    /// The time of the next look for `wait`; the time of this look otherwise. The machine's result selector reads it on every answer.
    pub next: String,
    pub checks: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// What one look decides from the held run, the run it waits for and the clock (Unix seconds).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Look {
    /// Look again at this time.
    Wait(i64),
    /// Launch the run (or launch it again: an earlier look took the condition off).
    Start,
    /// The run never starts: the reason, which begins `did not start:`.
    Never(String),
    /// Issue 1213: the run never starts because the run it waits for delivered with an outcome other than the one that its engine reported
    /// done: the reason, which begins `did not start:` and names that run and its outcome label. The held run's item keeps it as its
    /// `statusReason`, so the run list says why: its condition alone (`did not start (waited for run <id>)`) would hide that the run before
    /// it delivered.
    NotDone(String),
    /// The run no longer waits (cancelled, or ended): nothing to do.
    Nothing,
}

/// The history events a Standard Step Functions execution may hold (the service's quota): a hold that needs more fails, and the backstop
/// blocks its run.
pub const HISTORY_EVENTS_MAX: i64 = 25_000;
/// The history events of one look that answers `wait`: `Check` (a Task: entered, scheduled, started, succeeded, exited), `Decide` (a
/// Choice: entered, exited) and `Sleep` (a Wait: entered, exited). A test reads the three states from `statemachines/direct-hold.asl.json`.
pub const EVENTS_PER_LOOK: i64 = 9;
/// The history events of a hold besides its looks that answer `wait`: the execution's start (1), the last look (`Check` 5, `Decide` 2),
/// `Launch` (a Task, 5) and the end (`Done`, a Succeed, 2; the execution's end, 1).
pub const EVENTS_OUTSIDE_LOOKS: i64 = 16;
/// The longest one run may work: the run machine's own `TimeoutSeconds` (`statemachines/direct.asl.json`, which a test reads), more than
/// the 720 hours `--max-run-hours` allows. A hold keeps its run at least this long while the runs it waits behind work.
pub const RUN_MACHINE_TIMEOUT_S: i64 = 2_628_000;
/// The looks that answer `wait` in half the history. The other half is left for looks that fail and their retries: a failed look waits in
/// `Backoff` and does not raise the count of looks, so the count cannot see them.
pub const LOOKS_MAX: i64 = (HISTORY_EVENTS_MAX / 2 - EVENTS_OUTSIDE_LOOKS) / EVENTS_PER_LOOK;
/// The first half of those looks come at the stage's pause, [`HOLD_LOOK_AGAIN_S`]: about the first 23 hours of a wait.
pub const LOOKS_AT_THE_STAGES_PAUSE: i64 = LOOKS_MAX / 2;
/// The pause between the later looks: the shortest that covers the rest of [`RUN_MACHINE_TIMEOUT_S`] with the other half of the looks.
pub const LATER_PAUSE_S: i64 = {
    let rest = LOOKS_MAX - LOOKS_AT_THE_STAGES_PAUSE;
    (RUN_MACHINE_TIMEOUT_S - LOOKS_AT_THE_STAGES_PAUSE * HOLD_LOOK_AGAIN_S + rest - 1) / rest
};

/// The pause after the `look`th look of a hold (the first is 1) while the run it waits for still works.
pub fn pause_after_look_s(look: u32) -> i64 {
    if i64::from(look) <= LOOKS_AT_THE_STAGES_PAUSE {
        HOLD_LOOK_AGAIN_S
    } else {
        LATER_PAUSE_S
    }
}

/// The run `r` waits for, while it waits: it is `active` and its condition names a run.
fn waits_for_run(r: &RunItem) -> Option<&str> {
    r.start_when
        .as_ref()
        .and_then(|w| w.after_run.as_deref())
        .filter(|_| r.status == GoalStatus::Active)
}

/// The decision of the `look`th look; pure. `chain` is the run the held run waits for and, while a run of it waits for another run, the
/// run that one waits for; the chain's head is its first run that waits for no run. A run that waits for another starts when that run has
/// delivered (`GoalStatus::is_delivered`), no cancel was recorded on it, and (issue 1213) `end`, the newest `run.completed` the harness
/// wrote for it ([`Store::run_completed`]), records the outcome that its engine reported done ([`after_delivery`]). While that run is
/// `active` the held run looks again after [`pause_after_look_s`], or at the start time of the chain's head when the head waits for a
/// later one: no run of the chain starts before.
pub fn decide(
    held: &RunItem,
    chain: &[RunItem],
    end: Option<&RunCompletedPayload>,
    now_s: i64,
    look: u32,
) -> Look {
    if held.status != GoalStatus::Active {
        return Look::Nothing;
    }
    let Some(cond) = &held.start_when else {
        return Look::Start;
    };
    if let Some(at) = cond.at.as_deref() {
        return match parse_utc_unix(at) {
            Some(t) if t > now_s => Look::Wait(t),
            _ => Look::Start,
        };
    }
    let Some(a) = cond.after_run.as_deref() else {
        // A run the stage queued during an update waits for nothing but the update, which [`gate`] judges.
        if held.update_wait.is_some() {
            return Look::Start;
        }
        return Look::Never(
            "did not start: its start condition names neither a time nor a run".into(),
        );
    };
    let Some(named) = chain.first() else {
        return Look::Never(format!("did not start: run {a} was not found"));
    };
    if named.status == GoalStatus::Active {
        let soon = now_s.saturating_add(pause_after_look_s(look));
        let head_at = chain
            .iter()
            .find(|r| waits_for_run(r).is_none())
            .filter(|r| r.status == GoalStatus::Active)
            .and_then(|r| r.start_when.as_ref())
            .and_then(|w| w.at.as_deref())
            .and_then(parse_utc_unix);
        return Look::Wait(head_at.map_or(soon, |t| t.max(soon)));
    }
    if named.cancel_requested_at.is_some() {
        return Look::Never(format!(
            "did not start: run {a} was cancelled before it delivered"
        ));
    }
    if named.status.is_delivered() {
        return after_delivery(a, named, end, now_s, look);
    }
    let word = serde_json::to_value(named.status)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    Look::Never(format!(
        "did not start: run {a} ended {word} without delivering"
    ))
}

/// Issue 1213: the decision for a run that waits for run `a`, which has delivered and has no cancel recorded on it. Only the outcome that
/// its engine reported done (root invariant 1: the harness counted a changed file) starts the held run; the outcome is the one of `end`,
/// the harness's own `run.completed` of that run, never a helper model's text. Any other outcome leaves the held run not started, and
/// its reason names the run and the label of that outcome as the event recorded it ([`Look::NotDone`]). A delivered run whose end
/// is not recorded yet (`finalize` moves the status first and writes `run.completed` after it) is looked at again after
/// [`pause_after_look_s`].
fn after_delivery(
    a: &str,
    named: &RunItem,
    end: Option<&RunCompletedPayload>,
    now_s: i64,
    look: u32,
) -> Look {
    let Some(end) = end else {
        return Look::Wait(now_s.saturating_add(pause_after_look_s(look)));
    };
    match end.outcome {
        Some(o) if o.is_reported_done() => Look::Start,
        Some(o) => {
            let label = end.label.clone().unwrap_or_else(|| {
                o.label_for_engine(Engine::or_default(named.engine), end.detail.as_deref())
            });
            Look::NotDone(format!(
                "did not start: run {a} ended with the outcome {}",
                label.trim()
            ))
        }
        None => Look::NotDone(format!(
            "did not start: run {a} ended without a recorded outcome"
        )),
    }
}

/// What a look found of the stage's deploy lock: control-api's judgement ([`control_api::admission::closes_the_stage`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// No deploy holds the stage: no lock, a lock that deploys nothing or lets runs start, a lock nobody renews, or a lock the role may not read.
    Open,
    /// A deploy holds the stage.
    Closed,
}

/// Whether a run the stage queued before a queued run still waits for the update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ahead {
    None,
    Waiting,
}

/// The run waits for the stage's update alone: the stage queued it during an update. control-api writes its condition as the time of
/// the request, the time its wait began (`startWhen.at` equal to `updateWait.since`), so a hold that predates the queue starts it at once;
/// an empty condition is the form an earlier build of this change wrote. A held run whose own time came during the update gets its
/// `updateWait` at a later look, with no run before it, so a coincidence of the two times only means that no run is ahead of it.
pub fn queued_for_update(r: &RunItem) -> bool {
    let (Some(wait), Some(cond)) = (r.update_wait.as_ref(), r.start_when.as_ref()) else {
        return false;
    };
    cond.after_run.is_none() && cond.at.as_ref().is_none_or(|at| *at == wait.since)
}

/// The decision of the `look`th look once [`decide`] answered `own`; pure. A look that starts the run starts it only while no deploy
/// holds the stage: while one does, the run looks again at the next shared moment ([`next_update_look`], or after
/// [`LATER_PAUSE_S`] once the looks at the stage's pause are spent). A queued run whose run before it still waits looks again
/// [`QUEUE_LOOK_AGAIN_S`] later, up to the next shared moment: at the last second before it, it starts whatever that run does, so a run
/// whose hold has gone never keeps the queue behind it.
pub fn gate(own: Look, now_s: i64, look: u32, stage: Stage, ahead: Ahead) -> Look {
    if own != Look::Start {
        return own;
    }
    match stage {
        Stage::Closed if i64::from(look) <= LOOKS_AT_THE_STAGES_PAUSE => {
            Look::Wait(next_update_look(now_s))
        }
        Stage::Closed => Look::Wait(now_s.saturating_add(LATER_PAUSE_S)),
        Stage::Open => {
            let soon = now_s.saturating_add(QUEUE_LOOK_AGAIN_S);
            if ahead == Ahead::Waiting && soon < next_update_look(now_s) {
                Look::Wait(soon)
            } else {
                Look::Start
            }
        }
    }
}

/// The stage as the deploy lock shows it at `now_s`.
async fn stage_at<R: Sessions>(sessions: &R, now_s: i64) -> Res<Stage> {
    Ok(match sessions.deploy_lock().await? {
        StageLock::Held(lock) if control_api::admission::closes_the_stage(&lock, now_s) => {
            Stage::Closed
        }
        _ => Stage::Open,
    })
}

/// Whether a run queued before `held` still waits. The walk follows `updateWait.behind`: a run that is not found, or that has no
/// condition (it started), ends it; a run that is `active` with a condition still waits; a run that ended with its condition never started,
/// and the run queued before it takes its place.
async fn ahead_of<S: Store>(store: &S, held: &RunItem) -> Res<Ahead> {
    let mut seen = std::collections::HashSet::from([held.run_id.clone()]);
    let mut next = held.update_wait.as_ref().and_then(|w| w.behind.clone());
    while let Some(id) = next.take() {
        if !seen.insert(id.clone()) {
            break;
        }
        let Some(r) = store.get_run(&id).await? else {
            break;
        };
        if r.start_when.is_none() {
            break;
        }
        if r.status == GoalStatus::Active {
            return Ok(Ahead::Waiting);
        }
        next = r.update_wait.as_ref().and_then(|w| w.behind.clone());
    }
    Ok(Ahead::None)
}

fn answer(state: &'static str, next: String, checks: u32, reason: Option<String>) -> HoldAnswer {
    HoldAnswer {
        state,
        next,
        checks,
        reason,
    }
}

/// The decision once [`decide`] answered `own` for `held` at its `look`th look: the deploy lock is read only when the run would
/// start now. While a deploy holds the stage, a run whose own condition came true gets `updateWait` (one write, once), so the listing
/// says why it waits.
async fn gated<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    held: &RunItem,
    own: Look,
    now_s: i64,
    look: u32,
) -> Res<Look>
where
    S: Store,
    R: Sessions,
    B: Blobs,
{
    if own != Look::Start {
        return Ok(own);
    }
    let stage = stage_at(&deps.sessions, now_s).await?;
    if stage == Stage::Closed && held.start_when.is_some() && held.update_wait.is_none() {
        deps.store
            .mark_update_wait(held, &rfc3339_of_unix(now_s))
            .await?;
    }
    let ahead = if stage == Stage::Open && queued_for_update(held) {
        ahead_of(&deps.store, held).await?
    } else {
        Ahead::None
    };
    // Issue 1247 (design (b)): a run whose stored request the image `live` serves cannot read waits, as a run waits for an update, until
    // `live` serves an image that reads it.
    let stage = if stage == Stage::Open && !live_reads_request(deps, &held.run_id).await? {
        Stage::Closed
    } else {
        stage
    };
    Ok(gate(own, now_s, look, stage, ahead))
}

/// Issue 1247: whether the image the stage's `live` serves now reads the held run's stored request. The request is read only when `live`
/// serves an image older than this build (its protocol is recorded and has a row other than this build's): a newer control-api wrote
/// the request, and this build's row reads every member it writes. A stage that names no runtime, no `live` or no protocol, and a request
/// that cannot be read, are left to `start-session`, which checks the request again before it pins or invokes anything.
async fn live_reads_request<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
) -> Res<bool>
where
    S: Store,
    R: Sessions,
    B: Blobs,
{
    use harness_protocol::image_rows::{row_for, this_build, unread_request};
    let arn = if deps.cfg.runtime_arn.is_empty() {
        deps.sessions.runtime_arn().await?
    } else {
        Some(deps.cfg.runtime_arn.clone())
    };
    let Some(arn) = arn else {
        return Ok(true);
    };
    let serves = deps
        .sessions
        .endpoint(&arn, dispatcher::endpoints::LIVE)
        .await?
        .and_then(|e| e.live_version);
    let protocol = match serves {
        Some(v) => deps.sessions.image_protocol(false, &v).await?,
        None => None,
    };
    let Some(row) = row_for(protocol.as_deref()) else {
        // Older than the oldest row: no request reads as that image's; the start refuses it with the reason.
        return Ok(true);
    };
    if std::ptr::eq(row, this_build()) {
        return Ok(true);
    }
    let request = match crate::prepare::read_request(&deps.store, &deps.blobs, run_id).await {
        Ok((request, _)) => request,
        Err(RunSessionError::Invalid(_)) => return Ok(true),
        Err(e) => return Err(e),
    };
    let stored = serde_json::to_value(&request)
        .map_err(|e| RunSessionError::Invalid(format!("the stored request: {e}")))?;
    Ok(unread_request(&stored, row).is_empty())
}

/// The op: one look at `run_id`, the `checks`th look before this one.
pub async fn hold_check<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    checks: u32,
) -> Res<HoldAnswer>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    let checks = checks.saturating_add(1);
    let held = deps
        .store
        .get_run(run_id)
        .await?
        .ok_or_else(|| RunSessionError::Invalid(format!("run {run_id} has no Run item")))?;
    // Issue 1515: a look or a wake that blocked the run and died before its last event, or before the steps behind it, left them to this look.
    let now_s = i64::try_from(deps.cfg.now_ms() / 1_000).unwrap_or(i64::MAX);
    if let Some(reason) = unfinished_block(deps, &held).await? {
        crate::finalize::mark_blocked_as(deps, run_id, &never_started(&reason), false).await?;
        return Ok(answer("done", rfc3339_of_unix(now_s), checks, Some(reason)));
    }
    // The chain: the run the held run waits for and, while a run of it waits for another run, that run. It ends at the head, at a run that
    // is not found, or at a run it has read (no chain comes back: a run names only a run that exists when it is queued, and the condition
    // never changes). Only its first run can start or block the held run; the others only move the next look.
    let mut chain = Vec::new();
    let mut seen = std::collections::HashSet::from([run_id.to_string()]);
    let mut next = waits_for_run(&held).map(str::to_string);
    while let Some(id) = next.take() {
        if !seen.insert(id.clone()) {
            break;
        }
        let Some(link) = deps.store.get_run(&id).await? else {
            break;
        };
        next = waits_for_run(&link).map(str::to_string);
        chain.push(link);
    }
    // Issue 1213: the harness's record of how the named run ended, read only once that run has delivered.
    let end = match chain.first() {
        Some(named)
            if held.status == GoalStatus::Active
                && named.status.is_delivered()
                && named.cancel_requested_at.is_none() =>
        {
            deps.store.run_completed(&named.run_id).await?
        }
        _ => None,
    };
    let own = decide(&held, &chain, end.as_ref(), now_s, checks);
    let decision = gated(deps, &held, own, now_s, checks).await?;
    let keep = matches!(decision, Look::NotDone(_));
    match decision {
        Look::Nothing => Ok(answer("done", rfc3339_of_unix(now_s), checks, None)),
        Look::Wait(t) => Ok(answer("wait", rfc3339_of_unix(t), checks, None)),
        Look::Start => {
            // The one write a cancel competes with: the condition comes off only while the run is `active` and holds it.
            let launched = if held.start_when.is_some() && !deps.store.launch_held(&held).await? {
                let now = deps.store.get_run(run_id).await?;
                now.is_some_and(|r| r.status == GoalStatus::Active && r.start_when.is_none())
            } else {
                true
            };
            // Row R43: a run of a series holds the next run of it once it is launched, so a cancel that came first holds none, and a retry
            // after a try that launched it and failed before this step still holds it (the same id, written once). A failure here never
            // keeps this run from starting.
            if launched && held.schedule.is_some() {
                crate::series::hold_next(deps, &held, now_s).await;
            }
            Ok(answer(
                if launched { "start" } else { "done" },
                rfc3339_of_unix(now_s),
                checks,
                None,
            ))
        }
        Look::Never(reason) | Look::NotDone(reason) => {
            let state = never_started(&reason);
            crate::finalize::mark_blocked_as(deps, run_id, &state, keep).await?;
            Ok(answer("done", rfc3339_of_unix(now_s), checks, Some(reason)))
        }
    }
}

/// The state of the machine that `mark-blocked` reads for a held run that never starts: the frozen label `<engine> did not start`, with the
/// reason as its detail.
pub(crate) fn never_started(reason: &str) -> Value {
    json!({
        "failure": {"Error": "HeldRunNotStarted", "Cause": reason},
        "plan": {"result": {"outcome": "stopped_setup_failed", "detail": reason, "neverStarted": true}},
    })
}

/// Issue 1515: the reason `run` was blocked with while it waited, when its end is not whole: its last event is missing, or a step behind it.
async fn unfinished_block<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run: &RunItem,
) -> Res<Option<String>>
where
    S: Store,
    B: Blobs,
{
    let run_id = run.run_id.as_str();
    if run.status != GoalStatus::Blocked
        || run.start_when.is_none()
        || (deps.store.run_completed(run_id).await?.is_some()
            && !crate::finalize::steps_owed(&deps.blobs, run_id).await)
    {
        return Ok(None);
    }
    let reason = deps.store.blocked_reason(run_id).await?;
    Ok(Some(reason.unwrap_or_else(|| {
        "did not start: the stage ended its wait".to_string()
    })))
}

/// The hold machine of the stage whose run machine is `run_machine_arn`: the CDK app names both from the stage's prefix (`<prefix>-run`,
/// `<prefix>-hold`). `None` for an ARN that does not end in `-run`.
pub fn hold_machine_arn(run_machine_arn: &str) -> Option<String> {
    run_machine_arn
        .strip_suffix("-run")
        .map(|p| format!("{p}-hold"))
}

/// What the backstop did with the end of a hold execution: the Lambda's answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HoldEnded {
    pub run_id: String,
    /// The run still waited and is now blocked with the reason.
    pub blocked: bool,
}

/// The backstop: a hold execution that ended FAILED, TIMED_OUT or ABORTED (the run-ended rule sends it) leaves a run that still waits
/// blocked with the reason, so it never stays listed as waiting with nothing to start it. A run that was blocked and has no whole end yet gets
/// the rest of it (issue 1515). A run that is no longer `active` or no longer
/// holds its condition (cancelled, or launched) is not touched.
pub async fn hold_ended<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    end: &crate::run_ended::RunEnd,
) -> Res<HoldEnded>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    let untouched = HoldEnded {
        run_id: end.run_id.clone(),
        blocked: false,
    };
    let Some(run) = deps.store.get_run(&end.run_id).await? else {
        return Ok(untouched);
    };
    let reason = if run.status == GoalStatus::Active && run.start_when.is_some() {
        let word = serde_json::to_value(end.status)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        format!("did not start: the stage stopped holding it (its hold ended {word})")
    } else if let Some(reason) = unfinished_block(deps, &run).await? {
        reason
    } else {
        return Ok(untouched);
    };
    let state = never_started(&reason);
    crate::finalize::mark_blocked(deps, &end.run_id, &state).await?;
    Ok(HoldEnded {
        run_id: end.run_id.clone(),
        blocked: true,
    })
}

/// Issue 1205: the pages of GSI1 the wake reads at most for one delivered run ([`Store::waiting_for`]), and the items DynamoDB reads per
/// page (its `Limit`, counted before the filter). A waiter past the bound, one of more than 1,000 runs that its caller created after the
/// delivered run, is started by its hold's look.
pub const WAKE_PAGES_MAX: usize = 10;
pub const WAKE_PAGE_LIMIT: i32 = 100;

/// Issue 1205: the start of the runs that wait for `named`, which `finalize` has just moved to a delivered status and whose
/// `run.completed` it has just written (`end`). Each waiter gets the look of its hold at once: the same [`decide`] (with `named` as the
/// one run of its chain), the same deploy-lock gate, the same conditional write ([`Store::launch_held`]) before the start of the run
/// machine's execution named after it with the input `{"runId": <id>}` (the name and input of the hold machine's `Launch`, so either start
/// meets the other's execution), and the same block for a run whose named run delivered with another outcome. A waiter that is not
/// started here (an error, the deploy lock, a run past the query's bound) is left to its hold, whose looks do not change: every error is
/// one log line and none reaches the caller, which hears only whether there was one (issue 1515). A repeat finds no waiter or fails the write, so
/// it starts nothing twice.
pub async fn wake_waiters<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    named: &RunItem,
    end: Option<&RunCompletedPayload>,
) -> bool
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    let warn = |waiter: Option<&str>, e: &RunSessionError| {
        println!(
            "{}",
            json!({"warning": "hold-wake", "runId": named.run_id, "waiter": waiter, "reason": e.to_string()})
        );
        false
    };
    // The named run as the table holds it now (a consistent read), as the hold's look reads it: a cancel recorded after `finalize` first
    // read it decides the waiter's fate here too.
    let named = match deps.store.get_run(&named.run_id).await {
        Ok(Some(now)) => now,
        Ok(None) => return true,
        Err(e) => return warn(None, &e),
    };
    let named = &named;
    if !named.status.is_delivered() {
        return true;
    }
    let ids = match deps.store.waiting_for(named).await {
        Ok(ids) => ids,
        Err(e) => return warn(None, &e),
    };
    let mut worked = true;
    for id in ids {
        if let Err(e) = wake_one(deps, &id, named, end).await {
            worked = warn(Some(&id), &e);
        }
    }
    worked
}

/// Issue 1205: the wake's look at one waiter, as [`Store::get_run`] reads it (the index copy may be older).
async fn wake_one<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    named: &RunItem,
    end: Option<&RunCompletedPayload>,
) -> Res<()>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    let Some(held) = deps.store.get_run(run_id).await? else {
        return Ok(());
    };
    if held.run_id == named.run_id || waits_for_run(&held) != Some(named.run_id.as_str()) {
        return Ok(());
    }
    let now_s = i64::try_from(deps.cfg.now_ms() / 1_000).unwrap_or(i64::MAX);
    // The first look's place in the schedule: a wait is never kept here, so the count only picks the deploy gate's pause, which the
    // hold's own next look chooses again.
    let own = decide(&held, std::slice::from_ref(named), end, now_s, 1);
    let decision = gated(deps, &held, own, now_s, 1).await?;
    let keep = matches!(decision, Look::NotDone(_));
    match decision {
        Look::Start => {
            // The one write a cancel and the hold's own look compete with; a write that fails leaves the start to whoever made it.
            if held.start_when.is_some() && deps.store.launch_held(&held).await? {
                deps.sessions
                    .start_run(
                        &deps.cfg.run_state_machine_arn,
                        run_id,
                        &json!({"runId": run_id}),
                    )
                    .await?;
            }
            Ok(())
        }
        Look::Never(reason) | Look::NotDone(reason) => {
            let state = never_started(&reason);
            crate::finalize::mark_blocked_as(deps, run_id, &state, keep).await?;
            Ok(())
        }
        Look::Wait(_) | Look::Nothing => Ok(()),
    }
}
