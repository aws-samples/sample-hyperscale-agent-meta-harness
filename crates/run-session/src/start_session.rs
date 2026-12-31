//! `start-session`: binds the agent, mints the session credentials and the package token,
//! and invokes the microVM. The Step Functions task that called it is a `waitForTaskToken` state, so it completes
//! only when worker-api calls `SendTaskSuccess` with the token this op stored on the Turn item (or when the heartbeat
//! or the timeout fires).
//!
//! Every step is safe to repeat, with three differences from the old dispatcher's `dispatch_turn`:
//!
//! - **the newest token wins.** A retried `waitForTaskToken` state holds a new task token, so a retry replaces the
//!   ciphertext on the Turn item. The old dispatcher kept the first attempt's token and answered `AlreadyInvoked`, so
//!   a retried state would have waited on a token nobody completes;
//! - **the nonce is the run's, made once.** It is stored KMS-encrypted at [`nonce_key`] (the Agent item holds only its
//!   hash) and a retry reads it back, so an attempt whose acknowledgement was lost never gives the running agentd a
//!   second nonce; the Agent item is written once, so a retry cannot reset what worker-api recorded on it;
//! - **agentd's 409 for the run's own session is an acceptance.** A retry after an invocation the microVM accepted finds
//!   agentd running the turn and answering 409; the op records the turn as invoked and goes on (review S1);
//! - **the start events are written on every path.** A retry that finds the turn invoked still writes events 2 and 3
//!   (their ids are deterministic), so a write that failed after the invocation is not lost.

use crate::compute::{self, Compute};
use crate::error::RunSessionError;
use crate::events;
use crate::finalize::{end_session_first, no_ec2_capacity, stop_agent_machine};
use crate::ops::Deps;
use crate::ports::{Blobs, PackageTokens, Res, Sessions, Store, Tokens};
use crate::prepare::{
    chain_routes, content_filter_chain_for, failover_specs_for, model_spec_for, read_request,
};
use crate::slices;
use dispatcher::endpoints::{LIVE, Pin, choose_pin, version_endpoint};
use dispatcher::ids::{role_session_name, runtime_session_id};
use dispatcher::items::{Dispatch, agent_item_for, mint_plan, rfc3339};
use dispatcher::policy::session_policy_for_routes;
use ham_core::container_signals::Check;
use harness_core::engine_profile::bundled_profile;
use harness_protocol::common::{Engine, Transport};
use harness_protocol::direct::{
    DIRECT_AGENT_ID, DIRECT_TASK_ID, DIRECT_TURN, DirectInvocationRequest, DirectKind, DirectSlice,
    InputRef, MAX_DIRECT_BODY_BYTES, MAX_DIRECT_TIMEOUT_S, MAX_SLICES, MAX_SNAPSHOT_EVERY_S,
    MIN_SNAPSHOT_EVERY_S, snapshot_every_s_ok, validate_direct_invocation,
};
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::runtime::{InvocationAccepted, PackagesToken, RepoSource};
use harness_protocol::store::{CredsBinding, ResumePath, TurnItem};
use serde::Serialize;
use serde_json::Value;
use std::future::Future;
use worker_api::creds::new_nonce;
use worker_api::handler::{Minter, TokenContext};

/// What the op answers (the machine ignores it: the task's output is worker-api's `SendTaskSuccess`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartAck {
    pub runtime_session_id: String,
    pub qualifier: String,
    /// This attempt found the turn already invoked and invoked nothing.
    pub already_invoked: bool,
}

/// The seconds the session may run: the microVM's lifetime less the 900 s reserve for the end sequence, at most the
/// protocol maximum.
pub fn session_timeout_s(max_lifetime_s: u64) -> u32 {
    let budget = max_lifetime_s
        .saturating_sub(900)
        .clamp(1, u64::from(MAX_DIRECT_TIMEOUT_S));
    u32::try_from(budget).unwrap_or(MAX_DIRECT_TIMEOUT_S)
}

/// The agent word of the encryption context the nonce is sealed under. IAM constrains the context keys, not their
/// values, so the nonce gets a context of its own and a ciphertext of the task token cannot be passed off as it.
pub const NONCE_CONTEXT_AGENT: &str = "direct-nonce";

/// The encryption context of the nonce of slice `n`: turn `n`, so a ciphertext of one slice's nonce cannot be passed off as another's.
fn slice_nonce_context(run_id: &str, n: u32) -> TokenContext {
    TokenContext {
        run_id: run_id.to_string(),
        agent_id: NONCE_CONTEXT_AGENT.to_string(),
        turn: n,
    }
}

/// `runs/<run>/agents/direct/nonce.enc`: the session nonce, KMS-encrypted (base64), written once with `If-None-Match: *`.
pub fn nonce_key(run_id: &str) -> String {
    format!("runs/{run_id}/agents/{DIRECT_AGENT_ID}/nonce.enc")
}

/// The run's session nonce: read back when an earlier attempt stored it, else made and stored (create-only; an attempt
/// that loses the write uses the winner's).
async fn session_nonce<S, T, M, R, B, P>(deps: &Deps<S, T, M, R, B, P>, run_id: &str) -> Res<String>
where
    T: Tokens,
    B: Blobs,
{
    let ctx = TokenContext {
        run_id: run_id.to_string(),
        agent_id: NONCE_CONTEXT_AGENT.to_string(),
        turn: DIRECT_TURN,
    };
    let key = nonce_key(run_id);
    let read = || async {
        match deps.blobs.get(&key).await? {
            Some(ct) => {
                let ct = String::from_utf8(ct).map_err(|_| {
                    RunSessionError::Invalid(format!("{key} is not a base64 ciphertext"))
                })?;
                deps.tokens.decrypt(&ct, &ctx).await.map(Some)
            }
            None => Ok(None),
        }
    };
    if let Some(nonce) = read().await? {
        return Ok(nonce);
    }
    let nonce = new_nonce();
    let ciphertext = deps.tokens.encrypt(&nonce, &ctx).await?;
    if deps
        .blobs
        .put_if_absent(&key, ciphertext.as_bytes())
        .await?
    {
        return Ok(nonce);
    }
    read().await?.ok_or_else(|| {
        RunSessionError::Unavailable(format!("{key} was written and is not readable"))
    })
}

/// Runs `op` once more when it failed: the steps after an accepted invocation are cheap, safe to repeat, and the
/// Step Functions retry that follows a failure here costs a 409 round trip and a new task token.
pub(crate) async fn twice<T, F, Fut>(op: F) -> Res<T>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Res<T>>,
{
    match op().await {
        Ok(v) => Ok(v),
        Err(_) => op().await,
    }
}

/// Ends the session this attempt started when the run is no longer active, and says so. A discard clears the run, aborts the execution and starts
/// the reaper, which ends the session it finds. A reaper that looks before the Agent item is written finds nothing and finishes, and one that
/// stops a session before the invoke has created it stops nothing; the aborted execution then runs no later state, so nobody would end a machine
/// this attempt starts afterwards. The op therefore reads the run again after it wrote the Agent item and before it invokes, and once more when the
/// invoke has returned (a first call to an Instances machine takes minutes), and ends what it started with `end_session_first`, the function the reaper
/// calls. A failure of that end (tried twice) is the op's failure; when the reaper has not run yet it repeats the end until it works, and when it has
/// run, only the session's own limits end the machine.
async fn end_if_discarded<S, T, M, R, B, P>(deps: &Deps<S, T, M, R, B, P>, run_id: &str) -> Res<()>
where
    S: Store,
    R: Sessions,
{
    let active = deps
        .store
        .get_run(run_id)
        .await?
        .is_some_and(|r| r.status == GoalStatus::Active);
    if active {
        return Ok(());
    }
    // The end is tried twice at once: the reaper of the discard may have finished already, and an aborted execution retries nothing.
    twice(|| end_session_first(deps, run_id)).await?;
    Err(RunSessionError::Invalid(format!(
        "run {run_id} is no longer active; the session this attempt started was ended"
    )))
}

