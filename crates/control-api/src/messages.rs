//! Messages to a running Cline: `POST /v1/runs/{runId}/messages`, `GET /v1/runs/{runId}/messages`,
//! `GET /v1/runs/{runId}/messages/{messageId}` and `POST /v1/runs/{runId}/messages/{messageId}/withdraw`. Owner only, like every run route
//! (another caller's run is a 404, and so is another caller's message id), save for a controller of the stage (issue 1396), which may use
//! them on any run: each message it sends names it (`actingPrincipalArn`), and the send and the withdrawal each write one log line. A
//! message the run's owner sent names no sender, so the owner's answers are those of protocol 1.89.0.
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
    Blobs, Caller, Deps, Execution, Reply, Store, StoreError, V1Request, controller_of, error,
    json, not_found, owned, unavailable, with_write_line,
};
use crate::ids::now_rfc3339;
use crate::input;
use harness_protocol::api::internal::PendingControl;
use harness_protocol::api::v1::{InputAnswer, StartDirectRunRequest};
use harness_protocol::common::is_ulid;
use harness_protocol::direct::DIRECT_AGENT_ID;
use harness_protocol::direct_input::NeedsInputPayload;
use harness_protocol::envelope::Envelope;
use harness_protocol::goal::GoalStatus;
use harness_protocol::messages::{
    MESSAGE_CHECK_CONTROL, MESSAGE_FETCH_BRANCH_CONTROL, MESSAGE_NEXT_CONTROL, MESSAGE_NOW_CONTROL,
    MessageMode, MessageResponse, MessageView, MessagesPage, SendMessageRequest,
    SendMessageResponse, SendOutcome, codes, unknown_check_members, validate_send,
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

async fn run_of<S: Store>(store: &S, run_id: &str, caller: Caller<'_>) -> Result<RunItem, Reply> {
    match owned(store, run_id, caller).await {
        Ok(Some(run)) => Ok(run),
        Ok(None) => Err(not_found(&format!("no run {run_id} for this caller"))),
        Err(e) => Err(unavailable(&e, "retry")),
    }
}

fn live(a: &AgentItem) -> bool {
    !matches!(a.status, AgentStatus::Stopped | AgentStatus::Failed)
}

/// Issue 1396: a message as an answer shows it: the sender (`actingPrincipalArn`, which the ledger fills from the message item) only when
/// it is not the run's `owner` and is a session of a role the stage names in `controllers`. A message the owner sent is the body of protocol
/// 1.89.0, and so is every message on a stage without the setting.
fn shown(mut m: MessageView, owner: &str, controllers: &[String]) -> MessageView {
    let named = m
        .acting_principal_arn
        .as_deref()
        .is_some_and(|s| s != owner && controller_of(controllers, s).is_some());
    if !named {
        m.acting_principal_arn = None;
    }
    m
}

/// [`shown`] for every message of a page.
fn shown_page(mut page: MessagesPage, owner: &str, controllers: &[String]) -> MessagesPage {
    page.messages = page
        .messages
        .into_iter()
        .map(|m| shown(m, owner, controllers))
        .collect();
    page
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
    // Issue 1354: the outer type refuses an unknown member, the nested check result does not; its keys are compared with the members of the
    // type, as `image_rows::unread_members` compares a body's keys, and nothing is stored for a member the type does not name.
    if body.check.is_some()
        && let Ok(raw) = parse_body::<serde_json::Value>("SendMessageRequest", &req.body)
    {
        let unknown = unknown_check_members(&raw);
        if !unknown.is_empty() {
            return error(
                400,
                "bad-input",
                &format!(
                    "check names {}, which a check result does not have (roundId, headSha, outcome, failingTests, uncoveredLines, logRefs)",
                    unknown.join(", ")
                ),
            );
        }
    }
    let who = deps.caller(caller);
    let run = match run_of(&deps.store, run_id, who).await {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    // Issue 1396: a controller's message to another owner's run is one log line under the acting role, and the answer names the sender
    // only when it is not the run's owner.
    let reply = shown_reply(
        send_to(run_id, caller, body, &run, deps).await,
        &run.owner_principal_arn,
        &deps.controllers,
    );
    with_write_line(reply, who, "POST /v1/runs/{runId}/messages", &run)
}

/// The answer of a send with its message as [`shown`] says, when the answer is a `SendMessageResponse` (202 or 200); any other answer
/// (a refusal, a 503) as it is. It reads this service's own answer, never the caller's request.
fn shown_reply(reply: Reply, owner: &str, controllers: &[String]) -> Reply {
    let (mut resp, logs) = reply;
    let answer = resp.body.clone();
    if matches!(resp.status, 200 | 202)
        && let Ok(mut sent) = serde_json::from_str::<SendMessageResponse>(&answer)
    {
        sent.message = shown(sent.message, owner, controllers);
        if let Ok(body) = serde_json::to_string(&sent) {
            resp.body = body;
        }
    }
    (resp, logs)
}

/// [`send`] once the body is checked and the run is read.
async fn send_to<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    caller: &str,
    body: SendMessageRequest,
    run: &RunItem,
    deps: &Deps<S, B, E>,
) -> Reply {
    let run = run.clone();
    // The words below name the engine of the run.
    let engine = crate::handler::engine_name_of(&run);
    // Issue 1281: a model the message asks for is held to the run's stored request first: a model the run may not use is refused in one
    // sentence, and nothing is stored (the ledger never sees a refused message, so its retry is refused again).
    if let Some(model) = body.model.as_deref()
        && let Err(reply) = check_model(run_id, model, deps).await
    {
        return reply;
    }
    // Protocol 1.90.0 (issue 1393): the branch this message brings in, worked out before any check that reads it. A
    // new confirmation that names none brings in the branch stored with the message it confirms (the message view it is built from names no
    // branch), so the worker and control checks below hold it to `message.fetch-branch` as they hold a message that names the branch itself.
    let branch = match effective_branch(run_id, &body, deps).await {
        Ok(b) => b,
        Err(e) => return ledger_reply(&e, &engine),
    };
    // Issue 1393: only a run of an existing `cc:` repository has a repository to fetch a branch from.
    if branch.is_some() && cc_repo(&run).is_none() {
        return error(
            422,
            "no-branch-to-fetch",
            &format!(
                "run {run_id} has no repository to fetch a branch from: --fetch-branch brings in a branch of the run's own repository (--repo cc:<name>)"
            ),
        );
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
    let (resp, mut more) = after_the_worker_check(
        run_id,
        caller,
        &body,
        branch.as_deref(),
        &run,
        listed,
        deps,
        &engine,
    )
    .await;
    more.splice(0..0, logs);
    sealed_words((resp, more), run_id, deps).await
}

/// Issue 1507: a refusal `run-sealed` of a run that ends keeps its words, except while its last session makes only the test report, or while
/// a session works whose start could not reach the message ledger: the words then say so, and whether the run was closed before that start or
/// after it (issue 1510), which the ledger's own time tells. The service's own events tell the rest
/// ([`ham_core::session_end::events_say_test_report`], [`ham_core::session_end::missed_the_ledger_at`]), read only for such a refusal; a
/// read that fails is one log line and leaves the words as they are.
async fn sealed_words<S: Store, B: Blobs, E: Execution>(
    (mut resp, mut logs): Reply,
    run_id: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let sealed = Refusal::RunSealed(None);
    // This service's own answer, never the caller's request.
    let answer = resp.body.clone();
    let answer = serde_json::from_str::<harness_protocol::api::ApiError>(&answer);
    if resp.status != sealed.status()
        || !answer.is_ok_and(|a| a.code == sealed.code() && a.message == sealed.message())
    {
        return (resp, logs);
    }
    match input::harness_tail(&deps.store, run_id).await {
        Ok(events) if ham_core::session_end::events_say_test_report(&events) => {
            let words = ham_core::session_end::TEST_REPORT_WORDS;
            resp = error(sealed.status(), sealed.code(), words).0;
        }
        Ok(events) => {
            // The start of the running session could not reach the ledger: the run goes on, and its next session takes messages again.
            if let Some(missed) = ham_core::session_end::missed_the_ledger_at(&events) {
                let closed = match deps.store.message_closed_at(run_id).await {
                    Ok(at) => at,
                    Err(e) => {
                        logs.push(format!("close of run {run_id}: {e}"));
                        None
                    }
                };
                let words = ham_core::session_end::closed_words(&missed, closed.as_deref());
                resp = error(sealed.status(), sealed.code(), words).0;
            }
        }
        Err(e) => logs.push(format!("session check of run {run_id}: {e}")),
    }
    (resp, logs)
}

/// Issue 1393: the branch a message brings in: its own `fetchBranch`, or, for a confirmation that names none and that the ledger has not
/// seen, the branch stored with the message it confirms. A retry of a stored id brings in nothing new (it is answered from the ledger).
async fn effective_branch<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    body: &SendMessageRequest,
    deps: &Deps<S, B, E>,
) -> Result<Option<String>, LedgerError> {
    if let Some(b) = &body.fetch_branch {
        return Ok(Some(b.clone()));
    }
    let Some(c) = &body.confirms else {
        return Ok(None);
    };
    if deps
        .store
        .message_get(run_id, &body.message_id)
        .await?
        .is_some()
    {
        return Ok(None);
    }
    Ok(
        match deps
            .store
            .message_staged_branch(run_id, &c.message_id)
            .await?
        {
            Some(s) => Some(s.branch),
            // Protocol 1.90.0 (issue 1393): a branch staged off the request path is stored as the message's stage, with no staged branch yet.
            None => deps
                .store
                .message_stage(run_id, &c.message_id)
                .await?
                .map(|s| s.branch),
        },
    )
}

/// The checks of [`send`] after the worker check: the run's session, then the ledger. `listed` is the run's Agent items when the worker
/// check read them (issue 1391), so they are not read again. `branch` is the branch the message brings in ([`effective_branch`]).
#[allow(clippy::too_many_arguments)]
async fn after_the_worker_check<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    caller: &str,
    body: &SendMessageRequest,
    branch: Option<&str>,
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
        // Issue 1354: no session has named a head to check yet, and the image that will run is not known.
        if body.check.is_some() {
            return error(
                409,
                "no-live-session",
                &format!(
                    "run {run_id} has not started its first session yet, so it has named no head to check; send the check result after its check-wait notice"
                ),
            );
        }
        if body.mode == MessageMode::Now {
            return error(
                409,
                "no-live-session",
                &format!(
                    "run {run_id} has not started its first session yet, so there is no {engine} turn to interrupt; --next queues the text for the run's first prompt"
                ),
            );
        }
        // Issue 1393: with no Agent item to say what the worker takes, a message that brings in a branch is judged by the image the run is
        // recorded on (`imageProtocol`; none recorded reads as this build): an image whose row lacks the control would send the text alone.
        if branch.is_some() {
            let image = match deps.store.image_protocol_of(run_id).await {
                Ok(i) => i,
                Err(e) => {
                    return unavailable(&e, "retry; the same message id is safe to send again");
                }
            };
            let takes = harness_protocol::image_rows::row_for(image.as_deref())
                .is_some_and(|row| row.controls.contains(&MESSAGE_FETCH_BRANCH_CONTROL));
            if !takes {
                return older_worker_branch(engine);
            }
        }
        return question_then_admit(run_id, caller, body, branch, deps, engine).await;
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
    // Issue 1393: a message that brings in a branch (its own or, for a confirmation, the one it inherits) needs an Agent whose agentd
    // fetches it; an older worker would send the text alone.
    if branch.is_some()
        && !agent
            .harness_controls
            .iter()
            .any(|c| c == MESSAGE_FETCH_BRANCH_CONTROL)
    {
        return older_worker_branch(engine);
    }
    // Issue 1354: a check result goes only to an agentd that takes it as one (`message.check`); an older agentd would send a passed
    // result's text to the engine as a prompt. Nothing is stored.
    if body.check.is_some()
        && !agent
            .harness_controls
            .iter()
            .any(|c| c == MESSAGE_CHECK_CONTROL)
    {
        return error(
            409,
            codes::NO_CHECK_CONTROL,
            &format!(
                "this run's {engine} cannot take a check result (it started on an older version); send the text without --check-result"
            ),
        );
    }
    question_then_admit(run_id, caller, body, branch, deps, engine).await
}

