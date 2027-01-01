//! The pieces of `POST /v1/runs/{runId}/input` and of the `needsInput` mark in `GET /v1/runs` that need no store access:
//! the body rules, the admission of a request id against the event it names, the comparison of a repeated
//! answer with the stored one, the acknowledgement search and the brief of an open question. `crate::controls::answer_input`
//! does the reads and the write around them.

use crate::direct_models;
use crate::handler::{Reply, Store, StoreError, error};
use crate::ids::new_ulid;
use harness_protocol::api::internal::PendingControl;
use harness_protocol::api::v1::{AnsweredInputBrief, InputAnswer, NeedsInputBrief};
use harness_protocol::common::Engine;
use harness_protocol::common::{is_ulid, parse_utc_unix};
use harness_protocol::direct::{DEFAULT_MAX_RUN_S, DIRECT_AGENT_ID, SESSION_LOST_AFTER_S};
use harness_protocol::direct_input::{
    ANSWER_ACCEPTED_KIND, ANSWER_TAKEN_MEMBER, AnswerAcceptedPayload, AnswerState,
    CLOSED_SESSION_ENDED, CLOSED_SESSION_LOST, Follows, INPUT_ADMISSION_GRACE_S, InputFold,
    InputIgnoreWhy, InstructAction, MAX_INPUT_TEXT_BYTES, NeedsInputPayload, PROGRESS_INPUT_CLOSED,
    PROGRESS_INPUT_IGNORED, PROGRESS_INPUT_RECEIVED, PROGRESS_NEEDS_INPUT, SessionWord, fold_input,
};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::store::{AgentItem, ControlItem, RunItem, event_shard};
use std::time::{SystemTime, UNIX_EPOCH};

/// Events of the direct agent the run list reads to find an open question. A question that is open leaves the agent waiting, so
/// few events follow it; the tail only has to reach back over the quiet wait.
pub(crate) const TAIL_EVENTS: usize = 200;
/// Events of the harness shard that are read for a run whose agent shows an open question: the service's word that the
/// question's session was lost is among the newest of them. A run writes about ten harness events.
pub(crate) const HARNESS_TAIL_EVENTS: usize = 50;
/// A control agentd took this long ago without an acknowledgement is queued again by a resend of the same answer.
pub(crate) const REARM_AFTER_S: i64 = 12;
/// Events after the request the resend path reads to look for an acknowledgement.
pub(crate) const ACK_SCAN_EVENTS: usize = 500;

/// The shard the direct agent's events are in.
pub(crate) fn direct_shard() -> u8 {
    event_shard(Authority::Agent, Some(DIRECT_AGENT_ID))
}