/// A run whose keep-the-work cancel is recorded (`cancelRequestedAt` of the Run item) gets no new session. The Run item is read
/// again for it, a consistent read. The error is `Invalid`, which the state machine does not retry: its Catch leads to `next-slice` for
/// this slice, whose decision is made fresh, reads the record and delivers what exists. A discard is not this function's: a run that is
/// no longer active is [`end_if_discarded`]'s.
async fn refuse_if_cancelled<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
) -> Res<()>
where
    S: Store,
{
    let cancelled = deps
        .store
        .get_run(run_id)
        .await?
        .is_some_and(|r| r.cancel_requested_at.is_some());
    if cancelled {
        return Err(RunSessionError::Invalid(format!(
            "run {run_id} was cancelled; no session is started"
        )));
    }
    Ok(())
}

/// The `version` of the profile of `engine` in this build: what the Dispatch and the Agent item record as the engine version.
pub fn engine_version(engine: Engine) -> Res<String> {
    bundled_profile(engine)
        .ok_or_else(|| {
            RunSessionError::Invalid(format!(
                "no engine profile engine/profiles/{engine}.toml in this build"
            ))
        })?
        .map(|p| p.version)
        .map_err(|e| RunSessionError::Invalid(format!("engine profile {engine}: {e}")))
}

/// The first 12 characters of a commit id, for a message.
fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

fn target_mode(run: &harness_protocol::store::RunItem) -> String {
    serde_json::to_value(&run.target)
        .ok()
        .and_then(|v| v.get("mode").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| "repo".into())
}

/// The slice member of session `n`. A run of one session that is already on its last slice carries none.
fn slice_member(
    n: u32,
    plan: &crate::slices::SlicePlan,
    restore_head: Option<&str>,
    row: &harness_protocol::image_rows::Row,
) -> Option<DirectSlice> {
    (n > 1 || !plan.last).then(|| DirectSlice {
        last: plan.last,
        base_sha: (n > 1).then(|| plan.base_sha.clone()).flatten(),
        restore_head: (n > 1).then(|| restore_head.map(str::to_string)).flatten(),
        sessions_before: (n > 1).then_some(plan.sessions_before),
        brief: (n > 1).then(|| plan.brief.clone()).flatten(),
        secret_findings: if n > 1 {
            plan.secret_findings.clone()
        } else {
            Vec::new()
        },
        secret_findings_left_out: if n > 1 {
            plan.secret_findings_left_out
        } else {
            0
        },
        // Issue 1339: the report session; an invocation of every other slice leaves the member off the wire.
        report_only: n > 1 && plan.report_only,
        // Review of issue 1339 (finding 2): the run has time for a report session after this one; only to an image whose row reads the
        // member, so an older image gets the invocation it always got and keeps today's skip.
        report_session_ok: plan.report_session_ok && row.slice.contains(&"reportSessionOk"),
    })
}

/// Issue 1527: whether the session makes its report after the run is delivered, given a definition with the states that add it: the start asked
/// for it, there is a report to make and the image reads the member. A stage with a cap on its Instances sessions keeps the earlier order: the
/// next held run starts while this machine still works and would be refused.
fn reports_after<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run: &harness_protocol::store::RunItem,
    request: &harness_protocol::api::v1::StartDirectRunRequest,
    row: &harness_protocol::image_rows::Row,
    compute: Compute,
) -> bool {
    let capped = compute == Compute::Instances && deps.cfg.compute.max_active.is_some();
    run.report_after
        && request.report_tests != Some(false)
        && row.invocation.contains(&"reportAfter")
        && !capped
}

