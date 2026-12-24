//! `prepare`: reads the run and its stored request, refuses what can never run, and builds
//! the repository-gateway payloads exactly as the old StartRun did (`run_tasks.rs` StartRun), so the unchanged gateway
//! stages the base the session restores.

use crate::error::RunSessionError;
use crate::ops::{Deps, ResearchStage};
use crate::ports::{Blobs, PackageTokens, Res, Sessions, Store, Tokens};
use dispatcher::items::sha256_hex;
use ham_core::models::{Catalog, builtin_catalog};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::common::Engine;
use harness_protocol::direct::{DEFAULT_MAX_RUN_S, DirectModelSpec, MAX_MAX_RUN_S, s3};
use harness_protocol::goal::GoalStatus;
use harness_protocol::research::PolicyItem;
use harness_protocol::target::{RepoTarget, RunTarget};
use serde::Serialize;
use serde_json::{Value, json};
use worker_api::handler::Minter;

/// What `prepare` answers; `newRepo` is present for a `--new-repo` run only.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Prepared {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_repo: Option<Value>,
    pub stage: Value,
    pub target: RunTarget,
    /// The repository name of the zip: the CodeCommit name, or `s3-only`.
    pub repo: String,
    pub model: DirectModelSpec,
    /// Issue 1395: the wait of a run whose planning CodeCommit throttles, carried to the next try ([`crate::planning_wait`]); absent while
    /// nothing was throttled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub planning_wait: Option<crate::planning_wait::PlanningWait>,
    /// Issue 1395 part two: the wait's limit, carried with the payloads of every answer (no try spent before the first throttle, the
    /// wait's tries after a wait), so a Lambda throttle of any `Prepare` after this answer still finds the deadline and the events left
    /// where the machine's `PlanningLeft` reads them. Only the very first `Prepare`, before any answer, has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_limit: Option<crate::planning_wait::WaitLimit>,
    /// When this answer was made (RFC 3339 UTC): what a run blocked by `PlanningLeft` before any decision counts its throttle from
    /// ([`crate::planning_wait::machine_end_reason`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<String>,
}

/// The https URLs the prompt names, for the research route's provenance gate: a page the user pointed at needs no search first. Found by
/// splitting on whitespace and the brackets and quotes that wrap links, trimming trailing punctuation; only `https://`, each at most
/// `max_bytes`, in order, without repeats, at most [`harness_protocol::research::MAX_PROMPT_URLS`]. The route canonicalises them when it
/// compares, and applies its own URL rules to a fetch.
pub fn prompt_urls(prompt: &str, max_bytes: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let delimiters = |c: char| {
        c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>' | '[' | ']' | '"' | '\'' | '`')
    };
    for token in prompt.split(delimiters) {
        let token = token.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if token.starts_with("https://")
            && token.len() <= max_bytes
            && !out.iter().any(|u| u == token)
        {
            out.push(token.to_string());
            if out.len() >= harness_protocol::research::MAX_PROMPT_URLS {
                break;
            }
        }
    }
    out
}

/// The seconds the run may last in all, for the row of its research policy: the request's `maxRunS`, else the stage's default of 24 hours,
/// and never more than the longest run. A run keeps working across many sessions, so the row has to outlive more than one. A value of 0 is
/// taken as absent (control-api refuses it). It is at least `max_lifetime_s`, the longest one session lives.
pub fn research_run_s(request: &StartDirectRunRequest, max_lifetime_s: u64) -> u64 {
    let total = request
        .max_run_s
        .filter(|s| *s > 0)
        .map_or(DEFAULT_MAX_RUN_S, |s| s.min(MAX_MAX_RUN_S));
    u64::from(total).max(max_lifetime_s)
}

/// The run's research policy row from its request and the stage settings: on unless the request says `enabled: false`, the stage's provider
/// and limits, an expiry an hour past the longest the run may last (`run_s`, see [`research_run_s`]), and the URLs of the prompt.
pub fn research_policy(
    run_id: &str,
    request: &StartDirectRunRequest,
    stage: &ResearchStage,
    now_s: u64,
    run_s: u64,
) -> PolicyItem {
    let enabled = request.research.is_none_or(|r| r.enabled);
    PolicyItem::new(
        run_id,
        enabled,
        stage.provider,
        stage.limits.clone(),
        now_s.saturating_add(run_s).saturating_add(3600),
    )
    .with_prompt_urls(prompt_urls(
        &request.prompt,
        stage.limits.url_bytes as usize,
    ))
}

