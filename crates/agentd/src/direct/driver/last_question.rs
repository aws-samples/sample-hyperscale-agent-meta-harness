//! The last question of the modules before the run is sealed, with the check hold.

use super::{CheckHeld, Inner, Machine, PromptPlan, Question, Stop, check_hold, end_as, seal};
use crate::acp::{AcpClient, Activity, Watched};
use crate::direct::classify::{PromptDone, RawEnd};
use crate::direct::collector::DirectCollector;
use crate::direct::hooks::TurnVote;
use crate::direct::summary::InputNote;
use std::ops::ControlFlow;
use tokio::io::{AsyncRead, AsyncWrite};

/// Asks the seal, and holds the run for a check result when every module says that the run is over. `round_next`: the review round follows.
/// `Break`: the run ended in the check hold, and nothing more is asked.
#[allow(clippy::too_many_arguments)]
pub(super) async fn last_question<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Activity,
    plan: &PromptPlan,
    inner: &Inner,
    raw: &mut RawEnd,
    stop: Stop,
    mut machine: Option<&mut Machine>,
    round_next: bool,
) -> ControlFlow<(), Option<TurnVote>>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    // Issue 1354: with the check hold this last seal is the seal of the hold, which leaves admission open; the real seal follows
    // the hold.
    let check = machine.as_ref().and_then(|m| m.w.check.clone());
    let check = check.filter(|_| !round_next);
    let question = match &check {
        _ if round_next => Question::SealBeforeRound,
        Some(_) => Question::SealBeforeHold,
        None => Question::Seal,
    };
    let mut vote = seal(
        client, collector, activity, plan, inner, raw, stop, question,
    )
    .await;
    // Issue 461: the module's stop that the question rule went before. The run ends with the module's words alone, as a run with
    // no answer window ends: the lead sentence of the question's end (the person's finish, a window nobody answered) is left out.
    if let (Some(TurnVote::StopUnlessAsked { .. }), Some(m)) = (&vote, &mut machine)
        && matches!(
            m.note,
            Some(InputNote::ChoseFinish | InputNote::NobodyAnswered { .. })
        )
    {
        m.note = None;
    }
    // Issue 1354: every module voted at the run's last seal that the run is over (the seal after the review round when one
    // runs, else the only seal). With `checkWaitS` the run holds here for one check result from its owner. The review round's
    // own seal comes first: a round still due is asked before the hold. Only that vote opens the hold;
    // `None` (no module was asked: an unanswered prompt, a setup error, the user's cancel, no time left) ends as on the base.
    if let (Some(TurnVote::Done), Some(c)) = (&vote, check) {
        let rec = machine.as_ref().map(|m| &*m.w.rec);
        vote = match check_hold(client, collector, activity, plan, inner, raw, stop, &c, rec).await
        {
            CheckHeld::Prompt(text) => Some(TurnVote::Prompt(text)),
            CheckHeld::Stop(detail) => Some(TurnVote::Stop { detail }),
            CheckHeld::Cancelled => {
                activity.cancel_written();
                let cancelled = Watched::Done(Ok(PromptDone {
                    stop_reason: "cancelled".into(),
                    usage: None,
                }));
                end_as(raw, cancelled, activity, collector);
                return ControlFlow::Break(());
            }
            CheckHeld::Ended(watched) => {
                end_as(raw, watched, activity, collector);
                return ControlFlow::Break(());
            }
            // The real seal: as at any seal, a message that is pending goes out and only a seal closes admission.
            CheckHeld::Done => {
                seal(
                    client,
                    collector,
                    activity,
                    plan,
                    inner,
                    raw,
                    stop,
                    Question::Seal,
                )
                .await
            }
        };
    }
    ControlFlow::Continue(vote)
}