pub async fn start_session<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    task_token: &str,
    staged: &Value,
    slice: u32,
    report_after: bool,
) -> Res<StartAck>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    let invalid = RunSessionError::Invalid;
    let cfg = &deps.cfg;
    role_session_name(run_id, DIRECT_AGENT_ID).map_err(|e| invalid(e.to_string()))?;
    // Slice n is turn n.
    let n = slice;
    if !(1..=MAX_SLICES).contains(&n) {
        return Err(invalid(format!("slice {n} is not 1 to {MAX_SLICES}")));
    }
    // 1. the run, its request and its model
    let mut run = deps
        .store
        .get_run(run_id)
        .await?
        .ok_or_else(|| invalid(format!("run {run_id} has no Run item")))?;
    if run.status != GoalStatus::Active {
        return Err(invalid(format!("run {run_id} is no longer active")));
    }
    // Issue 1420: the pause before this session is over once its start begins; its record goes first, before any step of the start can
    // fail, and only when it still names this session (a later pause is another session's).
    if run.pause_wait.as_ref().is_some_and(|p| p.session == n) {
        deps.store.clear_pause_wait(run_id, n).await?;
    }
    // Issue 1395: a run that waited at planning for CodeCommit has its step's answer now: the reason of the wait comes off.
    if crate::planning_wait::is_wait_reason(run.status_reason.as_deref()) {
        deps.store.set_planning_wait(run_id, None).await?;
    }
    let (request, request_sha256) = read_request(&deps.store, &deps.blobs, run_id).await?;
    // The copy interval of the run is the request's, or the worker's default. control-api refuses a value no request may name; a request stored by
    // another version is checked here once more, before anything is minted or invoked. Every session of the run gets the same interval.
    // A request that names none leaves the member out of the invocation, and the worker's own default applies (15 seconds). The
    // reason is the worker image, not a run in flight: the deploy guard keeps a deploy from moving the worker runtime while a run is
    // active, so no session of an active run reaches an earlier worker through an update. A worker image of an earlier release that the
    // endpoint `live` is pointed back at refuses a number below 60, and it would refuse the default written out. With the member left out
    // the invocation of a run that names no interval holds nothing such an image refuses, and each worker keeps its own default.
    // The same holds for how the run delivers. The service of protocol 1.61.0 wrote `delivery` into every invocation, and an earlier
    // worker image refused it; this version writes none (below), and the worker reads the target of the stored request.
    let snapshot_every_s = match request.snapshot_every_s {
        None => None,
        Some(s) if snapshot_every_s_ok(s) => Some(s),
        Some(s) => {
            return Err(invalid(format!(
                "the stored request names snapshotEveryS {s}; it must be {MIN_SNAPSHOT_EVERY_S} to {MAX_SNAPSHOT_EVERY_S}"
            )));
        }
    };
    // Issue 1355 (protocol 1.88.0): the run's own silence limit wins over the stage's `HAMH_PROVIDER_SILENCE_S` for every session of the run.
    // control-api refuses a value no request may name; a request stored by another version, or changed in the bucket, is checked here once
    // more, before anything is minted or invoked. A request that names none keeps the stage's value, or no member when the stage sets none.
    let provider_silence_s = match request.provider_silence_s {
        None => cfg.provider_silence_s,
        Some(s) if harness_protocol::direct::request_provider_silence_s_ok(s) => Some(s),
        Some(s) => {
            return Err(invalid(format!(
                "the stored request names providerSilenceS {s}; it must be {} to {}",
                harness_protocol::direct::MIN_REQUEST_PROVIDER_SILENCE_S,
                harness_protocol::direct::MAX_PROVIDER_SILENCE_S
            )));
        }
    };
    // The engine of the run is the request's; a request that named none is a Cline run. The pair (engine, model) must have a row with a smoke record.
    let engine = Engine::or_default(request.engine);
    let model = model_spec_for(engine, &request.model)?;
    let base_sha = staged
        .get("baseSha")
        .and_then(Value::as_str)
        .map(str::to_string);
    // Issue 1365: a run pinned to its start commit runs on that commit. A repo-gateway image that predates `requiredBaseSha` ignores the
    // member and stages the branch tip as it is, which may be another commit; the start is refused instead, before anything is minted or
    // invoked, with the two commits named.
    if let Some(want) = &request.required_base_sha
        && base_sha.as_deref() != Some(want.as_str())
    {
        return Err(invalid(format!(
            "requiredBaseSha {}: the staged base {} is not the commit the run must start from; the run did not start",
            short(want),
            short(base_sha.as_deref().unwrap_or("none"))
        )));
    }
    // A follow-up runs on the head the earlier run delivered. A repo-gateway image that predates `fromRun` ignores the member and
    // stages the empty root commit, and the run would start on an empty tree and be delivered with no error. The start is refused instead.
    if let Some(c) = &request.continue_from {
        let want = c.head_sha.as_deref().unwrap_or_default();
        if want.is_empty() || base_sha.as_deref() != Some(want) {
            return Err(invalid(format!(
                "continueFrom {}: the staged base {} is not the head the earlier run delivered ({}); the repo-gateway did not stage the earlier run's code",
                c.run_id,
                short(base_sha.as_deref().unwrap_or("none")),
                short(want)
            )));
        }
    }

    // 2. the machine, its runtime and the endpoint the run is pinned to. The machine is chosen once: a run whose Agent item
    // exists (an earlier attempt got that far) keeps what the item records, and a fresh run takes the user's explicit word, else the stage's
    // policy, so no deploy between two attempts moves a run. The worker runtime's ARN is the config's when the deployment fixes one, else it is
    // read now (the function does not read it at start): a stage whose runtimes stack has not written it ends this run with the reason.
    // Issue 1507: the worker that holds the run's messages is read before the Agent item: while the item is at the session before, this
    // worker is not the one of the session that starts here.
    let worker = if n > 1 {
        deps.store.message_worker(run_id).await
    } else {
        Ok(None)
    };
    // Issue 637: the record of the machine is read before the Agent item and the pin after it, against the order a start that leaves Instances
    // writes them in (record, pin, item), so a machine and a pin of two different picks never meet. Only the first start of Rust work has one.
    let rust =
        n == 1 && compute::rust_work(&request, compute::staged_check(staged).as_ref()).is_some();
    let mut pick = Pick::read(&deps.blobs, run_id, rust).await?;
    let prior = deps.store.get_agent(run_id, DIRECT_AGENT_ID).await?;
    if n > 1 && prior.is_none() {
        return Err(no_agent_item(run_id, n));
    }
    if pick.is_none() && prior.is_some() {
        pick = Pick::read(&deps.blobs, run_id, rust).await?;
    }
    if pick.is_some() {
        run = deps.store.get_run(run_id).await?.unwrap_or(run);
    }
    let Machine {
        compute,
        arn,
        provider,
        moved,
        said,
    } = machine(deps, run_id, &request, staged, pick, prior.as_ref()).await?;
    let arn = arn.as_str();
    // Whether the service reads the storage of a session of this run back when the session is stopped or goes silent: the run
    // did not switch the read off, and its machine keeps its storage when a session ends (an Instances session's volume goes with the
    // session). The run's first event of the service says so, and the client's notice of a silent session promises the read only then.
    let reads_back =
        matches!(compute, Compute::Microvm) && request.recover_after_stop != Some(false);
    // Issue 654: only an Instances runtime with no `live` endpoint is pinned to `DEFAULT` (a microVM runtime without one is refused below), so a
    // `DEFAULT` pin on a microVM run is the pin of an Instances attempt that failed before it wrote the Agent item, after which this attempt
    // chose the microVM. That pin names the other runtime's endpoint: the microVM run is pinned to its own runtime's endpoint in its place.
    // Issue 637: so does the pin of a run that left the Instances machine EC2 had no capacity for.
    let left = prior.as_ref().filter(|_| moved);
    let stale = left.and_then(|p| p.runtime_endpoint.as_deref()).or(run
        .runtime_endpoint
        .as_deref()
        .filter(|e| compute == Compute::Microvm && *e == compute::QUALIFIER_DEFAULT));
    // Issue 1247 (design (a) and (b)): the stored request as the image reads it. A run is pinned only to an image that reads its request.
    let stored =
        serde_json::to_value(&request).map_err(|e| invalid(format!("the stored request: {e}")))?;
    let pin = match run.runtime_endpoint.as_deref().filter(|_| stale.is_none()) {
        Some(e) => Pin {
            version: run.runtime_version.clone().unwrap_or_default(),
            endpoint: e.to_string(),
        },
        None => match (deps.sessions.endpoint(arn, LIVE).await?, compute) {
            (Some(live), _) => {
                let versioned = match live.live_version.as_deref().and_then(version_endpoint) {
                    Some(name) => deps.sessions.endpoint(arn, &name).await?,
                    None => None,
                };
                let choice =
                    choose_pin(&live, versioned.as_ref()).map_err(RunSessionError::Unavailable)?;
                let protocol = deps
                    .sessions
                    .image_protocol(compute == Compute::Instances, &choice.pin.version)
                    .await?;
                refuse_unread_request(run_id, &stored, protocol.as_deref(), false)?;
                match stale {
                    Some(from) => deps.store.repin_runtime(run_id, from, &choice.pin).await?,
                    None => {
                        deps.store
                            .pin_runtime(run_id, &choice.pin, protocol.as_deref())
                            .await?
                    }
                }
            }
            // An Instances runtime need not have endpoints; AgentCore's default endpoint always exists.
            (None, Compute::Instances) => {
                let pin = Pin {
                    version: String::new(),
                    endpoint: compute::QUALIFIER_DEFAULT.to_string(),
                };
                deps.store.pin_runtime(run_id, &pin, None).await?
            }
            (None, Compute::Microvm) => {
                return Err(RunSessionError::Unavailable(format!(
                    "the worker runtime has no {LIVE} endpoint"
                )));
            }
        },
    };
    // The image this session gets: a `v<N>` pin stays on version N, so its image is the one recorded at the pin; `live` and `DEFAULT` take
    // the version they serve now, and the Run item records that version's image protocol again.
    let image = session_image(deps, run_id, arn, compute, &pin).await?;
    let row = harness_protocol::image_rows::row_for(image.as_deref()).ok_or_else(|| {
        invalid(format!(
            "run {run_id} is pinned to {}, whose worker (protocol {}) is older than the oldest the stage serves ({})",
            pin.endpoint,
            image.as_deref().unwrap_or("unknown"),
            harness_protocol::image_rows::OLDEST
        ))
    })?;
    refuse_unread_request(
        run_id,
        &stored,
        image.as_deref(),
        dispatcher::endpoints::endpoint_version(&pin.endpoint).is_some(),
    )?;
    let qualifier = pin.endpoint.clone();
    let session = runtime_session_id(run_id, DIRECT_AGENT_ID, n);
    let plan = if n == 1 {
        slices::plan_first(deps, run_id, request.max_run_s, staged).await?
    } else {
        slices::read_plan(&deps.blobs, run_id, n)
            .await?
            .ok_or_else(|| invalid(format!("run {run_id} has no plan for slice {n}")))?
    };
    // What the slice restores is one choice: the read-back copy its plan names, else the plan's restore (the saved copy). The
    // repository of the invocation, the commit the worker must find and the Turn item's resume head all name that choice.
    let (restore_key, restore_head) = match &plan.recovery {
        Some(r) => (r.key.clone(), Some(r.head.clone())),
        None => (plan.restore.key.clone(), plan.restore.head.clone()),
    };

    // 3. the Turn item, with the newest token
    let ctx = TokenContext {
        run_id: run_id.to_string(),
        agent_id: DIRECT_AGENT_ID.to_string(),
        turn: n,
    };
    let ciphertext = deps.tokens.encrypt(task_token, &ctx).await?;
    let now_ms = cfg.now_ms();
    let existing = deps.store.get_turn(run_id, DIRECT_AGENT_ID, n).await?;
    // No new session for a run whose cancel is recorded. The check comes before the Turn item of the slice is created and before
    // its token is replaced, so a refused slice leaves no Turn item of its own. A slice that was invoked is not refused: it reaches the
    // early return of step 4, and the running session is told of the cancel by worker-api.
    if existing.as_ref().is_none_or(|t| t.invoked_at.is_none()) {
        refuse_if_cancelled(deps, run_id).await?;
    }
    let created = if existing.is_none() {
        let turn = TurnItem {
            run_id: run_id.to_string(),
            agent_id: DIRECT_AGENT_ID.to_string(),
            n,
            task_token_ciphertext: ciphertext.clone(),
            started_at: rfc3339(now_ms / 1000),
            role: Some(DIRECT_AGENT_ID.to_string()),
            session_generation: Some(n),
            runtime_session_id: Some(session.clone()),
            runtime_version: Some(pin.version.clone()),
            runtime_endpoint: Some(qualifier.clone()),
            base_sha: base_sha.clone(),
            resume: Some(if n == 1 {
                ResumePath::Fresh
            } else {
                ResumePath::Slow
            }),
            resume_reason: (n > 1)
                .then(|| format!("slice {n} restores the work of an earlier slice")),
            resume_head: restore_head.clone(),
            engine: Some(engine),
            model_id: Some(model.id.clone()),
            version: 1,
            max_output_tokens: Some(model.max_output_tokens),
            context_tokens: Some(model.context_tokens),
            transport: Some(Transport::Acp),
            started_at_ms: Some(now_ms),
            ..TurnItem::default()
        };
        deps.store.create_turn(&turn).await?
    } else {
        false
    };
    if !created {
        // A retry of the state (or a concurrent attempt that wrote the item first): the newest token completes the task.
        deps.store
            .replace_turn_token(run_id, DIRECT_AGENT_ID, n, &ciphertext)
            .await?;
    }
    let turn = deps
        .store
        .get_turn(run_id, DIRECT_AGENT_ID, n)
        .await?
        .ok_or_else(|| {
            RunSessionError::Unavailable(format!("the Turn item of {run_id} is not readable"))
        })?;
    let started_ms = turn.started_at_ms.unwrap_or(now_ms);

    // 4. a turn that was invoked is not invoked again
    if turn.invoked_at.is_some() && !moved {
        if n == 1 {
            announce(
                deps,
                run_id,
                started_ms,
                engine,
                &model.id,
                model.context_tokens,
                reads_back,
            )
            .await?;
        }
        if n > 1 && plan.report_only {
            crate::messages::close_report_session(&deps.store, run_id).await;
        }
        return Ok(StartAck {
            runtime_session_id: session,
            qualifier,
            already_invoked: true,
        });
    }

    // 5. the Agent item with the session's nonce (its hash only) and the credentials minted from it.
    // nonce; a later slice moves the item to the new session: a new session id, a new nonce and a new generation in one conditional write,
    // so the session of the slice before can neither refresh its credentials nor pass worker-api's generation check from then on.
    // The credentials must cover every route agentd may switch to, not only the run's own model: a switch to a route the policy does
    // not name would be refused by IAM.
    let failover = failover_specs_for(
        engine,
        &request.model,
        request.provider_sharing == Some(true),
    );
    // Issue 277: the routes of the chain of vendors, unless the request switched the step off (a stored `contentFilterOtherVendor: false`, which an
    // image that does not read it never starts on, `refuse_unread_request`). The credentials are minted once, with the first session, and a run on
    // `live` may meet a newer image at a later slice, so they cover the chain whatever the first image reads: the routes are catalog routes the run
    // may use, and a switch to a route the policy does not name would be refused by IAM. Only the body depends on the image: an image whose row
    // does not read `contentFilterChain` gets the body it always read.
    let chain_routes_of_run = if request.content_filter_other_vendor != Some(false) {
        chain_routes(&content_filter_chain_for(
            engine,
            &request.model,
            request.provider_sharing == Some(true),
        ))
    } else {
        Vec::new()
    };
    let chain = if row.invocation.contains(&"contentFilterChain") {
        chain_routes_of_run.clone()
    } else {
        Vec::new()
    };
    let routes: Vec<(&str, &str)> = std::iter::once((model.id.as_str(), model.region.as_str()))
        .chain(failover.iter().map(|r| (r.id.as_str(), r.region.as_str())))
        .chain(
            chain_routes_of_run
                .iter()
                .map(|c| (c.route.id.as_str(), c.route.region.as_str())),
        )
        .collect();
    let (agent, nonce) = if n == 1 {
        let nonce = session_nonce(deps, run_id).await?;
        let session_policy =
            session_policy_for_routes(&routes).map_err(|e| invalid(e.to_string()))?;
        let d = Dispatch {
            run_id: run_id.to_string(),
            agent_id: DIRECT_AGENT_ID.to_string(),
            task_id: DIRECT_TASK_ID.to_string(),
            engine,
            engine_version: engine_version(engine)?,
            model_id: model.id.clone(),
            runtime_arn: arn.to_string(),
            runtime_session_id: session.clone(),
            tenant: cfg.tenant.clone(),
            mode: target_mode(&run),
        };
        // Issue 1247: the controls, features and output pins of the run's image.
        let mut agent = agent_item_for(&d, &nonce, &session_policy, row);
        agent.pool = "direct".into();
        agent.generation = 1;
        agent.transport = Transport::Acp;
        agent.session_generation = Some(1);
        agent.generation_started_at = Some(rfc3339(now_ms / 1000));
        agent.runtime_version = Some(pin.version.clone());
        agent.runtime_endpoint = Some(qualifier.clone());
        agent.engine_policy_version = None;
        // The machine this run lives on, recorded before the first invoke: a retry reads it back (step 2) and never decides again. The capacity
        // provider is what `DeleteCapacityProviderSession` needs at the end of the run.
        agent.compute = Some(compute.word().to_string());
        agent.capacity_provider_id = provider;
        // A run that switched off reading a stopped session's storage back says so on the item, where the `recover` op and
        // worker-api find it without reading the request. Only off is written; the item moves to later sessions with it.
        agent.recover_after_stop = request.recover_after_stop.filter(|on| !on);
        mint_plan(&agent, &nonce).map_err(|e| invalid(e.message().to_string()))?;
        match prior.filter(|_| moved) {
            // Issue 637: the item still names the Instances machine that never started.
            Some(p) => {
                stop_agent_machine(deps, &p).await?;
                deps.store.release_instances_slot(run_id).await?;
                agent.version = p.version + 1;
                if !deps.store.rotate_agent(&agent, 1, p.version).await? {
                    return Err(other_attempt(run_id));
                }
            }
            None => deps.store.put_agent(&agent).await?,
        }
        (agent, nonce)
    } else {
        // Issue 1507: what waits goes to this session, before the item moves to it and long before its worker can ask.
        if prior
            .as_ref()
            .is_some_and(|a| a.session_generation == Some(n - 1))
        {
            let only = plan.report_only;
            crate::messages::open_for_session(deps, run_id, n, only, worker).await?;
        }
        move_agent_to_slice(deps, run_id, n, &session, now_ms, prior).await?
    };
    let mint = mint_plan(&agent, &nonce).map_err(|e| invalid(e.message().to_string()))?;
    let credentials = deps
        .minter
        .mint(&mint)
        .await
        .map_err(|e| RunSessionError::Unavailable(e.to_string()))?;

    // 6. the invocation. The slice's prompt deadline is the plan's: the microVM's lifetime less the reserve, less what the run's total leaves.
    let timeout_s = plan.engine_s;
    let bucket = cfg.bucket.as_str();
    let slice_member = slice_member(n, &plan, restore_head.as_deref(), row);
    let mut req = DirectInvocationRequest {
        kind: DirectKind::Direct,
        run_id: run_id.to_string(),
        agent_id: DIRECT_AGENT_ID.to_string(),
        turn: n,
        runtime_session_id: session.clone(),
        credentials,
        nonce,
        internal_api_url: cfg.internal_api_url.clone(),
        region: cfg.region.clone(),
        engine: engine.as_str().to_string(),
        model: model.clone(),
        failover,
        content_filter_chain: chain,
        request: InputRef {
            uri: harness_protocol::direct::s3::uri(
                bucket,
                &harness_protocol::direct::s3::request_key(run_id),
            ),
            sha256: request_sha256,
        },
        repo: RepoSource::S3Bundle {
            uri: harness_protocol::direct::s3::uri(bucket, &restore_key),
        },
        timeout_s,
        provider_silence_s,
        snapshot_every_s,
        packages_token: None,
        packages_token_expires_at: None,
        // The answer window the client asked for. None, or 0 in a request stored by another version, leaves the member out of the
        // body, so an agentd image that predates it parses what it always parsed; a value over the protocol maximum fails the
        // validation below.
        input_wait_s: request.input_wait_s.filter(|s| *s != 0),
        // Issue 1354: the hold at the last seal for one check result, copied as `inputWaitS` is; 0 is no hold and no member. A worker
        // image that predates the member never gets here: `refuse_unread_request` held the start for it.
        check_wait_s: request.check_wait_s.filter(|s| *s != 0),
        report_after: report_after && reports_after(deps, &run, &request, row, compute),
        slice: slice_member,
        // Every session of the run is told how the run delivers, so the worker can say it to the engine in its first words. The
        // worker reads how the run delivers from the target of the stored request (`harness_protocol::direct::delivery_to_say`),
        // which every worker receives; a member here is one that a worker image of an earlier release refuses, and then no run
        // starts after a rollback of the image alone.
        delivery: None,
    };
    // The package token is minted with this Lambda's own role, for the whole session plus agentd's margin. A failed
    // mint is logged and the run goes on without one: installs fail where Cline reports them.
    let token_s = agentd::packages::token_duration_s(timeout_s);
    let asked_at = cfg.now_ms() / 1000;
    match deps.packages.token(token_s).await {
        Ok(Some(token)) => {
            req.packages_token = Some(PackagesToken::new(token));
            req.packages_token_expires_at = Some(asked_at + u64::from(token_s));
        }
        Ok(None) => {}
        Err(e) => println!(
            "{}",
            serde_json::json!({ "warning": "package-token", "runId": run_id, "reason": e })
        ),
    }
    validate_direct_invocation(&req)
        .map_err(|e| invalid(format!("{INVOCATION_REFUSAL_PREFIX}{e}")))?;
    let body = serde_json::to_vec(&req).map_err(|e| invalid(e.to_string()))?;
    // Issue 1247 (design (b)): the body is checked against the row of the run's image before it is sent. A member the image does not read
    // means the session is not started: the run records the older-worker words once and goes on without it (the machine's catch takes the
    // refusal to the end of the slice, and the run delivers what it has).
    refuse_unread_invocation(deps, run_id, n, &body, row, image.as_deref(), now_ms).await?;
    if body.len() > MAX_DIRECT_BODY_BYTES {
        return Err(invalid(format!(
            "the invocation is {} bytes; the limit is {MAX_DIRECT_BODY_BYTES}",
            body.len()
        )));
    }
    // The Run item names the slice the run is in; the number only goes up.
    deps.store.set_run_slice(run_id, n).await?;
    // Issue 1161: the run list names the commit the run started from. The search item is derived data: a failed write is one log line and
    // never stops the start, and the item keeps the first commit written (a later session restores from its own head).
    if let Some(b) = base_sha
        .as_deref()
        .filter(|b| crate::plan_delivery::sha_ok(b))
        && let Err(e) = deps.store.put_run_fact(&run, "baseSha", b).await
    {
        println!(
            "{}",
            serde_json::json!({ "warning": "run-index", "runId": run_id, "reason": e.to_string() })
        );
    }
    // A discard may have landed since step 1: the Agent item exists now, so the reaper of a discard that comes from here on finds it.
    end_if_discarded(deps, run_id).await?;
    // A cancel may have been recorded since the check before the Turn item: nothing is invoked for it. There is no such check
    // after the invoke: a session that started is told of the cancel in its first events answer and ends itself.
    refuse_if_cancelled(deps, run_id).await?;
    // Issue 864: the read-back copy the plan names is still the version the read checked. The last step before the invoke, so the time
    // between the check and the worker's fetch is as short as it can be.
    refuse_changed_read_back(&deps.blobs, n, plan.recovery.as_ref()).await?;
    let invoked: Res<bool> = match deps.sessions.invoke(arn, &qualifier, &session, &body).await {
        Ok(ack_body) => serde_json::from_slice::<InvocationAccepted>(&ack_body)
            .map_err(|_| {
                RunSessionError::Unavailable(
                    "the session answered with no InvocationAccepted".into(),
                )
            })
            .and_then(|ack| {
                if !ack.accepted || ack.turn != n {
                    return Err(RunSessionError::Unavailable(format!(
                        "the session did not accept turn {n} (accepted={}, turn={})",
                        ack.accepted, ack.turn
                    )));
                }
                Ok(false)
            }),
        // agentd runs one turn per session and the session id is this run's: its 409 means an earlier attempt's
        // invocation was accepted and its acknowledgement was lost (review S1). The nonce it holds is the one stored.
        Err(RunSessionError::Conflict(reason)) => {
            println!(
                "{}",
                serde_json::json!({ "warning": "invoke-conflict", "runId": run_id, "reason": reason })
            );
            Ok(true)
        }
        Err(e) => Err(e),
    };
    // The invoke may have taken minutes, and a reaper that ran meanwhile stopped a session that did not exist yet. Whatever the call answered,
    // an error included (a call can time out after the machine was created), the run is read again before the answer is used.
    end_if_discarded(deps, run_id).await?;
    if said.is_some() && compute == Compute::Instances {
        // Issue 637: EC2 has no machine for Rust work that named none. No engine started, so the start goes on to the microVM; so does an
        // attempt beside it that got a machine after all.
        if matches!(&invoked, Err(e) if no_ec2_capacity(&e.to_string())) {
            let why = "The session runs on the microVM: EC2 has no free capacity for an Instances machine";
            let left = Pick::bytes(Compute::Microvm, warned(why))?;
            deps.blobs.put(&machine_key(run_id), &left).await?;
        }
        let now = Pick::read(&deps.blobs, run_id, true).await?;
        if now.is_some_and(|p| p.compute != compute.word()) {
            stop_agent_machine(deps, &agent).await?;
            let again = start_session(deps, run_id, task_token, staged, slice, report_after);
            return Box::pin(again).await;
        }
    }
    let already_running = invoked?;
    if let Some(text) = &said {
        tell_machine(deps, &run, text, started_ms).await;
    }

    // 7. recorded: invoked, working, announced. Issue 654: the phase is written only while the run is active, the first write after the last
    // read above: a discard that landed after that read is not marked green, and the session it would leave running is ended here.
    twice(|| deps.store.mark_turn_invoked(run_id, DIRECT_AGENT_ID, n)).await?;
    if !twice(|| deps.store.set_active_run_phase(run_id, GoalPhase::Green)).await? {
        twice(|| end_session_first(deps, run_id)).await?;
        return Err(RunSessionError::Invalid(format!(
            "run {run_id} is no longer active; the session this attempt started was ended"
        )));
    }
    if n == 1 {
        twice(|| {
            announce(
                deps,
                run_id,
                started_ms,
                engine,
                &model.id,
                model.context_tokens,
                reads_back,
            )
        })
        .await?;
    }
    if n > 1 && plan.report_only {
        crate::messages::close_report_session(&deps.store, run_id).await;
    }
    // A renewed session announces itself through agentd's own new-session event; the phase above says the run is working again.
    Ok(StartAck {
        runtime_session_id: session,
        qualifier,
        already_invoked: already_running,
    })
}