/// Unix seconds now.
pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// The wire word of an action (`continue_with_prompt`).
pub(crate) fn word(action: InstructAction) -> String {
    serde_json::to_value(action)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn bad_input(message: impl AsRef<str>) -> Reply {
    error(400, "bad-input", message.as_ref())
}

/// The 400 a body earns before anything is read: the request id is a ULID, the text is some text of at most 262,144 bytes
/// when present, and each action takes exactly its own members.
pub(crate) fn validate(a: &InputAnswer, engine: &str) -> Result<(), Reply> {
    if !is_ulid(&a.request_id) {
        return Err(error(
            400,
            "bad-request",
            "InputAnswer: requestId must be the id of a question (a ULID)",
        ));
    }
    if let Some(t) = &a.text {
        if t.trim().is_empty() {
            return Err(bad_input(format!(
                "the message is blank; write something for {engine} or leave the message out"
            )));
        }
        if t.len() > MAX_INPUT_TEXT_BYTES {
            return Err(bad_input(format!(
                "the message is {} bytes; the limit is {MAX_INPUT_TEXT_BYTES} bytes (256 KiB)",
                t.len()
            )));
        }
    }
    let model_blank = a.model.as_deref().is_some_and(|m| m.trim().is_empty());
    match a.action {
        InstructAction::ContinueWithPrompt => {
            if a.text.is_none() {
                return Err(bad_input(format!(
                    "continue_with_prompt needs a message for {engine} (some text of at most {MAX_INPUT_TEXT_BYTES} bytes)"
                )));
            }
            if a.model.is_some() {
                return Err(bad_input("continue_with_prompt takes no model"));
            }
        }
        InstructAction::NewSessionWithPrompt => {
            if a.model.is_some() {
                return Err(bad_input("new_session_with_prompt takes no model"));
            }
        }
        InstructAction::TryModel => {
            if a.model.is_none() || model_blank {
                return Err(bad_input("try_model needs the model to switch to"));
            }
        }
        InstructAction::Finish => {
            if a.text.is_some() || a.model.is_some() {
                return Err(bad_input("finish takes no message and no model"));
            }
        }
    }
    Ok(())
}

/// The catalog check of a `try_model` target: a route (the model's own or an alternate one) of a model with a passing smoke
/// record. The question's `models` list holds the run's routes, alternates included, so the check accepts what the question
/// offers. A route the question does not offer is held to the stored request then ([`crate::messages::admit_answer`]), and agentd checks the id against the
/// routes of its session (`input-ignored bad-model`).
pub(crate) fn check_model(model: &str) -> Result<(), Reply> {
    // Before the run is read the engine is not known: the model must be a choice of some engine of the catalog, and the refusal is Cline's (the first
    // list) when no engine takes it. The run's own engine is checked once the run is read ([`check_model_for`]).
    let catalog = direct_models::builtin_catalog();
    let mut first = None;
    for engine in catalog.engines() {
        match check_model_in(catalog, engine, model) {
            Ok(()) => return Ok(()),
            Err(reply) => first = first.or(Some(reply)),
        }
    }
    Err(first.unwrap_or_else(|| error(422, "unknown-model", "no engine lists any model")))
}

/// [`check_model`] for the engine of the run: the route must be one of the engine's own rows with a passing smoke record.
pub(crate) fn check_model_for(engine: Engine, model: &str) -> Result<(), Reply> {
    check_model_in(direct_models::builtin_catalog(), engine, model)
}

fn check_model_in(
    catalog: &direct_models::Catalog,
    engine: Engine,
    model: &str,
) -> Result<(), Reply> {
    if let Some(models) = catalog.for_engine(engine)
        && models.find_route(model).is_some_and(|m| m.selectable())
    {
        return Ok(());
    }
    catalog
        .check(engine, model)
        .map(|_| ())
        .map_err(|e| error(422, e.code(), &e.to_string()))
}

/// The question the event names, or the 404 `no-such-request`: the event exists, belongs to this run, is a `turn.progress` of the
/// direct agent with authority `agent`, decodes as a `needs-input` payload with `blocking: true` and carries its own id as the
/// request id.
pub(crate) fn admit(run_id: &str, event: Option<&Envelope>) -> Result<NeedsInputPayload, Reply> {
    let gone = || {
        error(
            404,
            "no-such-request",
            "the run has no such question; read its events again",
        )
    };
    let e = event.ok_or_else(gone)?;
    if e.run_id != run_id
        || e.event_type != EventType::TurnProgress
        || e.authority != Authority::Agent
        || e.agent_id.as_deref() != Some(DIRECT_AGENT_ID)
    {
        return Err(gone());
    }
    let Payload::Inline { value } = &e.payload else {
        return Err(gone());
    };
    let p: NeedsInputPayload = serde_json::from_value(value.clone()).map_err(|_| gone())?;
    if p.kind != PROGRESS_NEEDS_INPUT || !p.blocking || p.request_id != e.event_id {
        return Err(gone());
    }
    Ok(p)
}

/// True when the window closed more than the admission grace ago (agentd's monotonic clock decides; this check is advisory).
pub(crate) fn expired(p: &NeedsInputPayload, now: i64) -> bool {
    p.expires_at
        .as_deref()
        .and_then(parse_utc_unix)
        .is_some_and(|t| now > t.saturating_add(INPUT_ADMISSION_GRACE_S))
}

/// The action of a stored control, when it is an answer.
pub(crate) fn stored_action(c: &PendingControl) -> Option<InstructAction> {
    match c {
        PendingControl::Instruct { action, .. } => Some(*action),
        _ => None,
    }
}

/// Whether the stored control is this very answer (the origin is control-api's to write, so it is not compared).
pub(crate) fn same_answer(stored: &PendingControl, a: &InputAnswer) -> bool {
    matches!(
        stored,
        PendingControl::Instruct { request_id, action, text, model, .. }
            if *request_id == a.request_id && *action == a.action && *text == a.text && *model == a.model
    )
}

/// The `kind` and `requestId` of a direct-agent progress event.
fn progress_of(e: &Envelope) -> Option<(&str, &str)> {
    if e.event_type != EventType::TurnProgress || e.agent_id.as_deref() != Some(DIRECT_AGENT_ID) {
        return None;
    }
    let Payload::Inline { value } = &e.payload else {
        return None;
    };
    Some((
        value.get("kind")?.as_str()?,
        value.get("requestId")?.as_str()?,
    ))
}

/// Whether a session took the answer to the request: its word that it took one from the queue (issue 1375), or an `input-received` or
/// `input-ignored` for it. Issue 1519: a session that ignored it with `unknown-request` did not ask the question, or had closed it, so it took
/// nothing, whatever it wrote before; only an `input-received` of the session that asked says more.
pub(crate) fn took(events: &[Envelope], request_id: &str) -> bool {
    if said(events, request_id, &[PROGRESS_INPUT_RECEIVED]) {
        return true;
    }
    let unknown = |e: &Envelope| {
        progress_of(e) == Some((PROGRESS_INPUT_IGNORED, request_id))
            && matches!(&e.payload, Payload::Inline { value }
                if value.get("why").and_then(|w| w.as_str()) == Some(InputIgnoreWhy::UnknownRequest.as_str()))
    };
    !events.iter().any(unknown)
        && (wrote_taken(events, request_id) || said(events, request_id, &[PROGRESS_INPUT_IGNORED]))
}

/// The worker's event that it took the answer to the request from the queue (`answerTaken`).
fn wrote_taken(events: &[Envelope], request_id: &str) -> bool {
    events.iter().any(|e| {
        e.event_type == EventType::TurnProgress
            && e.agent_id.as_deref() == Some(DIRECT_AGENT_ID)
            && matches!(&e.payload, Payload::Inline { value }
                if value.get(ANSWER_TAKEN_MEMBER).and_then(|t| t.get("requestId")).and_then(|v| v.as_str()) == Some(request_id))
    })
}

/// Whether agentd said anything about the answer to the request, or closed the question (`input-closed`): it is not queued again.
pub(crate) fn acknowledged(events: &[Envelope], request_id: &str) -> bool {
    let any = [
        PROGRESS_INPUT_RECEIVED,
        PROGRESS_INPUT_IGNORED,
        PROGRESS_INPUT_CLOSED,
    ];
    wrote_taken(events, request_id) || said(events, request_id, &any)
}

fn said(events: &[Envelope], request_id: &str, kinds: &[&str]) -> bool {
    events
        .iter()
        .filter_map(progress_of)
        .any(|(kind, id)| id == request_id && kinds.contains(&kind))
}

/// Issue 1375: the harness event that says the service accepted the answer of `control` (`run.waiting`, kind `answer-accepted`): the
/// question's request id, which kind of answer it is and the time, never its text.
pub(crate) fn accepted_event(control: &ControlItem) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: new_ulid(),
        run_id: control.run_id.clone(),
        task_id: None,
        agent_id: None,
        seq: 0,
        ts: control.created_at.clone(),
        event_type: EventType::RunWaiting,
        authority: Authority::Harness,
        payload: Payload::Inline {
            value: serde_json::to_value(AnswerAcceptedPayload {
                kind: ANSWER_ACCEPTED_KIND.to_string(),
                request_id: control.control_id.clone(),
                action: stored_action(&control.control)
                    .map(word)
                    .unwrap_or_default(),
                accepted_at: control.created_at.clone(),
            })
            .unwrap_or_default(),
        },
    }
}

