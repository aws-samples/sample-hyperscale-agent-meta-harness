//! Run control behind `ham cancel` / `ham stop`.
//!
//! Cancel keeps the work, and it sticks. Without `?discard=true`, a cancel of a run that is
//! `active` and has an Agent item is recorded on the Run item ([`Store::record_cancel`]: `cancelRequestedAt` and one harness event of
//! kind `cancel-recorded`, in one write). That record is the one durable fact of the cancel: run-session starts no further session
//! while it is set and delivers what exists, and worker-api hands the run's session a Cancel on every events answer. The route also
//! queues one `Cancel` control for each live agent, the fast notice of a session that answers: agentd ends the prompt within 10 s,
//! runs its end sequence, and the run machine delivers what exists with the label `Cline stopped: you stopped the run`. The run's
//! status does not change, and the answer carries what was recorded ([`CancelRecorded`]): the time of the first cancel, the session,
//! and when a session that stays silent is called lost at the latest. A cancel that keeps the work never clears a run that has an
//! Agent item, whatever the agent's status: a run delivers after its session was stopped, and a cancel then must not throw the
//! delivery away.
//!
//! `?discard=true` (exactly the word `true`; `ham cancel --discard`), a run that has no Agent item (no session ever ran, so nothing
//! was saved) and a run that is `blocked`, `usage_limited` or `budget_limited` take the clear path: the Run item and the root Goal
//! move to `cleared` at their next versions, the harness `goal.status` is published in the same write ([`Store::update_run`]) and the
//! `run` execution is stopped. A concurrent writer makes the change a 409. A repeat cancel of a cleared run re-sends the stop, so a
//! retry after a failure finishes the job. No path removes a copy the run saved: `ham pull <runId> --snapshot` downloads the newest
//! one before, during and after.

use crate::body::parse_body;
use crate::handler::{
    Blobs, Caller, CancelWrite, Deps, Execution, Reply, Store, StoreError, V1Request, error, json,
    not_found, owned, unavailable, with_write_line,
};
use crate::ids::{new_ulid, now_rfc3339, rfc3339};
use crate::input;
use harness_protocol::api::internal::PendingControl;
use harness_protocol::api::v1::{CancelRecorded, InputAccepted, InputAnswer, RunControlResponse};
use harness_protocol::common::{Engine, parse_utc_unix};
use harness_protocol::direct::{DIRECT_AGENT_ID, SESSION_LOST_AFTER_S};
use harness_protocol::direct_input::{
    AnswerState, CANCEL_RECORDED_KIND, Follows, InstructOrigin, SessionWord,
};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::orchestration::GoalStatusPayload;
use harness_protocol::store::{AgentItem, AgentStatus, ControlItem, RunItem};

fn word(s: GoalStatus) -> String {
    serde_json::to_value(s)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// The status a cancel moves `from` to, `Ok(None)` when the run is cleared already, or the refusal.
fn transition(run_id: &str, from: GoalStatus) -> Result<Option<GoalStatus>, Reply> {
    match from {
        GoalStatus::Complete | GoalStatus::Paused | GoalStatus::Stalled => Err(error(
            409,
            "run-finished",
            &format!("run {run_id} is {}; it cannot change", word(from)),
        )),
        GoalStatus::Cleared => Ok(None),
        _ => Ok(Some(GoalStatus::Cleared)),
    }
}

/// The run of the caller (any run for a controller of the stage, issue 1396), or the reply that ends the request.
async fn run_of<S: Store>(store: &S, run_id: &str, caller: Caller<'_>) -> Result<RunItem, Reply> {
    match owned(store, run_id, caller).await {
        Ok(Some(run)) => Ok(run),
        Ok(None) => Err(not_found(&format!("no run {run_id} for this caller"))),
        Err(e) => Err(unavailable(&e, "retry")),
    }
}

fn status_event(run: &RunItem) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: new_ulid(),
        run_id: run.run_id.clone(),
        task_id: None,
        agent_id: None,
        seq: 0,
        ts: now_rfc3339(),
        event_type: EventType::GoalStatus,
        authority: Authority::Harness,
        payload: Payload::Inline {
            value: serde_json::to_value(GoalStatusPayload {
                status: run.status,
                phase: Some(run.phase),
            })
            .unwrap_or_default(),
        },
    }
}