/// Moves the Agent item to slice `n` and returns it with the nonce the new session holds. The item still names the slice before; one
/// conditional write replaces it with the new session id, generation and refresh binding, and keeps the nonce's ciphertext on the item so that a
/// retry of the start (the invocation was accepted, the acknowledgement lost) finds the nonce agentd holds. An item already at slice `n` was moved by
/// an earlier attempt of this start: its nonce is read back, nothing is written. Any other state, or a write that lost to worker-api, is a conflict
/// the machine retries.
async fn move_agent_to_slice<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    n: u32,
    session: &str,
    now_ms: u64,
    prior: Option<harness_protocol::store::AgentItem>,
) -> Res<(harness_protocol::store::AgentItem, String)>
where
    S: Store,
    T: Tokens,
{
    let invalid = RunSessionError::Invalid;
    let ctx = slice_nonce_context(run_id, n);
    let prior = prior.ok_or_else(|| no_agent_item(run_id, n))?;
    match prior.session_generation {
        Some(g) if g == n => {
            let ct = prior.nonce_ciphertext.as_deref().ok_or_else(|| {
                invalid(format!(
                    "the Agent item of slice {n} holds no nonce ciphertext"
                ))
            })?;
            let nonce = deps.tokens.decrypt(ct, &ctx).await?;
            Ok((prior, nonce))
        }
        Some(g) if g + 1 == n => {
            let nonce = new_nonce();
            let ct = deps.tokens.encrypt(&nonce, &ctx).await?;
            let mut next = prior.clone();
            next.runtime_session_id = session.to_string();
            next.generation = n;
            next.session_generation = Some(n);
            next.generation_started_at = Some(rfc3339(now_ms / 1000));
            next.status = harness_protocol::store::AgentStatus::Running;
            next.heartbeat_at = None;
            next.report_open = false;
            let binding = next.creds.as_mut().ok_or_else(|| {
                invalid(format!(
                    "the Agent item of run {run_id} has no credential binding"
                ))
            })?;
            // The completion key is made from the first nonce of the session that holds it, and agentd of this slice makes it from the nonce it is
            // started with. The item names the hash of that key, so worker-api accepts this session's events and turn-complete and refuses the earlier one's.
            // An item that names no key (written before the key existed) keeps naming none.
            let completion_key_sha256 = binding
                .completion_key_sha256
                .as_ref()
                .map(|_| CredsBinding::hash_completion_key(&CredsBinding::completion_key(&nonce)));
            *binding = CredsBinding {
                nonce_sha256: CredsBinding::hash_nonce(&nonce),
                revoked: false,
                completion_key_sha256,
                ..binding.clone()
            };
            next.nonce_ciphertext = Some(ct);
            next.version = prior.version + 1;
            if !deps.store.rotate_agent(&next, g, prior.version).await? {
                return Err(RunSessionError::Conflict(format!(
                    "the Agent item of run {run_id} changed while slice {n} was starting"
                )));
            }
            Ok((next, nonce))
        }
        other => Err(invalid(format!(
            "the Agent item of run {run_id} is at slice {other:?}; slice {n} cannot start from it"
        ))),
    }
}