/// Issue 1393: the refusal of a message that brings in a branch to a run whose worker does not take the control `message.fetch-branch`.
fn older_worker_branch(engine: &str) -> Reply {
    error(
        409,
        codes::NO_MESSAGE_CONTROL,
        &format!(
            "this run's worker is older than the stage and cannot bring a branch into a running {engine} session; send the text without --fetch-branch, or start a follow-on run with --fetch-branch <branch>"
        ),
    )
}

/// The most bytes of a stored request the switch check reads (the bound of the retry route).
const MAX_STORED_REQUEST_BYTES: u64 = 8 * 1024 * 1024;

/// The stored start request of the run; `None` when there is none that can be read whole.
async fn stored_request<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    deps: &Deps<S, B, E>,
) -> Result<Option<StartDirectRunRequest>, StoreError> {
    let key = s3::request_key(run_id);
    let read = deps.blobs.read_prefix(&key, MAX_STORED_REQUEST_BYTES);
    let whole = read.await?.filter(|o| o.size <= o.bytes.len() as u64);
    Ok(whole.and_then(|o| serde_json::from_slice(&o.bytes).ok()))
}

/// Issue 1281: the model a message asks for, held to the run's stored request ([`check_route`]); one that cannot be read is 422.
async fn check_model<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    model: &str,
    deps: &Deps<S, B, E>,
) -> Result<(), Reply> {
    match stored_request(run_id, deps).await {
        Ok(Some(stored)) => check_route(&stored, model),
        Ok(None) => Err(error(
            422,
            "stored-request-unreadable",
            &format!(
                "The stored request of run {run_id} cannot be read, so the run stays on its model."
            ),
        )),
        Err(e) => Err(unavailable(
            &e,
            "retry; the same message id is safe to send again",
        )),
    }
}