/// The generation the Agent item is at is fenced: the service has taken that session off the run (its worker gave notice that it
/// is being ended, or the service is stopping it to read its storage back). worker-api refuses its calls and hands it no control.
pub(crate) fn fenced(a: &AgentItem) -> bool {
    a.fenced_generation.is_some() && a.fenced_generation == a.session_generation
}

/// A session the service has not ended and has not fenced: one that can still answer, and that a Cancel is queued for.
fn live(a: &AgentItem) -> bool {
    !matches!(a.status, AgentStatus::Stopped | AgentStatus::Failed) && !fenced(a)
}

/// What the service knows about the run's session when a keep-the-work cancel arrives, as the answer and the event carry it.
/// `at` is the time of this cancel. A run that is delivering has no session that could be called lost; else a session the service has
/// neither ended nor fenced is asked to stop, and `lostAfter` is the latest time at which the service calls it lost when it stays silent: the later
/// of its last heartbeat and its start, plus [`SESSION_LOST_AFTER_S`] seconds.
pub fn cancel_recorded(run: &RunItem, agents: &[AgentItem], at: &str) -> CancelRecorded {
    let direct = agents.iter().find(|a| a.agent_id == DIRECT_AGENT_ID);
    let delivering = run.phase == GoalPhase::Delivering;
    let session_live = !delivering && direct.map_or_else(|| agents.iter().any(live), live);
    let last_heartbeat_at = direct.and_then(|a| a.heartbeat_at.clone());
    let lost_after = direct.filter(|_| session_live).and_then(|a| {
        let heard = a.heartbeat_at.as_deref().and_then(parse_utc_unix);
        let began = a.generation_started_at.as_deref().and_then(parse_utc_unix);
        let from = heard.into_iter().chain(began).max()?;
        let lost = from.checked_add(i64::try_from(SESSION_LOST_AFTER_S).ok()?)?;
        u64::try_from(lost).ok().map(rfc3339)
    });
    CancelRecorded {
        acting_principal_arn: None,
        requested_at: at.to_string(),
        session: direct.and_then(|a| a.session_generation),
        session_live,
        delivering,
        last_heartbeat_at,
        lost_after,
    }
}

/// The harness event that says the cancel is recorded (`run.waiting`, kind `cancel-recorded`): what `ham watch` prints. It is
/// written in the same write as the Run item's `cancelRequestedAt`, so the two are one fact.
fn cancel_event(run_id: &str, recorded: &CancelRecorded) -> Envelope {
    let mut value = serde_json::to_value(recorded).unwrap_or_default();
    if let Some(members) = value.as_object_mut() {
        members.insert("kind".into(), CANCEL_RECORDED_KIND.into());
    }
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: new_ulid(),
        run_id: run_id.to_string(),
        task_id: None,
        agent_id: None,
        seq: 0,
        ts: recorded.requested_at.clone(),
        event_type: EventType::RunWaiting,
        authority: Authority::Harness,
        payload: Payload::Inline { value },
    }
}

/// What [`record_keep_cancel`] did.
enum Recording {
    /// The route's answer.
    Done(Reply),
    /// The run is no longer `active`: the route goes on from its fresh status, as it does for a run that never was.
    NotActive,
}

