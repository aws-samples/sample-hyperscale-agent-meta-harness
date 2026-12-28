//! One stage under the watchdogs, and how it ended: what the watched engine did, read as the end of a prompt.

use super::{
    Fail, Inner, PromptPlan, Respawn, Stage, TreeProbe, exchange, run_stage, write_cancel,
};
use crate::acp::{AcpClient, AcpError, Activity, HeldFor, WatchLimits, Watched, watch};
use crate::direct::classify::{PromptDone, RawEnd, user_cancel_first};
use crate::direct::collector::DirectCollector;
use crate::events::EventRecorder;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::Instant;

/// The end of a stage as the stage loop judges it.
pub(super) struct StageEnd {
    pub(super) raw: RawEnd,
    /// The user's cancel was up before the stage ended.
    pub(super) cancel_first: bool,
    /// The stage was a fresh session that did not start.
    pub(super) fresh_failed: bool,
}

/// Runs one stage under the run's watchdogs; `None` is the first one, setup and the plan's prompt.
#[allow(clippy::too_many_arguments)]
pub(super) async fn watch_stage<R, W, S>(
    stage: &Option<Stage>,
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Arc<Activity>,
    plan: &PromptPlan,
    tree: &dyn TreeProbe,
    inner: &mut Inner,
    host: &mut S,
    rec: Option<&EventRecorder>,
    deadline: Instant,
) -> StageEnd
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
    S: Respawn<R = R, W = W>,
{
    let limits = WatchLimits::new(
        deadline.saturating_duration_since(Instant::now()),
        plan.silence,
    );
    let begun = collector.prompts_begun();
    // A stage is the engine at work, for the log line of a read cancel alone.
    let holding = activity.holding(HeldFor::Engine);
    let run = async {
        let inner = &mut *inner;
        match stage {
            None => exchange(client, collector, activity, plan, tree, inner, host).await,
            Some(stage) => {
                run_stage(
                    client, collector, activity, plan, tree, inner, host, rec, stage,
                )
                .await
            }
        }
    };
    let watched = watch(run, limits, activity).await;
    drop(holding);
    stage_end(watched, begun, client, collector, activity, plan, inner).await
}

/// Reads the end of a stage and writes the cancel when a limit of the harness ended it. `begun`: the prompts begun before the stage.
async fn stage_end<R, W>(
    watched: Watched<Result<PromptDone, Box<Fail>>>,
    begun: u32,
    client: &mut AcpClient<R, W>,
    collector: &DirectCollector,
    activity: &Activity,
    plan: &PromptPlan,
    inner: &mut Inner,
) -> StageEnd
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    // Read before anything is written to the engine: a write restarts the silence clock.
    inner.max_silent_gap_s = inner.max_silent_gap_s.max(activity.max_silent_gap_s());
    let cancel_sent = activity.cancel_sent();
    // Issue 1512: whether the user's cancel was up when the stage ended, read before the driver writes and waits below.
    let cancel_up_at_end = plan.cancel_up();
    let message = collector.final_message();
    let (watched, setup_error, fresh_failed) = match watched {
        Watched::Done(Ok(done)) => (Watched::Done(Ok(done)), None, false),
        Watched::Done(Err(f)) => {
            let setup_error = f.setup.then(|| format!("{}: {}", f.stage, f.err));
            (Watched::Done(Err(f.err)), setup_error, f.fresh_start)
        }
        Watched::TimedOut => (Watched::TimedOut, None, false),
        // The tool-idle limit ended the stage: the cancel is written below, and the engine counts as unresponsive, so the
        // ladder starts it again like an engine that died.
        Watched::Stalled { silent } => match activity.take_tool_stuck() {
            Some(silent_s) => (
                Watched::Done(Err(AcpError::ToolStuck { silent_s })),
                None,
                false,
            ),
            None => (Watched::Stalled { silent }, None, false),
        },
    };
    let limit = matches!(
        watched,
        Watched::TimedOut
            | Watched::Stalled { .. }
            | Watched::Done(Err(AcpError::ToolStuck { .. }))
    );
    if limit {
        write_cancel(client, inner.session_id.as_deref()).await;
    }
    // Issue 1512: a stage that ended by itself does not wait for another try; a hand-over says so later (`end_handed_over`).
    if !matches!(watched, Watched::TimedOut) {
        inner.failover.stage.waiting = None;
    }
    let mut raw = RawEnd {
        watched,
        cancel_sent,
        message,
        setup_error,
    };
    // Issue 1512: the user's cancel was up when the prompt ended. The client recorded that with the engine's answer; an end that is a limit
    // of the harness was read as it came. An `end_turn` is judged by the stage loop, after the driver looked whether the engine works on by itself.
    // A stage that sent no prompt has no end the client could record either: the setup failed, a fresh session could not start, or the engine
    // refused the model the person chose.
    let cancel_first = if limit || collector.prompts_begun() == begun {
        cancel_up_at_end
    } else {
        activity.cancel_came_first()
    };
    if cancel_first && !matches!(&raw.watched, Watched::Done(Ok(d)) if d.stop_reason == "end_turn")
    {
        user_cancel_first(&mut raw);
    }
    StageEnd {
        raw,
        cancel_first,
        fresh_failed,
    }
}