/// Issue 1375: where the stored answer `control` to `question` is, and the words every reader shows once the question closed without using it.
/// `events` are the direct agent's after the question and the newest of the harness; the one fold decides.
pub(crate) fn story_of(
    question: &Envelope,
    control: &ControlItem,
    events: &[Envelope],
) -> Option<(AnswerState, Option<String>)> {
    let accepted = accepted_event(control);
    let fold = fold_input(events.iter().chain([question, &accepted]));
    let state = fold.answer_to(&control.control_id)?.state;
    let unused = fold
        .closed
        .iter()
        .find(|c| c.request_id == control.control_id && !c.used_its_answer())
        .map(ham_core::input::closed_phrase);
    Some((state, unused))
}

/// Issue 1375: a question that nobody can answer any more although a session of the run works.
pub(crate) struct Closed {
    /// How it closed and what follows, in the words every reader shows.
    pub words: String,
    /// An earlier session asked it: the session that works does not know it.
    pub earlier: bool,
}

/// The direct agent's events before a question that are read to find the start of the session that asked it ([`started_in`]).
pub(crate) const START_SCAN_EVENTS: usize = 200;

/// Issue 1375: `question` is older than the session the Agent item is bound to: the service writes that session's start before its worker says
/// anything. The two times come from two clocks, so [`started_in`] can still say that this session asked it.
pub(crate) fn before_session(question: &Envelope, agent: &AgentItem) -> bool {
    let began = agent
        .generation_started_at
        .as_deref()
        .and_then(parse_utc_unix);
    agent.session_generation.is_some_and(|n| n > 1)
        && began
            .zip(parse_utc_unix(&question.ts))
            .is_some_and(|(began, asked)| asked < began)
}