/// The machine a run's session starts on: its kind, its runtime, the capacity provider of an Instances session and, at the first session of Rust
/// work, the sentence that says which machine and why.
struct Machine {
    compute: Compute,
    arn: String,
    provider: Option<String>,
    /// The Agent item names the Instances machine this run has left.
    moved: bool,
    said: Option<String>,
}

/// `runs/<run>/slices/machine.json`: the machine of Rust work, written once and before anything else of the start, so every attempt
/// has the same one. Only a start that EC2 has no capacity for writes it again.
fn machine_key(run_id: &str) -> String {
    format!("runs/{run_id}/slices/machine.json")
}

#[derive(Serialize, serde::Deserialize)]
struct Pick {
    compute: String,
    said: String,
}

impl Pick {
    /// The bytes of the record.
    fn bytes(compute: Compute, said: String) -> Res<Vec<u8>> {
        let compute = compute.word().to_string();
        serde_json::to_vec(&Pick { compute, said })
            .map_err(|e| RunSessionError::Invalid(e.to_string()))
    }

    async fn read<B: Blobs>(blobs: &B, run_id: &str, rust: bool) -> Res<Option<Pick>> {
        if !rust {
            return Ok(None);
        }
        let key = machine_key(run_id);
        let bytes = blobs.get(&key).await?;
        let pick = bytes.map(|b| serde_json::from_slice(&b)).transpose();
        pick.map_err(|e| RunSessionError::Invalid(format!("{key}: {e}")))
    }
}