/// The `<repo>` of a zip name (`run_tasks::repo_name`).
pub fn repo_name(t: &RunTarget) -> String {
    match t {
        RunTarget::Repo { repo } | RunTarget::NewRepo { repo } => match repo {
            RepoTarget::CodeCommit { name } | RepoTarget::GitHub { name, .. } => name.clone(),
            RepoTarget::GitLab { path } => path.rsplit('/').next().unwrap_or(path).to_string(),
        },
        RunTarget::S3Only => "s3-only".into(),
    }
}

/// The run's stored request, checked against its `run.created` event.
pub async fn read_request<S, B>(
    store: &S,
    blobs: &B,
    run_id: &str,
) -> Res<(StartDirectRunRequest, String)>
where
    S: Store,
    B: Blobs,
{
    let key = s3::request_key(run_id);
    let body = blobs
        .get(&key)
        .await?
        .ok_or_else(|| RunSessionError::Invalid(format!("run {run_id} has no {key}")))?;
    let sha = sha256_bytes(&body);
    match store.run_created_request_sha256(run_id).await? {
        Some(want) if want == sha => {}
        Some(_) => {
            return Err(RunSessionError::Invalid(format!(
                "{key} differs from the request run.created recorded"
            )));
        }
        None => {
            return Err(RunSessionError::Invalid(format!(
                "run {run_id} has no run.created event to check {key} against"
            )));
        }
    }
    let request: StartDirectRunRequest = serde_json::from_slice(&body)
        .map_err(|e| RunSessionError::Invalid(format!("{key}: {e}")))?;
    Ok((request, sha))
}

fn sha256_bytes(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The model row of `models.json` for the request's model on Cline, as the session needs it.
pub fn model_spec(model: &str) -> Res<DirectModelSpec> {
    model_spec_for(Engine::CLINE, model)
}

/// The row of `engine` for the request's model: the (engine, model) pair must have a row with a passing smoke record, else the start ends with
/// the pair in the words.
pub fn model_spec_for(engine: Engine, model: &str) -> Res<DirectModelSpec> {
    model_spec_in(builtin_catalog(), engine, model)
}

/// [`model_spec_for`] over any catalog.
pub fn model_spec_in(catalog: &Catalog, engine: Engine, model: &str) -> Res<DirectModelSpec> {
    let m = catalog
        .check(engine, model)
        .map_err(|e| RunSessionError::Invalid(e.to_string()))?;
    Ok(DirectModelSpec {
        id: m.id.clone(),
        region: m.region.clone(),
        protocol: m.protocol,
        context_tokens: m.context_tokens,
        max_output_tokens: m.max_output_tokens,
        default_reasoning_effort: m.reasoning_default().map(str::to_string),
    })
}

/// The routes agentd may switch to when the run's own route fails, for the request's model:
/// the model's other profile first, then the other supported models (`Models::failover_routes_for`). Every route has a smoke record. A model that needs
/// AWS data review is a route only when the request carries `providerSharing: true`: the session credentials cover exactly these
/// routes, so a run that did not agree to the review can never reach such a model by a switch.
pub fn failover_specs(model: &str, sharing: bool) -> Vec<DirectModelSpec> {
    failover_specs_for(Engine::CLINE, model, sharing)
}

/// The routes of a run of `engine`: only pairs that engine has a smoke record for.
pub fn failover_specs_for(engine: Engine, model: &str, sharing: bool) -> Vec<DirectModelSpec> {
    failover_specs_in(builtin_catalog(), engine, model, sharing)
}

/// [`failover_specs_for`] over any catalog.
pub fn failover_specs_in(
    catalog: &Catalog,
    engine: Engine,
    model: &str,
    sharing: bool,
) -> Vec<DirectModelSpec> {
    catalog.failover_routes_for(engine, model, sharing)
}

/// Issue 277: the chain of vendors of a run of `engine` on `model` (`Catalog::content_filter_chain_for`): each member with its routes and the
/// ids of the failover routes the session leaves out once it is on that member. The failover routes are not part of it, and the chain is
/// empty for a model whose row names no next vendor, so the run ends at a content filter as it did.
pub fn content_filter_chain_for(
    engine: Engine,
    model: &str,
    sharing: bool,
) -> Vec<ham_core::models::ChainStep> {
    content_filter_chain_in(builtin_catalog(), engine, model, sharing)
}

/// [`content_filter_chain_for`] over any catalog.
pub fn content_filter_chain_in(
    catalog: &Catalog,
    engine: Engine,
    model: &str,
    sharing: bool,
) -> Vec<ham_core::models::ChainStep> {
    catalog.content_filter_chain_for(engine, model, sharing)
}

/// Issue 277: the invocation's `contentFilterChain` for a chain: one entry for each route of each member, in order, with the ids that the
/// member's step leaves out. At most [`harness_protocol::direct::MAX_DIRECT_ROUTES`] entries; a chain that would hold more is cut at the limit.
pub fn chain_routes(
    steps: &[ham_core::models::ChainStep],
) -> Vec<harness_protocol::direct::DirectChainRoute> {
    steps
        .iter()
        .flat_map(|s| {
            s.routes
                .iter()
                .map(|r| harness_protocol::direct::DirectChainRoute {
                    route: r.clone(),
                    leaves_out: s.leaves_out.clone(),
                })
        })
        .take(harness_protocol::direct::MAX_DIRECT_ROUTES)
        .collect()
}

/// What `prepare` answers as the machine calls it: the payloads, or (issue 1395) the pause of a planning wait, which the machine's
/// `NeedsRepo` sends to the Wait state `PlanningWait`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Prepare {
    Prepared(Box<Prepared>),
    Wait(crate::planning_wait::WaitAnswer),
}

