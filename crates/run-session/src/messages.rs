//! Issue 1507: the user's messages across the sessions of a run. The end of a session is not the end of a run: agentd seals the run only
//! when its session ends it, and run-session, which decides whether another session comes, does the rest.
//!
//! * [`before_session`], in `start-session` of a later session, before the Agent item moves to it: what waits goes to that session and a
//!   seal of a session before is opened (`Ledger::next_session`: only while the run is active and not cancelled). It is the one place
//!   that opens a seal. A report session starts no engine that could take a message, so its start closes the run instead.
//! * `next-slice` closes the run with the decision that no session follows, and `plan-delivery` closes one whose session handed over
//!   when no decision was stored. `finalize::end_session` closes every run at its end, as before.
//! * [`not_delivered`]: the run's end names the messages a seal or the close rejected that the worker's summary does not name.

use crate::error::RunSessionError;
use crate::ops::Deps;
use crate::ports::{Res, Store};
use harness_protocol::direct::{DirectObservation, MAX_DIRECT_OBSERVATIONS};
use harness_protocol::messages::{MessageState, MessagesPage, RejectReason};
use message_ledger::NextSession;

/// The messages of `page` that ended rejected because the run was sealed, in the order they were admitted.
pub fn sealed_ids(page: &MessagesPage) -> Vec<String> {
    page.messages
        .iter()
        .filter(|m| m.state == MessageState::Rejected && m.reason == Some(RejectReason::RunSealed))
        .map(|m| m.message_id.clone())
        .collect()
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
    // A message may ask for a model: its switch was handed out once, to the worker before.
    for id in &waiting {
        deps.store.rearm_switch(run_id, id).await?;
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

/// `named` (the worker's observations) and one for each message of the run that was rejected as sealed and that `named` leaves out, within
/// the list's bound. The names are a help to the reader: a read that fails is one log line and never fails the delivery.
pub(crate) async fn not_delivered<S: Store>(
    store: &S,
    run_id: &str,
    mut named: Vec<DirectObservation>,
) -> Vec<DirectObservation> {
    match store.sealed_messages(run_id).await {
        Ok(ids) => {
            for id in ids {
                if named.len() >= MAX_DIRECT_OBSERVATIONS {
                    break;
                }
                if named.iter().all(|o| o.message_id.as_deref() != Some(&id)) {
                    named.push(DirectObservation::message_not_delivered(
                        &id,
                        MessageState::Rejected,
                        Some(RejectReason::RunSealed),
                    ));
                }
            }
        }
        Err(e) => println!(
            "{}",
            serde_json::json!({ "warning": "messages-not-delivered", "runId": run_id, "reason": e.to_string() })
        ),
    }
    named
}