/// Whether the worker of the session the Agent item is bound to wrote its start among `events`, those before a question: it asked the question then.
pub(crate) fn started_in(events: &[Envelope], agent: &AgentItem) -> bool {
    let session = agent.session_generation.map(u64::from);
    events.iter().any(|e| {
        e.event_type == EventType::TurnStarted
            && e.agent_id.as_deref() == Some(DIRECT_AGENT_ID)
            && matches!(&e.payload, Payload::Inline { value }
                if value.get("session").and_then(|n| n.as_u64()) == session)
    })
}

/// Issue 1375: whether `question` is closed, and [`Closed`] then; `None` while it is open, with or without an answer. `older`: an earlier session
/// asked it ([`before_session`], [`started_in`]). For the rest the worker's own words decide: its close of the question, a newer question, the start
/// of a later session. `events` are the direct agent's after the question, `harness` the newest of the service, and `stored` the answer the
/// question has.
pub(crate) fn closed_question(
    question: &Envelope,
    agent: &AgentItem,
    older: bool,
    events: &[Envelope],
    harness: &[Envelope],
    stored: Option<&ControlItem>,
) -> Option<Closed> {
    let id = question.event_id.as_str();
    let session = agent.session_generation.unwrap_or(1);
    let accepted = stored.map(accepted_event);
    let own = events.iter().chain([question]).chain(accepted.as_ref());
    let how_in = |fold: InputFold| {
        let open = fold.open.as_ref().is_some_and(|o| o.request_id == id)
            || fold.answered.as_ref().is_some_and(|a| a.request_id == id);
        // A question the fold keeps no more is one that newer questions replaced.
        let replaced = || (String::new(), ham_core::input::outcome_phrase("superseded"));
        (!open).then(|| {
            let mut closed = fold.closed.iter();
            closed
                .find(|c| c.request_id == id)
                .map(|c| (c.how.clone(), ham_core::input::closed_phrase(c)))
                .unwrap_or_else(replaced)
        })
    };
    let said = how_in(fold_input(own.clone()));
    let session_over = |(how, _): &(String, String)| {
        [CLOSED_SESSION_LOST, CLOSED_SESSION_ENDED].contains(&how.as_str())
    };
    if !older && !said.as_ref().is_some_and(session_over) {
        return said.map(|(_, words)| Closed {
            words,
            earlier: false,
        });
    }
    // The service's words say how the session that asked ended, and the start of the one that is bound closes what they leave open.
    let start = session_start(question, session.max(2));
    let told = fold_input(own.chain(harness).chain([&start]));
    how_in(told).map(|(_, words)| Closed {
        words,
        earlier: true,
    })
}

