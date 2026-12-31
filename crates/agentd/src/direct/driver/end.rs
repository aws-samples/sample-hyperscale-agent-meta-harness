//! What the stage loop hands back when the run is over.

use super::{
    DriverEnd, Inner, Machine, PromptPlan, Respawn, Stop, engine_stop_of, round_skip,
    write_stop_digest,
};
use crate::acp::Watched;
use crate::direct::classify::{RawEnd, ended_in_failure, stopped_by_module};
use crate::direct::collector::DirectCollector;
use crate::direct::hooks::{Event, SessionEnd, SessionEnded};
use crate::direct::retry::{failover_of, note_answer};
use crate::direct::review::ReviewPlan;
use crate::direct::waiting::LateAnswers;
use harness_protocol::direct::DirectReview;

/// Ends the run after its last stage: the modules hear that the session is over, a module's stop is written into the last digest, and the
/// record of the review round is made. `hook_stop`: the words of the module that ended the run.
#[allow(clippy::too_many_arguments)]
pub(super) async fn end_run<S: Respawn>(
    raw: RawEnd,
    hook_stop: Option<String>,
    host: &mut S,
    collector: &DirectCollector,
    plan: &PromptPlan,
    mut inner: Inner,
    machine: Option<Machine>,
    review: Option<&ReviewPlan>,
    reviewed: Option<(DirectReview, Option<String>)>,
    stop: Stop,
) -> DriverEnd {
    if let Some(sid) = &inner.session_id {
        collector.hooks().event(&Event::SessionEnded(SessionEnded {
            session_id: sid,
            number: inner.sessions,
            why: SessionEnd::RunEnded,
        }));
    }
    // A module ended the run at the last stop: that stop's digest is written again with the module's end, the one the end sequence and the
    // summary record (`stopped_by_module`), so the last digest, `summary.json` and the label read one result.
    if let Some(detail) = &hook_stop {
        let end = Some(stopped_by_module(detail));
        write_stop_digest(host, collector, &raw, stop, &inner, plan, &machine, end).await;
    }
    let engine_stop = engine_stop_of(&raw, collector);
    // The last stage's cause: a stage that began later (the person's message) starts its facts over.
    let last = std::mem::take(&mut inner.failover.stage);
    // Issue 1512: a failure or an own stop of the engine ended the run, and the user's cancel came after it. A turn the engine ended itself
    // says nothing of a later cancel, as before.
    let cancel_followed = last.cancel_followed.or_else(|| {
        let failure = inner.attempts.last().and_then(|a| a.detail.clone());
        let stopped = !raw.cancel_sent
            && matches!(&raw.watched, Watched::Done(Ok(d)) if d.stop_reason != "end_turn");
        ((ended_in_failure(&raw) || stopped) && plan.cancel_up())
            .then(|| failure.unwrap_or_default())
    });
    if last.waiting.is_some() {
        note_answer(
            &mut inner.attempts,
            inner.failover.answered_in,
            inner.failover.worked_well_in,
        );
    }
    let (interventions, input_note, late_answers) = match machine {
        Some(m) => {
            let late = LateAnswers::new(m.w.instructions, m.answered, m.w.engine_label, m.w.rec);
            (m.interventions, m.note, Some(late))
        }
        None => (Vec::new(), None, None),
    };
    let (note, message) = reviewed.unzip();
    let review = note.or_else(|| {
        // A module's stop and an end in the check hold leave the stage loop before the round's own rule was read there.
        let stopped = hook_stop.is_some();
        round_skip(review?, stopped, plan, collector.hooks(), &raw, stop).map(DirectReview::skipped)
    });
    DriverEnd {
        raw,
        session_id: inner.session_id,
        pinned: inner.pinned,
        usage: collector.with_failed_usage(inner.usage.total().or(collector.usage())),
        nudges_sent: inner.nudges,
        max_silent_gap_s: inner.max_silent_gap_s,
        prompt_started: inner.prompt_started,
        // A run with one try lists none.
        attempts: if inner.attempts.len() > 1 {
            inner.attempts
        } else {
            Vec::new()
        },
        failover: failover_of(plan).map(|f| inner.failover.note(f)),
        outage_s: inner.failover.outage_s(),
        timed_out_s: inner
            .failover
            .timed_out
            .map(|d| u64::try_from(d.as_millis().saturating_add(500) / 1000).unwrap_or(u64::MAX)),
        final_model: inner.failover.final_model,
        switches: inner.failover.switches,
        interventions,
        fresh_sessions: inner.fresh,
        input_note,
        engine_stop,
        late_answers,
        hook_stop,
        disk_full: last.disk_full,
        off_list: last.off_list,
        content_filter_stop: last.content_filter_stop,
        cancel_followed,
        waiting: last.waiting,
        review,
        message_before_review: message.flatten(),
    }
}
