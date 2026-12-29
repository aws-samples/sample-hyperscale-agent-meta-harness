//! `POST /v1/runs/{runId}/retry`: a run that ended `blocked` is started again with the request it was started with.
//!
//! A blocked run ended before it delivered anything, so it has no bundle to follow up from (`continueFrom` answers 409 `no-delivered-head`),
//! and the run rows hold no prompt, rules, switches or attachments for the client to resend. The one full copy of the request is the object
//! `runs/<id>/input/request.json`, so this route reads it, holds it to what a fresh start is held to ([`crate::direct::prepare`]: the model list,
//! the rules, the limits, and for a follow-up its base run and head), and starts a new run whose stored request is the same request: the
//! canonical form of the stored one, which is the very bytes for a request this service stored. One member may differ: for a
//! follow-up, `prepare` decides again whether the worker takes the lifecycle records of the source run out of the work tree. A stored
//! `true` is never copied (the rule gives it afresh or not at all), the user's own `false` is kept, and a request that held no member
//! gets what the rule gives then. The claim of the key is compared without that member, so a repeat of a retry returns the run the first
//! call started whatever the rule says now.
//!
//! The new run's Run item names the blocked run in `continueFrom`, which the run rows and the detail return. That is a link between two runs and
//! nothing more: the stored request keeps its own `continueFrom` (with its resolved head) when the blocked run was itself a follow-up, and
//! carries none when it was an ordinary run, so agentd starts the new run exactly as it started the blocked one. The retry also inherits the
//! tags the person put on the blocked run, as that run holds them: for a stored request with `tags`, `start_prepared` (`direct::Link::Again`)
//! copies the blocked run's lists and adds nothing; otherwise run-session's tag step reads the Run item's link and copies them.
//!
//! The client chooses the `Idempotency-Key`. `ham` sends `retry-<blocked run id>`, so a repeat or a second press returns the run the first retry
//! started, and the terminal app starts one retry per blocked run; if that retry blocks, the retry of the new run is the next. The service holds
//! each key to one run and does not limit the keys a caller may use. The claim compares a hash of the blocked run's id with the request, so the key
//! of one blocked run never returns the run of another, and a key used for a fresh start never returns a retry.
//! Every refusal comes before the claim, so a refused retry leaves nothing behind and the same key works once the cause is gone. A repeat of a
//! retry that succeeded is checked again like a fresh start before its claim is read, so a repeat after the stage dropped the model answers the
//! refusal; the first retry's run stays in the run list.

use crate::direct;
use crate::handler::{
    Blobs, Deps, Execution, Reply, Store, V1Request, error, not_found, owned, unavailable,
    valid_idempotency_key, with_write_line,
};
use crate::ids::sha256_hex;
use ham_core::attachments::{UPLOADS_NOT_CARRIED, uploads_not_carried};
use ham_core::run_index::status_word;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::s3;

pub(crate) const RETRY: &str = "retry with the same Idempotency-Key";

/// The most bytes of a stored request the route reads. A request this service accepted is at most `MAX_REQUEST_BYTES` (6,225,920) long, the size
/// it has in the Lambda event, which is never less than the size of the stored JSON.
const MAX_STORED_REQUEST_BYTES: u64 = 8 * 1024 * 1024;

/// The stored request of `run_id`, for a route that starts it again; `unreadable` words an object that is absent, too large or no request.
pub(crate) async fn stored_request<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    deps: &Deps<S, B, E>,
    unreadable: fn(&str, &str) -> Reply,
) -> Result<StartDirectRunRequest, Reply> {
    let object = match deps
        .blobs
        .read_prefix(&s3::request_key(run_id), MAX_STORED_REQUEST_BYTES)
        .await
    {
        Ok(Some(o)) => o,
        Ok(None) => return Err(unreadable(run_id, "the object is absent")),
        // The role's grant, or the store: the caller retries with the same key, which nothing has claimed yet.
        Err(e) => return Err(unavailable(&e, RETRY)),
    };
    if object.size > object.bytes.len() as u64 {
        return Err(unreadable(
            run_id,
            "the object is larger than the route reads",
        ));
    }
    serde_json::from_slice(&object.bytes).map_err(|e| {
        let (kind, line, column) = (e.classify(), e.line(), e.column());
        unreadable(run_id, &format!("{kind:?} at line {line} column {column}"))
    })
}