/// The start of session `session` of the run of `question`, as its worker writes it.
fn session_start(question: &Envelope, session: u32) -> Envelope {
    Envelope {
        event_id: new_ulid(),
        event_type: EventType::TurnStarted,
        payload: Payload::Inline {
            value: serde_json::json!({ "turn": 1, "session": session }),
        },
        ..question.clone()
    }
}

/// Issue 1375: what follows the run's session, as far as the service stores it. `End` and `Report` say that no session can take an answer any
/// more. Two records say so:
///
/// - its own newest word on the session the Agent item is at ([`SessionWord`], of the newest events of the harness shard): the run ends with it,
///   or only the test report is still made (issue 1507 refuses a message by the same event);
/// - the session's lease: no heartbeat for longer than [`SESSION_LOST_AFTER_S`], the rule by which the run machine calls a session lost, on a run
///   that starts no further session, because the user's cancel is recorded or because this session alone used the run's total time.
///
/// Anything else is no knowledge: a silent session of a run with time left is followed by a new one.
pub(crate) fn what_follows(
    run: &RunItem,
    agent: &AgentItem,
    word: &SessionWord,
    now: i64,
) -> Option<Follows> {
    let said = word.after(agent.session_generation.unwrap_or(1));
    if let Some(said) = said {
        // The service's word on the session is newer than what its lease tells. Once the user's cancel is recorded, the session that the word
        // announces does not start.
        let stopped = run.cancel_requested_at.is_some();
        return Some(if stopped { Follows::End } else { said });
    }
    let time = |t: &Option<String>| t.as_deref().and_then(parse_utc_unix);
    let began = time(&agent.generation_started_at);
    // A session that has sent no heartbeat yet is counted from its start, as the run machine counts it.
    let heard = time(&agent.heartbeat_at).into_iter().chain(began).max()?;
    if now.saturating_sub(heard) <= i64::try_from(SESSION_LOST_AFTER_S).unwrap_or(i64::MAX) {
        return None;
    }
    let total = i64::from(run.max_run_s.unwrap_or(DEFAULT_MAX_RUN_S));
    let ends =
        run.cancel_requested_at.is_some() || began.is_some_and(|b| now.saturating_sub(b) >= total);
    ends.then_some(Follows::End)
}

/// Issue 1375: the refusal of an answer once [`what_follows`] says that no session can take it; `None` while one may.
pub(crate) fn no_taker(
    run: &RunItem,
    follows: Option<Follows>,
    word: &SessionWord,
) -> Option<String> {
    match follows? {
        Follows::Session => None,
        Follows::Report => Some(ham_core::session_end::TEST_REPORT_ANSWER.to_string()),
        Follows::End => Some(ham_core::input::no_session_planned(
            &run.run_id,
            run.cancel_requested_at.is_some(),
            word.delivers_nothing,
        )),
    }
}

/// What the last question of an active run is, as its summary says it: at most one of the two is set (issue 1375).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Asked {
    /// The open blocking question.
    pub open: Option<NeedsInputBrief>,
    /// The question that has an answer and is not closed.
    pub answered: Option<AnsweredInputBrief>,
}

/// The last question in these events (oldest first), as the run list shows it. A non-blocking notice is not a question.
pub(crate) fn asked_in(events: &[Envelope]) -> Asked {
    // The agent's own events, and the harness's: the fold reads the end of the run and the loss of a session from the second.
    let direct: Vec<&Envelope> = events
        .iter()
        .filter(|e| {
            e.agent_id.as_deref() == Some(DIRECT_AGENT_ID) || e.authority == Authority::Harness
        })
        .collect();
    let fold = fold_input(direct);
    Asked {
        open: fold
            .open
            .filter(|o| o.payload.blocking)
            .map(|o| NeedsInputBrief {
                request_id: o.request_id,
                reason: o.payload.reason,
                title: o.payload.title,
                expires_at: o.payload.expires_at,
            }),
        answered: fold.answered.map(|q| AnsweredInputBrief {
            request_id: q.request_id,
            action: q.answer.action,
            accepted_at: q.answer.at,
            state: q.answer.state.as_str().to_string(),
        }),
    }
}

