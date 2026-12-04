//! Issue 1145: one look of the stage's hold machine (`statemachines/direct-hold.asl.json`) at a held run, the op `hold-check`.
//!
//! A held run is `active` and holds a start condition (`RunItem::start_when`): a time, or a run of the same caller that it waits for. The
//! look answers `wait` with the time of the next look, `start` once the one conditional write has taken the condition off the Run item
//! (the machine then starts the run machine itself, named after the run), or `done`: the run no longer waits, or the run it waits for has
//! ended without delivering and the held run is blocked with the reason, never started. A chain needs nothing more: a held run that never
//! started is a run that ended without delivering for the run that waits for it.

use crate::error::RunSessionError;
use crate::ops::Deps;
use crate::ports::{Blobs, PackageTokens, Res, Sessions, Store, Tokens};
use harness_protocol::common::{parse_utc_unix, rfc3339_of_unix};
use harness_protocol::direct::HOLD_LOOK_AGAIN_S;
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::RunItem;
use serde::Serialize;
use serde_json::json;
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
/// delivered (`GoalStatus::is_delivered`) and no cancel was recorded on it. While that run is `active` the held run looks again after
/// [`pause_after_look_s`], or at the start time of the chain's head when the head waits for a later one: no run of the chain starts before.
pub fn decide(held: &RunItem, chain: &[RunItem], now_s: i64, look: u32) -> Look {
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
        return Look::Start;
    }
    let word = serde_json::to_value(named.status)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    Look::Never(format!(
        "did not start: run {a} ended {word} without delivering"
    ))
}

fn answer(state: &'static str, next: String, checks: u32, reason: Option<String>) -> HoldAnswer {
    HoldAnswer {
        state,
        next,
        checks,
        reason,
    }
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
    let now_s = i64::try_from(deps.cfg.now_ms() / 1_000).unwrap_or(i64::MAX);
    match decide(&held, &chain, now_s, checks) {
        Look::Nothing => Ok(answer("done", rfc3339_of_unix(now_s), checks, None)),
        Look::Wait(t) => Ok(answer("wait", rfc3339_of_unix(t), checks, None)),
        Look::Start => {
            // The one write a cancel competes with: the condition comes off only while the run is `active` and holds it.
            if held.start_when.is_some() && !deps.store.launch_held(&held).await? {
                let now = deps.store.get_run(run_id).await?;
                let launched =
                    now.is_some_and(|r| r.status == GoalStatus::Active && r.start_when.is_none());
                return Ok(answer(
                    if launched { "start" } else { "done" },
                    rfc3339_of_unix(now_s),
                    checks,
                    None,
                ));
            }
            Ok(answer("start", rfc3339_of_unix(now_s), checks, None))
        }
        Look::Never(reason) => {
            // The frozen label of a run that ended before its prompt: `<engine> did not start`, with the reason as its detail.
            let state = json!({
                "failure": {"Error": "HeldRunNotStarted", "Cause": reason},
                "plan": {"result": {"outcome": "stopped_setup_failed", "detail": reason}},
            });
            crate::finalize::mark_blocked(deps, run_id, &state).await?;
            Ok(answer("done", rfc3339_of_unix(now_s), checks, Some(reason)))
        }
    }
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
/// blocked with the reason, so it never stays listed as waiting with nothing to start it. A run that is no longer `active` or no longer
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
    if run.status != GoalStatus::Active || run.start_when.is_none() {
        return Ok(untouched);
    }
    let word = serde_json::to_value(end.status)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    let reason = format!("did not start: the stage stopped holding it (its hold ended {word})");
    let state = json!({
        "failure": {"Error": "HeldRunNotStarted", "Cause": reason},
        "plan": {"result": {"outcome": "stopped_setup_failed", "detail": reason}},
    });
    crate::finalize::mark_blocked(deps, &end.run_id, &state).await?;
    Ok(HoldEnded {
        run_id: end.run_id.clone(),
        blocked: true,
    })
}