/// 422 for a request that is missing, too large, or not a request this build reads. The answer names the run and nothing of the content; the
/// cause (its kind and place, never the text) goes to the log.
fn unreadable(run_id: &str, cause: &str) -> Reply {
    let (reply, _) = error(
        422,
        "stored-request-unreadable",
        &format!(
            "the stored request of run {run_id} cannot be read, so the run cannot be started again; start a new run with the same prompt instead"
        ),
    );
    (reply, vec![format!("retry {run_id}: {cause}")])
}

/// What the claim of a retry compares: the blocked run's id and the request, behind a tag that no fresh start's hash (the request alone) can equal.
fn claim_hash(blocked: &str, canonical: &[u8]) -> String {
    let mut tagged = Vec::with_capacity(canonical.len() + blocked.len() + 8);
    tagged.extend_from_slice(b"retry\0");
    tagged.extend_from_slice(blocked.as_bytes());
    tagged.push(0);
    tagged.extend_from_slice(canonical);
    sha256_hex(&tagged)
}

/// `POST /v1/runs/{runId}/retry`: 201 with the new run (`StartRunResponse`), the same answer to every repeat of the key.
pub(crate) async fn retry<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    run_id: &str,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let Some(key) = req.headers.get("idempotency-key") else {
        return error(
            400,
            "idempotency-key-required",
            "POST /v1/runs/{runId}/retry needs an Idempotency-Key header",
        );
    };
    if !valid_idempotency_key(key) {
        return error(
            400,
            "bad-request",
            "Idempotency-Key must be 1-128 visible ASCII characters",
        );
    }
    // The caller's own run (any run for a controller of the stage, issue 1396), or "no such run": another caller's run and a missing one answer alike, and nothing is read before this is known.
    let source = match owned(&deps.store, run_id, deps.caller(caller)).await {
        Ok(Some(run)) => run,
        Ok(None) => return not_found(&format!("no run {run_id} for this caller")),
        Err(e) => return unavailable(&e, RETRY),
    };
    match source.status {
        GoalStatus::Blocked => {}
        GoalStatus::Active => {
            return error(
                409,
                "run-active",
                &format!("run {run_id} has not ended; a retry starts a blocked run again"),
            );
        }
        other => {
            let hint = match other {
                GoalStatus::Complete => "; a follow-up continues from the code it delivered",
                GoalStatus::Paused | GoalStatus::Stalled => {
                    "; resume continues it from the code it delivered"
                }
                _ => "",
            };
            return error(
                409,
                "run-not-blocked",
                &format!(
                    "run {run_id} is {}; only a blocked run can be retried{hint}",
                    status_word(other)
                ),
            );
        }
    }
    let mut stored = match stored_request(run_id, deps, unreadable).await {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    // Issue 773: the stage's test-account access is asked for by each run when it starts; a retry never inherits the blocked run's, so the
    // new run, its stored request and the claim hold none.
    stored.test_account = None;
    // Issue 1146: the files of `uploads` sit under the blocked run's own input, and the new run would wait for them under its own id for
    // ever. Refused before the claim, so the key stays free.
    if !stored.uploads.is_empty() {
        return error(
            409,
            UPLOADS_NOT_CARRIED,
            &uploads_not_carried(run_id, true, None),
        );
    }
    // Held to what a fresh start is held to: a model the stage no longer lists, a rule that no longer passes, or a base run that lost its
    // delivered head refuses the retry with the words of a fresh start.
    let mut prepared = match direct::prepare(stored, direct::Route::Start, caller, deps).await {
        Ok(p) => p,
        Err(reply) => return reply,
    };
    // Issue 1396: the retry of a blocked run is the blocked run's owner's, whoever asks for it (a controller of the stage may); a request
    // that continued another run named that run's owner already, who owns the blocked run too.
    prepared.owner = Some(source.owner_principal_arn.clone());
    let claim = claim_hash(run_id, &prepared.claim);
    let reply = direct::start_prepared(
        &prepared,
        key,
        claim,
        direct::Link::Again(run_id),
        caller,
        deps,
        direct::StartWords::again(&source),
    )
    .await;
    // Issue 1396: a controller's retry of another owner's run is one log line under the acting role.
    with_write_line(
        reply,
        deps.caller(caller),
        "POST /v1/runs/{runId}/retry",
        &source,
    )
}
