//! The question of the turn end: the modules vote, the run is held while they ask for it, and the driver ends the run itself when no
//! vote comes back at the user's cancel or the deadline.

use super::{
    HandedOn, Held, Hold, Inner, Machine, NoWait, OwnStop, PromptPlan, Question, Resend, Stop,
    classify_stage, consult, end_as, hold, settle_after_cancel, write_cancel,
};
use crate::acp::{AcpClient, AcpError, Activity, HeldFor, Watched};
use crate::direct::classify::RawEnd;
use crate::direct::collector::DirectCollector;
use crate::direct::hooks::TurnVote;
use harness_protocol::direct::DirectOutcome;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::Instant;

/// Asks the modules at the end of a turn until none asks for a wait: the vote, and how the driver held the run at this stop.
#[allow(clippy::too_many_arguments)]
pub(super) async fn ask_turn_end<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Activity,
    plan: &PromptPlan,
    inner: &Inner,
    raw: &mut RawEnd,
    stop: Stop,
    (session_before, before): (u32, HandedOn),
) -> (Option<TurnVote>, Held)
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    // A fresh session began since the stop before. What that stop handed on was about the engine of its session
    // (it worked by itself, a prompt went out to it while it worked, the driver held the run for a wait of a module's
    // own). The engine of the new session has answered its own first prompt, and nothing is known of it yet: this stop
    // starts with no work handed on. A work hold of the session before would make the user's cancel in the new
    // session's claim wait the user's stop, with `session/cancel` written to an engine that has ended its turn.
    // For the read-only question about an open round this stop is a first stop, as the first stop of the run
    // is: the driver has held the run at no stop of this session yet and has heard nothing of its engine's own work.
    // A cancel that is up before its first ask is asked about: `looked` opens the question.
    let mut before = if session_before == inner.sessions {
        before
    } else {
        HandedOn {
            looked: true,
            ..HandedOn::default()
        }
    };
    let mut held = Held::default();
    loop {
        let (voted, idle_dropped) = consult(
            Question::TurnEnd,
            raw,
            stop,
            inner,
            collector,
            activity,
            plan,
        )
        .await;
        before.looked |= idle_dropped;
        let (until, working) = match &voted {
            Some(TurnVote::Wait { until }) => (*until, true),
            Some(TurnVote::WaitIdle { until }) => (*until, false),
            _ => {
                end_without_vote(
                    client,
                    collector,
                    activity,
                    plan,
                    inner,
                    raw,
                    stop.deadline,
                    voted.is_none(),
                    held,
                    before,
                )
                .await;
                return (voted, held);
            }
        };
        held.hold(working);
        // What this hold is for, for the log line of a read cancel alone.
        let holding = activity.holding(HeldFor::of_hold(working));
        let ended = hold(
            client,
            collector,
            activity,
            plan,
            inner.session_id.as_deref(),
            stop.deadline,
            until,
            working,
        )
        .await;
        drop(holding);
        match ended {
            // What the engine said while the run was held is the run's last message.
            Hold::Again => raw.message = collector.final_message(),
            Hold::Ended(watched) => {
                end_as(raw, watched, activity, collector);
                return (None, held);
            }
        }
    }
}