/// Records a keep-the-work cancel of an `active` run that has an Agent item, closes the run to messages, queues the Cancel for
/// each live agent and answers what was recorded. A repeated cancel keeps the first time and adds no event. A write that met another
/// writer of the Run item is tried once more, then the caller is asked to retry: nothing is recorded by a failed try. A failure to
/// queue the control is one log line and the answer stands: the cancel did not fail, and the session hears of it on its next events
/// answer.
async fn record_keep_cancel<S: Store, B: Blobs, E: Execution>(
    run: &RunItem,
    agents: &[AgentItem],
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Recording {
    let run_id = run.run_id.as_str();
    let now = now_rfc3339();
    let mut recorded = cancel_recorded(run, agents, &now);
    // Issue 1396: a controller's cancel of another owner's run names the acting role, in the answer and in the event.
    recorded.acting_principal_arn = deps.caller(caller).acting_on(&run.owner_principal_arn);
    let event = cancel_event(run_id, &recorded);
    let mut write = deps.store.record_cancel(run_id, &now, &event).await;
    if write == Ok(CancelWrite::Busy) {
        write = deps.store.record_cancel(run_id, &now, &event).await;
    }
    match write {
        Ok(CancelWrite::Recorded) => {}
        Ok(CancelWrite::Already(at)) => {
            // The cancel that stands is the first one: its time, and none of this caller's role (issue 1396). Its own record, the
            // `cancel-recorded` event, keeps the role of the controller that made it.
            recorded.requested_at = at;
            recorded.acting_principal_arn = None;
        }
        Ok(CancelWrite::NotActive) => return Recording::NotActive,
        Ok(CancelWrite::Busy) => {
            return Recording::Done(unavailable(
                &StoreError::Unavailable(format!(
                    "run {run_id} changed while the cancel was being recorded"
                )),
                "retry",
            ));
        }
        Err(e) => return Recording::Done(unavailable(&e, "retry")),
    }
    // The run is closed to messages BEFORE the Cancel is queued: with the order reversed agentd could claim a message between the
    // two writes and send it to Cline after the user stopped the run.
    let mut logs = close_messages(deps, run_id).await;
    // Issue 1420: a run that waits a pause before a new session ends the pause now, after the flag is recorded.
    logs.extend(end_pause(deps, run_id).await);
    if agents.iter().any(live) {
        let cause = format!("cancelled by {caller}; the work is kept");
        if let Err(e) = stop_run_work(&deps.store, &deps.execution, run_id, &cause, false).await {
            logs.push(format!(
                "cancel of run {run_id}: the Cancel control was not queued ({e}); the cancel is recorded and the session is told on its next events answer"
            ));
        }
    }
    let (resp, _) = json(
        200,
        &RunControlResponse {
            run_id: run_id.to_string(),
            status: run.status,
            cancel: Some(recorded),
        },
    );
    Recording::Done((resp, logs))
}

/// Issue 1420: the error that ends a run's pause after its cancel, the name the run machine's `PauseCheck` catches into the next start
/// (which reads the cancel flag and starts nothing). run-session's writer of the pause raises the same error for a cancelled run.
pub const PAUSE_CANCELLED: &str = "RunSessionCancelled";

/// Issue 1420: how many times a cancel tries to end the pause of its run before it leaves the pause to run out.
const END_PAUSE_TRIES: usize = 3;

/// Issue 1420 (the callback pause): after the cancel flag is recorded, the Run item is read again (a consistent
/// read) and the wait of the pause it holds is ended with [`PAUSE_CANCELLED`]. A pause stored before the flag is in that read; run-session
/// stores none after it (its write holds only while no cancel is recorded). A wait that has ended already is done; a failure is tried
/// again, at most [`END_PAUSE_TRIES`] times, and then it is one log line: the pause runs out, and the next start reads the flag. The
/// lines never name the token.
async fn end_pause<S: Store, B: Blobs, E: Execution>(
    deps: &Deps<S, B, E>,
    run_id: &str,
) -> Vec<String> {
    let token = match deps.store.get_run(run_id).await {
        Ok(Some(run)) => match run.pause_wait {
            Some(p) if run.status == GoalStatus::Active => p.task_token,
            _ => return Vec::new(),
        },
        Ok(None) => return Vec::new(),
        Err(e) => {
            return vec![format!(
                "the pause of run {run_id} was not read after the cancel ({e}); it ends at its time"
            )];
        }
    };
    let cause = format!("run {run_id} was cancelled; the pause before its next session ends now");
    let mut last = None;
    for _ in 0..END_PAUSE_TRIES {
        match deps
            .execution
            .end_pause(&token, PAUSE_CANCELLED, &cause)
            .await
        {
            Ok(_) => return Vec::new(),
            Err(e) => last = Some(e),
        }
    }
    vec![format!(
        "the pause of run {run_id} was not ended after the cancel ({}); it ends at its time and the next start refuses the run",
        last.map(|e| e.to_string()).unwrap_or_default()
    )]
}

/// What [`stop_run_work`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StopReport {
    /// Cancel controls queued, one per agent not stopped or failed.
    pub controls: usize,
}

/// Stops a run's work, in cancel's order: a `Cancel` control for every live agent, then the `run` execution when
/// `stop_root`. The first failure ends it; every step is safe to repeat.
pub async fn stop_run_work<S: Store, E: Execution>(
    store: &S,
    execution: &E,
    run_id: &str,
    cause: &str,
    stop_root: bool,
) -> Result<StopReport, StoreError> {
    let mut report = StopReport::default();
    for a in store.list_agents(run_id).await?.iter().filter(|a| live(a)) {
        store
            .put_control(&ControlItem {
                run_id: run_id.to_string(),
                agent_id: a.agent_id.clone(),
                control_id: new_ulid(),
                control: PendingControl::Cancel,
                created_at: now_rfc3339(),
                delivered_at: None,
            })
            .await?;
        report.controls += 1;
    }
    if stop_root {
        execution.stop(run_id, cause).await?;
    }
    Ok(report)
}

