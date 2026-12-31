//! `/internal/*` routing independent of the Lambda event types, so tests drive it directly.
//! Store and STS access are traits; `crate::aws` implements them for DynamoDB and STS.

use crate::caller::{Caller, parse_caller};
use crate::creds::{Denial, MintPlan, decide, new_nonce};
use harness_protocol::api::ApiError;
use harness_protocol::api::internal::{
    CredsRequest, CredsResponse, EventsBatchRequest, EventsBatchResponse, HeartbeatRequest,
    HeartbeatResponse, MAX_TURN_SUMMARY_BYTES, PendingControl, ProcessCredentials,
    ReportCompleteRequest, TurnCompleteRequest, TurnCompleteResponse, usage_by_model_ok,
    validate_events_batch,
};
use harness_protocol::common::{ModelUsage, Usage};
use harness_protocol::direct::{
    ComputeMode, DIRECT_AGENT_ID, SESSION_END_REQUESTED, SessionEnded, message_preview,
};
use harness_protocol::envelope::{Authority, Envelope};
use harness_protocol::goal::GoalStatus;
use harness_protocol::messages::{
    ClaimRequest, ClaimResponse, HistoryRequest, HistoryResponse, MessageNotice, OutcomeRequest,
    OutcomeResponse, SealRequest, SealResponse, SessionAck, SessionReport,
};
use harness_protocol::output_pins::OutputPin;
use harness_protocol::store::{AgentItem, CompletionKeyCheck, CredsBinding, TurnItem, event_shard};
use harness_protocol::transcript::TranscriptSummary;
use message_ledger::LedgerError;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::future::Future;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// A conditional write lost to a concurrent writer.
    #[error("conditional write conflict")]
    Conflict,
    #[error("store unavailable: {0}")]
    Unavailable(String),
    /// Issue 309: the batch holds an event whose id is below one already stored in its shard, and no event of the batch is stored:
    /// nothing was written. Answered 409 `event-behind-shard`; agentd re-mints the batch above the shard's tail and posts it again.
    #[error("an event id of the batch is below one already stored in its shard")]
    Behind,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("mint failed: {0}")]
pub struct MintError(pub String);