/// The newest event of the tail read of the direct agent's shard: its id and its `ts`, from the same record (issue 1350).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewestEvent {
    pub event_id: String,
    pub ts: String,
}

/// What [`active_tail`] gives.
pub(crate) type Tail = (Asked, Option<NewestEvent>);

/// What one tail read of an active run's direct-agent shard gives the run list: its last question (`needsInput` while it is open,
/// `answeredInput` once it has an answer), folded, and the newest event (its `ts` is the run's last activity; issue 1350: its id and `ts` are the summary's `progress`).
/// Issue 1548: a page of the list takes the events as they were up to a second ago, a read of one run (`fresh`) as they are now.
pub(crate) async fn active_tail<S: Store>(
    store: &S,
    run_id: &str,
    fresh: bool,
) -> Result<Tail, StoreError> {
    let tail = async |shard, limit| {
        if fresh {
            store.latest_events(run_id, shard, limit).await
        } else {
            store.recent_events(run_id, shard, limit).await
        }
    };
    let mut events = tail(direct_shard(), TAIL_EVENTS).await?;
    let newest = events.last().map(|e| NewestEvent {
        event_id: e.event_id.clone(),
        ts: e.ts.clone(),
    });
    let mut asked = asked_in(&events);
    // A question whose session the service has marked lost is over, and no engine knows its request id. The start of the next
    // session is among the agent's events and closes it in the fold; until that session starts, only the service's word says so, and
    // that is on the harness shard. It is read for a run that shows a question only, so a run without one costs one read as before.
    // Issue 1375: the service's word that it accepted an answer is on that shard too.
    if asked != Asked::default() {
        let service = event_shard(Authority::Harness, None);
        events.extend(tail(service, HARNESS_TAIL_EVENTS).await?);
        asked = asked_in(&events);
    }
    Ok((asked, newest))
}

