//! Messages to a running Cline: `POST /v1/runs/{runId}/messages`, `GET /v1/runs/{runId}/messages`,
//! `GET /v1/runs/{runId}/messages/{messageId}` and `POST /v1/runs/{runId}/messages/{messageId}/withdraw`. Owner only, like every run route
//! (another caller's run is a 404, and so is another caller's message id).
//!
//! The rules that move a message are the `message-ledger` crate's; this module is the HTTP side: the body checks, the checks of the run
//! (it exists for the caller, it is not finished, its Agent registered `message.next`, no question waits for the answer), the mapping of a
//! refusal to its status and code, and the order of those checks. The order matters in one place: an id the ledger has seen is answered
//! from the ledger BEFORE the run's state is looked at, so the retry of a message that was accepted just before the run finished returns
//! the stored message, not 409 `run-finished`. An active run whose first session has not started (issue 1257: no Agent item yet, a run
//! the stage holds with `startWhen` or one whose session is starting) takes a `next` message for its first prompt and refuses a `now`
//! message.

use crate::body::parse_body;
use crate::handler::{
    Blobs, Deps, Execution, Reply, Store, V1Request, error, json, not_found, owned, unavailable,
};
use crate::ids::now_rfc3339;
use crate::input;
use harness_protocol::api::internal::PendingControl;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::common::is_ulid;
use harness_protocol::direct::DIRECT_AGENT_ID;
use harness_protocol::goal::GoalStatus;
use harness_protocol::messages::{
    MESSAGE_NEXT_CONTROL, MESSAGE_NOW_CONTROL, MessageMode, MessageResponse, SendMessageRequest,
    SendMessageResponse, SendOutcome, codes, validate_send,
};
use harness_protocol::store::{AgentItem, AgentStatus, ControlItem, RunItem, s3};
use message_ledger::{LedgerError, Refusal};

fn refusal_reply(r: &Refusal, engine: &str) -> Reply {
    error(r.status(), r.code(), &r.message_for(engine))
}

/// A ledger error as the reply: a refusal says what it is, anything else is a 503 and the store's reason goes to the log.
fn ledger_reply(e: &LedgerError, engine: &str) -> Reply {
    match e {
        LedgerError::Refused(r) => refusal_reply(r, engine),
        LedgerError::Unavailable(_) => unavailable(
            &crate::handler::StoreError::Unavailable(e.to_string()),
            "retry; the same message id is safe to send again",
        ),
    }
}

async fn run_of<S: Store>(store: &S, run_id: &str, caller: &str) -> Result<RunItem, Reply> {
    match owned(store, run_id, caller).await {
        Ok(Some(run)) => Ok(run),
        Ok(None) => Err(not_found(&format!("no run {run_id} for this caller"))),
        Err(e) => Err(unavailable(&e, "retry")),
    }
}

fn live(a: &AgentItem) -> bool {
    !matches!(a.status, AgentStatus::Stopped | AgentStatus::Failed)
}

/// `POST /v1/runs/{runId}/messages`.
pub(crate) async fn send<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    run_id: &str,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let body: SendMessageRequest = match parse_body("SendMessageRequest", &req.body) {
        Ok(b) => b,
        Err(reply) => return reply,
    };
    if let Err(e) = validate_send(&body) {
        return error(400, "bad-input", &e.to_string());
    }
    let run = match run_of(&deps.store, run_id, caller).await {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    // The words below name the engine of the run.
    let engine = crate::handler::engine_name_of(&run);
    // Issue 1281: a model the message asks for is held to the run's stored request first: a model the run may not use is refused in one
    // sentence, and nothing is stored (the ledger never sees a refused message, so its retry is refused again).
    if let Some(model) = body.model.as_deref()
        && let Err(reply) = check_model(run_id, &run, model, deps).await
    {
        return reply;
    }
    // A message the ledger has seen is answered from the ledger first: a retry returns the stored message or the idempotency conflict.
    match deps.store.message_get(run_id, &body.message_id).await {
        Ok(Some(_)) => return admit_then_switch(run_id, caller, &body, deps, &engine).await,
        Ok(None) => {}
        Err(e) => return ledger_reply(&e, &engine),
    }
    if run.status.is_delivered() || run.status == GoalStatus::Cleared {
        return error(
            409,
            "run-finished",
            &format!("run {run_id} is finished; start a follow-up run from its delivered result"),
        );
    }
    // Issue 1281: a worker image built before the switch sets the control aside and keeps its model, so a new message
    // that names a model to a run on such an image is refused in one sentence and nothing is stored, as a message to a run that cannot take
    // messages is (`no-message-control`, issue 1247). The image is the one run-session recorded for the run; issue 1391: for a run pinned to
    // `v<N>` without that record, the one the deploy recorded for version N (`pinned_protocol`); none of the two reads as this build. A
    // finished run is refused as finished first, so the sentence's advice (send it again without --model) is never wrong.
    let mut listed = None;
    let mut logs = Vec::new();
    if body.model.is_some() {
        let judged = match deps.store.image_protocol_of(run_id).await {
            Ok(image) => {
                crate::pinned_protocol::switch_protocol(
                    &deps.store,
                    &deps.execution,
                    run_id,
                    &run,
                    image,
                )
                .await
            }
            Err(e) => Err(e),
        };
        match judged {
            Ok(j) if !harness_protocol::model_choice::takes_model_switch(j.image.as_deref()) => {
                let (reply, _) = error(
                    409,
                    harness_protocol::model_choice::NO_MODEL_SWITCH,
                    &harness_protocol::model_choice::older_worker_switch_sentence(&engine),
                );
                return (reply, j.logs);
            }
            Ok(j) => (listed, logs) = (j.agents, j.logs),
            Err(e) => {
                return unavailable(&e, "retry; the same message id is safe to send again");
            }
        }
    }
    // Issue 1391: the lines of the worker check go with every answer below.
    let (resp, mut more) =
        after_the_worker_check(run_id, caller, &body, &run, listed, deps, &engine).await;
    more.splice(0..0, logs);
    (resp, more)
}

