//! Issue 1420: the pause before a new session, waited by the run machine with no Lambda held.
//!
//! The pause is the one `next-slice` planned (`pauseS`: 30 s after the first slice in a row that never ran or could not restore the work,
//! doubling, at most 900 s); nothing here changes the pause, its doubling or its reset.
//!
//! Issue 1420, the callback pause: the run machine waits a pause in `PauseCheck`, a `lambda:invoke.waitForTaskToken` task whose
//! `TimeoutSecondsPath` is the pause. Its function is the op `pause-wait` ([`pause_wait`]): it stores the task token and the pause id (the
//! session the pause comes before, with the pause's end) on the Run item and returns at once. The task then waits with no Lambda running;
//! its `States.Timeout` is the normal end of the pause, and the machine goes on to `ResetSession` and the next `start-session`. The store
//! holds the token only while the run is `active` and no cancel is recorded (one conditional write, ruling 2); otherwise the op raises
//! [`crate::error::RunSessionError::Cancelled`] and the pause ends at once. control-api's cancel records the flag, reads the Run item and
//! ends the wait of the token it holds with the same error. Each retry of the task (Lambda's own errors, and a store failure of this op,
//! `RunSessionUnavailable` or `RunSessionConflict`, three tries 2 s doubling) issues a new token, and the write replaces the stored one; the `start-session` of the session the pause names removes it, and only when it still names that
//! session. After every end of a pause the next `start-session` reads the cancel flag (`refuse_if_cancelled`), so the flag stays the
//! authority: a lost signal only delays a cancel to the end of its pause.
//!
//! History: one pause with nothing retried costs 8 events of the execution history: 6 of the callback task (entered, scheduled, started,
//! submitted, timed out, exited) and 2 of `SliceChoice`, however long the pause is. A pause of 0 s passes the Wait state `Pause` alone (2
//! events), which is also the fallback when the task fails: it waits the whole pause, holding no Lambda either. The bound of the run's most
//! sessions, every retry used (15 events more for a pause: 3 a try), is `crates/harness-protocol/tests/b776w_limits.rs`.
//!
//! The op `pause-check` ([`pause_check`]) is the wait of the definition before this one, which waited the pause inside the Lambda in steps
//! of at most [`STEP_S`] seconds. It stays for an execution that started on that definition while the stage is updated (an execution
//! keeps its definition, issue 1383); the current definition never calls it.

use crate::error::RunSessionError;
use crate::ops::Deps;
use crate::ports::{Res, Store};
use harness_protocol::goal::GoalStatus;
use serde::{Deserialize, Serialize};

/// The longest step between two checks of the run.
pub const STEP_S: u32 = 30;
/// The longest a call waits before it answers: eight steps, inside the 300 s of the stage's run-session Lambda.
pub const CALL_S: u32 = 240;

/// The answer of `pause-check`: the seconds the run still waits before its next start, for the machine's Wait state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PauseLeft {
    pub pause_s: u32,
}

/// Whether the run starts nothing more: its keep-the-work cancel is recorded, or it is no longer active (a discard). The same reads the
/// next `start-session` makes before it starts a slice.
async fn stopped<S: Store>(store: &S, run_id: &str) -> Res<bool> {
    Ok(store
        .get_run(run_id)
        .await?
        .is_none_or(|r| r.status != GoalStatus::Active || r.cancel_requested_at.is_some()))
}

/// The op `pause-check`: waits `pause_s` seconds less the last step, in steps of at most [`STEP_S`] with the run's check after each, for
/// at most [`CALL_S`] seconds, and answers what is left to wait.
pub async fn pause_check<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    pause_s: u32,
) -> Res<PauseLeft>
where
    S: Store,
{
    let mut left = pause_s;
    let mut waited = 0;
    loop {
        if stopped(&deps.store, run_id).await? {
            return Ok(PauseLeft { pause_s: 0 });
        }
        // The last step is the machine's own Wait state, and so is anything past this call's time.
        if left <= STEP_S || waited >= CALL_S {
            return Ok(PauseLeft { pause_s: left });
        }
        let step = STEP_S.min(left - STEP_S).min(CALL_S - waited);
        deps.cfg.wait_ms(u64::from(step) * 1000).await;
        left -= step;
        waited += step;
    }
}

/// The op `pause-wait`: stores the pause before session `session` on the Run item with the task token of the run machine's wait, the
/// end of the pause `pause_s` seconds from now, and returns. A run whose cancel is recorded, or that is no longer active, stores nothing
/// and gets [`RunSessionError::Cancelled`]: the pause ends at once.
pub async fn pause_wait<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    task_token: &str,
    session: u32,
    pause_s: u32,
) -> Res<PauseLeft>
where
    S: Store,
{
    let ends_at = dispatcher::items::rfc3339(deps.cfg.now_ms() / 1000 + u64::from(pause_s));
    let pause = harness_protocol::store::PauseWait {
        session,
        ends_at,
        task_token: task_token.to_string(),
    };
    if deps.store.set_pause_wait(run_id, &pause).await? {
        Ok(PauseLeft { pause_s })
    } else {
        Err(RunSessionError::Cancelled(format!(
            "run {run_id} was cancelled or is no longer active; the pause before session {session} ends now"
        )))
    }
}