/// The question that `answer` names ([`input::admit`]). Issue 1502: a model of the answer that the question does not offer is held to the stored request
/// ([`check_route`]), so one with no route in the Region of the run is refused before the answer is stored; a failed read stores nothing (503). For a run
/// without such a request the session decides: it ignores a model that is no route of the run.
pub(crate) async fn admit_answer<S: Store, B: Blobs, E: Execution>(
    answer: &InputAnswer,
    run_id: &str,
    event: Option<&Envelope>,
    deps: &Deps<S, B, E>,
) -> Result<NeedsInputPayload, Reply> {
    let question = input::admit(run_id, event)?;
    let asked = answer.model.as_deref();
    if let Some(model) = asked.filter(|m| !question.models.iter().any(|o| o.id == *m)) {
        let stored = stored_request(run_id, deps).await;
        if let Some(stored) = stored.map_err(|e| unavailable(&e, "retry"))? {
            check_route(&stored, model)?;
        }
    }
    Ok(question)
}

/// `model` held to the approved list of the run (422 `model-not-allowed`) and to its routes, which are all in the Region of the run (422
/// `model-not-a-route`, `Catalog::switch_refusal`), each refused in one sentence.
fn check_route(stored: &StartDirectRunRequest, model: &str) -> Result<(), Reply> {
    use harness_protocol::model_choice::{
        MODEL_NOT_A_ROUTE, MODEL_NOT_ALLOWED, allows, not_allowed_sentence,
    };
    if !allows(&stored.allowed_models, model) {
        let words = not_allowed_sentence(model, &stored.allowed_models);
        return Err(error(422, MODEL_NOT_ALLOWED, &words));
    }
    let refused = crate::direct_models::builtin_catalog().switch_refusal(
        harness_protocol::common::Engine::or_default(stored.engine),
        (&stored.model, stored.model_region.as_deref()),
        stored.provider_sharing == Some(true),
        &stored.allowed_models,
        model,
    );
    match refused {
        Some(words) => Err(error(422, MODEL_NOT_A_ROUTE, &words)),
        None => Ok(()),
    }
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
    _branch: Option<&str>,
    deps: &Deps<S, B, E>,
    engine: &str,
) -> Reply {
    // While a question waits, the text is its answer; a message would sit behind the question for the whole window.
    let mut logs = Vec::new();
    match input::active_tail(&deps.store, run_id, true).await {
        Ok((input::Asked { open: Some(q), .. }, _)) => {
            return error(
                409,
                codes::QUESTION_OPEN,
                &format!(
                    "{engine} is waiting for your answer to a question (request {}); send the text as the answer",
                    q.request_id
                ),
            );
        }
        // Issue 1375: an accepted `finish` ends the run, taken or not, so no turn follows to take a message. The words are the client's.
        Ok((
            input::Asked {
                answered: Some(a), ..
            },
            _,
        )) if a.action == input::word(harness_protocol::direct::InstructAction::Finish) => {
            let sealed = Refusal::RunSealed(None);
            let last = ham_core::input::brief_phrase(&a);
            return error(
                sealed.status(),
                sealed.code(),
                &format!("the run takes no further turn: its last question was {last}"),
            );
        }
        Ok(_) => {}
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

/// Issue 1393: the run's own `cc:` repository, the one a message's branch is fetched from; `None` for any other target.
fn cc_repo(run: &RunItem) -> Option<&harness_protocol::target::RepoTarget> {
    match &run.target {
        harness_protocol::target::RunTarget::Repo {
            repo: repo @ harness_protocol::target::RepoTarget::CodeCommit { .. },
        } => Some(repo),
        _ => None,
    }
}

async fn admit<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    caller: &str,
    body: &SendMessageRequest,
    deps: &Deps<S, B, E>,
    engine: &str,
) -> Reply {
    // Issue 1393: a new message that brings in a branch has its stage asked for first. The repo-gateway
    // stages it off the request path. A branch the repository does not hold is still refused 422 and nothing
    // is stored; otherwise the stage is enqueued (an asynchronous invoke Lambda has accepted) before the ledger's one conditional write
    // stores the message with the stage pending, so a stored message always has its stage on the way, and the answer does not wait for it.
    // An invoke that fails is the on-failure path: the message is stored with the stage failed and that sentence, and agentd delivers the
    // text with it. A retry of an id the ledger holds is answered from the ledger with what it was stored with, and nothing is asked again.
    let mut staged = None;
    let mut stage = None;
    let seen = match deps.store.message_get(run_id, &body.message_id).await {
        Ok(m) => m.is_some(),
        Err(e) => return ledger_reply(&e, engine),
    };
    // A confirmation repeats the text and the mode of a held message, and the message view it is built from names no branch: a new
    // confirmation that names none brings in the branch stored with the message it confirms, staged again for its own id.
    let branch = match (&body.fetch_branch, &body.confirms) {
        (Some(b), _) => Some(b.clone()),
        (None, Some(c)) if !seen => match deps
            .store
            .message_staged_branch(run_id, &c.message_id)
            .await
        {
            Ok(Some(original)) => Some(original.branch),
            Ok(None) => match deps.store.message_stage(run_id, &c.message_id).await {
                Ok(original) => original.map(|s| s.branch),
                Err(e) => return ledger_reply(&e, engine),
            },
            Err(e) => return ledger_reply(&e, engine),
        },
        (None, _) => None,
    };
    if let Some(branch) = branch.as_ref().filter(|_| !seen) {
        let run = match run_of(&deps.store, run_id, deps.caller(caller)).await {
            Ok(r) => r,
            Err(reply) => return reply,
        };
        let Some(repo) = cc_repo(&run) else {
            return error(
                422,
                "no-branch-to-fetch",
                &format!("run {run_id} has no repository to fetch a branch from"),
            );
        };
        let key = harness_protocol::store::s3::message_fetch_bundle_key(run_id, &body.message_id);
        let base = staged_base_of(run_id, &run, deps).await;
        // Protocol 1.90.0 (issue 1393): the branch's ref is read first. A read that fails stores nothing, so the answer is 503 and the same id
        // may be sent again; a branch the repository lacks is refused. Only an invoke of the stage that was refused is stored as a failed
        // stage (below), since the message is admitted and its text still goes out.
        let full = format!(
            "refs/heads/{}",
            branch.strip_prefix("refs/heads/").unwrap_or(branch)
        );
        match deps.execution.base_exists(repo, &full).await {
            Err(e) => {
                return unavailable(&e, "retry; the same message id is safe to send again");
            }
            Ok(crate::handler::BaseRead::Missing(_)) => {
                let name = match repo {
                    harness_protocol::target::RepoTarget::CodeCommit { name } => name.clone(),
                    other => other.to_string(),
                };
                return error(
                    422,
                    "fetch-branch-refused",
                    &format!("--fetch-branch {branch}: {branch} does not exist in cc:{name}"),
                );
            }
            Ok(_) => {}
        }
        match deps
            .execution
            .enqueue_message_branch(run_id, &body.message_id, repo, branch, base.as_deref())
            .await
        {
            Ok(crate::handler::BranchStage::Staged(s)) => staged = Some(s),
            Ok(crate::handler::BranchStage::Enqueued) => {
                stage = Some(harness_protocol::messages::MessageFetchStage {
                    branch: branch.clone(),
                    key,
                    state: harness_protocol::messages::FetchStageState::Pending,
                    detail: None,
                });
            }
            Ok(crate::handler::BranchStage::Refused(why)) => {
                return error(422, "fetch-branch-refused", &why);
            }
            Err(e) => {
                stage = Some(harness_protocol::messages::MessageFetchStage {
                    branch: branch.clone(),
                    key,
                    state: harness_protocol::messages::FetchStageState::Failed,
                    detail: Some(enqueue_failure_sentence(&e)),
                });
            }
        }
    }
    let admitted = match (&staged, &stage) {
        (None, None) => deps.store.message_admit(run_id, caller, body).await,
        (Some(s), None) => {
            deps.store
                .message_admit_staged(run_id, caller, body, Some(s.clone()))
                .await
        }
        (_, Some(st)) => {
            deps.store
                .message_admit_with_stage(run_id, caller, body, st.clone())
                .await
        }
    };
    match admitted {
        Ok(a) => {
            let status = match a.outcome {
                SendOutcome::Accepted => 202,
                SendOutcome::AlreadyAccepted => 200,
            };
            // Issue 1393: the answer names the branch staged for the message: this call's, or, for a retry, the one stored with it. Protocol 1.90.0:
            // of the raise: and the stage of a branch staged off the request path, as the message view carries it (ham shows it pending).
            let fetch_branch = match staged {
                Some(s) => Some(s),
                None if body.fetch_branch.is_some() || body.confirms.is_some() => deps
                    .store
                    .message_staged_branch(run_id, &body.message_id)
                    .await
                    .ok()
                    .flatten(),
                None => None,
            };
            let fetch_stage = a.message.fetch_stage.clone();
            json(
                status,
                &SendMessageResponse {
                    outcome: a.outcome,
                    message: a.message,
                    fetch_branch,
                    fetch_stage,
                },
            )
        }
        Err(e) => ledger_reply(&e, engine),
    }
}

/// Protocol 1.90.0 (issue 1393): the sentence of a stage that could not be asked for (the on-failure path). agentd says it before
/// the message's text, so it names what failed and not the service's own words.
fn enqueue_failure_sentence(e: &crate::handler::StoreError) -> String {
    let why = match e {
        crate::handler::StoreError::NotSetUp(_) => "this stage names no repo-gateway",
        _ => "the repo-gateway could not be asked to stage it",
    };
    format!("{why}, so the branch was not staged")
}

/// The commit the run's session started from, which the repo-gateway leaves out of a message's bundle (`^<base>`): the first Turn item's
/// `baseSha` (the base run-session staged), else the start commit the request required (`requiredBaseSha`). A read that fails is no base:
/// the bundle then holds the branch's whole history, which is what the session's fetch needs.
async fn staged_base_of<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    run: &RunItem,
    deps: &Deps<S, B, E>,
) -> Option<String> {
    let first = deps.store.run_usage(run_id).await.ok().and_then(|u| {
        u.turns
            .into_iter()
            .filter(|t| t.agent_id == DIRECT_AGENT_ID)
            .min_by_key(|t| t.n)
            .and_then(|t| t.base_sha)
    });
    first
        .or_else(|| run.required_base_sha.clone())
        .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `GET /v1/runs/{runId}/messages`.
pub(crate) async fn list<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let run = match run_of(&deps.store, run_id, deps.caller(caller)).await {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    let engine = crate::handler::engine_name_of(&run);
    match deps.store.message_list(run_id).await {
        Ok(page) => json(
            200,
            &shown_page(page, &run.owner_principal_arn, &deps.controllers),
        ),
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
    let run = match run_of(&deps.store, run_id, deps.caller(caller)).await {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    let engine = crate::handler::engine_name_of(&run);
    if !is_ulid(message_id) {
        return not_found(&format!("no message {message_id} in run {run_id}"));
    }
    match deps.store.message_get(run_id, message_id).await {
        Ok(Some(message)) => json(
            200,
            &MessageResponse {
                message: shown(message, &run.owner_principal_arn, &deps.controllers),
            },
        ),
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
    let who = deps.caller(caller);
    let run = match run_of(&deps.store, run_id, who).await {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    let engine = crate::handler::engine_name_of(&run);
    if !is_ulid(message_id) {
        return not_found(&format!("no message {message_id} in run {run_id}"));
    }
    let reply = match deps.store.message_withdraw(run_id, message_id).await {
        Ok(message) => json(
            200,
            &MessageResponse {
                message: shown(message, &run.owner_principal_arn, &deps.controllers),
            },
        ),
        Err(e) => ledger_reply(&e, &engine),
    };
    // Issue 1396: a controller's withdrawal on another owner's run is one log line under the acting role.
    with_write_line(
        reply,
        who,
        "POST /v1/runs/{runId}/messages/{messageId}/withdraw",
        &run,
    )
}