/// The checks of [`send`] after the worker check: the run's session, then the ledger. `listed` is the run's Agent items when the worker
/// check read them (issue 1391), so they are not read again.
async fn after_the_worker_check<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    caller: &str,
    body: &SendMessageRequest,
    run: &RunItem,
    listed: Option<Vec<AgentItem>>,
    deps: &Deps<S, B, E>,
    engine: &str,
) -> Reply {
    let agents = match listed {
        Some(a) => a,
        None => match deps.store.list_agents(run_id).await {
            Ok(a) => a,
            Err(e) => return unavailable(&e, "retry"),
        },
    };
    // Issue 1257: an active run whose first session has not started has no Agent item of the direct agent yet: a run the stage holds
    // (`startWhen`: it waits for a time or another run), and a run the stage has started whose session is starting (run-session's
    // `start-session` writes the Agent item before it invokes the session, seconds after the run was created). A `next` message to it is
    // stored for that first session: the ledger gives a message written before the first session to that session, and the run's first
    // prompt carries it. A `now` message has no turn to interrupt and is refused, naming `--next`. A run that has an Agent item goes
    // through the checks below like any run, so one whose Agent stopped or failed keeps its refusal.
    let before_first_session =
        run.status == GoalStatus::Active && !agents.iter().any(|a| a.agent_id == DIRECT_AGENT_ID);
    if before_first_session {
        if body.mode == MessageMode::Now {
            return error(
                409,
                "no-live-session",
                &format!(
                    "run {run_id} has not started its first session yet, so there is no {engine} turn to interrupt; --next queues the text for the run's first prompt"
                ),
            );
        }
        return question_then_admit(run_id, caller, body, deps, engine).await;
    }
    let Some(agent) = agents
        .iter()
        .find(|a| a.agent_id == DIRECT_AGENT_ID && live(a))
    else {
        return error(
            409,
            "no-live-session",
            &format!("the run has no live {engine} session to take a message"),
        );
    };
    let wants = match body.mode {
        MessageMode::Next => MESSAGE_NEXT_CONTROL,
        MessageMode::Now => MESSAGE_NOW_CONTROL,
    };
    if !agent.harness_controls.iter().any(|c| c == wants) {
        return error(
            409,
            codes::NO_MESSAGE_CONTROL,
            &format!(
                "this run's {engine} cannot take messages (it started on an older version); /cancel stops the run and keeps the work"
            ),
        );
    }
    question_then_admit(run_id, caller, body, deps, engine).await
}

/// The most bytes of a stored request the switch check reads (the bound of the retry route).
const MAX_STORED_REQUEST_BYTES: u64 = 8 * 1024 * 1024;

