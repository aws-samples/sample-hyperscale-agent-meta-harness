//! `POST /v1/runs/{runId}/watch/ack` (issue 1245, protocol 1.82.0): a reader of a coordinator's watch session acknowledges one transition
//! of a run, so later watches of the session leave it out. The stage keeps the acknowledgments on the Run item (`watchAcks`), each id once
//! and at most [`MAX_WATCH_ACKS`] per run, so they survive the reader: a watch that starts later reads them with the run.
//!
//! In order: the owner check of every run route (a controller of the stage passes it, issue 1396; another caller's run, a missing one and an id that is no ULID answer 404 alike, before
//! anything else is read); the body (`WatchAckRequest`, strict); a `session` the rule of [`check_watch_session`] refuses is 400 with the
//! rule and without the name; a `transitionId` that is no ULID is 400; a run whose `watchSession` is
//! absent or another name is 409 `not-watched`; then one conditional update of the one attribute ([`Store::record_watch_ack`]). The same id
//! again is 200 with `recorded: false`, and a run that holds [`MAX_WATCH_ACKS`] ids refuses a new one with 409 `watch-acks-full`.
//! The answer and the log name the run, the session and the id; no account, ARN or link.

use crate::body::parse_body;
use crate::handler::{
    Blobs, Deps, Execution, Reply, Store, StoreError, V1Request, error, json, not_found, owned,
    unavailable, with_write_line,
};
use harness_protocol::common::is_ulid;
use harness_protocol::session_watch::{
    MAX_WATCH_ACKS, WatchAckRequest, WatchAckResponse, check_watch_session,
};

/// What [`Store::record_watch_ack`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AckWrite {
    /// The id is new: it is stored at the end of the list, which now reads `acks`.
    Recorded(Vec<String>),
    /// The id was stored before; nothing was written.
    Known(Vec<String>),
    /// The run holds [`MAX_WATCH_ACKS`] ids and not this one; nothing was written.
    Full,
    /// The run names no session, or another one; nothing was written.
    NotWatched,
}

fn not_watched(run_id: &str, session: &str) -> Reply {
    error(
        409,
        "not-watched",
        &format!(
            "run {run_id} was not started in watch session {session}; a run joins a session with --session <name> on its start"
        ),
    )
}

pub(crate) async fn ack<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    run_id: &str,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let who = deps.caller(caller);
    let run = match owned(&deps.store, run_id, who).await {
        Ok(Some(run)) => run,
        Ok(None) => return not_found(&format!("no run {run_id} for this caller")),
        Err(e) => return unavailable(&e, "retry"),
    };
    // Issue 1396: a controller's acknowledgment on another owner's run is one log line under the acting role.
    let reply = ack_run(req, &run, deps).await;
    with_write_line(reply, who, "POST /v1/runs/{runId}/watch/ack", &run)
}

/// [`ack`] once the run is read.
async fn ack_run<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    run: &harness_protocol::store::RunItem,
    deps: &Deps<S, B, E>,
) -> Reply {
    let run_id = run.run_id.as_str();
    let body: WatchAckRequest = match parse_body("WatchAckRequest", &req.body) {
        Ok(b) => b,
        Err(reply) => return reply,
    };
    // The name is checked before anything else of the body, with the one rule of every name; the refusal does not repeat it, and every
    // later answer and log line names only a name that passed.
    if let Err(rule) = check_watch_session(&body.session) {
        return error(400, "bad-request", &format!("session: {rule}"));
    }
    if !is_ulid(&body.transition_id) {
        return error(
            400,
            "bad-request",
            "transitionId is the id of a transition as ham watch --session prints it: 26 characters",
        );
    }
    if run.watch_session.as_deref() != Some(body.session.as_str()) {
        return not_watched(run_id, &body.session);
    }
    let written = deps
        .store
        .record_watch_ack(run_id, &body.session, &body.transition_id)
        .await;
    let (recorded, acks) = match written {
        Ok(AckWrite::Recorded(acks)) => (true, acks),
        Ok(AckWrite::Known(acks)) => (false, acks),
        Ok(AckWrite::Full) => {
            return error(
                409,
                "watch-acks-full",
                &format!(
                    "run {run_id} holds {MAX_WATCH_ACKS} acknowledged transitions, the most a run keeps; nothing was recorded"
                ),
            );
        }
        Ok(AckWrite::NotWatched) => return not_watched(run_id, &body.session),
        Err(e @ StoreError::NotSetUp(_)) => {
            let (reply, _) = error(
                501,
                "not-implemented",
                "this stage cannot record an acknowledgment",
            );
            return (reply, vec![format!("watch ack of run {run_id}: {e}")]);
        }
        Err(e) => return unavailable(&e, "retry"),
    };
    let (reply, mut logs) = json(
        200,
        &WatchAckResponse {
            run_id: run_id.to_string(),
            session: body.session.clone(),
            transition_id: body.transition_id.clone(),
            recorded,
            acks,
        },
    );
    logs.push(format!(
        "watch ack: run {run_id} session {} transition {} recorded={recorded}",
        body.session, body.transition_id
    ));
    (reply, logs)
}