fn warned(why: &str) -> String {
    format!("{why}; {}.", ham_core::rust_machine::WARNING)
}

fn other_attempt(run_id: &str) -> RunSessionError {
    RunSessionError::Conflict(format!(
        "another attempt of this start picked the machine of run {run_id}"
    ))
}

/// The check of the repository for `rust` work, with what the sent test command starts: that file stands in for the repository's own.
fn with_sent_command(
    request: &harness_protocol::api::v1::StartDirectRunRequest,
    rust: Option<&str>,
    check: Option<Check>,
) -> Option<Check> {
    let file = request.test_command.as_deref().filter(|_| rust.is_some());
    match ham_core::rust_machine::sent_container(request.compute.as_ref(), file) {
        None => check,
        found => Some(Check { found }),
    }
}

/// The recorded machine of a run that has one, else the choice of [`compute`]. Rust work that no Instances machine can take goes to the microVM,
/// where another run is refused.
async fn machine<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    request: &harness_protocol::api::v1::StartDirectRunRequest,
    staged: &Value,
    pick: Option<Pick>,
    prior: Option<&harness_protocol::store::AgentItem>,
) -> Res<Machine>
where
    S: Store,
    R: Sessions,
    B: Blobs,
{
    let invalid = RunSessionError::Invalid;
    let check = compute::staged_check(staged);
    let mut rust = compute::rust_work(request, check.as_ref());
    let recorded = prior.map(|a| {
        compute::recorded(a).ok_or_else(|| {
            invalid(format!(
                "the Agent item of run {run_id} records a machine kind this build does not know"
            ))
        })
    });
    let recorded = recorded.transpose()?;
    let picked = pick.as_ref().and_then(|p| Compute::from_word(&p.compute));
    if picked == Some(Compute::Instances) && recorded == Some(Compute::Microvm) {
        return Err(other_attempt(run_id));
    }
    let mut note = None;
    let mut compute = match picked.or(recorded) {
        Some(known) => {
            rust = None;
            known
        }
        None => {
            let check = with_sent_command(request, rust, check);
            let policy = match rust {
                Some(_) => compute::ComputePolicy::Instances,
                None => deps.cfg.compute.policy,
            };
            let asked = request.compute.as_ref();
            let chosen =
                compute::choose_compute_checked(asked, policy, check.as_ref()).map_err(invalid)?;
            note = chosen.note;
            chosen.compute
        }
    };
    let mut instances = None;
    if compute == Compute::Instances {
        match instances_machine(deps, run_id).await {
            Err(RunSessionError::Invalid(why)) if rust.is_some() => {
                compute = Compute::Microvm;
                let why = why.split([';', ':']).next().unwrap_or_default();
                note = Some(format!("The session runs on the microVM: {why}"));
            }
            found => instances = Some(found?),
        }
    }
    if let Some(note) = &note {
        println!(
            "{}",
            serde_json::json!({"function": "run-session", "op": "start-session", "runId": run_id, "compute": compute.word(), "note": note})
        );
    }
    let mut said = pick.map(|p| p.said);
    if let Some(why) = rust {
        let text = match note {
            Some(note) => warned(&note),
            None => format!("The session runs on an Instances machine: {why}."),
        };
        let pick = Pick::bytes(compute, text.clone())?;
        if !deps
            .blobs
            .put_if_absent(&machine_key(run_id), &pick)
            .await?
        {
            return Err(other_attempt(run_id));
        }
        said = Some(text);
    }
    let (arn, provider) = match instances {
        Some((arn, id)) => (arn, Some(id)),
        None if !deps.cfg.runtime_arn.is_empty() => (deps.cfg.runtime_arn.clone(), None),
        None => {
            let arn = deps.sessions.runtime_arn().await?;
            let missing = || invalid("no worker runtime is deployed".into());
            (arn.ok_or_else(missing)?, None)
        }
    };
    Ok(Machine {
        compute,
        arn,
        provider,
        moved: recorded.is_some_and(|r| r != compute),
        said,
    })
}