/// Issue 1281: the model a message asks for, held to the run's approved list (422 `model-not-allowed`) and to the run's routes (422
/// `model-not-a-route`, the routes run-session gives the session: its own model and `Catalog::failover_routes_for`), each refused in one
/// sentence.
async fn check_model<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    run: &RunItem,
    model: &str,
    deps: &Deps<S, B, E>,
) -> Result<(), Reply> {
    use harness_protocol::model_choice::{
        MODEL_NOT_A_ROUTE, MODEL_NOT_ALLOWED, allows, not_a_route_sentence, not_allowed_sentence,
    };
    let stored = match deps
        .blobs
        .read_prefix(&s3::request_key(run_id), MAX_STORED_REQUEST_BYTES)
        .await
    {
        Ok(Some(o)) if o.size <= o.bytes.len() as u64 => {
            serde_json::from_slice::<StartDirectRunRequest>(&o.bytes).ok()
        }
        Ok(_) => None,
        Err(e) => {
            return Err(unavailable(
                &e,
                "retry; the same message id is safe to send again",
            ));
        }
    };
    let Some(stored) = stored else {
        return Err(error(
            422,
            "stored-request-unreadable",
            &format!(
                "The stored request of run {run_id} cannot be read, so the run stays on its model."
            ),
        ));
    };
    if !allows(&stored.allowed_models, model) {
        return Err(error(
            422,
            MODEL_NOT_ALLOWED,
            &not_allowed_sentence(model, &stored.allowed_models),
        ));
    }
    let engine = run
        .engine
        .unwrap_or(harness_protocol::common::Engine::DEFAULT);
    let routes: Vec<String> = std::iter::once(stored.model.clone())
        .chain(
            crate::direct_models::builtin_catalog()
                .failover_routes_for(engine, &stored.model, stored.provider_sharing == Some(true))
                .into_iter()
                .map(|m| m.id),
        )
        .filter(|m| allows(&stored.allowed_models, m))
        .collect();
    if !routes.iter().any(|r| r == model) {
        return Err(error(
            422,
            MODEL_NOT_A_ROUTE,
            &not_a_route_sentence(model, &routes),
        ));
    }
    Ok(())
}

/// Issue 1281: the `switchModel` control under the message id, put whole (`Store::replace_control`). A new message has its switch put before
/// the ledger admits it ([`switch_then_admit`]); the retry of an admitted message puts it again ([`admit_then_switch`]), which hands out a
/// switch again that agentd may already have. agentd keeps a switch until the prompt of its message, so a switch handed out twice switches
/// once.
async fn put_switch<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    message_id: &str,
    model: &str,
    deps: &Deps<S, B, E>,
) -> Result<(), Reply> {
    match deps
        .store
        .replace_control(&switch_control(run_id, message_id, model))
        .await
    {
        Ok(()) => Ok(()),
        Err(e) => Err(unavailable(
            &e,
            "retry; the same message id is safe to send again",
        )),
    }
}

fn switch_control(run_id: &str, message_id: &str, model: &str) -> ControlItem {
    ControlItem {
        run_id: run_id.to_string(),
        agent_id: DIRECT_AGENT_ID.to_string(),
        control_id: message_id.to_string(),
        control: PendingControl::SwitchModel {
            message_id: message_id.to_string(),
            model: model.to_string(),
        },
        created_at: now_rfc3339(),
        delivered_at: None,
    }
}

/// The last checks of a message: an open question takes the text as its answer (409 `question-open`), and a failed read of the question is
/// logged and does not stop the message; then the ledger admits it.
async fn question_then_admit<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    caller: &str,
    body: &SendMessageRequest,
    deps: &Deps<S, B, E>,
    engine: &str,
) -> Reply {
    // While a question waits, the text is its answer; a message would sit behind the question for the whole window.
    let mut logs = Vec::new();
    match input::active_tail(&deps.store, run_id).await {
        Ok((Some(q), _)) => {
            return error(
                409,
                codes::QUESTION_OPEN,
                &format!(
                    "{engine} is waiting for your answer to a question (request {}); send the text as the answer",
                    q.request_id
                ),
            );
        }
        Ok((None, _)) => {}
        Err(e) => logs.push(format!("question check of run {run_id}: {e}")),
    }
    let (resp, mut more) = switch_then_admit(run_id, caller, body, deps, engine).await;
    more.splice(0..0, logs);
    (resp, more)
}

/// Issue 1281: a new message that asks for a model has its switch stored first and is admitted after it. worker-api reads a run's message
/// notices before it takes the controls in one events answer, so the switch is in the answer that first holds the message's notice or in
/// an earlier one: agentd has the switch by the time it claims the message, and it applies the switch only before the prompt that carries
/// that message. The put replaces a switch an earlier attempt of the same id left (one taken back, or one with another model). A switch
/// whose put failed stops the message: the answer is the put's 503 and the ledger is not asked, so nothing is stored and the retry of the
/// same id is a new message. A message the ledger refuses (a 4xx) has its switch taken back (`Store::retire_control`: marked handed out).
/// An admission that answers 503 may have been applied with its answer lost, so the ledger is read back ([`keep_or_retire`]).
async fn switch_then_admit<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    caller: &str,
    body: &SendMessageRequest,
    deps: &Deps<S, B, E>,
    engine: &str,
) -> Reply {
    let Some(model) = body.model.as_deref() else {
        return admit(run_id, caller, body, deps, engine).await;
    };
    if let Err((reply, mut more)) = put_switch(run_id, &body.message_id, model, deps).await {
        more.insert(
            0,
            format!(
                "switch of message {} of run {run_id} not stored, so the message was not admitted",
                body.message_id
            ),
        );
        return (reply, more);
    }
    let (resp, mut more) = admit(run_id, caller, body, deps, engine).await;
    match resp.status {
        200 | 202 => {}
        s if s >= 500 => more.extend(keep_or_retire(run_id, &body.message_id, deps).await),
        _ => more.extend(retire_switch(run_id, &body.message_id, deps).await),
    }
    (resp, more)
}

