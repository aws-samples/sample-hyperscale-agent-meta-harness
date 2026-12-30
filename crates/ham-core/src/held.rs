//! Issue 1466: the one rule of a run the stage holds, from the members its summary carries (`startWhen`, `updateWaitSince`). `ham runs`
//! (issue 1220) and `ham watch` read it here, so both say the same words. A run started with `--after` or `--start-at`, or queued behind
//! the stage's update, is `active` and stored in the phase `planning` until the stage launches it; only the launch takes the members off,
//! so a run that ended with them never started.

use crate::sanitize::sanitize_line;
use harness_protocol::api::v1::{RunSummary, StartWhen};
use harness_protocol::goal::GoalStatus;

/// Issue 1220: the phase word of a run the stage holds, on the `ham runs` line, in `ham runs --json` and (issue 1466) in `ham watch`.
pub const HELD_PHASE: &str = "held";

/// Issue 1220: whether the stage holds `r`: it is `active` and carries `startWhen` or `updateWaitSince` (only the stage's launch takes
/// them off). Issue 1257: `ham say --next` to such a run queues the text for its first prompt.
pub fn is_held(r: &RunSummary) -> bool {
    r.status == GoalStatus::Active && (r.start_when.is_some() || r.update_wait_since.is_some())
}

/// Issue 1145: what a run the stage holds waits for, from the service's member alone. A run that is `active` and has a start condition
/// waits; a run that has ended and still has one never started, because only the stage's launch of the run takes the condition off.
/// A run that waits for the stage's update (`updateWaitSince`, which the service sends only while the run is held) says so first.
pub fn held_words(r: &RunSummary) -> Option<String> {
    let waits = r.status == GoalStatus::Active;
    if let Some(since) = r.update_wait_since.as_deref() {
        return Some(if waits {
            format!(
                "waits for the stage's update (since {})",
                sanitize_line(since)
            )
        } else {
            "did not start (waited for the stage's update)".to_string()
        });
    }
    let w = r.start_when.as_ref()?;
    match (&w.at, &w.after_run, waits) {
        (Some(at), _, true) => Some(format!("waits to start at {}", sanitize_line(at))),
        (None, Some(run), true) => Some(format!(
            "waits to start when run {} delivers",
            sanitize_line(run)
        )),
        (Some(at), _, false) => Some(format!("did not start (waited for {})", sanitize_line(at))),
        (None, Some(run), false) => Some(format!(
            "did not start (waited for run {})",
            sanitize_line(run)
        )),
        _ => None,
    }
}

/// Issue 1504: why a run is blocked, as `code: sentence`: the stored reason, else what a run waited for that never started.
pub fn blocked_reason(r: &RunSummary) -> Option<String> {
    let waited = || held_words(r).map(|w| format!("blocked: {w}"));
    let blocked = r.status == GoalStatus::Blocked;
    r.status_reason.clone().or_else(waited).filter(|_| blocked)
}

/// Issue 1466: what happens next to a run the stage holds, in the order of [`held_words`] (the stage's update first): it starts by itself
/// when the named run delivers (and `ham watch <run>` follows that run), at its time, or after the stage's update. `None` for a run that
/// is not held ([`is_held`]) and for a held run whose members name nothing.
pub fn next_step(r: &RunSummary) -> Option<String> {
    if !is_held(r) {
        return None;
    }
    if r.update_wait_since.is_some() {
        return Some("Next: it starts by itself after the stage's update.".to_string());
    }
    let w = r.start_when.as_ref()?;
    match (&w.at, &w.after_run) {
        (Some(at), _) => Some(format!(
            "Next: it starts by itself at {}.",
            sanitize_line(at)
        )),
        (None, Some(run)) => {
            let run = sanitize_line(run);
            Some(format!(
                "Next: it starts by itself when run {run} delivers; ham watch {run} follows that run."
            ))
        }
        _ => None,
    }
}

/// Issue 1466: the hold a view of `ham watch` shows ([`crate::state::RunView::with_held`]): the words of [`held_words`], the sentence of
/// [`next_step`], and the summary's members as it carries them, every string cleaned like every API string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldView {
    pub words: String,
    pub next: String,
    pub start_when: Option<StartWhen>,
    pub update_wait_since: Option<String>,
}

impl HeldView {
    /// The hold of `r`: `None` unless the stage holds it ([`is_held`]) and its members name what it waits for.
    pub fn of(r: &RunSummary) -> Option<Self> {
        if !is_held(r) {
            return None;
        }
        Some(Self {
            words: held_words(r)?,
            next: next_step(r)?,
            start_when: r.start_when.as_deref().map(|w| StartWhen {
                at: w.at.as_deref().map(sanitize_line),
                after_run: w.after_run.as_deref().map(sanitize_line),
            }),
            update_wait_since: r.update_wait_since.as_deref().map(sanitize_line),
        })
    }
}