/// The driver's own end of the run at a stop where the modules asked for no wait ([`NoWait::end`]).
#[allow(clippy::too_many_arguments)]
async fn end_without_vote<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &DirectCollector,
    activity: &Activity,
    plan: &PromptPlan,
    inner: &Inner,
    raw: &mut RawEnd,
    deadline: Instant,
    no_vote: bool,
    held: Held,
    before: HandedOn,
) where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    // With: no vote came back about an answered prompt because the user's cancel was up (before the
    // modules could be asked, or when their vote came back), and the engine was working by itself when the driver
    // last looked.
    // No prompt is open, so nothing has made the stop the user's: the run ends for the
    // cancel as a hold ends for it.
    // The run's deadline where has the cancel, at a stop where the engine may still work by itself
    // (the driver held the run at this stop, or the stop before was held and ended with a prompt the modules
    // voted at its turn end). The question found no time left (the deadline passed after the hold's last clock
    // read), or its vote came back after the deadline and was dropped: the run ends for the deadline as a hold
    // ends for it. The rule of both is `NoWait::end`. The clock is read before the cancel, as a hold reads them.
    // "held" in both means held for an engine at work. A hold for a wait that is not work comes here
    // too when it meets the cancel or the deadline, and counts for neither: the engine had ended its turn.
    let deadline_passed = deadline <= Instant::now();
    let cancel_up = plan.cancel_up();
    let answered =
        matches!(&raw.watched, Watched::Done(Ok(done)) if done.stop_reason != "cancelled");
    // The user's cancel is up at the first stop of the run, about a
    // prompt the engine answered by itself and no cancel was written to. The driver has held the run at no
    // stop of that engine's session yet, so it has heard nothing of the engine's own work, and no vote came
    // back. A module that watches the engine's own rounds says, without changing anything, whether one is
    // open now ([`Hooks::round_open`]). If one is, the engine is at work by itself, and the run ends for
    // the cancel as it does after a hold. If none is, the engine ended its turn and is not seen at work:
    // the run keeps the outcome of the answered prompt, as before.
    // The question carries the count of the prompts begun in the engine process that runs now
    // ([`Inner::process_prompts`]). A first prompt that the retry ladder resumed, or that a nudge followed,
    // is another `session/prompt` inside this stop, answered by a later run of the engine. Each begun
    // prompt may have started one run, so the module takes only a start numbered above the count for a
    // round the engine started by itself. The observer numbers the runs of one engine process from 1.
    // So a fresh session that started the engine anew starts the count anew, and one that kept
    // the process leaves the count as it is.
    // The question is also put at a later stop where the driver held the run, at this stop or the stop
    // before, for nothing but waits that were not work ([`Held::may_ask_about_a_round`]): there the hold says
    // nothing about the engine, and a round of its own that is open is still the user's to stop. A wait
    // that is not work which a module voted at this stop and which came back after the cancel counts here
    // like a hold for it: the vote is dropped and the run is not held, but the claim wait was on, and a
    // round that opened inside that one ask is asked about before the run keeps the engine's outcome.
    // The count can be too low after a round of the engine's own in the same engine process: the answer
    // may be yes until the end line of the driver's own run is written.
    let round_open = held.may_ask_about_a_round(before)
        && no_vote
        && cancel_up
        && answered
        && !raw.cancel_sent
        && collector.hooks().round_open(inner.process_runs(collector));
    let stop = NoWait {
        no_vote,
        worked_alone: held.working || before.worked_alone || round_open,
        still_alone: held.working || before.prompted_alone,
        answered,
        cancel_up,
        cancel_sent: raw.cancel_sent,
        deadline_passed,
    };
    if let Some(end) = stop.end() {
        if end.write_cancel {
            write_cancel(client, inner.session_id.as_deref()).await;
        }
        let watched = match end.stop {
            OwnStop::User => {
                // Marked as sent, as a hold marks the user's cancel it wrote. Issue 1026: no answer is waited
                // for here, and the detail says what happened: the cancel written now with no prompt open, or
                // the cancel written to the prompt that the working engine answered.
                if end.write_cancel {
                    activity.cancel_written();
                    Watched::Done(Err(AcpError::CancelWithNoPromptOpen))
                } else {
                    Watched::Done(Err(AcpError::CancelAnsweredAtWork))
                }
            }
            OwnStop::TimeLimit => Watched::TimedOut,
        };
        end_as(raw, watched, activity, collector);
    }
}

/// The prompt follows a module's interrupt: the engine may still be unwinding the cancelled run. The pipe is read
/// until it is quiet before the prompt is written, and the prompt is kept to be sent again if the engine drops it.
pub(super) async fn after_interrupt<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Activity,
    text: &str,
    origin: Option<&'static str>,
) -> Option<Resend>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    if activity.interrupted() {
        settle_after_cancel(client, collector).await;
        return Some(Resend {
            text: text.to_string(),
            origin,
            tool_calls: collector.tool_calls(),
            sent: Instant::now(),
        });
    }
    None
}

/// Issue 461: the stop a module hands to the question rule. A run that cannot ask (no answer window) ends here as for a
/// `Stop`, and so does a stage that does not classify as `stopped_no_changes`.
/// A run that can ask goes on to `after_stage`, which asks when its rule asks, and the seal ends the run otherwise.
/// Issue 1338: a stop on a choice (the module's line names options, `Hooks::asks_to_choose`) asks also after a stage that
/// changed a file and ended with a message (`reported_done`).
pub(super) fn cannot_ask(
    machine: Option<&Machine>,
    raw: &RawEnd,
    files: Option<u32>,
    collector: &DirectCollector,
    inner: &Inner,
) -> bool {
    machine.is_none_or(|m| m.w.policy.wait.is_zero())
        || !matches!(
            (
                classify_stage(raw, files, collector, &inner.failover.stage).outcome,
                collector.hooks().asks_to_choose(),
            ),
            (DirectOutcome::StoppedNoChanges, _) | (DirectOutcome::ReportedDone, true)
        )
}