/// Issue 1395: `prepare` as the machine calls it, with its state ([`crate::planning_wait`]). After a throttle of StageRepo or CreateRepo
/// (the caught error at `throttled`: repo-gateway's `Throttled`, or Lambda's throttle of the invoke) it decides the wait: it writes the
/// run's `statusReason`, which names the throttled call and the time of the next try, and answers the pause for the machine's Wait state;
/// nothing waits inside this call. After the wait (`$.prep.result.wait`) it builds the payloads again; a repository that CreateRepo
/// created is not named again. The deadline is read from the Run item (its `maxRunS`, else the request's) on every try. At the deadline
/// the run is blocked: `Invalid` with the reason, which the machine's catch of this state sends to `Blocked`. Without a throttle it is
/// [`prepare`]; `start-session` takes the wait's reason off once the step answered.
pub async fn prepare_after<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    state: Option<&Value>,
    started_at: Option<&str>,
) -> Res<Prepare>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    use crate::planning_wait::{
        Decision, Retried, WaitAnswer, after_unreachable, before, deadline_ms, deadline_reason,
        decide, is_lambda_throttle, start_ms, throttled_call, waited,
    };
    let retried: Retried = match state {
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|e| RunSessionError::Invalid(format!("prepare state: {e}")))?,
        None => Retried::default(),
    };
    let throttled = retried.throttled.as_ref().filter(|f| f.is_set());
    let after_wait = waited(&retried)?;
    let started = retried.started_at.as_deref().or(started_at);
    if throttled.is_none() && after_wait.is_none() {
        return Ok(Prepare::Prepared(Box::new(
            prepare_once(deps, run_id, started).await?,
        )));
    }
    // After `PlanningPause` the state may hold no caught step: Lambda throttled the invoke of `Prepare` itself.
    let call = throttled.map_or_else(
        || "Lambda Invoke of run-session".to_string(),
        throttled_call,
    );
    let now = deps.cfg.now_ms();
    // The deadline of the run, from its Run item on every try (control-api copies `maxRunS` there), else from its stored request.
    let run = deps
        .store
        .get_run(run_id)
        .await?
        .ok_or_else(|| RunSessionError::Invalid(format!("run {run_id} has no Run item")))?;
    let max_run_s = match run.max_run_s {
        Some(s) => Some(s),
        None => {
            read_request(&deps.store, &deps.blobs, run_id)
                .await?
                .0
                .max_run_s
        }
    };
    let deadline = deadline_ms(started, max_run_s, now);
    let mut previous = before(&retried)?;
    if let Some(w) = &after_wait {
        if w.unreachable {
            // `PlanningPause` slept the stage's pause because Lambda throttled an invoke and no function computed one: the loops since
            // the last pause a decision answered are charged as tries.
            previous = Some(after_unreachable(
                previous.as_ref(),
                start_ms(started, now),
                now,
            ));
        }
        if w.last || now >= deadline {
            // The wait reached the run's deadline: no try follows.
            let since = previous.as_ref().map_or_else(
                || {
                    harness_protocol::common::rfc3339_of_unix(
                        i64::try_from(now / 1000).unwrap_or(i64::MAX),
                    )
                },
                |p| p.since.clone(),
            );
            return Err(RunSessionError::Invalid(deadline_reason(
                &call, &since, now,
            )));
        }
        // The pause has passed: prepare again, and `NeedsRepo` sends the run to the step.
        let mut out = prepare_once(deps, run_id, started).await?;
        if retried.created.is_some() {
            out.new_repo = None;
        }
        if let Some(w) = &previous {
            out.wait_limit = Some(crate::planning_wait::WaitLimit::of(w, deadline));
        }
        out.planning_wait = previous;
        return Ok(Prepare::Prepared(Box::new(out)));
    }
    let lambda = throttled.is_none_or(is_lambda_throttle);
    match decide(run_id, &call, previous.as_ref(), now, deadline, lambda) {
        Decision::Block(reason) => Err(RunSessionError::Invalid(reason)),
        Decision::Wait {
            reason,
            wait,
            planning_wait,
            wait_limit,
        } => {
            if !deps.store.set_planning_wait(run_id, Some(&reason)).await? {
                return Err(RunSessionError::Invalid(format!(
                    "run {run_id} is no longer active; it waits no longer"
                )));
            }
            println!(
                "{}",
                json!({"function": "run-session", "op": "prepare", "runId": run_id, "planningWait": planning_wait.tries, "pauseS": wait.pause_s})
            );
            Ok(Prepare::Wait(WaitAnswer {
                wait,
                planning_wait,
                wait_limit,
            }))
        }
    }
}

