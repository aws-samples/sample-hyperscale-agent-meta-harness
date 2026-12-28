//! Issue 1507: the user's messages across the sessions of a run. The end of a session is not the end of a run: agentd seals the run only
//! when its session ends it, and run-session, which decides whether another session comes, does the rest.
//!
//! * [`before_session`], in `start-session` of a later session, before the Agent item moves to it: what waits goes to that session and a
//!   seal of a session before is opened (`Ledger::next_session`: only while the run is active and not cancelled). It is the one place
//!   that opens a seal. A report session starts no engine that could take a message, so its start closes the run instead
//!   ([`close_report_session`] when the ledger failed there).
//! * `next-slice` closes the run with the decision that no session follows, and `plan-delivery` closes one whose session handed over
//!   when no decision was stored. `finalize`, `mark-blocked` and the clean-up close every run at its end.
//!   A ledger that cannot be read or written costs no session: the start tries again and then goes on
//!   ([`open_for_session`]), and an event of the service says that admission stays as it was until the next session starts.
//! * [`not_delivered`]: the run's end names each message that no engine is known to have got ([`undelivered`]) and that the worker's summary
//!   does not name, and says how many more there are.
//! * [`close_before_delivery`]: a ledger that fails holds no finished work back; `finalize` closes it again.

use crate::error::RunSessionError;
use crate::ops::Deps;
use crate::ports::{Res, Store};
use harness_protocol::direct::{
    DIRECT_AGENT_ID, DirectObservation, DirectObservationKind, MAX_DIRECT_OBSERVATIONS,
};
use harness_protocol::messages::{MessageState, MessageView, MessagesPage, RejectReason};
use message_ledger::NextSession;
use std::time::Duration;

/// What the end of a run says of each message of `page` that no engine is known to have got (issue 1525), in the order they were admitted: one
/// that was rejected, but for the user's own cancel, one that failed, and one that a session took and never answered for.
pub fn undelivered(page: &MessagesPage) -> Vec<DirectObservation> {
    page.messages.iter().filter_map(undelivered_words).collect()
}

fn undelivered_words(m: &MessageView) -> Option<DirectObservation> {
    let mut o = DirectObservation::message_not_delivered(&m.message_id, m.state, m.reason);
    let detail = m.detail.as_deref();
    let said = match m.state {
        MessageState::Rejected if m.reason != Some(RejectReason::RunCancelled) => return Some(o),
        MessageState::Failed => {
            format!("was not delivered: {}", detail.unwrap_or("it was not sent"))
        }
        MessageState::DeliveryUnknown => format!(
            "may not have been delivered: a session had taken it, and {}",
            detail.unwrap_or("that session ended before it said more")
        ),
        _ => return None,
    };
    // A detail that the rules of an observation refuse is left out; the message is named all the same.
    let plain = std::mem::replace(&mut o.text, format!("Message {} {said}.", m.message_id));
    if !o.is_valid() {
        o.text = plain;
    }
    Some(o)
}

/// A later session is about to start. `seen` is the worker that held the messages before the caller read that the Agent item is still at
/// the session before, so an attempt that another one overtook never takes a claim from the live session. A run that is over or cancelled
/// is left as it is: the checks of the start that follow refuse the session.
pub async fn before_session<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    session: u32,
    report_only: bool,
    seen: Option<&str>,
) -> Res<()>
where
    S: Store,
{
    if report_only {
        return deps.store.close_messages(run_id).await;
    }
    let (opened, waiting, delivery_unknown) = match deps
        .store
        .next_session_messages(run_id, seen)
        .await?
    {
        NextSession::Ready {
            opened,
            waiting,
            delivery_unknown,
        } => (opened, waiting, delivery_unknown),
        NextSession::RunOver => return Ok(()),
        // A late report of the session before, or an attempt that overtook this one: the retry reads which it is.
        NextSession::NewerWorker => {
            return Err(RunSessionError::Conflict(format!(
                "another worker of run {run_id} reported itself while session {session} was starting"
            )));
        }
    };
    // A message may ask for a model: its switch was handed out once, to the worker before. The run is open by now, so a switch that cannot
    // be handed out again is one log line: the message goes out on the run's model, and the worker says so in its log.
    for id in &waiting {
        let again = || deps.store.rearm_switch(run_id, id);
        let pause = Duration::from_millis;
        let (min, max) = (pause(PAUSES[0].0), pause(PAUSES[0].1));
        if let Err(e) = crate::tag_run::retry_once_after(min, max, again).await {
            println!(
                "{}",
                serde_json::json!({"warning": "message-model-switch", "runId": run_id, "messageId": id, "reason": e.to_string()})
            );
        }
    }
    if opened || !waiting.is_empty() || delivery_unknown > 0 {
        println!(
            "{}",
            serde_json::json!({"function": "run-session", "op": "start-session", "runId": run_id, "session": session,
                "messages": {"sealOpened": opened, "waiting": waiting.len(), "deliveryUnknown": delivery_unknown}})
        );
    }
    Ok(())
}