/// `POST /v1/runs/{runId}/cancel`; `discard` is the `?discard=true` query. Row R43: `knows_schedules` is the query word
/// `planned::SCHEDULE_QUERY` (`schedule=1`) of a client that knows schedules. A run that carries a schedule is a run of a series, and its
/// cancel ends the series (the waiting run is the series' only held run, and a run that started holds no next run any more); a client
/// without the word cannot say that to its user, so such a cancel is answered 409 `schedule-needs-update` and nothing changes.
pub(crate) async fn cancel<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    caller: &str,
    discard: bool,
    knows_schedules: bool,
    deps: &Deps<S, B, E>,
) -> Reply {
    let who = deps.caller(caller);
    let run = match run_of(&deps.store, run_id, who).await {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    // Issue 1396: a controller's cancel of another owner's run is one log line under the acting role.
    let reply = cancel_run(run.clone(), caller, discard, knows_schedules, deps).await;
    with_write_line(reply, who, "POST /v1/runs/{runId}/cancel", &run)
}

/// [`cancel`] once the run is read.
async fn cancel_run<S: Store, B: Blobs, E: Execution>(
    mut run: RunItem,
    caller: &str,
    discard: bool,
    knows_schedules: bool,
    deps: &Deps<S, B, E>,
) -> Reply {
    let run_id = run.run_id.clone();
    let run_id = run_id.as_str();
    if run.schedule.is_some() && !knows_schedules && run.status == GoalStatus::Active {
        return error(
            409,
            harness_protocol::planned::SCHEDULE_NEEDS_UPDATE_CODE,
            harness_protocol::planned::SCHEDULE_NEEDS_UPDATE,
        );
    }
    let mut to = match transition(run_id, run.status) {
        Ok(t) => t,
        Err(reply) => return reply,
    };
    // A cancel that keeps the work is recorded for a run that is `active`. Every other status takes the path below, as before.
    if !discard && run.status == GoalStatus::Active {
        let agents = match deps.store.list_agents(run_id).await {
            Ok(a) => a,
            Err(e) => return unavailable(&e, "retry"),
        };
        // No Agent item at all: `start-session` writes it before the first invoke and nothing deletes it, so no session ever ran and
        // nothing was saved. Such a run has nothing to keep and is cleared below. An Agent item in any state means the cancel is
        // recorded and nothing is cleared: a run delivers after its session was stopped.
        if !agents.is_empty() {
            match record_keep_cancel(&run, &agents, caller, deps).await {
                Recording::Done(reply) => return reply,
                Recording::NotActive => {
                    // The run ended between the read above and the write: go on from the status it has now.
                    run = match run_of(&deps.store, run_id, deps.caller(caller)).await {
                        Ok(r) => r,
                        Err(reply) => return reply,
                    };
                    if run.status == GoalStatus::Active {
                        return unavailable(
                            &StoreError::Unavailable(format!(
                                "run {run_id} changed while the cancel was being recorded"
                            )),
                            "retry",
                        );
                    }
                    to = match transition(run_id, run.status) {
                        Ok(t) => t,
                        Err(reply) => return reply,
                    };
                }
            }
        }
    }
    if let Some(status) = to {
        let goal = match deps.store.get_root_goal(run_id).await {
            Ok(g) => g.map(|mut g| {
                g.status = status;
                g.version += 1;
                g
            }),
            Err(e) => return unavailable(&e, "retry"),
        };
        run.status = status;
        run.version += 1;
        let event = status_event(&run);
        match deps
            .store
            .update_run(&run, goal.as_ref(), Some(&event))
            .await
        {
            Ok(()) => {}
            Err(StoreError::Conflict) => {
                return error(
                    409,
                    "conflict",
                    &format!("run {run_id} changed while it was being updated; retry"),
                );
            }
            Err(e) => return unavailable(&e, "retry"),
        }
    }
    const RETRY: &str = "the run is cleared; retry ham cancel to stop it";
    let cause = format!("cancelled by {caller}");
    let mut logs = close_messages(deps, run_id).await;
    if let Err(e) = stop_run_work(&deps.store, &deps.execution, run_id, &cause, true).await {
        return unavailable(&e, RETRY);
    }
    // Issue 1145: a held run's hold is stopped too, so nothing waits for a run that was cancelled. Best effort: the hold's next look
    // finds the run cleared and ends.
    if run.start_when.is_some()
        && let Err(e) = deps.execution.stop_hold(run_id, &cause).await
    {
        logs.push(format!(
            "run {run_id}: its hold was not stopped ({e}); the hold ends at its next look"
        ));
    }
    let (resp, _) = json(
        200,
        &RunControlResponse {
            cancel: None,
            run_id: run_id.to_string(),
            status: run.status,
        },
    );
    (resp, logs)
}

/// A cancel wins over a message: the run takes no more messages and the open ones end `rejected` (`run-cancelled`). It runs
/// before the Cancel is queued. Best effort: a failure here is a diagnostic only and never stops the cancel, because worker-api's claim
/// refuses while a Cancel waits and finalize closes what is left.
async fn close_messages<S: Store, B: Blobs, E: Execution>(
    deps: &Deps<S, B, E>,
    run_id: &str,
) -> Vec<String> {
    match deps
        .store
        .message_close(run_id, message_ledger::CloseReason::Cancel)
        .await
    {
        Ok(_) => Vec::new(),
        Err(e) => vec![format!(
            "messages of run {run_id} not closed by the cancel: {e}"
        )],
    }
}

fn accepted(run_id: &str, a: &InputAnswer, state: &str, status: u16) -> Reply {
    json(
        status,
        &InputAccepted {
            run_id: run_id.to_string(),
            request_id: a.request_id.clone(),
            state: state.to_string(),
        },
    )
}

/// [`input::story_of`] the stored answer. A failed read is no knowledge: the question has its answer, and that is all the refusal says then.
async fn story<S: Store, B: Blobs, E: Execution>(
    existing: &ControlItem,
    asked: &Envelope,
    run_id: &str,
    deps: &Deps<S, B, E>,
) -> Option<(AnswerState, Option<String>)> {
    let (shard, after) = (input::direct_shard(), Some(existing.control_id.as_str()));
    let mut events = deps
        .store
        .events(run_id, shard, after, input::ACK_SCAN_EVENTS)
        .await
        .ok()?;
    // The service's word that the session was lost is on its own shard.
    events.extend(input::harness_tail(&deps.store, run_id).await.ok()?);
    input::story_of(asked, existing, &events)
}

/// What a repeat of an answer earns once a control for the request exists: another answer is a 409 that names the winner and, while no session
/// has taken it, says that it waits (issue 1375); the same answer is `already-queued`, and the same answer agentd took at least [`input::REARM_AFTER_S`] ago without acknowledging
/// it is queued again (`re-queued`).
async fn resolve<S: Store, B: Blobs, E: Execution>(
    existing: ControlItem,
    asked: &Envelope,
    answer: &InputAnswer,
    run_id: &str,
    now: i64,
    deps: &Deps<S, B, E>,
) -> Reply {
    if !input::same_answer(&existing.control, answer) {
        let won = input::stored_action(&existing.control)
            .map_or_else(|| "another answer".to_string(), input::word);
        let story = story(&existing, asked, run_id, deps).await;
        if let Some((_, Some(words))) = story {
            return error(
                409,
                "already-answered",
                &format!(
                    "this question was {words}; a question takes one answer, so this one was not sent"
                ),
            );
        }
        let waits = story.is_some_and(|(state, _)| state == AnswerState::Waiting);
        return error(
            409,
            "already-answered",
            &if waits {
                format!(
                    "this question has an answer ({won}), {}; a question takes one answer, so this one was not sent",
                    ham_core::input::WAITING_FOR_SESSION
                )
            } else {
                format!("this question was already answered with {won}")
            },
        );
    }
    let queued = || accepted(run_id, answer, "already-queued", 200);
    let Some(delivered) = existing.delivered_at.as_deref() else {
        return queued();
    };
    let age = parse_utc_unix(delivered).map_or(0, |t| now - t);
    if age < input::REARM_AFTER_S {
        return queued();
    }
    let events = match deps
        .store
        .events(
            run_id,
            input::direct_shard(),
            Some(&answer.request_id),
            input::ACK_SCAN_EVENTS,
        )
        .await
    {
        Ok(e) => e,
        Err(e) => return unavailable(&e, "retry"),
    };
    if input::acknowledged(&events, &answer.request_id) {
        return queued();
    }
    match deps
        .store
        .rearm_control(run_id, DIRECT_AGENT_ID, &answer.request_id)
        .await
    {
        Ok(true) => accepted(run_id, answer, "re-queued", 202),
        Ok(false) => queued(),
        Err(e) => unavailable(&e, "retry"),
    }
}

/// `POST /v1/runs/{runId}/input` (`answerInput`): the user's answer to the question a stuck Cline raised. One `Instruct` control is queued for the direct agent; its id is the request id, so a question
/// takes one answer and the same answer again is harmless. An answer no session can take is refused, unless it repeats the one a session took ([`repeats_a_taken_one`]). A control that already exists for
/// the request decides before the clock does, so a resend after the window still reads as what it is. An accepted answer is one write of the control and the service's word that it accepted it
/// ([`Store::put_answer`]).
pub(crate) async fn answer_input<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    run_id: &str,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let answer: InputAnswer = match parse_body("InputAnswer", &req.body) {
        Ok(a) => a,
        Err(reply) => return reply,
    };
    // The order of the checks is the documented one: the body and the catalog come before the run is read. A refusal of the body names the engine of the
    // run when the caller's run can be read (one more read, only on a refusal) and the default engine otherwise.
    if input::validate(&answer, Engine::DEFAULT.display_name()).is_err() {
        let name = match run_of(&deps.store, run_id, deps.caller(caller)).await {
            Ok(r) => crate::handler::engine_name_of(&r),
            Err(_) => Engine::DEFAULT.display_name().to_string(),
        };
        if let Err(reply) = input::validate(&answer, &name) {
            return reply;
        }
    }
    if let Some(model) = &answer.model
        && let Err(reply) = input::check_model(model)
    {
        return reply;
    }
    let who = deps.caller(caller);
    let run = match run_of(&deps.store, run_id, who).await {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    // Issue 1396: a controller's answer on another owner's run is one log line under the acting role.
    let reply = answer_run(&answer, &run, deps).await;
    with_write_line(reply, who, "POST /v1/runs/{runId}/input", &run)
}

/// [`answer_input`] once the answer is checked and the run is read.
async fn answer_run<S: Store, B: Blobs, E: Execution>(
    answer: &InputAnswer,
    run: &RunItem,
    deps: &Deps<S, B, E>,
) -> Reply {
    match queue_answer(answer, run, deps).await {
        Ok(reply) => reply,
        // Issue 1375: the same answer again, after a session took it, is that one answer, whatever became of the run since.
        Err(refusal) => match repeats_a_taken_one(answer, &run.run_id, deps).await {
            Ok(true) => accepted(&run.run_id, answer, "already-queued", 200),
            Ok(false) => refusal,
            Err(e) => unavailable(&e, "retry"),
        },
    }
}

/// Whether `answer` is the stored answer to its question and a session took it. A read that fails is an error only while the other one leaves
/// that open: no word that a session took an answer decides it, whatever is stored.
async fn repeats_a_taken_one<S: Store, B: Blobs, E: Execution>(
    answer: &InputAnswer,
    run_id: &str,
    deps: &Deps<S, B, E>,
) -> Result<bool, StoreError> {
    let id = answer.request_id.as_str();
    let stored = deps.store.get_control(run_id, DIRECT_AGENT_ID, id).await;
    if let Ok(c) = &stored
        && !c
            .as_ref()
            .is_some_and(|c| input::same_answer(&c.control, answer))
    {
        return Ok(false);
    }
    let shard = input::direct_shard();
    let events = deps
        .store
        .events(run_id, shard, Some(id), input::ACK_SCAN_EVENTS)
        .await?;
    if !input::took(&events, id) {
        return Ok(false);
    }
    stored.map(|_| true)
}

/// The refusal of an answer to a question that is closed, in the words every reader shows (issue 1375).
fn question_closed(words: &str) -> Reply {
    error(
        410,
        "request-expired",
        &format!("this question was {words}; this answer was not sent"),
    )
}

/// Issue 1375: whether an earlier session than the one the Agent item is bound to asked the question. Its time says so, unless the bound session
/// wrote its start before the question: the worker's clock can be behind the service's.
async fn asked_earlier<S: Store, B: Blobs, E: Execution>(
    asked: &Envelope,
    agent: &AgentItem,
    deps: &Deps<S, B, E>,
) -> Result<bool, StoreError> {
    if !input::before_session(asked, agent) {
        return Ok(false);
    }
    let (shard, limit) = (input::direct_shard(), input::START_SCAN_EVENTS);
    let id = Some(asked.event_id.as_str());
    let before = deps.store.events_before(&asked.run_id, shard, id, limit);
    Ok(!input::started_in(&before.await?, agent))
}

/// Issue 1375: the words of the question `asked` when it is closed ([`input::closed_question`]), and the answer it has when that one decides the
/// reply ([`resolve`]): another answer, or this one after the session that works closed the question. The question of an earlier session
/// (`older`, [`asked_earlier`]) is closed also when a read fails here: this route queues no answer for a session that did not ask.
async fn closed<S: Store, B: Blobs, E: Execution>(
    asked: &Envelope,
    agent: &AgentItem,
    older: bool,
    answer: &InputAnswer,
    harness: &[Envelope],
    deps: &Deps<S, B, E>,
) -> Result<Option<(Option<Box<ControlItem>>, String)>, StoreError> {
    let (run_id, id) = (asked.run_id.as_str(), asked.event_id.as_str());
    let shard = input::direct_shard();
    let events = match deps
        .store
        .events(run_id, shard, Some(id), input::ACK_SCAN_EVENTS)
        .await
    {
        Ok(e) => e,
        Err(_) if older => vec![],
        Err(e) => return Err(e),
    };
    if input::closed_question(asked, agent, older, &events, harness, None).is_none() {
        return Ok(None);
    }
    let stored = deps.store.get_control(run_id, DIRECT_AGENT_ID, id).await;
    // The refusal stands without the stored answer.
    let stored = stored.ok().flatten();
    let closed = input::closed_question(asked, agent, older, &events, harness, stored.as_ref());
    Ok(closed.map(|c| {
        let decides = |s: &ControlItem| {
            !input::same_answer(&s.control, answer)
                || (!c.earlier && input::acknowledged(&events, id))
        };
        (stored.filter(decides).map(Box::new), c.words)
    }))
}

/// The reply to an answer, or the refusal of one that no session of the run can take (issue 1375).
async fn queue_answer<S: Store, B: Blobs, E: Execution>(
    answer: &InputAnswer,
    run: &RunItem,
    deps: &Deps<S, B, E>,
) -> Result<Reply, Reply> {
    let run_id = run.run_id.as_str();
    // The model of a `try_model` answer must be one of the run's own engine.
    if let Some(model) = &answer.model
        && let Err(reply) = input::check_model_for(Engine::or_default(run.engine), model)
    {
        return Ok(reply);
    }
    // Issue 1375: every status but `active` is a run that has ended: no session of it can take an answer.
    if run.status != GoalStatus::Active {
        return Err(error(
            409,
            "run-finished",
            &format!(
                "run {run_id} is {}; it is not waiting for you, and no session can take an answer. {}",
                word(run.status),
                ham_core::input::way_on_ended(run_id, run.status)
            ),
        ));
    }
    let engine = crate::handler::engine_name_of(run);
    let gone = |why: &str| Err(error(409, "no-live-session", why));
    if run.phase == GoalPhase::Delivering {
        return gone(&format!(
            "run {run_id} is delivering what it has, so it has no live {engine} session to answer. When it has ended, ham continue {run_id} '<text>' goes on from what it delivered"
        ));
    }
    let agents = match deps.store.list_agents(run_id).await {
        Ok(a) => a,
        Err(e) => return Ok(unavailable(&e, "retry")),
    };
    // No Agent item: no session of the run ever started, so none asked.
    let Some(agent) = agents.iter().find(|a| a.agent_id == DIRECT_AGENT_ID) else {
        return gone(&format!("the run has no live {engine} session to answer"));
    };
    // Issue 1375: a failed read is no knowledge: the answer is accepted and the state of the question tells the rest.
    let (harness, mut logs) = match input::harness_tail(&deps.store, run_id).await {
        Ok(e) => (e, vec![]),
        Err(e) => (
            vec![],
            vec![format!(
                "answer of run {run_id}: session words not read: {e}"
            )],
        ),
    };
    let now = input::unix_now();
    let word = SessionWord::of(&harness);
    let follows = input::what_follows(run, agent, &word, now);
    let no_taker = input::no_taker(run, follows, &word);
    if !live(agent) {
        let cancelled = run.cancel_requested_at.is_some();
        return gone(&if let Some(why) = no_taker {
            why
        } else if fenced(agent) {
            // The service took this session off the run; what follows it is not decided yet.
            format!(
                "the {engine} session that asked is being ended, so it cannot take an answer. If the run goes on, its new session asks again when it needs yours; ham watch {run_id} shows it"
            )
        } else if follows == Some(Follows::Session) {
            format!(
                "the {engine} session that asked has ended, so it cannot take an answer. The run goes on, and its new session asks again when it needs yours; ham watch {run_id} shows it"
            )
        } else if cancelled {
            ham_core::input::no_session_planned(run_id, cancelled, false)
        } else {
            // Nothing the service stores says that this run ends or that a session of it starts.
            format!(
                "the run has no live {engine} session to answer, and the service has not said what follows; ham watch {run_id} shows it. Only when the run does not end by itself, ham cancel {run_id} ends it with its saved copy, then ham continue {run_id} '<text>' goes on from it"
            )
        });
    }
    let event = match deps
        .store
        .get_event(run_id, input::direct_shard(), &answer.request_id)
        .await
    {
        Ok(e) => e,
        // What was read before decides the refusal: the question changes nothing about it.
        Err(_) if let Some(why) = &no_taker => return gone(why),
        Err(e) => return Ok(unavailable(&e, "retry")),
    };
    let question = match input::admit(run_id, event.as_ref()) {
        Ok(q) => q,
        Err(reply) => return Ok(reply),
    };
    let Some(asked) = event else {
        return Ok(unavailable(
            &StoreError::Unavailable("the question was read and is gone".into()),
            "retry",
        ));
    };
    // Before the window: a stored answer that no session can take any more is not queued, whenever it is sent again.
    if let Some(why) = no_taker {
        return gone(&why);
    }
    // Issue 1375: a later session works and does not know this question, or the worker closed it. Which session asked must be known before
    // anything is stored; any other failed read is no knowledge.
    let older = match asked_earlier(&asked, agent, deps).await {
        Ok(older) => older,
        Err(e) => return Err(unavailable(&e, "retry")),
    };
    match closed(&asked, agent, older, answer, &harness, deps).await {
        Ok(None) => {}
        Ok(Some((None, words))) => return Err(question_closed(&words)),
        Ok(Some((Some(existing), _))) => {
            return Ok(resolve(*existing, &asked, answer, run_id, now, deps).await);
        }
        Err(e) => logs.push(format!(
            "answer of run {run_id}: whether its question is closed was not read: {e}"
        )),
    }
    if input::expired(&question, now) {
        return Ok(
            match deps
                .store
                .get_control(run_id, DIRECT_AGENT_ID, &answer.request_id)
                .await
            {
                Ok(Some(existing)) => resolve(existing, &asked, answer, run_id, now, deps).await,
                Ok(None) => error(
                    410,
                    "request-expired",
                    &format!(
                        "the answer window closed at {}",
                        question.expires_at.as_deref().unwrap_or("an earlier time")
                    ),
                ),
                Err(e) => unavailable(&e, "retry"),
            },
        );
    }
    let control = ControlItem {
        run_id: run_id.to_string(),
        agent_id: DIRECT_AGENT_ID.to_string(),
        control_id: answer.request_id.clone(),
        control: PendingControl::Instruct {
            request_id: answer.request_id.clone(),
            action: answer.action,
            text: answer.text.clone(),
            model: answer.model.clone(),
            origin: InstructOrigin::User,
        },
        created_at: now_rfc3339(),
        delivered_at: None,
    };
    let (resp, more) = match deps
        .store
        .put_answer(&control, &input::accepted_event(&control))
        .await
    {
        Ok(()) => accepted(run_id, answer, "queued", 202),
        Err(StoreError::Conflict) => match deps
            .store
            .get_control(run_id, DIRECT_AGENT_ID, &answer.request_id)
            .await
        {
            Ok(Some(existing)) => resolve(existing, &asked, answer, run_id, now, deps).await,
            Ok(None) => unavailable(
                &StoreError::Unavailable("the control conflicted but reads as absent".into()),
                "retry",
            ),
            Err(e) => unavailable(&e, "retry"),
        },
        Err(e) => unavailable(&e, "retry"),
    };
    logs.extend(more);
    Ok((resp, logs))
}