/// The newest events of the service itself about the run, oldest first.
pub(crate) async fn harness_tail<S: Store>(
    store: &S,
    run_id: &str,
) -> Result<Vec<Envelope>, StoreError> {
    let shard = event_shard(Authority::Harness, None);
    store
        .latest_events(run_id, shard, HARNESS_TAIL_EVENTS)
        .await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use harness_protocol::api::v1::InputAnswer;
    use harness_protocol::direct_input::InstructOrigin;
    use harness_protocol::envelope::SCHEMA_VERSION;
    use serde_json::{Value, json};

    const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
    const REQ: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";

    fn question() -> Value {
        json!({"turn": 1, "kind": "needs-input", "requestId": REQ, "reason": "engine_stop", "title": "t",
               "blocking": true, "options": ["finish"], "canContinue": true, "waitS": 1800,
               "expiresAt": "2026-10-15T14:11:07Z"})
    }

    fn event(f: impl FnOnce(&mut Envelope)) -> Envelope {
        let mut e = Envelope {
            schema_version: SCHEMA_VERSION,
            event_id: REQ.into(),
            run_id: RUN.into(),
            task_id: None,
            agent_id: Some("direct".into()),
            seq: 1,
            ts: "2026-10-15T13:41:07Z".into(),
            event_type: EventType::TurnProgress,
            authority: Authority::Agent,
            payload: Payload::Inline { value: question() },
        };
        f(&mut e);
        e
    }

    fn refused(r: Result<NeedsInputPayload, Reply>) -> (u16, String) {
        let reply = r.unwrap_err();
        (reply.0.status, reply.0.body)
    }

    #[test]
    fn a_question_is_admitted_only_as_the_blocking_needs_input_event_of_this_run() {
        assert_eq!(admit(RUN, Some(&event(|_| {}))).unwrap().request_id, REQ);
        let wrong: Vec<Envelope> = vec![
            event(|e| e.run_id = "01K5ZQ4T8M3N6P7R9S0V1W2X4Z".into()),
            event(|e| e.event_type = EventType::ToolSummary),
            event(|e| e.authority = Authority::Harness),
            event(|e| e.agent_id = Some("planner".into())),
            event(|e| {
                e.payload = Payload::ClaimCheck {
                    s3_uri: "s3://b/k".into(),
                    sha256: "ab".repeat(32),
                    size_bytes: 1,
                }
            }),
            event(|e| {
                e.payload = Payload::Inline {
                    value: json!({"kind": "needs-input"}),
                }
            }),
            event(|e| {
                let mut v = question();
                v["kind"] = json!("input-received");
                e.payload = Payload::Inline { value: v };
            }),
            event(|e| {
                let mut v = question();
                v["blocking"] = json!(false);
                e.payload = Payload::Inline { value: v };
            }),
            event(|e| {
                let mut v = question();
                v["requestId"] = json!("01M5B8T4W2N6QJ3C7D9EH1FZ0A");
                e.payload = Payload::Inline { value: v };
            }),
        ];
        for (n, e) in wrong.iter().enumerate() {
            let (status, body) = refused(admit(RUN, Some(e)));
            assert_eq!(status, 404, "case {n}: {body}");
            assert!(body.contains("no-such-request"), "case {n}: {body}");
        }
        assert_eq!(refused(admit(RUN, None)).0, 404);
    }

    #[test]
    fn only_an_instruct_control_is_an_answer() {
        let cancel = PendingControl::Cancel;
        assert_eq!(stored_action(&cancel), None);
        let answer = InputAnswer {
            request_id: REQ.into(),
            action: InstructAction::Finish,
            text: None,
            model: None,
        };
        assert!(!same_answer(&cancel, &answer));
        let instruct = PendingControl::Instruct {
            request_id: REQ.into(),
            action: InstructAction::Finish,
            text: None,
            model: None,
            origin: InstructOrigin::User,
        };
        assert_eq!(stored_action(&instruct), Some(InstructAction::Finish));
        assert!(same_answer(&instruct, &answer));
    }

    #[test]
    fn an_acknowledgement_is_a_direct_agent_progress_event_naming_the_request() {
        let ack = |f: &dyn Fn(&mut Envelope)| {
            vec![event(|e| {
                e.payload = Payload::Inline {
                    value: json!({"kind": "input-received", "requestId": REQ}),
                };
                f(e);
            })]
        };
        assert!(acknowledged(&ack(&|_| {}), REQ));
        assert!(!acknowledged(
            &ack(&|e| e.agent_id = Some("planner".into())),
            REQ
        ));
        assert!(!acknowledged(
            &ack(&|e| e.event_type = EventType::ToolSummary),
            REQ
        ));
        assert!(!acknowledged(
            &ack(&|e| {
                e.payload = Payload::ClaimCheck {
                    s3_uri: "s3://b/k".into(),
                    sha256: "ab".repeat(32),
                    size_bytes: 1,
                }
            }),
            REQ
        ));
        assert!(!acknowledged(
            &ack(&|e| e.payload = Payload::Inline {
                value: json!({"requestId": REQ})
            }),
            REQ
        ));
        assert!(!acknowledged(
            &ack(&|e| e.payload = Payload::Inline {
                value: json!({"kind": "input-received"})
            }),
            REQ
        ));
    }

    #[test]
    fn the_catalog_check_names_the_refusal_code() {
        assert!(check_model("us.anthropic.claude-opus-5-5").is_ok());
        assert!(check_model("global.anthropic.claude-opus-5-5").is_ok());
        let (status, body) = {
            let r = check_model("nope").unwrap_err();
            (r.0.status, r.0.body)
        };
        assert_eq!(status, 422);
        assert!(body.contains("unknown-model"), "{body}");
    }
}