/// A later session of a run whose first one ended before it wrote its Agent item: the run ends with this reason, whatever machine was picked.
fn no_agent_item(run_id: &str, n: u32) -> RunSessionError {
    RunSessionError::Invalid(format!(
        "run {run_id} has no Agent item to move to slice {n}"
    ))
}

/// The stage's Instances runtime and capacity provider, with a slot for the run where the stage caps them; `Invalid` when it can give none.
async fn instances_machine<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
) -> Res<(String, String)>
where
    S: Store,
    R: Sessions,
{
    let invalid = RunSessionError::Invalid;
    let arn = deps
        .sessions
        .instances_runtime_arn()
        .await?
        .ok_or_else(|| invalid("the Instances worker runtime is not deployed".into()))?;
    let id = deps.sessions.capacity_provider_id().await?.ok_or_else(|| {
        invalid("the stage names no capacity provider for its Instances runtime (CAPACITY_PROVIDER_ID_PARAMETER)".into())
    })?;
    // The claim comes before any write of this run's items, and the same run claims once.
    if let Some(max) = deps.cfg.compute.max_active
        && !deps.store.claim_instances_slot(run_id, max).await?
    {
        return Err(invalid(format!(
            "the stage is running the most Instances sessions it allows ({max}); try again when one ends, or start the run with --compute microvm"
        )));
    }
    Ok((arn, id))
}

/// Issue 637: says once which machine Rust work got and why, in an event (the run card) and on the search item (`ham runs`). Written
/// once the invoke was accepted, when the machine is settled; a retry writes the same event. A write that fails is one log line and never stops
/// the start.
async fn tell_machine<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run: &harness_protocol::store::RunItem,
    text: &str,
    started_ms: u64,
) where
    S: Store,
{
    // One millisecond before the start's own two events, which are written after it.
    let event = events::harness_event(
        &run.run_id,
        started_ms.saturating_sub(1),
        0,
        harness_protocol::envelope::EventType::RunWaiting,
        None,
        &serde_json::json!({"kind": ham_core::rust_machine::KIND, "text": text}),
    );
    let told = twice(|| deps.store.put_event(&event)).await;
    let listed = deps.store.put_run_fact(run, "machineReason", text).await;
    for e in [told, listed].into_iter().filter_map(Result::err) {
        println!(
            "{}",
            serde_json::json!({"warning": "machine", "runId": run.run_id, "reason": e.to_string()})
        );
    }
}

/// Issue 1247: the protocol of the image the session of `pin` gets. A `v<N>` pin stays on version N: the protocol the Run item recorded at
/// the pin, else the parameter of version N (a run pinned before the member existed), which is then recorded. A `live` or `DEFAULT` pin
/// gets the version `live` serves now: its parameter, recorded again on the Run item. `None`: the deploy recorded no protocol for it.
async fn session_image<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    arn: &str,
    compute: Compute,
    pin: &Pin,
) -> Res<Option<String>>
where
    S: Store,
    R: Sessions,
{
    let instances = compute == Compute::Instances;
    if dispatcher::endpoints::endpoint_version(&pin.endpoint).is_some() {
        if let Some(p) = deps.store.image_protocol_of_run(run_id).await? {
            return Ok(Some(p));
        }
        let p = deps
            .sessions
            .image_protocol(instances, &pin.version)
            .await?;
        if let Some(p) = &p {
            deps.store
                .set_image_protocol(run_id, &pin.endpoint, p)
                .await?;
        }
        return Ok(p);
    }
    let serves = match deps.sessions.endpoint(arn, LIVE).await? {
        Some(live) => live.live_version,
        None => None,
    };
    let p = match serves {
        Some(v) => deps.sessions.image_protocol(instances, &v).await?,
        None => None,
    };
    if let Some(p) = &p {
        deps.store
            .set_image_protocol(run_id, &pin.endpoint, p)
            .await?;
    }
    Ok(p)
}