/// The pauses between the tries of a start to open the run to messages.
const PAUSES: [(u64, u64); 2] = [(200, 400), (800, 1_200)];

/// [`before_session`] for a start that a ledger which cannot be reached, or a sealed run with a message item that cannot be read, must not
/// fail: it is tried again after each of [`PAUSES`], and then the start goes on. Admission stays as it was, one event of the service says so, so that a
/// refusal does not call the run ended ([`ham_core::session_end::NOT_OPENED_WORDS`]), and the start of the next session opens it. A
/// conflict is still the start's error, which the machine retries. `seen` is the worker the caller read before the Agent item, or that
/// read's error.
///
/// All of it comes before the Agent item moves: a start that fails later and is tried again finds the item moved and asks nothing. A try
/// that has to read the worker again reads the Agent item after it: only while that item is still at the session before is the worker not
/// the one of the session that starts.
pub async fn open_for_session<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    session: u32,
    report_only: bool,
    mut seen: Res<Option<String>>,
) -> Res<()>
where
    S: Store,
{
    let mut pauses = PAUSES.iter();
    let reason = loop {
        let tried = match &seen {
            Ok(worker) => {
                before_session(deps, run_id, session, report_only, worker.as_deref()).await
            }
            Err(e) => Err(e.clone()),
        };
        let Err(RunSessionError::Unavailable(reason)) = tried else {
            return tried;
        };
        let Some((min, max)) = pauses.next() else {
            break reason;
        };
        let pause = Duration::from_millis;
        tokio::time::sleep(crate::utility::jitter(pause(*min), pause(*max))).await;
        if seen.is_err() {
            seen = deps.store.message_worker(run_id).await;
            let agent = deps.store.get_agent(run_id, DIRECT_AGENT_ID).await?;
            if agent.and_then(|a| a.session_generation) != Some(session - 1) {
                return Err(RunSessionError::Conflict(format!(
                    "the Agent item of run {run_id} moved while session {session} was starting"
                )));
            }
        }
    };
    println!(
        "{}",
        serde_json::json!({"warning": "messages-not-opened", "runId": run_id, "session": session, "reason": reason})
    );
    // A report session takes no message, and the refusal says so in words of its own. When its close failed here, the run may still be open:
    // the start closes it once the session is invoked ([`close_report_session`]).
    if report_only {
        return Ok(());
    }
    let event = crate::events::messages_closed(run_id, deps.cfg.now_ms(), session);
    if let Err(e) = deps.store.put_event(&event).await {
        println!(
            "{}",
            serde_json::json!({"warning": "messages-closed-event", "runId": run_id, "session": session, "reason": e.to_string()})
        );
    }
    Ok(())
}

/// Issue 1510: closes the run at its end, and adds to `named` (the plan's observations) what the plan could not name because the ledger was down
/// or a message came later. It reads what the ledger holds after the close, so a try that is asked again names the same messages.
pub(crate) async fn close_and_name<S: Store>(
    store: &S,
    run_id: &str,
    named: Vec<DirectObservation>,
) -> (Res<()>, Vec<DirectObservation>) {
    let closed = store.close_messages(run_id).await;
    let named = not_delivered(store, run_id, named).await;
    (closed, named)
}

/// Issue 1510: a report session was invoked: the run is closed now when the close of [`open_for_session`] failed, or when that ran in an
/// attempt before this one, also when that attempt failed after the invoke. A close that was done already writes nothing. One that fails
/// again costs no session and loses no message: no engine runs that could take one, and the decision after the session or its delivery
/// closes the run and names what waited.
pub(crate) async fn close_report_session<S: Store>(store: &S, run_id: &str) {
    if let Err(e) = store.close_messages(run_id).await {
        not_closed(run_id, &e);
    }
}

fn not_closed(run_id: &str, e: &RunSessionError) {
    println!(
        "{}",
        serde_json::json!({"warning": "messages-not-closed", "runId": run_id, "reason": e.to_string()})
    );
}