pub async fn prepare<S, T, M, R, B, P>(deps: &Deps<S, T, M, R, B, P>, run_id: &str) -> Res<Prepared>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    prepare_once(deps, run_id, None).await
}

/// The payloads of `run_id`, with the wait's limit before any throttle: the deadline from the execution's start (`started_at`, else the
/// clock) and the run's total, and no try spent ([`crate::planning_wait::WaitLimit::first`]).
async fn prepare_once<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    started_at: Option<&str>,
) -> Res<Prepared>
where
    S: Store,
    T: Tokens,
    M: Minter,
    R: Sessions,
    B: Blobs,
    P: PackageTokens,
{
    let run = deps
        .store
        .get_run(run_id)
        .await?
        .ok_or_else(|| RunSessionError::Invalid(format!("run {run_id} has no Run item")))?;
    if run.status != GoalStatus::Active {
        return Err(RunSessionError::Invalid(format!(
            "run {run_id} is {}; only an active run starts",
            serde_json::to_value(run.status)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default()
        )));
    }
    // Issue 1145: a held run is started only by its hold, after the write that takes its condition off.
    if run.start_when.is_some() {
        return Err(RunSessionError::Invalid(format!(
            "run {run_id} waits for its start condition; the stage's hold starts it"
        )));
    }
    let (request, _sha) = read_request(&deps.store, &deps.blobs, run_id).await?;
    if sha256_hex(&request.prompt) != run.prompt_sha256 {
        return Err(RunSessionError::Invalid(format!(
            "the stored request's prompt differs from the Run item of {run_id}"
        )));
    }
    if serde_json::to_value(&request.target).ok() != serde_json::to_value(&run.target).ok() {
        return Err(RunSessionError::Invalid(format!(
            "the stored request's target differs from the Run item of {run_id}"
        )));
    }
    let model = model_spec_for(Engine::or_default(request.engine), &request.model)?;
    let base_ref = request.base_ref.clone().or(run.base_ref.clone());
    // A follow-up starts from the head an earlier run delivered. control-api checked the source and stored the head it
    // resolved; the stored request is a file the control plane wrote, so the owner, the target and the head are checked again here. The
    // target is `s3-only` with no `baseRef`, or the source run's own repository with no `baseRef` or its branch `harness/<source run>`. The
    // repo-gateway loads the source's verified bundle and refuses a head it does not hold.
    // Issue 1503: a review of a later commit is staged from the source run's own repository, its branch pinned to the commit, while the run
    // itself stays a zip alone; `later_repo` is that repository.
    let mut later_repo = None;
    let from_run = match &request.continue_from {
        None => None,
        Some(c) => {
            let later = ham_core::review::later_head(&request)
                .filter(|commit| c.head_sha.as_deref() == Some(*commit));
            let bad =
                |why: &str| RunSessionError::Invalid(format!("continueFrom {}: {why}", c.run_id));
            if request.required_base_sha.is_some() && later.is_none() {
                return Err(bad(
                    "requiredBaseSha goes with a follow-up only in a review of a later commit of the source run",
                ));
            }
            match &run.target {
                RunTarget::S3Only if later.is_some() => {}
                RunTarget::S3Only if base_ref.is_some() => {
                    return Err(bad("a follow-up on s3-only has no baseRef"));
                }
                RunTarget::NewRepo { .. } => {
                    return Err(bad(
                        "a follow-up targets the repository itself, not --new-repo",
                    ));
                }
                RunTarget::Repo { .. } => {
                    let own = [
                        format!("harness/{}", c.run_id),
                        format!("refs/heads/harness/{}", c.run_id),
                    ];
                    if let Some(b) = &base_ref
                        && !own.contains(b)
                    {
                        return Err(bad(&format!(
                            "a repository follow-up names no baseRef but harness/{}, not {b}",
                            c.run_id
                        )));
                    }
                }
                RunTarget::S3Only => {}
            }
            let Some(head) = c.head_sha.clone() else {
                return Err(bad("the stored request has no resolved head"));
            };
            let source = match deps.store.get_run(&c.run_id).await? {
                Some(source) if source.owner_principal_arn == run.owner_principal_arn => source,
                _ => return Err(bad("the source run is not a run of this run's owner")),
            };
            if let RunTarget::Repo { repo } = &run.target {
                let same = match &source.target {
                    RunTarget::Repo { repo: r } | RunTarget::NewRepo { repo: r } => r == repo,
                    RunTarget::S3Only => false,
                };
                if !same {
                    return Err(bad(&format!(
                        "a follow-up on {repo} continues a run of that repository; the source run targeted {}",
                        ham_core::run_index::target_text(&source.target)
                    )));
                }
            }
            if later.is_some() {
                match &source.target {
                    RunTarget::Repo {
                        repo: repo @ RepoTarget::CodeCommit { .. },
                    }
                    | RunTarget::NewRepo {
                        repo: repo @ RepoTarget::CodeCommit { .. },
                    } => later_repo = Some(repo.clone()),
                    other => {
                        return Err(bad(&format!(
                            "the source run targeted {}, so it has no repository whose later commit could be reviewed",
                            ham_core::run_index::target_text(other)
                        )));
                    }
                }
                None
            } else {
                Some(json!({"runId": c.run_id, "headSha": head}))
            }
        }
    };
    // The repo-gateway looks for container use in the staged repository only when the run could end up on the Instances machine. The list is
    // the user's, else the word `default`, which the gateway expands to the built-in list.
    let container_signals: Option<Vec<String>> =
        crate::compute::needs_container_check(request.compute.as_ref(), deps.cfg.compute.policy)
            .then(|| {
                request
                    .compute
                    .as_ref()
                    .and_then(|c| c.container_signals.clone())
                    .unwrap_or_else(|| vec![ham_core::container_signals::DEFAULT_WORD.to_string()])
            });
    // Issue 1479: the branches leave the run machine's state, whose input and output hold 256 KiB. The list is written as one object of the
    // run's input, in the request's order (a put replaces it, so a prepare run again writes the same bytes), and the payload names its
    // count and digest. A put that fails fails prepare: no payload with a count goes out without its object.
    let fetch_list = match request.fetch_branches.as_slice() {
        [] => None,
        list => {
            let body = serde_json::to_vec(&json!({ "fetchBranches": list }))
                .map_err(|e| RunSessionError::Invalid(e.to_string()))?;
            deps.blobs
                .put(
                    &harness_protocol::store::s3::fetch_branches_key(run_id),
                    &body,
                )
                .await?;
            Some((list.len(), harness_protocol::direct::sha256_hex(&body)))
        }
    };
    let stage_of = |target: Value| {
        let mut v = json!({"operation": "stage", "runId": run_id, "target": target});
        if let Some(list) = &container_signals {
            v["containerSignals"] = json!(list);
        }
        if let Some(b) = &base_ref {
            v["baseRef"] = json!(b);
        }
        // Issue 1365: the commit the tip of `baseRef` must be. The gateway compares the tip it fetches with it before it writes anything, and
        // `prepare` runs at the run's real start (a held run's hold takes its condition off first), so the tip is the one of that moment.
        if let Some(sha) = &request.required_base_sha {
            v["requiredBaseSha"] = json!(sha);
        }
        if let Some(f) = &from_run {
            v["fromRun"] = f.clone();
        }
        // Issue 1082: the repositories the run reads, as the request names them; the gateway checks and stages each one.
        if !request.read_repos.is_empty() {
            v["readRepos"] = json!(request.read_repos);
        }
        // Issue 1193: the branches of the run's own repository that the session's clone gets; the gateway checks and stages each one. Issue
        // 1479: the names are in the object written below, and the payload carries only their count and the object's digest.
        if let Some((count, sha)) = &fetch_list {
            v["fetchBranchCount"] = json!(count);
            v["fetchBranchesSha256"] = json!(sha);
        }
        v
    };
    let to_json = |repo: &RepoTarget| {
        serde_json::to_value(repo).map_err(|e| RunSessionError::Invalid(e.to_string()))
    };
    // The research policy row. Research is an optional extra: a row that cannot be written leaves research off for this run (the
    // route answers `disabled` to a run without a row) and never stops the run.
    if let Some(stage) = &deps.cfg.research {
        let row = research_policy(
            run_id,
            &request,
            stage,
            deps.cfg.now_ms() / 1000,
            research_run_s(&request, deps.cfg.max_lifetime_s),
        );
        if let Err(e) = deps.store.put_research_policy(&row).await {
            println!(
                "{}",
                json!({"function": "run-session", "op": "prepare", "runId": run_id, "research": "policy row not written", "reason": e.to_string()})
            );
        }
    }
    let (new_repo, stage) = match &run.target {
        RunTarget::Repo { repo } => (None, stage_of(to_json(repo)?)),
        RunTarget::NewRepo { repo } => (
            Some(json!({"operation": "new-repo", "runId": run_id, "target": to_json(repo)?})),
            stage_of(to_json(repo)?),
        ),
        // repo-gateway writes the empty base for the run target itself (no repository call).
        RunTarget::S3Only => match &later_repo {
            Some(repo) => (None, stage_of(to_json(repo)?)),
            None => (None, stage_of(json!({"mode": "s3-only"}))),
        },
    };
    let now = deps.cfg.now_ms();
    let deadline =
        crate::planning_wait::deadline_ms(started_at, run.max_run_s.or(request.max_run_s), now);
    Ok(Prepared {
        new_repo,
        stage,
        repo: repo_name(&run.target),
        target: run.target.clone(),
        model,
        planning_wait: None,
        wait_limit: Some(crate::planning_wait::WaitLimit::first(deadline)),
        answered_at: Some(harness_protocol::common::rfc3339_of_unix(
            i64::try_from(now / 1000).unwrap_or(i64::MAX),
        )),
    })
}