pub trait Store: Send + Sync {
    fn get_agent(
        &self,
        run: &str,
        agent: &str,
    ) -> impl Future<Output = Result<Option<AgentItem>, StoreError>> + Send;
    /// Status of the run's root goal.
    fn get_goal_status(
        &self,
        run: &str,
    ) -> impl Future<Output = Result<Option<GoalStatus>, StoreError>> + Send;
    /// Replaces the binding's nonce hash only if it still equals `old_sha256`.
    fn rotate_nonce(
        &self,
        run: &str,
        agent: &str,
        old_sha256: &str,
        new_sha256: &str,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    fn put_events(
        &self,
        run: &str,
        agent: &str,
        events: &[Envelope],
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// Issue 309: [`put_events`](Self::put_events) that also returns the id each event of the batch the append point re-minted is stored
    /// under, by the id the writer gave (this request's re-mints and those an earlier request made of the same events). The answer of
    /// `/internal/events` names them (`EventsBatchResponse::reminted`). Defaults to `put_events` and no re-mint: a store that re-mints nothing.
    fn put_events_reminted(
        &self,
        run: &str,
        agent: &str,
        events: &[Envelope],
    ) -> impl Future<Output = Result<BTreeMap<String, String>, StoreError>> + Send {
        async move {
            self.put_events(run, agent, events).await?;
            Ok(BTreeMap::new())
        }
    }
    /// Issue 308: the newest stored event id of `EVT#<run>#<shard>` (the largest sort key), `None` for a shard that holds no event. The
    /// heartbeat answer carries it as `shardTail`, so a new session's agentd seeds its event id generator with it. Defaults to none: a
    /// store that cannot read the shard leaves the member out, and the heartbeat is answered as before.
    fn shard_tail(
        &self,
        run: &str,
        shard: u8,
    ) -> impl Future<Output = Result<Option<String>, StoreError>> + Send {
        let _ = (run, shard);
        async { Ok(None) }
    }
    /// Issue 1262: keeps `item` as the newest decision records of its run's agent (`RUN#<run>` / `DECISIONS#<agent>`), unless the stored item
    /// came from a later event (its `eventId` is greater): one conditional write, so a batch that arrives late never replaces a newer set.
    /// Defaults to doing nothing: a store without the item keeps no records, and the events are stored all the same.
    fn put_decisions(
        &self,
        item: &harness_protocol::decisions::DecisionsItem,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        let _ = item;
        async { Ok(()) }
    }
    fn record_heartbeat(
        &self,
        run: &str,
        agent: &str,
        turn: u32,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    fn record_turn_complete(
        &self,
        run: &str,
        agent: &str,
        turn: u32,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// Issue 1527: the report of session `turn` follows its turn-complete: `reportOpen` on the Agent item while it is at that session, before
    /// the machine is told, so that no moment of the delivered run is without it. The default is for the stand-ins of the tests.
    fn open_report(
        &self,
        run: &str,
        agent: &str,
        turn: u32,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        let _ = (run, agent, turn);
        async { Ok(()) }
    }
    /// Issue 1527: keeps the end of that report and the record of its object on the Turn item, once; a repeated end is not an error.
    fn end_report(
        &self,
        run: &str,
        agent: &str,
        turn: u32,
        report: Option<&OutputPin>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        let _ = (run, agent, turn, report);
        async { Ok(()) }
    }
    /// Sets the engine-reported `usage` on `TURN#<agent>#<n>`. A turn
    /// without an item (a dispatch outside Step Functions) is left alone.
    fn record_turn_usage(
        &self,
        run: &str,
        agent: &str,
        turn: u32,
        usage: &Usage,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// Issue 1335: keeps `usage` as `liveUsage` on `TURN#<agent>#<turn>`, the open turn's usage so far that a plain heartbeat carried. Only
    /// a figure that is no lower in any of its four counts replaces the stored one, and none is written once the turn has `usage`, has
    /// ended or was lost; a refused condition is no failure. A store without live figures (the test fakes) keeps none.
    fn record_live_usage(
        &self,
        run: &str,
        agent: &str,
        turn: u32,
        usage: &Usage,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        let _ = (run, agent, turn, usage);
        async { Ok(()) }
    }
    /// Issues 894, 21 and 1290: keeps `sums` as `usageByModel` on `TURN#<agent>#<turn>`. The sums of a heartbeat are written
    /// together with its figure, `live`, and only where [`Store::record_live_usage`] writes that figure; a refused condition is no failure. The
    /// test fakes keep none.
    fn record_usage_by_model(
        &self,
        run: &str,
        agent: &str,
        turn: u32,
        sums: &[ModelUsage],
        live: Option<&Usage>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        let _ = (run, agent, turn, sums, live);
        async { Ok(()) }
    }
    /// Sets the transcript writer's summary on `TURN#<agent>#<n>`.
    /// A turn without an item is left alone.
    fn record_turn_transcript(
        &self,
        run: &str,
        agent: &str,
        turn: u32,
        summary: &TranscriptSummary,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// `TURN#<agent>#<n>`, written by the dispatcher with the encrypted task token.
    fn get_turn(
        &self,
        run: &str,
        agent: &str,
        n: u32,
    ) -> impl Future<Output = Result<Option<TurnItem>, StoreError>> + Send;
    /// Sets `endedAt` unless it is set; an already-ended turn is not an error.
    fn mark_turn_ended(
        &self,
        run: &str,
        agent: &str,
        n: u32,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// Fences session generation `generation` of the agent, so its worker can no longer act on the run: one write sets
    /// `fencedGeneration`, revokes the credential refresh and raises the version, and holds only while the item is still at that
    /// generation. `true`: the generation is fenced (also when it was fenced before). `false`: the item is at another generation, has no
    /// credential binding or does not exist. A store that cannot fence says so, and the worker's notice is then answered as unavailable.
    fn fence_agent(
        &self,
        _run: &str,
        _agent: &str,
        _generation: u32,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send {
        async {
            Err(StoreError::Unavailable(
                "this store cannot fence a session".into(),
            ))
        }
    }
    /// The agent's undelivered controls, oldest first. Each is marked delivered by a conditional
    /// write, so concurrent calls never hand out the same control twice.
    fn take_controls(
        &self,
        run: &str,
        agent: &str,
    ) -> impl Future<Output = Result<Vec<PendingControl>, StoreError>> + Send;
    /// The messages of the user that are pending in the run's current session: the notices agentd is told
    /// about in every events response. One read; it changes nothing. A store without a ledger has none.
    fn message_notices(
        &self,
        _run: &str,
    ) -> impl Future<Output = Result<Vec<MessageNotice>, LedgerError>> + Send {
        async { Ok(Vec::new()) }
    }
    /// Whether a run-level Cancel waits for the agent (undelivered): it wins over a message.
    fn cancel_queued(
        &self,
        _run: &str,
        _agent: &str,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send {
        async { Ok(false) }
    }
    /// Whether the user's keep-the-work cancel is recorded on the Run item (`cancelRequestedAt`): one consistent read of that one
    /// attribute. While it is, every events answer to the run's direct agent carries a Cancel and no message is handed out, so a
    /// control that a dying session took, or whose answer was lost, cannot lose the cancel. A store that holds no Run items has none.
    fn cancel_requested(
        &self,
        _run: &str,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send {
        async { Ok(false) }
    }
    /// agentd's incarnation and session (`POST /internal/message-session`).
    fn message_session(
        &self,
        _run: &str,
        _report: &SessionReport,
    ) -> impl Future<Output = Result<SessionAck, LedgerError>> + Send {
        async { Err(no_ledger()) }
    }
    /// `POST /internal/message-claim`; `cancel_queued` is the answer of [`Store::cancel_queued`].
    fn message_claim(
        &self,
        _req: &ClaimRequest,
        _cancel_queued: bool,
    ) -> impl Future<Output = Result<ClaimResponse, LedgerError>> + Send {
        async { Err(no_ledger()) }
    }
    /// `POST /internal/message-seal`.
    fn message_seal(
        &self,
        _req: &SealRequest,
    ) -> impl Future<Output = Result<SealResponse, LedgerError>> + Send {
        async { Err(no_ledger()) }
    }
    /// `POST /internal/message-outcome`.
    fn message_outcome(
        &self,
        _req: &OutcomeRequest,
    ) -> impl Future<Output = Result<OutcomeResponse, LedgerError>> + Send {
        async { Err(no_ledger()) }
    }
    /// `POST /internal/message-history`: the messages of `run` that were delivered to an engine, as the ledger holds them. A read;
    /// it changes nothing. A store without a ledger cannot answer, which is an error and never an empty list.
    fn message_history(
        &self,
        _run: &str,
    ) -> impl Future<Output = Result<HistoryResponse, LedgerError>> + Send {
        async { Err(no_ledger()) }
    }
}

fn no_ledger() -> LedgerError {
    LedgerError::Unavailable("this store keeps no messages".into())
}

/// The run, agent and turn a task token is bound to: its KMS encryption context, so a caller can
/// only complete its own open turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenContext {
    pub run_id: String,
    pub agent_id: String,
    pub turn: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CallbackError {
    /// The task is gone (timed out, closed, or the token does not decrypt under this context).
    #[error("task closed: {0}")]
    Closed(String),
    #[error("callback unavailable: {0}")]
    Unavailable(String),
}

/// Step Functions callbacks for a dispatched turn: the token is decrypted here and
/// never leaves worker-api.
pub trait Callbacks: Send + Sync {
    fn turn_done(
        &self,
        token_ciphertext: &str,
        ctx: &TokenContext,
        output: &str,
    ) -> impl Future<Output = Result<(), CallbackError>> + Send;
    fn turn_alive(
        &self,
        token_ciphertext: &str,
        ctx: &TokenContext,
    ) -> impl Future<Output = Result<(), CallbackError>> + Send;
}

pub trait Minter: Send + Sync {
    fn mint(
        &self,
        plan: &MintPlan,
    ) -> impl Future<Output = Result<ProcessCredentials, MintError>> + Send;
}

#[derive(Debug)]
pub struct Deps<S, M, C> {
    pub store: S,
    pub minter: M,
    pub callbacks: C,
    /// Name of the `harness-worker-session` role every caller must be a session of.
    pub role_name: String,
    /// The harness bucket, where agentd puts every turn bundle (`HARNESS_BUCKET`): a turn-complete may name only the
    /// caller's own turn bundle in it ([`own_turn_output`]).
    pub bucket: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InternalRequest {
    pub method: String,
    pub path: String,
    /// `requestContext.identity.userArn` from API Gateway IAM auth.
    pub caller_arn: Option<String>,
    /// The header `x-hamh-completion-key` (`harness_protocol::store::COMPLETION_KEY_HEADER`): the secret only agentd holds. `/internal/events`
    /// and `/internal/turn-complete` require it when the run's Agent item names one; no other route reads it.
    pub completion_key: Option<String>,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InternalResponse {
    pub status: u16,
    pub body: String,
}

fn json<T: Serialize>(status: u16, v: &T) -> InternalResponse {
    InternalResponse {
        status,
        body: serde_json::to_string(v).unwrap_or_else(|_| "{}".into()),
    }
}

fn error(status: u16, code: &str, message: &str) -> InternalResponse {
    json(
        status,
        &ApiError {
            code: code.into(),
            message: message.into(),
            request_id: None,
        },
    )
}

fn deny(d: Denial) -> InternalResponse {
    error(403, d.code(), d.message())
}

fn parse<T: DeserializeOwned>(body: &str) -> Result<T, InternalResponse> {
    serde_json::from_str(body).map_err(|e| error(400, "bad_request", &format!("invalid body: {e}")))
}

/// 503 with none of the store's own words but the sentence of a throttle (issue 1525).
fn store_unavailable(why: &str) -> InternalResponse {
    let slow = aws_error_text::throttle::told_in(why).map(|said| format!(": {said}"));
    let words = format!(
        "the harness store is unavailable{}",
        slow.unwrap_or_default()
    );
    error(503, "store_unavailable", &words)
}

fn store_failure(e: &StoreError) -> InternalResponse {
    match e {
        StoreError::Conflict => error(
            409,
            "conflict",
            "a concurrent refresh won; retry with the new nonce",
        ),
        StoreError::Unavailable(why) => store_unavailable(why),
        StoreError::Behind => error(
            409,
            harness_protocol::store::append::EVENT_BEHIND_SHARD,
            "an event id of the batch is below one already stored in its shard; nothing of the batch was stored",
        ),
    }
}

/// The route name after `/internal/`, accepting a stage prefix such as `/live/internal/creds`.
fn route(path: &str) -> Option<&str> {
    let i = path.find("/internal/")?;
    let op = &path[i + "/internal/".len()..];
    (!op.is_empty() && !op.contains('/')).then_some(op)
}

pub async fn handle<S: Store, M: Minter, C: Callbacks>(
    req: InternalRequest,
    deps: &Deps<S, M, C>,
) -> InternalResponse {
    handle_logged(req, deps).await.0
}

/// [`handle`] plus the diagnostic lines the Lambda writes to its log (never a body, nonce or
/// credential).
pub async fn handle_logged<S: Store, M: Minter, C: Callbacks>(
    req: InternalRequest,
    deps: &Deps<S, M, C>,
) -> (InternalResponse, Vec<String>) {
    let mut log = Vec::new();
    let resp = route_request(req, deps, &mut log).await;
    (resp, log)
}

async fn route_request<S: Store, M: Minter, C: Callbacks>(
    req: InternalRequest,
    deps: &Deps<S, M, C>,
    log: &mut Vec<String>,
) -> InternalResponse {
    let Some(op) = route(&req.path) else {
        return error(404, "not_found", "no such internal route");
    };
    if !matches!(
        op,
        "creds"
            | "heartbeat"
            | "turn-complete"
            | "report-complete"
            | "events"
            | "message-session"
            | "message-claim"
            | "message-seal"
            | "message-outcome"
            | "message-history"
    ) {
        return error(404, "not_found", "no such internal route");
    }
    if req.method != "POST" {
        return error(
            405,
            "method_not_allowed",
            "internal routes accept POST only",
        );
    }
    let caller = match req
        .caller_arn
        .as_deref()
        .map(|arn| parse_caller(arn, &deps.role_name))
    {
        Some(Ok(c)) => c,
        _ => {
            return error(
                403,
                "not_worker_session",
                "the caller is not a harness worker session",
            );
        }
    };
    // The caller's Agent item, read once for the route: the completion key, the fence and the generation are all on it. The run and the
    // agent come from the caller's IAM session, so a request cannot choose another run's item.
    let agent = match deps.store.get_agent(&caller.run_id, &caller.agent_id).await {
        Ok(a) => a,
        Err(e) => return store_failure(&e),
    };
    let binding = agent.as_ref().and_then(|a| a.creds.as_ref());
    let key = binding.map(|c| c.check_completion_key(req.completion_key.as_deref()));
    // The engine holds the same session credentials as agentd and could post these two itself; they need the key only agentd holds.
    // An Agent item that names no key (a run started before the key existed), and no Agent item at all, leave the route as it was: the
    // engine cannot create or change an Agent item.
    // A call that proved the key of a run that requires the version records of its end-of-run objects may carry them.
    let mut pins_proven = false;
    if matches!(op, "events" | "turn-complete" | "report-complete") {
        match key {
            Some(CompletionKeyCheck::Refused) => return deny(Denial::CompletionKey),
            Some(CompletionKeyCheck::Valid) => {
                pins_proven = binding.is_some_and(CredsBinding::output_pins_required);
            }
            Some(CompletionKeyCheck::Legacy) | None => {}
        }
    }
    // A fenced generation is a session the service has taken off the run (its worker gave notice that it is being ended, or it left
    // no result and is being stopped). Its machine can live on for about a minute. Nothing it sends may move the run: every route is
    // refused, except that its events are stored (they are the worker's last words) with no control and no message notice in the answer,
    // and that its heartbeat is looked at once more, because a repeated notice of the end may still have to end the wait.
    let is_fenced = caller.agent_id == DIRECT_AGENT_ID && agent.as_ref().is_some_and(fenced);
    if is_fenced && !matches!(op, "events" | "heartbeat") {
        return stale_generation();
    }
    match op {
        "creds" => creds(&caller, &req.body, deps, agent.as_ref()).await,
        "heartbeat" => {
            let key_valid = key == Some(CompletionKeyCheck::Valid);
            heartbeat(&caller, &req.body, deps, log, agent.as_ref(), key_valid).await
        }
        "turn-complete" => turn_complete(&caller, &req.body, deps, log, pins_proven).await,
        "report-complete" => report_complete(&caller, &req.body, deps, log, pins_proven).await,
        "message-session" => message_session(&caller, &req.body, deps).await,
        "message-claim" => message_claim(&caller, &req.body, deps, log).await,
        "message-seal" => message_seal(&caller, &req.body, deps).await,
        "message-outcome" => message_outcome(&caller, &req.body, deps).await,
        "message-history" => message_history(&caller, &req.body, deps).await,
        _ => events(&caller, &req.body, deps, log, is_fenced).await,
    }
}

/// Whether the generation the Agent item is at is fenced.
fn fenced(a: &AgentItem) -> bool {
    a.fenced_generation.is_some() && a.fenced_generation == a.session_generation
}

fn stale_generation() -> InternalResponse {
    error(
        409,
        "stale-generation",
        "this session is not the one the run is in now",
    )
}

async fn creds<S: Store, M: Minter, C: Callbacks>(
    caller: &Caller,
    body: &str,
    deps: &Deps<S, M, C>,
    agent: Option<&AgentItem>,
) -> InternalResponse {
    let req: CredsRequest = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if req.run_id != caller.run_id || req.agent_id != caller.agent_id {
        return deny(Denial::CallerMismatch);
    }
    let goal = match deps.store.get_goal_status(&caller.run_id).await {
        Ok(g) => g,
        Err(e) => return store_failure(&e),
    };
    // Issue 1541: a session whose report has ended is done, also while the run machine could not be told. The machine revokes later.
    let reporting = agent.filter(|a| a.report_open);
    if let Some(n) = reporting.and_then(|a| a.session_generation) {
        match deps.store.get_turn(&req.run_id, &req.agent_id, n).await {
            Ok(Some(t)) if t.report_ended_at.is_some() => return deny(Denial::Revoked),
            Ok(_) => {}
            Err(e) => return store_failure(&e),
        }
    }
    let plan = match decide(caller, &req, agent, goal) {
        Ok(p) => p,
        Err(d) => return deny(d),
    };
    // Rotate first: a replay of this nonce must fail even if minting later fails.
    let next_nonce = new_nonce();
    let old = CredsBinding::hash_nonce(&req.nonce);
    if let Err(e) = deps
        .store
        .rotate_nonce(
            &caller.run_id,
            &caller.agent_id,
            &old,
            &CredsBinding::hash_nonce(&next_nonce),
        )
        .await
    {
        return store_failure(&e);
    }
    match deps.minter.mint(&plan).await {
        Ok(credentials) => json(
            200,
            &CredsResponse {
                credentials,
                next_nonce,
            },
        ),
        Err(_) => error(
            502,
            "mint_failed",
            "session credentials could not be minted",
        ),
    }
}

fn same_caller(caller: &Caller, run: &str, agent: &str) -> bool {
    caller.run_id == run && caller.agent_id == agent
}

/// Whether a turn-complete's output locations are the caller's own (sweep SW-67): no `snapshotUri` (no producer writes
/// one), and a `bundleUri`, when there is one, exactly the key agentd puts the turn's bundle at,
/// `s3://<harness bucket>/runs/<run>/agents/<agent>/turns/<turn>/bundle`, for the caller and this turn. The engine holds
/// the session's credentials and can post turn-complete itself: a bundle it named elsewhere in the bucket would become the
/// run's head and reach delivery, which pushes where the owner reads. The comparison is exact, so no encoding, `..`
/// segment, query, other bucket, other turn or other object under the prefix passes.
fn own_turn_output(req: &TurnCompleteRequest, caller: &Caller, bucket: &str) -> bool {
    req.snapshot_uri.is_none()
        && req.bundle_uri.as_deref().is_none_or(|b| {
            !bucket.is_empty()
                && b == format!(
                    "s3://{bucket}/runs/{}/agents/{}/turns/{}/bundle",
                    caller.run_id, caller.agent_id, req.turn
                )
        })
}

async fn heartbeat<S: Store, M: Minter, C: Callbacks>(
    caller: &Caller,
    body: &str,
    deps: &Deps<S, M, C>,
    log: &mut Vec<String>,
    agent: Option<&AgentItem>,
    key_valid: bool,
) -> InternalResponse {
    let req: HeartbeatRequest = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if !same_caller(caller, &req.run_id, &req.agent_id) {
        return deny(Denial::CallerMismatch);
    }
    let direct = req.agent_id == DIRECT_AGENT_ID;
    // The worker's notice that its session is being ended. It acts only with the run's completion key (an item that names no key
    // proves nothing) and only for a session whose storage is read back: the run did not switch the read off, and the session runs on
    // the microVM. A session on Instances compute has no storage to read, so nothing would wait for the stopped machine's last copy
    // after an early end of the wait; its notice is a plain heartbeat and the silence ends the wait as before.
    let notice = direct && req.ending == Some(true);
    let acts = notice
        && key_valid
        && agent.is_some_and(|a| {
            a.recover_after_stop != Some(false)
                && a.compute.as_deref() != Some(ComputeMode::Instances.word())
        });
    if notice && !acts {
        log.push(format!(
            "heartbeat turn {}: an ending notice without the run's completion key, or of a session whose storage is not read back, is a plain heartbeat",
            req.turn
        ));
    }
    // A call that names any other turn than the Agent item's own comes from a session the run has left.
    if direct
        && agent
            .and_then(|a| a.session_generation)
            .is_some_and(|current| current != req.turn)
    {
        return stale_generation();
    }
    if acts {
        return session_ending(&req, deps, log).await;
    }
    // A plain heartbeat of a fenced generation keeps nothing alive.
    if direct && agent.is_some_and(fenced) {
        return stale_generation();
    }
    if let Err(e) = deps
        .store
        .record_heartbeat(&req.run_id, &req.agent_id, req.turn)
        .await
    {
        return store_failure(&e);
    }
    // SendTaskHeartbeat for the open dispatched turn or its report; a failure never fails the heartbeat.
    match open_token(deps, &req.run_id, &req.agent_id, req.turn, live_wait).await {
        Ok(Some((ct, ctx))) => {
            if let Err(e) = deps.callbacks.turn_alive(&ct, &ctx).await {
                log.push(format!("heartbeat turn {}: {e}", req.turn));
            }
        }
        Ok(None) => {}
        Err(e) => log.push(format!("heartbeat turn {}: {e}", req.turn)),
    }
    // Issue 308: the newest stored event id of the caller's own shard. The run and the agent are the caller's (`same_caller` held above), so
    // no request names another shard. A failed read is a diagnostic and leaves the member out.
    let shard = event_shard(Authority::Agent, Some(&caller.agent_id));
    // Issue 1335: the open turn's usage so far, kept beside the tail read, so it adds no step in series to the answer. A failed write is
    // a diagnostic; the answer is the one it would have been.
    let (tail, live) = tokio::join!(
        deps.store.shard_tail(&caller.run_id, shard),
        keep_live(&deps.store, &req)
    );
    if let Err(e) = live {
        log.push(format!(
            "heartbeat turn {}: live usage not stored: {e}",
            req.turn
        ));
    }
    let shard_tail = match tail {
        Ok(tail) => tail,
        Err(e) => {
            log.push(format!(
                "heartbeat turn {}: shard tail of {}/{} not read: {e}",
                req.turn, caller.run_id, caller.agent_id
            ));
            None
        }
    };
    json(
        200,
        &HeartbeatResponse {
            ok: true,
            shard_tail,
        },
    )
}

/// The worker of the session the run is in gave notice, with the run's completion key, that the session is being ended. The
/// generation is fenced, and the wait for the session ends with the output `{"sessionEnded": {...}}`. That output is no result: the
/// session counts as lost, and run-session reads its storage back before the next one starts. A turn that already ended (its
/// turn-complete came first) is left as it is. A callback that could not be made is answered 503 with the fence in place, and the
/// worker's repeat of the notice tries the callback again; without one the 600 seconds of silence end the wait as before.
async fn session_ending<S: Store, M: Minter, C: Callbacks>(
    req: &HeartbeatRequest,
    deps: &Deps<S, M, C>,
    log: &mut Vec<String>,
) -> InternalResponse {
    let (ct, ctx) = match open_token(deps, &req.run_id, &req.agent_id, req.turn, turn_wait).await {
        Ok(Some(t)) => t,
        Ok(None) => {
            return json(
                200,
                &HeartbeatResponse {
                    ok: true,
                    shard_tail: None,
                },
            );
        }
        Err(e) => return store_failure(&e),
    };
    match deps
        .store
        .fence_agent(&req.run_id, &req.agent_id, req.turn)
        .await
    {
        Ok(true) => {}
        Ok(false) => return stale_generation(),
        Err(e) => return store_failure(&e),
    }
    let ended = SessionEnded {
        session: req.turn,
        cause: SESSION_END_REQUESTED.to_string(),
        at: crate::aws::now_rfc3339(),
    };
    let output = serde_json::json!({ "sessionEnded": ended }).to_string();
    match deps.callbacks.turn_done(&ct, &ctx, &output).await {
        Ok(()) => {}
        Err(e @ CallbackError::Closed(_)) => {
            log.push(format!("heartbeat turn {} (ending): {e}", req.turn));
        }
        Err(e) => {
            log.push(format!("heartbeat turn {} (ending): {e}", req.turn));
            return error(
                503,
                "callback_unavailable",
                "the end of the session could not be reported; retry",
            );
        }
    }
    if let Err(e) = deps
        .store
        .mark_turn_ended(&req.run_id, &req.agent_id, req.turn)
        .await
    {
        log.push(format!("heartbeat turn {} (ending): {e}", req.turn));
    }
    json(
        200,
        &HeartbeatResponse {
            ok: true,
            shard_tail: None,
        },
    )
}

/// A run is a list of slices (turn n is slice n), and `start-session` moves the Agent item to the new slice, with a new session id and
/// nonce, before it invokes the new session. A call that names any other turn than the Agent item's own comes from a session the run has left:
/// it is refused with 409 `stale-generation` before it records anything. An item with no session generation (written before slices) cannot tell
/// the turns apart and lets every call through, as it always did.
async fn stale_slice<S: Store, M: Minter, C: Callbacks>(
    deps: &Deps<S, M, C>,
    run: &str,
    agent: &str,
    turn: u32,
) -> Option<InternalResponse> {
    // Only the direct agent numbers its turns by slice; the session generation of any other agent counts microVM restarts, not turns.
    if agent != harness_protocol::direct::DIRECT_AGENT_ID {
        return None;
    }
    match deps.store.get_agent(run, agent).await {
        Ok(Some(a)) => match a.session_generation {
            Some(current) if current != turn => Some(error(
                409,
                "stale-generation",
                "this session is not the one the run is in now",
            )),
            _ => None,
        },
        Ok(None) => None,
        Err(e) => Some(store_failure(&e)),
    }
}

/// The encrypted token of the state that waits for the turn, when Step Functions dispatched it and it has not ended.
fn turn_wait(t: &TurnItem) -> Option<String> {
    let open = t.ended_at.is_none() && !t.task_token_ciphertext.is_empty();
    open.then(|| t.task_token_ciphertext.clone())
}

/// Issue 1527: the same of the state that waits for the turn's report.
fn report_wait(t: &TurnItem) -> Option<String> {
    t.report_token_ciphertext
        .clone()
        .filter(|_| t.report_ended_at.is_none())
}

/// The token of the state a heartbeat keeps waiting. The report's exists only after the turn was reported, so it goes first.
fn live_wait(t: &TurnItem) -> Option<String> {
    report_wait(t).or_else(|| turn_wait(t))
}

/// The token that `wait` takes from the caller's turn `n`.
async fn open_token<S: Store, M: Minter, C: Callbacks>(
    deps: &Deps<S, M, C>,
    run: &str,
    agent: &str,
    n: u32,
    wait: impl Fn(&TurnItem) -> Option<String>,
) -> Result<Option<(String, TokenContext)>, StoreError> {
    let turn = deps.store.get_turn(run, agent, n).await?;
    let ctx = TokenContext {
        run_id: run.to_string(),
        agent_id: agent.to_string(),
        turn: n,
    };
    Ok(turn.as_ref().and_then(wait).map(|ct| (ct, ctx)))
}

/// Issue 1527: the report that ran after the caller's turn-complete has ended. The end is kept on the Turn item before the token is looked
/// for, and the state that waits looks at the item after it stored its token, so one of the two sees the other in any order.
async fn report_complete<S: Store, M: Minter, C: Callbacks>(
    caller: &Caller,
    body: &str,
    deps: &Deps<S, M, C>,
    log: &mut Vec<String>,
    pins_proven: bool,
) -> InternalResponse {
    let req: ReportCompleteRequest = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if !same_caller(caller, &req.run_id, &req.agent_id) {
        return deny(Denial::CallerMismatch);
    }
    // No older image sends it, so a call that proved no key is not agentd's.
    if !pins_proven {
        return deny(Denial::CompletionKey);
    }
    if let Some(Err(why)) = req.report.as_ref().map(OutputPin::validate) {
        return error(400, "bad_output_pins", &why);
    }
    if let Some(stale) = stale_slice(deps, &req.run_id, &req.agent_id, req.turn).await {
        return stale;
    }
    if let Err(e) = deps
        .store
        .end_report(&req.run_id, &req.agent_id, req.turn, req.report.as_ref())
        .await
    {
        return store_failure(&e);
    }
    let wait = |t: &TurnItem| t.report_token_ciphertext.clone();
    match open_token(deps, &req.run_id, &req.agent_id, req.turn, wait).await {
        Ok(None) => {}
        Ok(Some((ct, ctx))) => match deps.callbacks.turn_done(&ct, &ctx, "{}").await {
            Ok(()) => {}
            Err(e) => {
                log.push(format!("report-complete turn {}: {e}", req.turn));
                if matches!(e, CallbackError::Unavailable(_)) {
                    return error(
                        503,
                        "callback_unavailable",
                        "the end of the report could not be reported; retry",
                    );
                }
            }
        },
        Err(e) => return store_failure(&e),
    }
    json(200, &TurnCompleteResponse { accepted: true })
}

/// Stores a turn's sums by model; sums out of their bounds are an error and nothing is written.
async fn keep_sums<S: Store>(
    store: &S,
    (run, agent, turn): (&str, &str, u32),
    sums: &[ModelUsage],
    live: Option<&Usage>,
) -> Result<(), StoreError> {
    if sums.is_empty() {
        return Ok(());
    }
    if !usage_by_model_ok(sums) {
        let why = "the usage by model is out of its bounds";
        return Err(StoreError::Unavailable(why.into()));
    }
    store
        .record_usage_by_model(run, agent, turn, sums, live)
        .await
}

/// The open turn's usage so far that a heartbeat carried, whole and by model.
async fn keep_live<S: Store>(store: &S, req: &HeartbeatRequest) -> Result<(), StoreError> {
    let Some(usage) = &req.usage else {
        return Ok(());
    };
    let (run, agent, turn) = (req.run_id.as_str(), req.agent_id.as_str(), req.turn);
    let (whole, parts) = tokio::join!(
        store.record_live_usage(run, agent, turn, usage),
        keep_sums(store, (run, agent, turn), &req.usage_by_model, Some(usage))
    );
    whole.and(parts)
}

/// The usage of a turn that ended, whole and by model. The sums are taken out of the request, which is the state of the run: only the Turn item
/// holds them. A failed write of them is a line in the log.
async fn keep_usage<S: Store>(
    store: &S,
    req: &mut TurnCompleteRequest,
    log: &mut Vec<String>,
) -> Result<(), StoreError> {
    let sums = std::mem::take(&mut req.usage_by_model);
    let (run, agent, turn) = (req.run_id.as_str(), req.agent_id.as_str(), req.turn);
    if let Some(usage) = &req.usage {
        store.record_turn_usage(run, agent, turn, usage).await?;
    }
    if let Err(e) = keep_sums(store, (run, agent, turn), &sums, None).await {
        log.push(format!(
            "turn-complete turn {turn}: usage by model not stored: {e}"
        ));
    }
    Ok(())
}

/// The end of the turn, and that its report follows (issue 1527).
async fn record_end<S: Store>(store: &S, req: &TurnCompleteRequest) -> Result<(), StoreError> {
    let (run, agent) = (&req.run_id, &req.agent_id);
    store.record_turn_complete(run, agent, req.turn).await?;
    if req.report_follows {
        store.open_report(run, agent, req.turn).await?;
    }
    Ok(())
}

async fn turn_complete<S: Store, M: Minter, C: Callbacks>(
    caller: &Caller,
    body: &str,
    deps: &Deps<S, M, C>,
    log: &mut Vec<String>,
    pins_proven: bool,
) -> InternalResponse {
    let mut req: TurnCompleteRequest = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if !same_caller(caller, &req.run_id, &req.agent_id) {
        return deny(Denial::CallerMismatch);
    }
    // The version records of the end-of-run objects are kept only from a call that proved the run's key, for a run that requires them,
    // and then only well formed. Anything else is dropped here, so the state of the run never holds a record the engine could have written.
    match req.output_pins.take() {
        Some(pins) if pins_proven => match pins.validate() {
            Ok(()) => req.output_pins = Some(pins),
            Err(why) => return error(400, "bad_output_pins", &why),
        },
        _ => {}
    }
    req.report_follows &= pins_proven;
    // The request goes whole into SendTaskSuccess and the state of the run holds 262,144 bytes in all: a state over that ends the run with an
    // error no `Catch` sees. Whatever agentd sent, the summary leaves here inside its byte budget (a summary within it is unchanged).
    req.summary = req
        .summary
        .take()
        .map(|s| message_preview(&s, MAX_TURN_SUMMARY_BYTES, ""));
    if let Some(stale) = stale_slice(deps, &req.run_id, &req.agent_id, req.turn).await {
        return stale;
    }
    if !own_turn_output(&req, caller, &deps.bucket) {
        return deny(Denial::ForeignBundle);
    }
    if let Err(e) = record_end(&deps.store, &req).await {
        return store_failure(&e);
    }
    if let Err(e) = keep_usage(&deps.store, &mut req, log).await {
        return store_failure(&e);
    }
    // The stored conversation's summary is telemetry: a summary that is not well formed or a write that fails is logged and never
    // fails the turn.
    if let Some(summary) = &req.transcript {
        if !summary.validate() {
            log.push(format!(
                "turn-complete turn {}: the transcript summary is not well formed and was not stored",
                req.turn
            ));
        } else if let Err(e) = deps
            .store
            .record_turn_transcript(&req.run_id, &req.agent_id, req.turn, summary)
            .await
        {
            log.push(format!(
                "turn-complete turn {}: the transcript summary was not stored: {e}",
                req.turn
            ));
        }
    }
    let (ct, ctx) = match open_token(deps, &req.run_id, &req.agent_id, req.turn, turn_wait).await {
        Ok(Some(t)) => t,
        Ok(None) => return json(200, &TurnCompleteResponse { accepted: true }),
        Err(e) => return store_failure(&e),
    };
    // The output is the request itself: telemetry and the bundle location, never a verdict.
    let output = serde_json::to_string(&req).unwrap_or_else(|_| "{}".into());
    match deps.callbacks.turn_done(&ct, &ctx, &output).await {
        Ok(()) => {}
        Err(e @ CallbackError::Closed(_)) => {
            log.push(format!("turn-complete turn {}: {e}", req.turn));
        }
        Err(e) => {
            log.push(format!("turn-complete turn {}: {e}", req.turn));
            return error(
                503,
                "callback_unavailable",
                "the turn could not be reported; retry",
            );
        }
    }
    if let Err(e) = deps
        .store
        .mark_turn_ended(&req.run_id, &req.agent_id, req.turn)
        .await
    {
        log.push(format!("turn-complete turn {}: {e}", req.turn));
    }
    json(200, &TurnCompleteResponse { accepted: true })
}

async fn events<S: Store, M: Minter, C: Callbacks>(
    caller: &Caller,
    body: &str,
    deps: &Deps<S, M, C>,
    log: &mut Vec<String>,
    is_fenced: bool,
) -> InternalResponse {
    let req: EventsBatchRequest = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if !same_caller(caller, &req.run_id, &req.agent_id) {
        return deny(Denial::CallerMismatch);
    }
    if let Err(e) = validate_events_batch(&req) {
        return error(400, "bad_batch", &e.to_string());
    }
    let reminted = match deps
        .store
        .put_events_reminted(&req.run_id, &req.agent_id, &req.events)
        .await
    {
        Ok(r) => r,
        Err(e) => return store_failure(&e),
    };
    // Issue 1262: the newest `decision.records` of the batch is kept as the run's decision item, beside the events. The event moves no run; a
    // payload that is no record set is stored as an event and nothing else, and a failed write of the item is a diagnostic: the events are stored.
    if let Some(item) = newest_decisions(&req)
        && let Err(e) = deps.store.put_decisions(&item).await
    {
        log.push(format!(
            "decision records of {}/{} not kept: {e}",
            req.run_id, req.agent_id
        ));
    }
    // The batch of a fenced generation is stored and answered with no control and no message notice. Nothing is taken for it:
    // a control that waits (the user's cancel) stays queued for the session the run goes on in, and stored events move no run state.
    if is_fenced {
        return json(
            200,
            &EventsBatchResponse {
                accepted: u32::try_from(req.events.len()).unwrap_or(u32::MAX),
                pending: vec![],
                reminted,
            },
        );
    }
    // Issue 1281: the notices of pending messages are read BEFORE the controls are taken. control-api stores the switch a message asks
    // for (`switchModel`) before the ledger admits the message, so for such a message a notice read here comes after its switch was
    // stored: the take below, or an earlier answer, hands that switch out, so agentd has it when it claims the message (a switch whose put
    // fails stores no message). They are read, not taken, so they repeat until agentd claims the message. An answer whose controls could not
    // be read leaves out every notice, also of a message that names no model (a notice does not say whether its message has a switch), so
    // they come with those controls; the user's cancel is still read from the Run item.
    let wants_notices = req.take_controls != Some(false) && req.agent_id == DIRECT_AGENT_ID;
    let notices = if wants_notices {
        match deps.store.message_notices(&req.run_id).await {
            Ok(notices) => notices,
            Err(e) => {
                log.push(format!(
                    "message notices for {}/{} not read: {e}",
                    req.run_id, req.agent_id
                ));
                vec![]
            }
        }
    } else {
        vec![]
    };
    // A control read failure leaves the controls queued for the next batch; a final
    // flush (`takeControls: false`) leaves them for the next turn.
    let (pending, controls_read) = if req.take_controls == Some(false) {
        (vec![], true)
    } else {
        match deps.store.take_controls(&req.run_id, &req.agent_id).await {
            Ok(c) => (c, true),
            Err(e) => {
                log.push(format!(
                    "controls for {}/{} not read: {e}",
                    req.run_id, req.agent_id
                ));
                (vec![], false)
            }
        }
    };
    let mut pending = pending;
    // A Cancel on every answer while the user's cancel is recorded on the Run item (level-triggered, like the notices). A
    // queued control is handed out once and is marked delivered before the answer reaches the worker: a session that took it and died,
    // or an answer that was lost, would lose the cancel. The record is read, not taken. A repeated Cancel is harmless in the worker. A
    // failed read is a diagnostic and no Cancel: the queued control still works.
    if req.take_controls != Some(false)
        && req.agent_id == DIRECT_AGENT_ID
        && !pending.contains(&PendingControl::Cancel)
    {
        match deps.store.cancel_requested(&req.run_id).await {
            Ok(true) => pending.push(PendingControl::Cancel),
            Ok(false) => {}
            Err(e) => log.push(format!(
                "cancel record of {}/{} not read: {e}",
                req.run_id, req.agent_id
            )),
        }
    }
    // The notices of pending messages ride along with the controls (read above, before the controls were taken).
    if controls_read {
        pending.extend(notices.into_iter().map(PendingControl::Message));
    }
    // Issue 309: the events the append point re-minted are named in the answer's member `reminted` (empty, and so absent, when none was), so
    // agentd maps an answer to the stored id onto the id its open window waits on.
    json(
        200,
        &EventsBatchResponse {
            accepted: u32::try_from(req.events.len()).unwrap_or(u32::MAX),
            pending,
            reminted,
        },
    )
}

/// Issue 1262: the item of the newest `decision.records` event of `req` whose payload is a record set, if any.
fn newest_decisions(
    req: &EventsBatchRequest,
) -> Option<harness_protocol::decisions::DecisionsItem> {
    req.events
        .iter()
        .filter(|e| e.event_type == harness_protocol::envelope::EventType::DecisionRecords)
        .filter_map(|e| match &e.payload {
            harness_protocol::envelope::Payload::Inline { value } => serde_json::from_value::<
                harness_protocol::decisions::DecisionRecordsPayload,
            >(value.clone())
            .ok()
            .map(|records| (e.event_id.clone(), records)),
            harness_protocol::envelope::Payload::ClaimCheck { .. } => None,
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(
            |(event_id, records)| harness_protocol::decisions::DecisionsItem {
                run_id: req.run_id.clone(),
                agent_id: req.agent_id.clone(),
                event_id,
                records,
            },
        )
}

/// A ledger error as the answer: a refusal keeps its status and code (409 `stale-generation` tells this agentd to stop acting on
/// messages), anything else is a 503.
fn ledger_failure(e: &LedgerError) -> InternalResponse {
    match e {
        LedgerError::Refused(r) => error(r.status(), r.code(), &r.message()),
        LedgerError::Unavailable(why) => store_unavailable(why),
    }
}

/// Messages belong to the direct agent; any other caller of these routes is refused.
fn direct_only(caller: &Caller, run: &str, agent: &str) -> Result<(), InternalResponse> {
    if !same_caller(caller, run, agent) {
        return Err(deny(Denial::CallerMismatch));
    }
    if agent != DIRECT_AGENT_ID {
        return Err(error(
            403,
            "not_direct_agent",
            "messages belong to the direct agent",
        ));
    }
    Ok(())
}

async fn message_session<S: Store, M: Minter, C: Callbacks>(
    caller: &Caller,
    body: &str,
    deps: &Deps<S, M, C>,
) -> InternalResponse {
    let req: SessionReport = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if let Err(resp) = direct_only(caller, &req.run_id, &req.agent_id) {
        return resp;
    }
    match deps.store.message_session(&req.run_id, &req).await {
        Ok(ack) => json(200, &ack),
        Err(e) => ledger_failure(&e),
    }
}

async fn message_claim<S: Store, M: Minter, C: Callbacks>(
    caller: &Caller,
    body: &str,
    deps: &Deps<S, M, C>,
    log: &mut Vec<String>,
) -> InternalResponse {
    let req: ClaimRequest = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if let Err(resp) = direct_only(caller, &req.run_id, &req.agent_id) {
        return resp;
    }
    // A Cancel that waits for agentd wins over a message. A failed read is a diagnostic: agentd handles a Cancel before a message anyway.
    let cancel = match deps.store.cancel_queued(&req.run_id, &req.agent_id).await {
        Ok(c) => c,
        Err(e) => {
            log.push(format!(
                "cancel check of {}/{}: {e}",
                req.run_id, req.agent_id
            ));
            false
        }
    };
    // So does a cancel that is recorded on the Run item: a control that was taken must not reopen the claim.
    let cancel = cancel
        || match deps.store.cancel_requested(&req.run_id).await {
            Ok(c) => c,
            Err(e) => {
                log.push(format!(
                    "cancel record of {}/{}: {e}",
                    req.run_id, req.agent_id
                ));
                false
            }
        };
    match deps.store.message_claim(&req, cancel).await {
        Ok(r) => json(200, &r),
        Err(e) => ledger_failure(&e),
    }
}

async fn message_seal<S: Store, M: Minter, C: Callbacks>(
    caller: &Caller,
    body: &str,
    deps: &Deps<S, M, C>,
) -> InternalResponse {
    let req: SealRequest = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if let Err(resp) = direct_only(caller, &req.run_id, &req.agent_id) {
        return resp;
    }
    match deps.store.message_seal(&req).await {
        Ok(r) => json(200, &r),
        Err(e) => ledger_failure(&e),
    }
}

async fn message_outcome<S: Store, M: Minter, C: Callbacks>(
    caller: &Caller,
    body: &str,
    deps: &Deps<S, M, C>,
) -> InternalResponse {
    let req: OutcomeRequest = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if let Err(resp) = direct_only(caller, &req.run_id, &req.agent_id) {
        return resp;
    }
    match deps.store.message_outcome(&req).await {
        Ok(r) => json(200, &r),
        Err(e) => ledger_failure(&e),
    }
}

/// The messages of the caller's run that were delivered to an engine, for the first prompt of a session that follows. The run of
/// the read is the run of the caller's IAM session; a body that names another run or agent is refused before anything is read. The route
/// reads: it takes no generation and no session, moves no message and replaces no incarnation of agentd. The engine holds the same
/// session credentials as agentd and can ask too; what it gets are the messages its own run was sent, and it can add none (the texts
/// are the ones control-api stored, and a worker session cannot call that API). A read that fails is an error: an empty list would say
/// that the user sent nothing.
async fn message_history<S: Store, M: Minter, C: Callbacks>(
    caller: &Caller,
    body: &str,
    deps: &Deps<S, M, C>,
) -> InternalResponse {
    let req: HistoryRequest = match parse(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if let Err(resp) = direct_only(caller, &req.run_id, &req.agent_id) {
        return resp;
    }
    match deps.store.message_history(&caller.run_id).await {
        Ok(r) => json(200, &r),
        Err(e) => ledger_failure(&e),
    }
}