/// Issue 1510: closes the run to messages before its delivery is planned. The ledger is asked again after each of [`PAUSES`], and then the
/// delivery goes on without it, with one log line: `finalize` closes the run again and fails until the ledger answers, so what is open then
/// ends there.
pub(crate) async fn close_before_delivery<S: Store>(store: &S, run_id: &str) {
    let mut pauses = PAUSES.iter();
    while let Err(e) = store.close_messages(run_id).await {
        let Some((min, max)) = pauses.next() else {
            not_closed(run_id, &e);
            return;
        };
        let pause = Duration::from_millis;
        tokio::time::sleep(crate::utility::jitter(pause(*min), pause(*max))).await;
    }
}

/// The observations of a run that ends blocked: the messages its close rejected, also when the delivery plan failed or was made before one
/// of them came, and what the plan says of messages that ended for another reason. A read that fails leaves the plan's own.
pub(crate) async fn not_delivered_blocked<S: Store>(
    store: &S,
    run_id: &str,
    plan: Option<&serde_json::Value>,
) -> Vec<DirectObservation> {
    let named = plan.and_then(|p| p.get("observations")).cloned();
    let mut named: Vec<DirectObservation> =
        serde_json::from_value(named.unwrap_or_default()).unwrap_or_default();
    named.retain(|o| o.kind == DirectObservationKind::MessageNotDelivered);
    let sealed = RejectReason::RunSealed.word();
    match store.sealed_messages(run_id).await {
        Ok(lost) => {
            named.retain(|o| o.message_reason.as_deref() != Some(sealed));
            name_all(run_id, named, lost)
        }
        Err(e) => {
            names_not_read(run_id, &e);
            named
        }
    }
}

/// Says in the last of `named` that has room for it how many more messages were not delivered, and the command that lists them.
fn and_more(run_id: &str, named: &mut [DirectObservation], more: usize) {
    let lists = format!("`ham say {run_id} --status` lists them");
    for o in named.iter_mut().rev() {
        let text = o.text.trim_end_matches('.');
        let mut said = o.clone();
        said.text = if o.kind == DirectObservationKind::MessageNotDelivered {
            format!("{text}; and {more} more; {lists}")
        } else {
            format!("{text}. Messages not delivered: {more}; {lists}")
        };
        if said.is_valid() {
            *o = said;
            return;
        }
    }
}

/// Takes a count that [`and_more`] wrote into `named` before out again (issue 1510): the plan's list is counted anew at the run's end.
fn without_count(run_id: &str, named: &mut [DirectObservation]) {
    let lists = format!("; `ham say {run_id} --status` lists them");
    for o in named {
        let Some(head) = o.text.strip_suffix(&lists) else {
            continue;
        };
        let head = head.trim_end_matches(" more");
        let head = head.trim_end_matches(|c: char| c.is_ascii_digit());
        let text = head
            .strip_suffix("; and ")
            .or_else(|| head.strip_suffix(". Messages not delivered: "));
        if let Some(text) = text {
            o.text = format!("{text}.");
        }
    }
}

/// `named` and each of `lost` whose message it leaves out, within the list's bound, with the count of the rest ([`and_more`]).
fn name_all(
    run_id: &str,
    mut named: Vec<DirectObservation>,
    mut lost: Vec<DirectObservation>,
) -> Vec<DirectObservation> {
    without_count(run_id, &mut named);
    lost.retain(|l| named.iter().all(|o| o.message_id != l.message_id));
    let room = MAX_DIRECT_OBSERVATIONS.saturating_sub(named.len());
    let more = lost.len().saturating_sub(room);
    named.extend(lost.into_iter().take(room));
    if more > 0 {
        and_more(run_id, &mut named, more);
    }
    named
}

fn names_not_read(run_id: &str, e: &RunSessionError) {
    println!(
        "{}",
        serde_json::json!({ "warning": "messages-not-delivered", "runId": run_id, "reason": e.to_string() })
    );
}

/// `named` (the worker's observations) and one for each message of the run that no engine got ([`undelivered`]) and that `named` leaves out,
/// within the list's bound; the last one then says how many more there are ([`and_more`]). The names are a help to the reader: a read that fails is
/// one log line and never fails the delivery.
pub(crate) async fn not_delivered<S: Store>(
    store: &S,
    run_id: &str,
    named: Vec<DirectObservation>,
) -> Vec<DirectObservation> {
    match store.sealed_messages(run_id).await {
        Ok(lost) => name_all(run_id, named, lost),
        Err(e) => {
            names_not_read(run_id, &e);
            named
        }
    }
}