/// After an admission that answered 503: the switch stays when the ledger holds the message (the transaction was applied and its answer
/// lost) and when the read back fails, because agentd applies a switch only before the prompt of its own message, so the switch of a
/// message the ledger never stored never switches the run; it is taken back when the ledger does not hold the message. The log lines.
async fn keep_or_retire<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    message_id: &str,
    deps: &Deps<S, B, E>,
) -> Vec<String> {
    match deps.store.message_get(run_id, message_id).await {
        Ok(Some(_)) => vec![],
        Ok(None) => retire_switch(run_id, message_id, deps).await,
        Err(e) => vec![format!(
            "switch of message {message_id} kept: whether run {run_id} holds the message could not be read: {e}"
        )],
    }
}

/// Takes the switch of a message the ledger does not hold back; a failed take-back is a log line.
async fn retire_switch<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    message_id: &str,
    deps: &Deps<S, B, E>,
) -> Vec<String> {
    match deps
        .store
        .retire_control(run_id, DIRECT_AGENT_ID, message_id)
        .await
    {
        Ok(_) => vec![],
        Err(e) => vec![format!(
            "switch of refused message {message_id} of run {run_id} not taken back: {e}"
        )],
    }
}

/// The ledger's admission of a message the ledger has seen (a retry), then the switch it asks for when it is missing: the switch of a new
/// message is stored before its admission ([`switch_then_admit`]), and a retry with another model is the ledger's idempotency conflict, so
/// the model of the switch is the model of the admitted message. A put that fails answers 503, and the next retry puts the switch.
async fn admit_then_switch<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    caller: &str,
    body: &SendMessageRequest,
    deps: &Deps<S, B, E>,
    engine: &str,
) -> Reply {
    let (resp, mut more) = admit(run_id, caller, body, deps, engine).await;
    if let Some(model) = body.model.as_deref()
        && matches!(resp.status, 200 | 202)
        && let Err((reply, more_put)) = put_switch(run_id, &body.message_id, model, deps).await
    {
        more.extend(more_put);
        return (reply, more);
    }
    (resp, more)
}

async fn admit<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    caller: &str,
    body: &SendMessageRequest,
    deps: &Deps<S, B, E>,
    engine: &str,
) -> Reply {
    match deps.store.message_admit(run_id, caller, body).await {
        Ok(a) => {
            let status = match a.outcome {
                SendOutcome::Accepted => 202,
                SendOutcome::AlreadyAccepted => 200,
            };
            json(
                status,
                &SendMessageResponse {
                    outcome: a.outcome,
                    message: a.message,
                },
            )
        }
        Err(e) => ledger_reply(&e, engine),
    }
}

/// `GET /v1/runs/{runId}/messages`.
pub(crate) async fn list<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let run = match run_of(&deps.store, run_id, caller).await {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    let engine = crate::handler::engine_name_of(&run);
    match deps.store.message_list(run_id).await {
        Ok(page) => json(200, &page),
        Err(e) => ledger_reply(&e, &engine),
    }
}

/// `GET /v1/runs/{runId}/messages/{messageId}`.
pub(crate) async fn get<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    message_id: &str,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let run = match run_of(&deps.store, run_id, caller).await {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    let engine = crate::handler::engine_name_of(&run);
    if !is_ulid(message_id) {
        return not_found(&format!("no message {message_id} in run {run_id}"));
    }
    match deps.store.message_get(run_id, message_id).await {
        Ok(Some(message)) => json(200, &MessageResponse { message }),
        Ok(None) => not_found(&format!("no message {message_id} in run {run_id}")),
        Err(e) => ledger_reply(&e, &engine),
    }
}

/// `POST /v1/runs/{runId}/messages/{messageId}/withdraw`: a pending or held message is withdrawn; one agentd has claimed is 409
/// `already-dispatching`. Withdrawing a withdrawn message answers it again.
pub(crate) async fn withdraw<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    message_id: &str,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let run = match run_of(&deps.store, run_id, caller).await {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    let engine = crate::handler::engine_name_of(&run);
    if !is_ulid(message_id) {
        return not_found(&format!("no message {message_id} in run {run_id}"));
    }
    match deps.store.message_withdraw(run_id, message_id).await {
        Ok(message) => json(200, &MessageResponse { message }),
        Err(e) => ledger_reply(&e, &engine),
    }
}