/// Issue 1247 (design (b)): the stored request of the run against the row of the image of `protocol`. A member the image does not read
/// means it cannot start the run. On a `v<N>` pin (`pinned`) the image never changes, so the start is `Invalid`; otherwise the run waits for
/// `live` to serve an image that reads it (`Unavailable`, which the machine retries; the hold keeps a held run waiting the same way).
pub fn refuse_unread_request(
    run_id: &str,
    stored: &Value,
    protocol: Option<&str>,
    pinned: bool,
) -> Res<()> {
    use harness_protocol::image_rows::{OLDEST, row_for, unread_request};
    let Some(row) = row_for(protocol) else {
        return Err(RunSessionError::Invalid(format!(
            "run {run_id}: the worker of protocol {} is older than the oldest the stage serves ({OLDEST})",
            protocol.unwrap_or("unknown")
        )));
    };
    let unread = unread_request(stored, row);
    if unread.is_empty() {
        return Ok(());
    }
    let why = format!(
        "run {run_id}: its stored request names {}, which the worker of protocol {} does not read; the run waits until the stage serves a worker that reads it",
        unread.join(", "),
        row.protocol
    );
    Err(if pinned {
        RunSessionError::Invalid(why)
    } else {
        RunSessionError::Unavailable(why)
    })
}

/// The seed number of the event of the older-worker words: past every slice number, so its id never meets another `run.waiting` of the slice.
const OLDER_WORKER_EVENT: u32 = MAX_SLICES + 1;

/// What the older-worker words name for the members a session needed and its image does not read.
pub fn older_worker_what(unread: &[String]) -> String {
    if unread.iter().any(|m| m.starts_with("slice.secretFindings")) {
        "the repair of secret findings".to_string()
    } else {
        format!("the members {} of its session", unread.join(", "))
    }
}

/// Review of issue 1247 part B (finding 2): whether a failed start of a slice was the refusal of [`refuse_unread_invocation`], made again from
/// what `next-slice` and `plan-delivery` can read: the error name `RunSessionInvalid` and the older-worker words, a slice `plan` that names the findings
/// of the repair, and no Turn item of the slice that was invoked (`invoked`). Such a start, like a start refused for its machine (issue 1206), is no lost
/// session: its image never reads the slice, so another session of the same slice would be refused the same way. The run then ends as without the repair.
/// Issue 1339: the same holds for the report session (`plan.report_only`): its image does not read `slice.reportOnly`, so the run ends with the
/// work of the engine session before it and the skip sentence of its report.
pub fn older_worker_refusal(
    failure_error: Option<&str>,
    failure_message: &str,
    plan: Option<&slices::SlicePlan>,
    invoked: bool,
) -> bool {
    let Some(plan) = plan else {
        return false;
    };
    let member = if !plan.secret_findings.is_empty() {
        "slice.secretFindings"
    } else if plan.report_only {
        "slice.reportOnly"
    } else {
        return false;
    };
    let words = harness_protocol::image_rows::older_worker_sentence(&older_worker_what(&[
        member.to_string()
    ]));
    failure_error == Some("RunSessionInvalid") && !invoked && failure_message.starts_with(&words)
}

/// Issue 1404: the words a start refused by the invocation check (`validate_direct_invocation`) begins with, before the rule it broke.
pub const INVOCATION_REFUSAL_PREFIX: &str = "invocation: ";

/// Issue 864: a slice whose plan names a read-back copy with the version the read checked starts only while the object at that key is still
/// that version. A HEAD of the current object that fails is `Unavailable` (the machine tries the state again); an object that is gone or is
/// another version is `Invalid`: nothing is invoked, so `next-slice` finds a slice that was never invoked and ends it as one that could not
/// use the copy, and the next slice starts from the saved copy. A plan with no version (an earlier release's, or a copy whose PUT answered
/// none) is not checked.
async fn refuse_changed_read_back<B: Blobs>(
    blobs: &B,
    n: u32,
    recovery: Option<&slices::PlanRecovery>,
) -> Res<()> {
    let Some((key, planned)) =
        recovery.and_then(|r| r.version_id.as_deref().map(|v| (r.key.as_str(), v)))
    else {
        return Ok(());
    };
    let now = match blobs.head_version(key, None).await? {
        Some(facts) if facts.version_id.as_deref() == Some(planned) => return Ok(()),
        Some(facts) => match facts.version_id {
            Some(other) => format!("the bucket now holds version {other}"),
            None => "the object there now has no version id".to_string(),
        },
        None => "the object is gone from the bucket".to_string(),
    };
    Err(RunSessionError::Invalid(format!(
        "slice {n} was not started: its plan names the read-back copy {key} at version {planned}, and {now}"
    )))
}

/// Issue 1404: whether a failed start was the refusal of the invocation check, made again from what `next-slice` and `plan-delivery` can read:
/// the error name `RunSessionInvalid`, words that begin with [`INVOCATION_REFUSAL_PREFIX`], the first slice, and no Turn item of it that was
/// invoked (`invoked`). The check runs after the Agent item is written and the credentials are minted, so the run has an Agent item. The first
/// session's invocation is built from the run's stored request, the catalog's model and routes and the stage's settings, so another start of it
/// meets the same check with the same inputs. Such a start, like a start refused for its machine (issue 1206), is no lost session. A later
/// slice is not judged here: its invocation is built from its own plan, and
/// `slices::never_invoked_refusal` (issue 1402) decides it after this rule, with the work of the slices before it delivered.
pub fn invocation_refusal(
    failure_error: Option<&str>,
    failure_message: &str,
    slice: u32,
    invoked: bool,
) -> bool {
    failure_error == Some("RunSessionInvalid")
        && slice == DIRECT_TURN
        && !invoked
        && failure_message.starts_with(INVOCATION_REFUSAL_PREFIX)
}

/// Issue 1247 (design (b)): the invocation `body` against `row`. A member the image does not read: the session is not started, and the run
/// records the older-worker words once (a `run.waiting` event of the harness whose `kind` is the code `older-worker`), then the start ends
/// `Invalid` with the same words, which the machine does not retry.
async fn refuse_unread_invocation<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    n: u32,
    body: &[u8],
    row: &harness_protocol::image_rows::Row,
    image: Option<&str>,
    now_ms: u64,
) -> Res<()>
where
    S: Store,
{
    use harness_protocol::image_rows::{
        OLDER_WORKER_CODE, older_worker_sentence, unread_invocation,
    };
    let wire: Value =
        serde_json::from_slice(body).map_err(|e| RunSessionError::Invalid(e.to_string()))?;
    let unread = unread_invocation(&wire, row);
    if unread.is_empty() {
        return Ok(());
    }
    let sentence = older_worker_sentence(&older_worker_what(&unread));
    deps.store
        .put_event(&events::harness_event(
            run_id,
            now_ms,
            OLDER_WORKER_EVENT,
            harness_protocol::envelope::EventType::RunWaiting,
            None,
            &serde_json::json!({
                "kind": OLDER_WORKER_CODE,
                "text": sentence,
                "session": n,
                "imageProtocol": image.unwrap_or(row.protocol),
                "members": unread,
            }),
        ))
        .await?;
    Err(RunSessionError::Invalid(format!(
        "{sentence} (session {n} was not started: the worker of protocol {} does not read {})",
        image.unwrap_or(row.protocol),
        unread.join(", ")
    )))
}

/// Rows 2 and 3 of the event table: Cline is working (the caller has set the Run item's phase).
async fn announce<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    started_ms: u64,
    engine: Engine,
    model_id: &str,
    context_tokens: u32,
    reads_back: bool,
) -> Res<()>
where
    S: Store,
{
    deps.store
        .put_event(&events::goal_active(run_id, started_ms))
        .await?;
    deps.store
        .put_event(&events::session_started(
            run_id,
            started_ms,
            engine,
            model_id,
            context_tokens,
            reads_back,
        ))
        .await
}
