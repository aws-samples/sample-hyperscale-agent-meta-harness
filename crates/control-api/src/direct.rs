//! `POST /v1/direct/runs`: a run that passes the user's prompt, unchanged, to
//! Cline on one model with the user's rules. No planner, roles, gates or evaluator read it.
//!
//! The request is its own type (`StartDirectRunRequest`, which refuses unknown members). Nothing is written until the request
//! is valid: the model must be in `models.json`, the rules and the nudge must pass `ham_core::rules`.
//!
//! After validation the start is: the idempotency claim, the request in S3, the Run item, the root Goal and `run.created`
//! (whose payload says `"mode": "direct"`), and one execution named after the run. Between the claim and the request in S3 a request that
//! would launch a run asks the stage's deploy lock: a stage that is being updated starts no new runs.

use crate::admission::now_epoch_s;
use crate::body::parse_body;
use crate::direct_models;
use crate::handler::{
    Blobs, DOWNLOAD_URL_TTL, Deps, Execution, OBJECTIVE_ITEM_MAX_BYTES, ReadOrRefused, Reply,
    Store, StoreError, V1Request, compute_not_set_up, error, head_bytes, json, not_found, owned,
    unavailable, valid_idempotency_key,
};
use crate::head::MAX_EVIDENCE_BYTES;
use crate::ids::{new_ulid, now_rfc3339, sha256_hex};
use ham_core::runtag::edit::{TagState, inherit, start_tag_refusal, start_tags};
use ham_core::tables::group_digits;
use harness_protocol::api::ApiError;
use harness_protocol::api::v1::{
    StartCheckAsRepo, StartCheckReason, StartCheckResponse, StartCheckRule, StartDirectRunRequest,
    StartRunResponse,
};
use harness_protocol::common::Engine;
use harness_protocol::direct::{
    ComputeMode, ContinueFrom, DEFAULT_MAX_RUN_S, DEFAULT_SNAPSHOT_EVERY_S, DirectOutcome,
    EngineConfigProblem, MAX_INPUT_WAIT_S, MAX_MAX_RUN_S, MAX_REPORT_STEP_S, MAX_SNAPSHOT_EVERY_S,
    MIN_MAX_RUN_S, MIN_SNAPSHOT_EVERY_S, check_attachments, check_continue_from,
    check_engine_config, check_goal, check_limits, check_memory_guard, check_read_repos,
    check_review, check_skills, check_test_command, max_run_s_ok, report_step_s_ok,
    s3 as direct_s3, snapshot_every_s_ok,
};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::store::{GoalItem, IdempotencyItem, RunItem, UpdateWait, s3};
use harness_protocol::target::{RepoTarget, RunTarget};
use serde_json::json as value;

const RETRY: &str = "retry with the same Idempotency-Key";

/// Issue 1319: the variable of the stage's setting that lets the delivery of every repository run take files under `.github/workflows/`.
pub const WORKFLOW_FILES_ENV: &str = "HAMH_DELIVERY_WORKFLOW_FILES";

/// Issue 1319: the stage's setting [`WORKFLOW_FILES_ENV`] as `get` reads it: `on` or `off` in any letter case, with the ASCII whitespace
/// around it trimmed; unset or empty is off. Any other word is an error that names the variable, so the function does not start on a
/// setting it would read another way than the deploy wrote it (the deploy and the CDK app take only the two words).
pub fn workflow_files_from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<bool, String> {
    let raw = get(WORKFLOW_FILES_ENV).unwrap_or_default();
    let word = raw
        .trim_matches(|c: char| c.is_ascii_whitespace())
        .to_ascii_lowercase();
    match word.as_str() {
        "" | "off" => Ok(false),
        "on" => Ok(true),
        _ => Err(format!("{WORKFLOW_FILES_ENV}: {raw:?} is not on or off")),
    }
}

/// The status of the reasoning-level refusal: 422, like the model check beside it.
pub const REASONING_REFUSAL_STATUS: u16 = 422;

/// Why the engine settings of a request ask for a reasoning level the chosen model's row does not list as accepted, or `None`. `default` and
/// `off` are never checked against the row, and a request without the key is not checked at all.
pub fn reasoning_refusal(
    models: &direct_models::DirectModels,
    r: &StartDirectRunRequest,
) -> Option<ham_core::models::ReasoningRefusal> {
    let level = r
        .engine_config
        .as_ref()?
        .get("reasoning.effort")?
        .as_str()?;
    if matches!(level, "default" | "off") {
        return None;
    }
    models.check_reasoning(&r.model, level).err()
}

/// Why the engine member of a request is refused: the status, the stable `code` and the words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineRefusal {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

/// The engines a run may name: the engines that have a profile in this build (`harness_core::engine_profile::known_engine`, the one list) and at least one
/// row with a passing smoke record in `catalog`. The default engine first.
fn supported_engines(catalog: &direct_models::Catalog) -> Vec<Engine> {
    catalog
        .engines()
        .into_iter()
        .filter(|e| harness_core::engine_profile::known_engine(e.as_str()).is_ok())
        .filter(|e| {
            catalog
                .for_engine(*e)
                .is_some_and(|l| l.models().iter().any(|m| m.selectable()))
        })
        .collect()
}

/// The refusal of the engine of a request and of its (engine, model) pair, or `None`. A request that names no engine is a request for the default
/// engine and is checked exactly as it was: the model must be a selectable row of that engine's list, with the same words. A request that names an engine needs a profile for it
/// in this build (422 `unknown-engine`) and a row of that engine for the model with a passing smoke record (422 `unknown-model` or `model-not-smoked`; the words
/// name the pair).
pub fn engine_refusal(
    catalog: &direct_models::Catalog,
    r: &StartDirectRunRequest,
) -> Option<EngineRefusal> {
    let engine = Engine::or_default(r.engine);
    if let Some(named) = r.engine
        && harness_core::engine_profile::known_engine(named.as_str()).is_err()
    {
        // Issue 524: an engine whose rows the catalog holds before the build has its profile (rows that wait for their smoke records). A pending row of
        // it is refused as not smoked, the words a later build with the profile gives too; a smoked pair still waits for the profile below.
        if catalog.for_engine(named).is_some()
            && let Err(e) = catalog.check(named, &r.model)
        {
            return Some(EngineRefusal {
                status: 422,
                code: e.code(),
                message: e.to_string(),
            });
        }
        let names: Vec<String> = supported_engines(catalog)
            .into_iter()
            .map(|e| e.to_string())
            .collect();
        return Some(EngineRefusal {
            status: 422,
            code: "unknown-engine",
            message: format!(
                "engine {:?} is not one of the supported engines: {}",
                named.as_str(),
                names.join(", ")
            ),
        });
    }
    let refused = |code, message| {
        Some(EngineRefusal {
            status: 422,
            code,
            message,
        })
    };
    match catalog.check(engine, &r.model) {
        Err(e) => refused(e.code(), e.to_string()),
        Ok(m) => m
            .region_for(r.model_region.as_deref())
            .err()
            .and_then(|e| refused(ham_core::models::REGION_NOT_OFFERED, e.to_string())),
    }
}

/// The refusal of settings that are for another engine than the run uses, or `None`. The engine of the run is the request's, or the default engine
/// when it names none. `refusal` calls it after the settings check itself, so a member the check already refuses (an engine with no key table) keeps its
/// words; this one closes the case of settings for an engine that has a table but is not the run's.
pub fn engine_config_mismatch(r: &StartDirectRunRequest) -> Option<EngineRefusal> {
    let engine = Engine::or_default(r.engine);
    let cfg = r.engine_config.as_ref()?;
    (cfg.engine != engine.as_str()).then(|| EngineRefusal {
        status: 400,
        code: "invalid-engine-config",
        message: format!(
            "engineConfig is for engine {:?}, but the run uses engine {:?}; send the settings of the engine the run uses",
            cfg.engine,
            engine.as_str()
        ),
    })
}

/// The status of the provider-sharing refusal: 400, because the request lacks a member the chosen model needs.
pub const PROVIDER_SHARING_REFUSAL_STATUS: u16 = 400;

/// Why the request names a model that needs AWS data review without agreeing to it, or `None`. `models` is the list of the engine the request
/// names. A model this list does not know is the business of the model check, so it
/// passes here. `providerSharing: false` is the same as no member.
pub fn provider_sharing_refusal(
    models: &direct_models::DirectModels,
    r: &StartDirectRunRequest,
) -> Option<ham_core::models::SharingRefusal> {
    let model = models.models().iter().find(|m| m.id == r.model)?;
    model.check_sharing(r.provider_sharing == Some(true)).err()
}

/// The 4xx a direct request earns before anything is written, or `None`.
fn refusal(r: &StartDirectRunRequest) -> Option<Reply> {
    refusal_with(direct_models::builtin_catalog(), r)
}

/// [`refusal`] over another catalog (tests).
fn refusal_with(catalog: &direct_models::Catalog, r: &StartDirectRunRequest) -> Option<Reply> {
    if r.prompt.trim().is_empty() {
        return Some(error(400, "bad-request", "prompt is empty"));
    }
    // The one limit of a request: what the platform takes in one call. The prompt, the rules, the skills, the attachments and the two prompt
    // files have no size of their own; the refusal names the bound and the part that weighs most.
    if let Err(e) = harness_protocol::direct::check_request(r) {
        return Some(error(413, "payload-too-large", &e.to_string()));
    }
    if let Some(s) = r.input_wait_s
        && s > MAX_INPUT_WAIT_S
    {
        return Some(error(
            400,
            "bad-request",
            &format!(
                "inputWaitS is {s} seconds; the limit is {MAX_INPUT_WAIT_S} (0, or leaving it out, means do not wait)"
            ),
        ));
    }
    // Issue 1354 (protocol 1.90.0): the hold at the last seal for one check result; 0 is dropped below, as for `inputWaitS`.
    if let Some(s) = r.check_wait_s
        && s > MAX_INPUT_WAIT_S
    {
        return Some(error(
            400,
            "bad-request",
            &format!(
                "checkWaitS is {s} seconds; the limit is {MAX_INPUT_WAIT_S} (0, or leaving it out, means the run holds for no check result)"
            ),
        ));
    }
    // The seconds one command of the clean-checkout test report may run: the check agentd calls again.
    if let Some(s) = r.report_step_s
        && !report_step_s_ok(s)
    {
        return Some(error(
            400,
            "bad-request",
            &format!("reportStepS is {s} seconds; it must be 1 to {MAX_REPORT_STEP_S}"),
        ));
    }
    // The total seconds the run may use across its sessions: the one check `ham` and run-session also call.
    if let Some(s) = r.max_run_s
        && !max_run_s_ok(s)
    {
        return Some(error(
            400,
            "bad-request",
            &format!(
                "maxRunS is {s} seconds; it must be {} to {} (leaving it out means {})",
                MIN_MAX_RUN_S, MAX_MAX_RUN_S, DEFAULT_MAX_RUN_S
            ),
        ));
    }
    // The seconds between two looks of the worker for a copy of the run's work: the one
    // check run-session calls again.
    if let Some(s) = r.snapshot_every_s
        && !snapshot_every_s_ok(s)
    {
        return Some(error(
            400,
            "bad-request",
            &format!(
                "snapshotEveryS is {s} seconds; it must be {MIN_SNAPSHOT_EVERY_S} to {MAX_SNAPSHOT_EVERY_S} (leaving it out means {DEFAULT_SNAPSHOT_EVERY_S}). The copies of a run's work cannot be switched off"
            ),
        ));
    }
    // Issue 1355 (protocol 1.88.0): the run's own silence limit, the one check `ham` and run-session also call. A good value is stored as sent;
    // run-session writes it into the invocation of every session over the stage's `HAMH_PROVIDER_SILENCE_S`.
    if let Some(s) = r.provider_silence_s
        && !harness_protocol::direct::request_provider_silence_s_ok(s)
    {
        return Some(error(
            400,
            "bad-request",
            &format!(
                "providerSilenceS is {s} seconds; it must be {} to {} (leaving it out means the stage's value). It is how long the engine may go without output before the harness cancels the prompt.",
                harness_protocol::direct::MIN_REQUEST_PROVIDER_SILENCE_S,
                harness_protocol::direct::MAX_PROVIDER_SILENCE_S
            ),
        ));
    }
    // Issue 616 (protocol 1.90.0): the run's own command window, the one check `ham` also calls. A good value is stored as sent; agentd takes
    // it before the stage's `AGENTD_GOAL_COMMAND_WINDOW_S`.
    if let Some(s) = r.command_window_s
        && !harness_protocol::direct::command_window_s_ok(s)
    {
        return Some(error(
            422,
            "invalid-command-window",
            &format!(
                "commandWindowS is {s} seconds; it must be 0 or {} to {} (leaving it out means the stage's window, 0 judges each interval alone), and it is how far back the evidence that a command is running reaches.",
                harness_protocol::direct::MIN_COMMAND_WINDOW_S,
                harness_protocol::direct::MAX_COMMAND_WINDOW_S
            ),
        ));
    }
    // The resumes on the chosen route after the engine's own idle timeout (issues 1130 and 1138): the one check that `ham` and the worker
    // also call. The member is stored as sent; nothing is written for a count above the most.
    if let Some(n) = r.idle_timeout_retries
        && !harness_protocol::direct::idle_timeout_retries_ok(n)
    {
        return Some(error(
            400,
            "bad-request",
            &format!(
                "idleTimeoutRetries is {n}; it must be 0 to {} (leaving it out means {}). It is how many times the worker resumes on the chosen route after the engine's own idle timeout before it switches to the next route.",
                harness_protocol::direct::MAX_IDLE_TIMEOUT_RETRIES,
                harness_protocol::direct::DEFAULT_IDLE_TIMEOUT_RETRIES
            ),
        ));
    }
    // Issue 1145: the start condition's shape, the one check `ham` also calls. It judges no state of the stage, so a repeat of an accepted
    // request with its Idempotency-Key is never refused for a time that has passed since; the stage starts such a run at its first look.
    if let Some(w) = &r.start_when
        && let Some(why) = harness_protocol::direct::start_when_refusal(w, now_epoch_s())
    {
        return Some(error(400, "bad-request", &why));
    }
    // Protocol 1.84.0: the three members declared before their features are built. Each one's
    // own check first (a 400 with its sentence, as when the member is served), then the 422 of a member this stage does not serve yet;
    // nothing is written for a request that holds one.
    if let Some(reply) = planned_refusal(r) {
        return Some(reply);
    }
    // The container signals of the `compute` member: the one check `ham` also calls.
    if let Some(list) = r
        .compute
        .as_ref()
        .and_then(|c| c.container_signals.as_deref())
        && let Err(e) = ham_core::container_signals::check_list(list)
    {
        return Some(error(400, "invalid-container-signals", &e));
    }
    // The engine of the run and the (engine, model) pair; for a request that names no engine this is the model check it always was.
    if let Some(e) = engine_refusal(catalog, r) {
        return Some(error(e.status, e.code, &e.message));
    }
    // Issue 1281: the run's approved model list, the one check of `ham` and the worker, and the run's own model on it: a start outside
    // it is refused in one sentence that names the model and the list, and nothing is written. A request without a list is as before.
    if let Err(e) = harness_protocol::model_choice::check_allowed_models(&r.allowed_models) {
        return Some(error(400, "invalid-allowed-models", &e.to_string()));
    }
    if !harness_protocol::model_choice::allows(&r.allowed_models, &r.model) {
        return Some(error(
            422,
            harness_protocol::model_choice::MODEL_NOT_ALLOWED,
            &harness_protocol::model_choice::not_allowed_sentence(&r.model, &r.allowed_models),
        ));
    }
    // The list of the engine the run uses; the pair passed `engine_refusal`, so the engine has rows (the default list is the answer of a request that names none).
    let engine_list = catalog
        .for_engine(Engine::or_default(r.engine))
        .unwrap_or_else(|| catalog.default_list());
    // A model that needs AWS data review: the request must agree to it, in the same words `ham` refuses with before it sends anything.
    if let Some(e) = provider_sharing_refusal(engine_list, r) {
        return Some(error(
            PROVIDER_SHARING_REFUSAL_STATUS,
            e.code(),
            &e.server_message(),
        ));
    }
    if let Err(e) = ham_core::rules::validate_rule_files(&r.rules) {
        return Some(error(400, "invalid-rules", &e.to_string()));
    }
    if let Some(n) = &r.nudge
        && let Err(e) = ham_core::rules::validate_continue(n)
    {
        return Some(error(400, "invalid-nudge", &e.to_string()));
    }
    // The one skills validator that `ham` and agentd also call.
    if let Err(e) = check_skills(&r.skills) {
        return Some(error(400, "invalid-skills", &e.to_string()));
    }
    // The attachments: the one validator of `ham` and agentd, with words that name the item and never
    // its content. The `goal`, `research` and `thirdParty` members are checked by the request type itself (a wrong type or an unknown key is a
    // 400 `bad-request` before anything is written) and are stored as sent.
    if let Err(e) = check_attachments(&r.attachments) {
        return Some(error(400, "invalid-attachments", &e.to_string()));
    }
    // The repositories the run reads besides its own (protocol 1.71.0, issue 1082): the one check of `ham`, the repo-gateway and the worker.
    // The stage's repository-name rule and allowlist are asked of each one where the start asks them of the target (issue 1357,
    // `repos_admitted`), and the repo-gateway asks them again when it stages each one.
    if let Err(e) = check_read_repos(&r.read_repos) {
        return Some(error(400, "invalid-read-repos", &e.to_string()));
    }
    // The branches of the run's own repository that the session's clone gets (protocol 1.80.0, issue 1193): the one check of `ham`, the
    // repo-gateway and the worker, with the target (only a run of an existing repository has a repository to fetch from) and the base branch
    // the request names (issue 1217; `main` for a follow-up). Whether each branch exists, and the default branch of a run without `baseRef`,
    // are the repo-gateway's questions when it stages the run.
    if let Err(e) = harness_protocol::direct::check_fetch_run(
        &r.target,
        harness_protocol::direct::clone_base(r.base_ref.as_deref(), r.continue_from.is_some()),
        &r.fetch_branches,
    ) {
        return Some(error(400, "invalid-fetch-branches", &e.to_string()));
    }
    // Issue 1365 (protocol 1.89.0): the commit the run must start from. The repo-gateway compares the branch tip with it when it stages the
    // run; here the member's form and the start it is part of are checked, before anything is written.
    if let Some(sha) = &r.required_base_sha
        && let Some(why) = required_base_refusal(r, sha)
    {
        return Some(error(400, "invalid-base", &why));
    }
    // The session of a coordinator's watch (protocol 1.82.0, issue 1245): the one check of `ham` and control-api. Nothing is written for a name
    // the rule refuses.
    if let Some(name) = &r.watch_session
        && let Err(rule) = harness_protocol::session_watch::check_watch_session(name)
    {
        return Some(error(
            400,
            "invalid-request",
            &format!("watchSession is not a session name: {rule}"),
        ));
    }
    // The files of `--attach` that do not fit in one request (protocol 1.74.0, issue 1146): the one check of `ham` and agentd, with the
    // attachments of the same request (a name used twice among both is refused), and the words of an attachment.
    if let Err(e) = harness_protocol::direct::check_uploads(&r.uploads, &r.attachments) {
        return Some(error(400, "invalid-attachments", &e.to_string()));
    }
    // Row R43 (review): a series cannot carry uploads. The files go under the first run's own input, the next run of the series copies the
    // request with its `uploads` list, and its worker reads them under its own id, where none exists: every later run would fail before its
    // prompt. Refused with the code of the retry and the resume (issue 1146), before anything is written.
    if r.schedule.is_some() && !r.uploads.is_empty() {
        return Some(error(
            409,
            ham_core::attachments::UPLOADS_NOT_CARRIED,
            ham_core::attachments::SERIES_UPLOADS_NOT_CARRIED,
        ));
    }
    // The engine settings (protocol 1.39.0): the one check that `ham` and agentd also call. The reply names the problem, the key (when it is plain
    // text) and the rule, and never a value; nothing is written.
    if let Some(c) = &r.engine_config
        && let Err(p) = check_engine_config(c)
    {
        return Some(engine_config_refusal(&p));
    }
    // Settings for another engine than the run uses, after the settings check so that its words stay for the members it refuses.
    if let Some(e) = engine_config_mismatch(r) {
        return Some(error(e.status, e.code, &e.message));
    }
    if let Some(harness_protocol::direct::ContextWindow::Tokens(tokens)) =
        r.engine_config.as_ref().and_then(|c| c.context_window())
        && let Ok(model) = engine_list.check(&r.model)
        && tokens.get() > u64::from(model.context_tokens)
    {
        return Some(error(
            400,
            "context-window-exceeds-model",
            &format!(
                "context.window_tokens exceeds the {}-token context window for {}.",
                group_digits(u64::from(model.context_tokens)),
                model.name
            ),
        ));
    }
    // The reasoning level the user asked for: the row of the chosen model must list it as accepted.
    if let Some(e) = reasoning_refusal(engine_list, r) {
        return Some(error(REASONING_REFUSAL_STATUS, e.code(), &e.to_string()));
    }
    // The stall limits of the `goal` member: the one check that `ham` and agentd also call. The reply names the member
    // and its range and never the value; nothing is written.
    if let Some(g) = &r.goal
        && let Err(p) = check_goal(g)
    {
        return Some(error(400, "invalid-goal", &p.to_string()));
    }
    // The per-run limits: the one check that `ham` and agentd also call. The reply names the member and its range and never
    // the value; nothing is written.
    if let Some(l) = &r.limits
        && let Err(p) = check_limits(l)
    {
        return Some(error(400, "invalid-limits", &p.to_string()));
    }
    // The settings of the worker's memory guard: the one check that `ham` and agentd also call. A number outside its bounds is
    // refused with the member, the number and the bounds; nothing is written and nothing is moved to a bound.
    if let Some(m) = &r.memory_guard
        && let Err(p) = check_memory_guard(m)
    {
        return Some(error(400, "invalid-memory-guard", &p.to_string()));
    }
    // The review round's member: the one check that `ham` and agentd also call. The reply names the member and the rule and
    // never the text or a hash; nothing is written.
    if let Some(v) = &r.review
        && let Err(p) = check_review(v)
    {
        return Some(error(400, "invalid-review", &p.to_string()));
    }
    // The run's own test command file for the clean-checkout test report (protocol 1.69.0): the one check that `ham` and the worker also call.
    // The reply names the line and the rule and never the text; nothing is written.
    if let Some(t) = &r.test_command
        && let Err(why) = check_test_command(t)
    {
        return Some(error(400, "invalid-test-command", &why));
    }
    if let Some(c) = &r.continue_from {
        if let Some(why) = continue_target_refusal(r, &c.run_id) {
            return Some(error(400, "invalid-continue-from", &why));
        }
        if let Err(e) = check_continue_from(c) {
            return Some(error(400, "invalid-continue-from", &e.to_string()));
        }
    }
    None
}

/// The 400 `invalid-engine-config` reply: `code`, the words of the check in `message`, the stable word of the problem in `problem`, the key in `key`
/// (left out when it has unusual characters) and the rule in `rule`. A client that reads only `code` and `message` (the `ApiError` shape) sees
/// the same words as every other refusal.
fn engine_config_refusal(p: &EngineConfigProblem) -> Reply {
    let mut body = serde_json::Map::new();
    body.insert("code".into(), value!("invalid-engine-config"));
    body.insert("message".into(), value!(p.to_string()));
    body.insert("problem".into(), value!(p.code()));
    if let Some(key) = p.key() {
        body.insert("key".into(), value!(key));
    }
    body.insert("rule".into(), value!(p.rule()));
    json(400, &serde_json::Value::Object(body))
}

/// Why the target and base of a request with `continueFrom` cannot be right, or `None`. A follow-up starts from the commit
/// the source run delivered: the `s3-only` target takes no `baseRef` (except a review of a later commit, issue 1503); a CodeCommit repository takes no `baseRef` or the source's own branch
/// `harness/<source run>` (the base is that commit whatever has become of the branch); a new repository or any other kind of repository cannot be
/// continued. That the repository is the one the source run used is checked against the source run ([`resolve_continue`]).
fn continue_target_refusal(r: &StartDirectRunRequest, source: &str) -> Option<String> {
    match &r.target {
        // Issue 1503: a review of a later commit names the source run's own branch, pinned to the commit; the run stays a zip alone.
        RunTarget::S3Only if ham_core::review::later_head(r).is_some() => None,
        RunTarget::S3Only if r.base_ref.is_some() => Some(
            "continueFrom with the s3-only target takes no baseRef (a repository follow-up may name only harness/<runId> of the run it continues)"
                .to_string(),
        ),
        RunTarget::S3Only => None,
        RunTarget::NewRepo { .. } => Some(
            "continueFrom does not start a --new-repo run: name the repository the run used (cc:<name>) or use the s3-only target".to_string(),
        ),
        RunTarget::Repo { repo } if !matches!(repo, RepoTarget::CodeCommit { .. }) => Some(
            "continueFrom takes the s3-only target or a CodeCommit repository (cc:<name>)".to_string(),
        ),
        RunTarget::Repo { .. } => {
            let own = [
                format!("harness/{source}"),
                format!("refs/heads/harness/{source}"),
            ];
            match &r.base_ref {
                Some(b) if !own.contains(b) => Some(format!(
                    "a repository follow-up starts from the commit run {source} delivered; baseRef {b} is not accepted (name harness/{source} or leave it out)"
                )),
                _ => None,
            }
        }
    }
}

/// The source of a follow-up run. The run must be the caller's, or any run for a controller of the stage (issue 1396; any other case answers like a missing run, so a run id never
/// reveals another principal's run), finished, and its verified bundle must name a head on `refs/heads/harness/<runId>`; a head the client
/// named must be that one. Returns the `continueFrom` to store, with the head control-api resolved, and the status of the source run, or
/// the reply that refuses the start. Nothing is written here. Issue 1503: `later` is the commit of a review of a later commit; the source
/// run must have a CodeCommit repository, and a stored request that is retried names that commit as its head already.
async fn resolve_continue<S: Store, B: Blobs, E: Execution>(
    c: &ContinueFrom,
    later: Option<&str>,
    target: &RunTarget,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Result<ResolvedContinue, Reply> {
    let source = match owned(&deps.store, &c.run_id, deps.caller(caller)).await {
        Ok(Some(run)) => run,
        Ok(None) => return Err(not_found(&format!("no run {} for this caller", c.run_id))),
        Err(e) => return Err(unavailable(&e, RETRY)),
    };
    // A repository follow-up continues a run of the same repository (the pull request it opens is aimed at that run's branch or at the
    // destination of that run's pull request); the source run kept its own target on its Run item.
    if let RunTarget::Repo { repo } = target {
        let same = match &source.target {
            RunTarget::Repo { repo: used } | RunTarget::NewRepo { repo: used } => used == repo,
            RunTarget::S3Only => false,
        };
        if !same {
            return Err(error(
                400,
                "invalid-continue-from",
                &format!(
                    "run {} targeted {}; a follow-up on {repo} continues a run of the same repository",
                    c.run_id,
                    ham_core::run_index::target_text(&source.target)
                ),
            ));
        }
    }
    // Issue 1503: the one repository a review of a later commit reads is the source run's own.
    let later = match (later, &source.target) {
        (None, _) => None,
        (
            Some(commit),
            RunTarget::Repo {
                repo: repo @ RepoTarget::CodeCommit { .. },
            }
            | RunTarget::NewRepo {
                repo: repo @ RepoTarget::CodeCommit { .. },
            },
        ) => Some((commit.to_string(), repo.clone())),
        (Some(commit), _) => {
            return Err(error(
                400,
                "invalid-continue-from",
                &format!(
                    "run {} delivered to {}, so it has no repository that could hold commit {commit}; review the head it delivered instead",
                    c.run_id,
                    ham_core::run_index::target_text(&source.target)
                ),
            ));
        }
    };
    if source.status == GoalStatus::Active {
        return Err(error(
            409,
            "run-active",
            &format!(
                "run {} has not finished; a follow-up starts from the code a finished run delivered",
                c.run_id
            ),
        ));
    }
    let key = s3::verified_bundle_key(&c.run_id);
    let no_head = || {
        error(
            409,
            "no-delivered-head",
            &format!("run {} delivered no code to continue from", c.run_id),
        )
    };
    // Whether the bundle exists is asked by a listing by the key, not by a read: a role that may not list the bucket gets 403 for a GET of an
    // absent key, which `read_prefix` reports as unavailable, and a run that delivered nothing would answer "retry" for ever.
    match deps.blobs.exists(&key).await {
        Ok(true) => {}
        Ok(false) => return Err(no_head()),
        Err(e) => return Err(unavailable(&e, RETRY)),
    }
    let object = match deps
        .blobs
        .read_prefix(&key, ham_core::snapshot::HEADER_BYTES)
        .await
    {
        Ok(Some(o)) => o,
        // Removed between the listing and the read.
        Ok(None) => return Err(no_head()),
        Err(e) => return Err(unavailable(&e, RETRY)),
    };
    let wanted = format!("refs/heads/harness/{}", c.run_id);
    let head = match ham_core::snapshot::bundle_head_of(&object.bytes, &wanted) {
        Ok(h) => h,
        Err(e) => {
            // The cause is for the log; the answer says only that the bundle cannot be read as a head.
            let (reply, _) = error(
                422,
                "delivered-head-unreadable",
                &format!(
                    "the delivered bundle of run {} cannot be read as a head",
                    c.run_id
                ),
            );
            return Err((reply, vec![format!("continueFrom {}: {e}", c.run_id)]));
        }
    };
    if let Some(named) = &c.head_sha
        && *named != head
        && later.as_ref().is_none_or(|(commit, _)| commit != named)
    {
        return Err(error(
            409,
            "head-mismatch",
            &format!(
                "run {} delivered commit {}; the request named {}",
                c.run_id,
                &head[..12],
                &named[..named.len().min(12)]
            ),
        ));
    }
    Ok(ResolvedContinue {
        later: later.map(|(commit, repo)| crate::review_head::Later {
            run_id: c.run_id.clone(),
            repo,
            delivered: head.clone(),
            commit,
        }),
        from: ContinueFrom {
            run_id: c.run_id.clone(),
            head_sha: Some(head),
        },
        status: source.status,
        external_ref: source.external_ref.map(|x| *x),
        owner: source.owner_principal_arn,
    })
}

/// The source of a follow-up as [`resolve_continue`] found it.
struct ResolvedContinue {
    /// The `continueFrom` to store, with the head control-api resolved.
    from: ContinueFrom,
    /// The status of the source run.
    status: GoalStatus,
    /// Issue 757: the ticket of the source run (its Run item's `externalRef`), which a follow-up that names none carries.
    external_ref: Option<harness_protocol::api::v1::ExternalRef>,
    /// Issue 1396: the owner of the source run, who owns the follow-up too when a controller of the stage starts it.
    owner: String,
    /// Issue 1503: the later commit of the source run's repository that the start reviews.
    later: Option<crate::review_head::Later>,
}

/// Why a follow-up keeps the lifecycle records of the run it continues in the work tree, or `None` when the worker takes them
/// out before the first prompt (the service then stores `removeEarlierRecords: true`, and it is the only writer of that value). The
/// records go only when the source run ended `complete` and its evidence (`runs/<run>/evidence/direct.json`,
/// written once by run-session's `plan-delivery`) says that the engine reported done, for that run and for the head its delivered bundle
/// names. It is an allow-list of one outcome word: every other word, and any word a later release adds, keeps the records, and so does
/// evidence that is absent or cannot be read as that statement. A run that did not report done is an open task and its goal card is that
/// task's own: the engine decides when the work is done, so the service treats a request as over only when the engine reported it. The
/// reason is for the log and names no byte of the evidence.
pub(crate) fn keeps_earlier_records(
    status: GoalStatus,
    source: &str,
    head: &str,
    evidence: Option<&[u8]>,
) -> Option<&'static str> {
    if status != GoalStatus::Complete {
        return Some("the source run did not end complete");
    }
    let Some(bytes) = evidence else {
        return Some("the source run has no evidence the service can read");
    };
    let Ok(serde_json::Value::Object(file)) = serde_json::from_slice::<serde_json::Value>(bytes)
    else {
        return Some("the evidence of the source run is no JSON object");
    };
    if file.get("runId").and_then(serde_json::Value::as_str) != Some(source) {
        return Some("the evidence names another run");
    }
    // The enum's own wire word, never a literal: a renamed outcome cannot pass by accident.
    let done = serde_json::to_value(DirectOutcome::ReportedDone).ok();
    if done.is_none() || file.get("outcome") != done.as_ref() {
        return Some("the source run did not report done");
    }
    if file.get("headSha").and_then(serde_json::Value::as_str) != Some(head) {
        return Some("the evidence names another head than the delivered one");
    }
    None
}

/// [`keeps_earlier_records`] for the source run of a follow-up, as the words for the log. The evidence is read only for a source
/// run that ended `complete` (any other status keeps the records without a read). A follow-up never fails to start because the evidence
/// is not there: an object the store does not have or refuses to give (HTTP 404, and HTTP 403, which is what the store answers for an
/// absent key to a role that may not list the bucket) and an object larger than the route reads are no evidence, the records stay as on
/// the releases before, and the store's own reason goes to the log. Only a read that may pass on a retry (a fault of the store, a
/// timeout, a throttle) refuses the start, with the retry answer of the reads beside it: how the source run ended is never guessed from
/// an outage.
async fn earlier_records_kept<S: Store, B: Blobs, E: Execution>(
    source: &str,
    status: GoalStatus,
    head: &str,
    deps: &Deps<S, B, E>,
) -> Result<Option<String>, Reply> {
    if status != GoalStatus::Complete {
        return Ok(keeps_earlier_records(status, source, head, None).map(str::to_string));
    }
    let key = direct_s3::evidence_key(source);
    let (evidence, refused) = match deps.blobs.read_or_refused(&key, MAX_EVIDENCE_BYTES).await {
        // A cut read is never parsed.
        Ok(ReadOrRefused::Object(object)) if object.size <= MAX_EVIDENCE_BYTES => {
            (Some(object.bytes), None)
        }
        Ok(ReadOrRefused::Object(_)) => (None, None),
        Ok(ReadOrRefused::Refused(why)) => (None, Some(why)),
        Err(e) => return Err(unavailable(&e, RETRY)),
    };
    let kept = keeps_earlier_records(status, source, head, evidence.as_deref());
    Ok(match (kept, refused) {
        (Some(why), Some(store)) => Some(format!("{why} (the store answered: {store})")),
        (kept, _) => kept.map(str::to_string),
    })
}

/// `GET /v1/direct/models`: the models a direct run may name, with the default marked (`ham models --server`). It reads the
/// compiled-in `models.json`, the stage's own default model (`HAMH_DEFAULT_MODEL`) and its own default engine (`HAMH_DEFAULT_ENGINE`; issue 1065),
/// its own default model for the second engine and, issue 1212, the tokens-per-minute quota of each row's
/// route in the stage's own account (`crate::quota::annotate`: each distinct code once, all at once, each within `crate::quota::READ_BOUND`; a failed read is
/// an unread row and never fails the list).
pub(crate) async fn list_models<E: Execution>(
    default: Option<&str>,
    engine: Option<harness_protocol::common::Engine>,
    second: Option<&str>,
    execution: &E,
    account: &str,
) -> Reply {
    // The rows of the default engine as ever, then the rows of other engines (each names its engine); a build with rows of one engine lists what it always listed.
    let mut list = direct_models::stage_list_of(default, engine, second);
    crate::quota::annotate(
        &mut list,
        direct_models::builtin_catalog(),
        execution,
        account,
        crate::quota::READ_BOUND,
    )
    .await;
    // Issue 1283: the use the stage measured of each quota it read, with its source.
    crate::limits::annotate_use(&mut list, execution, account, crate::quota::READ_BOUND).await;
    json(200, &list)
}

pub(crate) async fn start_direct_run<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let Some(key) = req.headers.get("idempotency-key") else {
        return error(
            400,
            "idempotency-key-required",
            "POST /v1/direct/runs needs an Idempotency-Key header",
        );
    };
    if !valid_idempotency_key(key) {
        return error(
            400,
            "bad-request",
            "Idempotency-Key must be 1-128 visible ASCII characters",
        );
    }
    let request: StartDirectRunRequest = match parse_body("StartDirectRunRequest", &req.body) {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    let prepared = match prepare(request, Route::Start, caller, deps).await {
        Ok(p) => p,
        Err(reply) => return reply,
    };
    let claim_sha256 = sha256_hex(&prepared.claim);
    let linked_to = prepared
        .request
        .continue_from
        .as_ref()
        .map(|c| c.run_id.clone());
    let link = linked_to.as_deref().map_or(Link::None, Link::FollowUp);
    let source_owner = prepared.owner.clone();
    let reply = start_prepared(
        &prepared,
        key,
        claim_sha256,
        link,
        caller,
        deps,
        StartWords::of(&req.query),
    )
    .await;
    // Issue 1396: a controller's follow-up of another owner's run is one log line under the acting role.
    match (linked_to.as_deref(), source_owner.as_deref()) {
        (Some(source), Some(owner)) => crate::handler::with_write_line_of(
            reply,
            deps.caller(caller),
            "POST /v1/direct/runs",
            source,
            owner,
        ),
        _ => reply,
    }
}

/// Issue 1176: the key of the tag that marks a file of `uploads` by the state of its start (`x-amz-tagging` of the presigned PUT, then a
/// tagging call). The bucket's lifecycle rule `expire-waiting-uploads` (`infra/lib/stacks/data.ts`, which a test holds to these constants)
/// expires the current version of an object under `runs/` tagged [`UPLOAD_TAG_WAITING`] after [`WAITING_UPLOADS_EXPIRE_DAYS`].
pub const UPLOAD_TAG_KEY: &str = "hamh-upload";
/// The tag value of a file whose start still waits for files: a start that never gets them all starts no run, so no end of a run deletes
/// what it got, and the bucket's rule does.
pub const UPLOAD_TAG_WAITING: &str = "waiting";
/// The tag value of a file whose run started: run-session deletes it at the run's end (issue 1157), and the bucket's rule
/// `expire-started-uploads` expires it only after [`STARTED_UPLOADS_EXPIRE_DAYS`], when no run can still need it.
pub const UPLOAD_TAG_STARTED: &str = "started";
/// The days after its upload at which the bucket makes a file tagged [`UPLOAD_TAG_WAITING`] eligible for expiry. S3 counts from the upload,
/// rounds up to the start of the next day and removes eligible objects asynchronously, so this is no fixed time of deletion; the bucket keeps the
/// expired version 30 more days (`expire-noncurrent-versions`). A client that comes back later uploads the file
/// again: the PUT's `if-none-match: *` holds, because the current version is a delete marker.
pub const WAITING_UPLOADS_EXPIRE_DAYS: u32 = 7;
/// Review of issue 1176: the days after its upload at which the bucket expires a file tagged [`UPLOAD_TAG_STARTED`] (rule
/// `expire-started-uploads`). A start that started no run puts the waiting tag back (`put_waiting_back`), but best effort, and a start whose
/// answer was lost keeps `started` because it may have started a run. So the rule waits until no run can still need the file: the days a file
/// may wait for its start ([`WAITING_UPLOADS_EXPIRE_DAYS`] and the day S3 rounds up to), a hold of at most one year (the longest Standard
/// execution) and the longest run (the run machine's `TimeoutSeconds`, about 30.4 days), with about 46 days left for S3 to apply the rule.
/// `infra/test/i1176-waiting-uploads.test.ts` holds the rule to this constant and the sum to `statemachines/direct.asl.json`. A run that ends deletes
/// its files long before (issue 1157), and `keepUploads: true` tags none.
pub const STARTED_UPLOADS_EXPIRE_DAYS: u32 = 450;

/// `k=v` of the tag [`UPLOAD_TAG_KEY`] with `value`, as `x-amz-tagging` and the tagging call take it.
fn upload_tagging(value: &str) -> String {
    format!("{UPLOAD_TAG_KEY}={value}")
}

/// Issue 1176: once every file of `uploads` is there, the tag of each one is set to [`UPLOAD_TAG_STARTED`] before the run starts, so the
/// bucket's rule for a waiting start never removes a file of a run that started. A start that keeps its uploads signed no tag and is left
/// alone. `tagged` receives each key before its write, so a write that fails (whose answer may be lost after S3 applied it) is listed
/// too, and [`put_waiting_back`] can undo every write of the call. A file that is already `started` was tagged by an earlier call of the
/// same start whose StartExecution answer may have been lost, so a run may hold it now: it is neither written nor listed, and no put-back
/// of this call touches it. The first read or write that fails stops the start.
async fn mark_uploads_started<B: Blobs>(
    run_id: &str,
    request: &StartDirectRunRequest,
    blobs: &B,
    tagged: &mut Vec<String>,
) -> Result<(), StoreError> {
    if request.keep_uploads == Some(true) {
        return Ok(());
    }
    let started = upload_tagging(UPLOAD_TAG_STARTED);
    for u in &request.uploads {
        let key = s3::upload_key(run_id, &u.name);
        let tags = blobs.get_tagging(&key).await?;
        if tags
            .iter()
            .any(|(k, v)| k == UPLOAD_TAG_KEY && v == UPLOAD_TAG_STARTED)
        {
            continue;
        }
        tagged.push(key.clone());
        blobs.put_tagging(&key, &started).await?;
    }
    Ok(())
}

/// Review of issue 1176: a start that started no run puts the waiting tag back on every key this call tagged `started`, so the bucket's
/// rule `expire-waiting-uploads` still expires them when the caller never sends the start again. Best effort: each write that fails is
/// one log line and the next key is tried; a key it cannot reset keeps `started`, which the bucket expires after
/// [`STARTED_UPLOADS_EXPIRE_DAYS`].
async fn put_waiting_back<B: Blobs>(run_id: &str, tagged: &[String], blobs: &B) -> Vec<String> {
    let waiting = upload_tagging(UPLOAD_TAG_WAITING);
    let mut logs = Vec::new();
    for key in tagged {
        if let Err(e) = blobs.put_tagging(key, &waiting).await {
            logs.push(format!(
                "run {run_id}: the waiting tag could not be put back on {key}: {e}"
            ));
        }
    }
    logs
}

/// The first file of `uploads`, in the order of the request, that is not under `runs/<run>/input/upload/` with its size (issue 1146): one
/// listing of that prefix, page after page. `None` when every file is there. An object of another size counts as missing (the presigned PUT
/// fixes the length, so only a hand can have put it there; the PUT that follows is refused while it stands, and the answer names it again).
async fn first_missing_upload<'a, B: Blobs>(
    run_id: &str,
    uploads: &'a [harness_protocol::direct::Upload],
    blobs: &B,
) -> Result<Option<&'a harness_protocol::direct::Upload>, StoreError> {
    let prefix = s3::upload_prefix(run_id);
    let mut sizes: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
    let mut after: Option<String> = None;
    loop {
        let page = blobs.list_objects(&prefix, after.as_deref(), 1000).await?;
        after = page.objects.last().map(|o| o.key.clone());
        for o in page.objects {
            sizes.insert(o.key, o.size);
        }
        if !page.truncated || after.is_none() {
            break;
        }
    }
    Ok(uploads
        .iter()
        .find(|u| sizes.get(&s3::upload_key(run_id, &u.name)) != Some(&u.size)))
}

/// Review of issue 1176: the most tag reads one 202 makes for [`tag_older_uploads`], so the walk keeps well inside the 28 s of the function
/// (one read and one write per file).
pub const UPLOAD_TAG_READS_PER_ANSWER: usize = 100;

/// Review of issue 1176: a stage before issue 1176 took the files of a waiting start with no tag, so `expire-waiting-uploads` never selects
/// them. On a 202 of a start that does not keep its uploads, the files that are there before `missing` (the first file not there; `ham`
/// uploads in the order of the request) get the waiting tag when they have no [`UPLOAD_TAG_KEY`] tag. The walk stops at the first file
/// that has one (the files after it were taken with the tag), after [`UPLOAD_TAG_READS_PER_ANSWER`] reads, or at the first call that fails,
/// which is a log line: the 202 is answered either way, and the next one walks again.
async fn tag_older_uploads<B: Blobs>(
    run_id: &str,
    uploads: &[harness_protocol::direct::Upload],
    missing: &harness_protocol::direct::Upload,
    blobs: &B,
) -> Vec<String> {
    let waiting = upload_tagging(UPLOAD_TAG_WAITING);
    let there = uploads
        .iter()
        .take_while(|u| u.name != missing.name)
        .take(UPLOAD_TAG_READS_PER_ANSWER);
    for u in there {
        let key = s3::upload_key(run_id, &u.name);
        match blobs.get_tagging(&key).await {
            Ok(tags) if tags.iter().any(|(k, _)| k == UPLOAD_TAG_KEY) => break,
            Ok(_) => {
                if let Err(e) = blobs.put_tagging(&key, &waiting).await {
                    return vec![format!(
                        "run {run_id}: the waiting tag could not be set on {key}: {e}"
                    )];
                }
            }
            Err(e) => {
                return vec![format!(
                    "run {run_id}: the tags of {key} could not be read: {e}"
                )];
            }
        }
    }
    Vec::new()
}

/// The answer of a start that waits for `item` (issue 1146): 202, the run and its status, and a presigned PUT of the file's key for
/// [`DOWNLOAD_URL_TTL`] (the URL is used at once: the client asks again for the next file). Issue 1176: the PUT signs the tag
/// [`UPLOAD_TAG_WAITING`] unless the start keeps its uploads (`keep`), so a start that never gets every file leaves nothing for good.
async fn upload_wanted<B: Blobs>(
    run_id: &str,
    status: GoalStatus,
    item: &harness_protocol::direct::Upload,
    keep: bool,
    blobs: &B,
) -> Reply {
    // The one check of the request passed, so the hash is 64 lowercase hex digits and has a base64 form.
    let hash = item.sha256_base64().unwrap_or_default();
    let key = s3::upload_key(run_id, &item.name);
    let tagging = (!keep).then(|| upload_tagging(UPLOAD_TAG_WAITING));
    match blobs
        .presign_put(&key, item.size, &hash, tagging.as_deref(), DOWNLOAD_URL_TTL)
        .await
    {
        Ok(put) => json(
            202,
            &StartRunResponse {
                run_id: run_id.to_string(),
                status,
                upload: Some(harness_protocol::direct::UploadTarget {
                    name: item.name.clone(),
                    url: put.url,
                    headers: put.headers,
                    expires_at: put.expires_at,
                }),
                waits_for_update: false,
            },
        ),
        Err(e) => unavailable(&e, RETRY),
    }
}

/// Which route asks for the checks of a start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// `POST /v1/direct/runs`, and the retry of a blocked run, which is held to what a fresh start is held to.
    Start,
    /// The resume of a stopped run: the same request going on, never the start of a follow-up.
    Resume,
}

/// A request that passed every check of a start, with the bytes that are stored for it.
pub(crate) struct Prepared {
    pub(crate) request: StartDirectRunRequest,
    /// The canonical bytes of `request`: what `runs/<id>/input/request.json` holds and what agentd reads.
    pub(crate) canonical: Vec<u8>,
    /// The bytes the claim of an Idempotency-Key is compared over: `canonical` without the `removeEarlierRecords` member. The
    /// service decides that member afresh at every call, from evidence that may not have been readable at the first one and with a rule
    /// that release 5.24 did not have, so a repeat of a key is the same request whatever the member is now, and returns the run the first
    /// call started. For a request without the member these are the canonical bytes, as before the member existed.
    pub(crate) claim: Vec<u8>,
    /// What the checks leave for the log, never for a reply.
    pub(crate) notes: Vec<String>,
    /// Issue 1396: the owner of the run this start continues (`continueFrom`) or starts again (a retry sets it), `None` for a run that
    /// continues none. When it is not the caller (a controller of the stage acting on another owner's run), the new run is that owner's
    /// and names the caller in `actingPrincipalArn`.
    pub(crate) owner: Option<String>,
    /// Issue 1503: the later commit of the source run's repository that this start reviews, which [`start_prepared`] checks before it
    /// writes the run; `None` for every other start.
    pub(crate) later: Option<crate::review_head::Later>,
}

/// Every check of a start that needs no write: the request's own limits ([`refusal`]) and, for a follow-up, the source run, its delivered
/// head ([`resolve_continue`]) and whether the worker takes that run's lifecycle records out of the work tree ([`keeps_earlier_records`]).
/// `POST /v1/direct/runs`, the retry of a blocked run (`crate::retry`) and the resume of a stopped one (`crate::resume`) all end here, so
/// a retry is held to what a fresh start is held to.
pub(crate) async fn prepare<S: Store, B: Blobs, E: Execution>(
    mut request: StartDirectRunRequest,
    route: Route,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Result<Prepared, Reply> {
    if let Some(reply) = refusal(&request) {
        return Err(reply);
    }
    // Issue 773: the ask for the stage's test-account access (`testAccount: true`): never a series, only on a stage with the authority and
    // only for an operator principal, decided before anything is written. `false` asks for nothing and is stored as no member, so the stored
    // request of a run that does not ask is the one of 1.89.0.
    if let Some(reply) = crate::test_account::refusal(&request, caller, deps) {
        return Err(reply);
    }
    request.test_account = request.test_account.filter(|on| *on);
    // Issue 1145: the run a held run waits for is a run of the caller (any run for a controller, issue 1396); another caller's run reads as absent, as on every run route. Its
    // state is the hold's to read: a run that has ended without delivering blocks the held run at the first look, with the reason.
    if let Some(after) = request
        .start_when
        .as_ref()
        .and_then(|w| w.after_run.clone())
    {
        match owned(&deps.store, &after, deps.caller(caller)).await {
            Ok(Some(_)) => {}
            Ok(None) => return Err(not_found(&format!("no run {after} for this caller"))),
            Err(e) => return Err(unavailable(&e, RETRY)),
        }
    }
    // A request that names the default engine is the request of one that names none: stored without the member, so the bytes of a default run do not depend
    // on whether the client said the word, and an image that predates the member still reads them.
    if request.engine == Some(Engine::DEFAULT) {
        request.engine = None;
    }
    // A window of 0 is no window: the stored object (and its digest, and the idempotency check) is then the one a client that left the
    // member out gets, so an agentd image that predates the member can still parse it.
    if request.input_wait_s == Some(0) {
        request.input_wait_s = None;
    }
    // Issue 1354: a hold of 0 is no hold, stored as no member, so the stored request is the one of 1.89.0 and an older image reads it.
    if request.check_wait_s == Some(0) {
        request.check_wait_s = None;
    }
    // The block on how the run delivers is on unless the request says `false`. `true` is the default said out loud and is stored as no
    // member, so the stored request of a default run is the one of protocol 1.61.0, which a worker image that predates the member reads.
    // `false` is stored as sent: the worker reads it there and writes no block. The request type refuses a value that is no boolean.
    if request.delivery_note == Some(true) {
        request.delivery_note = None;
    }
    // Reading a stopped session's storage back is on unless the request says `false`. `true` is the default said out loud and is
    // stored as no member, so the stored request of a default run is the one of protocol 1.62.0. `false` is stored as sent:
    // start-session copies it to the Agent item, where the recover op and worker-api read it.
    if request.recover_after_stop == Some(true) {
        request.recover_after_stop = None;
    }
    // Issue 470: the same for the switch of the repair attempt after a secret finding: `true` is the default and is stored as no member.
    if request.secret_repair == Some(true) {
        request.secret_repair = None;
    }
    // Issue 1151: the move to the same vendor's next model after a content filter is on unless the request says `false`. `true` is the
    // default said out loud and is stored as no member, so the stored request of a default run is the one of the version before; `false`
    // is stored as sent, and the worker reads it there.
    if request.content_filter_switch == Some(true) {
        request.content_filter_switch = None;
    }
    // Issue 1198: the one more try at `high` after a content filter at `xhigh` or `max` follows the same rule: `true` is stored as no
    // member, `false` as sent.
    if request.content_filter_lower_effort == Some(true) {
        request.content_filter_lower_effort = None;
    }
    // Issue 277: the step to the next vendor's model after a content filter blocked every model of the first follows the same rule.
    if request.content_filter_other_vendor == Some(true) {
        request.content_filter_other_vendor = None;
    }
    // Issue 1319: whether the delivery of this run to a repository takes files under `.github/workflows/`. The run's own `true` (the user's
    // `run.delivery_workflow_files`) turns it on, else the stage's setting (`HAMH_DELIVERY_WORKFLOW_FILES`, `Deps::workflow_files`). The
    // answer is written into the stored request, which the worker's words and the delivery plan both read, as they read the target. Off is
    // stored as no member, so the stored request of a run that keeps the default is the one of the version before; a zip run stores none
    // either, because a zip takes such files whatever the setting says. A resume and a retry start the stored request again: its `true`
    // stays, and a stage whose setting was turned on since gives its runs the member at their next start.
    let takes = request.delivery_workflow_files == Some(true) || deps.workflow_files;
    request.delivery_workflow_files =
        (takes && !matches!(request.target, RunTarget::S3Only)).then_some(true);
    // The worker's memory guard is on with its defaults unless the request says otherwise. What a request says that is the
    // default (`enabled: true`, the default floor, the default interval) is stored as no member, so the stored request of a default run
    // is the one of the protocol version before, which a worker image that predates the member reads. What differs is stored as sent.
    if let Some(m) = request.memory_guard {
        let kept = harness_protocol::direct::MemoryGuardOptions {
            enabled: m.enabled.filter(|on| !on),
            floor_mib: m
                .floor_mib
                .filter(|n| *n != harness_protocol::direct::DEFAULT_MEMORY_GUARD_FLOOR_MIB),
            interval_ms: m
                .interval_ms
                .filter(|n| *n != harness_protocol::direct::DEFAULT_MEMORY_GUARD_INTERVAL_MS),
        };
        request.memory_guard = (!kept.is_empty()).then_some(kept);
    }
    // The worker takes the earlier run's lifecycle records out of the work tree of a follow-up only when the stored request holds
    // `removeEarlierRecords: true`, and this service is the only writer of that value. An absent member keeps the records, as release 5.24
    // did, and a worker image that predates the member still reads such a request. So nothing a client or an earlier stored request says
    // is copied but the user's own `false` (`run.remove_earlier_records = false`), which is kept for a follow-up so that the choice
    // survives a retry of the run. A `true` that came in is dropped here: the rule below decides afresh, also at a retry. A resume holds
    // no member, whatever the stopped run's request held.
    // Issue 888: the user's `false` is kept in a first request too, where it keeps the records of a run with no link to it (a merged pull
    // request, `--base harness/<runId>`) that the worker otherwise takes out.
    let users_false = route == Route::Start && request.remove_earlier_records == Some(false);
    request.remove_earlier_records = users_false.then_some(false);
    let mut notes: Vec<String> = Vec::new();
    let mut owner = None;
    let mut later = None;
    // The follow-up's source is read before anything is written; the stored request carries the head resolved here.
    if let Some(c) = request.continue_from.clone() {
        let commit = ham_core::review::later_head(&request).map(str::to_string);
        let source = resolve_continue(&c, commit.as_deref(), &request.target, caller, deps).await?;
        owner = Some(source.owner.clone());
        // `true` is stored only for the start of a follow-up of a run that reported done, by the evidence of that run. A resume is
        // the same request going on and is never asked. In every other case the stored request holds no member, and the reason goes to
        // the log with the source run's id.
        if route == Route::Start && !users_false {
            let head = source.from.head_sha.as_deref().unwrap_or_default();
            match earlier_records_kept(&c.run_id, source.status, head, deps).await? {
                None => request.remove_earlier_records = Some(true),
                Some(why) => notes.push(format!(
                    "continueFrom {}: the earlier records stay in the work tree: {why}",
                    c.run_id
                )),
            }
        }
        // Issue 757: a follow-up started by run id (`ham continue <runId>`, the terminal app's follow-up) is a run of the same ticket: it
        // carries the source run's `externalRef` when the request names none, so the ticket's history and `ham continue --ref` see it. A
        // request that names a ticket keeps its own. A resume sends the stored request, which holds what the first start stored.
        if request.external_ref.is_none() {
            request.external_ref = source.external_ref;
        }
        // Issue 1503: a review of a later commit starts on that commit: run-session stages it and the worker holds its checkout to it.
        let mut from = source.from;
        if let Some(commit) = commit {
            from.head_sha = Some(commit);
        }
        later = source.later;
        request.continue_from = Some(from);
    }
    // Issue 1145: the stored request object holds no `startWhen` (the worker never reads it; the Run item holds it), so the bytes of a
    // held run are those of the same run started at once. Row R43: nor does it hold `schedule`, which the Run item holds too, so the stage
    // copies the object byte for byte for the next run of a series and every run of it reads the same request.
    let canonical = match (&request.start_when, &request.schedule) {
        (None, None) => serde_json::to_vec(&request),
        _ => {
            let mut stored = request.clone();
            stored.start_when = None;
            stored.schedule = None;
            serde_json::to_vec(&stored)
        }
    };
    // The bytes the claim is compared over: the request without the member this service decides (see `Prepared::claim`), with its
    // start condition (issue 1145) and its schedule (row R43), so the same key with another condition or schedule is another request.
    let claim = match (
        request.remove_earlier_records,
        &request.start_when,
        &request.schedule,
    ) {
        (None, None, None) => canonical.as_ref().ok().cloned().ok_or(()),
        _ => {
            let mut without = request.clone();
            without.remove_earlier_records = None;
            serde_json::to_vec(&without).map_err(|_| ())
        }
    };
    match (canonical, claim) {
        (Ok(canonical), Ok(claim)) => Ok(Prepared {
            request,
            canonical,
            claim,
            notes,
            owner,
            later,
        }),
        (Err(e), _) => Err(error(
            400,
            "bad-request",
            &format!("StartDirectRunRequest: {e}"),
        )),
        (Ok(_), Err(())) => Err(error(
            400,
            "bad-request",
            "StartDirectRunRequest: the request cannot be written",
        )),
    }
}

/// The compute choice, the one rule of the start and of its check (issue 1422): `instances` needs the stage's Instances
/// worker runtime. The stage is asked only for that word, and before anything is written; `microvm`, `auto` and no member are never refused. The
/// stage decides what `auto` means (run-session). `None` lets the request go on; `Some` is the refusal: 422 `compute-unavailable` for a stage
/// without the runtime, 422 `compute-not-set-up` for a stage whose setup for it is incomplete, 503 for a lookup that failed.
async fn compute_refusal<S: Store, B: Blobs, E: Execution>(
    request: &StartDirectRunRequest,
    deps: &Deps<S, B, E>,
) -> Option<Reply> {
    if !request
        .compute
        .as_ref()
        .is_some_and(|c| c.mode == ComputeMode::Instances)
    {
        return None;
    }
    match deps.execution.instances_available().await {
        Ok(true) => None,
        Ok(false) => Some(error(
            422,
            "compute-unavailable",
            "this stage has no Instances worker runtime; start the run with --compute microvm, or set run.compute to microvm or auto",
        )),
        Err(e @ StoreError::NotSetUp(_)) => Some(compute_not_set_up(&e)),
        Err(e) => Some(unavailable(&e, RETRY)),
    }
}

/// The query words of `POST /v1/direct/runs`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StartWords {
    /// (protocol 1.77.0), `duringUpdate=wait`: a new run that arrives while a deploy holds the stage waits in the stage's queue in place of
    /// the 409.
    wait_during_update: bool,
    /// Issue 1527 (protocol 1.94.0), `reportAfter=1`: the run is delivered before its clean-checkout test report runs.
    report_after: bool,
}

impl StartWords {
    fn of(query: &std::collections::BTreeMap<String, String>) -> Self {
        use harness_protocol::direct as d;
        let said = |word: &str, value: &str| query.get(word).is_some_and(|v| v == value);
        Self {
            wait_during_update: said(d::DURING_UPDATE_QUERY, d::DURING_UPDATE_WAIT),
            report_after: said(d::REPORT_AFTER_QUERY, d::REPORT_AFTER_ON),
        }
    }

    /// A retry or a resume of `source`: it goes on as that run was started, and never waits for an update.
    pub(crate) fn again(source: &RunItem) -> Self {
        Self {
            wait_during_update: false,
            report_after: source.report_after,
        }
    }
}

/// The write side of a start, after [`prepare`]: the idempotency claim, the request in S3, the Run item, the root Goal and `run.created`,
/// one execution named after the run, and the run's search item. `claim_sha256` is what the claim compares for `key` (a fresh start hashes
/// the request, [`Prepared::claim`]; a retry hashes the blocked run's id with it, so a key cannot return the run of another start). `link` names the run the new
/// Run item names in `continueFrom` ([`Link::run_id`]): the source of a follow-up, or the run a retry or a resume starts again. `words` are what the start
/// says beside its request.
pub(crate) async fn start_prepared<S: Store, B: Blobs, E: Execution>(
    prepared: &Prepared,
    key: &str,
    claim_sha256: String,
    link: Link<'_>,
    caller: &str,
    deps: &Deps<S, B, E>,
    words: StartWords,
) -> Reply {
    let linked_to = link.run_id();
    let Prepared {
        request,
        notes: prepared_notes,
        owner,
        later,
        ..
    } = prepared;
    // Issue 1396: the owner of the new run, and the controller that acts when it starts a run from another owner's run. The claim of the
    // key stays the caller's own.
    let owner = owner.as_deref().unwrap_or(caller);
    let acting = deps.caller(caller).acting_on(owner);
    let fresh = IdempotencyItem {
        principal_arn: caller.to_string(),
        idempotency_key: key.to_string(),
        run_id: new_ulid(),
        request_sha256: claim_sha256.clone(),
        claimed_at: now_rfc3339(),
    };
    // Read before any write, so a failed read leaves nothing behind.
    let deployed = match deps.execution.deployment().await {
        Ok(d) => d,
        Err(e) => return unavailable(&e, RETRY),
    };
    // Issue 567: the person's lists a start with tags leaves on the run, planned before anything is written. A refusal writes nothing.
    let tag_plan = match plan_start_tags(request, link, caller, deps).await {
        Ok(plan) => plan,
        Err(reply) => return reply,
    };
    if let Some(reply) = compute_refusal(request, deps).await {
        return reply;
    }
    // Issue 1201: a `--new-repo` name outside the two forms is refused before any write, the claim included: the repo-gateway would refuse it when it
    // stages the run, and no later action on the stage makes the name right, so the same key never has to start after it. No allowlist is read.
    if let Some(reply) = new_repo_form_reply(&request.target) {
        return reply;
    }
    let claim = match deps.store.claim_idempotency(&fresh).await {
        Ok(c) => c,
        Err(e) => return unavailable(&e, RETRY),
    };
    if claim.request_sha256 != claim_sha256 {
        return error(
            422,
            "idempotency-key-reused",
            "this Idempotency-Key was used for a different request; send a new key",
        );
    }
    let run_id = claim.run_id;
    // What the checks of the start left for the log, then what the look at the stage's deploy lock leaves.
    let mut notes: Vec<String> = prepared_notes.clone();
    let run = match deps.store.get_run(&run_id).await {
        // A repeat of a start that was admitted and launched (its first session pinned the worker runtime on the Run item): it returns its
        // run whatever the stage is doing, and the StartExecution below repeats a start that happened.
        Ok(Some(run)) if run.runtime_endpoint.is_some() => run,
        // A run the stage holds (its Run item has a start condition) was admitted when it was written. A repeat starts its hold again
        // whatever the stage is doing (a name that has one is a success), and the hold looks at the deploy lock itself before it starts the run.
        Ok(Some(run)) if run.start_when.is_some() => run,
        Ok(found) => {
            // Issue 1164: a run whose repository the stage has not allowed would be blocked when the repo-gateway stages it, seconds after an
            // answer that said the run is active. The gateway's checks of the target are asked now, before the deploy lock and the write that
            // creates the run; only the claim above is written by then, and the same key after `ham-admin repos allow` creates the run. Only a start
            // that would create the run is asked: a repeat whose Run item exists (its execution started, or it answered 202 for an upload) returns
            // that run as before, also when an operator removed the entry in between. Issue 1357: each `--read` repository gets the same checks
            // in the same place, and one refusal names the target and every read the stage does not admit, so one `ham-admin` pass clears them.
            if found.is_none()
                && let Err(reply) = repos_admitted(request, deps).await
            {
                return reply;
            }
            // Issue 1503: a review of a later commit reads the source run's repository, which gets the same checks as a target; then the commit
            // is compared with what that run delivered, before anything of the run is written.
            if found.is_none()
                && let Some(l) = later
            {
                match repo_refusal(&l.repo, deps).await {
                    Ok(None) => {}
                    Ok(Some(why)) => {
                        let (resp, _) = error(422, ham_core::allowlist::REPO_NOT_ALLOWED, &why);
                        let line = format!("start refused for {}: {why}", l.repo);
                        return (resp, vec![line]);
                    }
                    Err(reply) => return reply,
                }
                if let Some(reply) =
                    crate::review_head::refusal(l, &run_id, deps, crate::review_head::WAIT).await
                {
                    return reply;
                }
            }
            // Issue 1212: the tokens-per-minute quota of the model's route in the stage's own account, read now, by the same rule as the repository: only a
            // start that would create the run asks, before the deploy lock and the write that creates it, so only the claim above is written when it refuses,
            // and a repeat whose run exists returns that run whatever the quota says now. A quota of 0 is a 422; every other outcome lets the run start.
            if found.is_none() {
                match model_quota(request, deps).await {
                    Ok(Some(line)) => notes.push(line),
                    Ok(None) => {}
                    Err(reply) => return reply,
                }
            }
            // This request would launch work: a new run, or a run that nothing shows to have started. The stage's deploy lock is read now,
            // right before the write that creates the run, and a deploy that holds the stage refuses the start (`crate::admission`). Only
            // the claim above is written by then, and a repeat of the key after the update creates the run.
            let mut update_wait = None;
            match crate::admission::look(&deps.execution, RETRY).await {
                Ok(crate::admission::Look::Open(lines)) => notes.extend(lines),
                // The start asked to wait and creates its run: the stage holds it in place of the refusal. A run with its own start
                // condition keeps it, and its hold waits for the update once the condition holds; any other run waits for the update alone,
                // at the end of the stage's queue.
                Ok(crate::admission::Look::Closed { age_s })
                    if words.wait_during_update && found.is_none() =>
                {
                    if request.start_when.is_some() {
                        notes.push(format!(
                            "the deploy lock of the stage was written {age_s} s ago, so a deploy holds the stage; the run is held with its own start condition and starts after the update"
                        ));
                    } else {
                        match deps.store.queue_for_update(&run_id).await {
                            Ok(behind) => {
                                // A repeat whose first try wrote the queue but not the run finds itself at the end: it is no run before itself.
                                let behind = behind.filter(|b| b != &run_id);
                                notes.push(format!(
                                    "the start waits in the stage's queue: the deploy lock of the stage was written {age_s} s ago, so a deploy holds the stage; {}",
                                    behind.as_deref().map_or_else(
                                        || "no run waits before it".to_string(),
                                        |b| format!("it starts after run {b}")
                                    )
                                ));
                                update_wait = Some(UpdateWait {
                                    since: now_rfc3339(),
                                    behind,
                                });
                            }
                            Err(e @ StoreError::NotSetUp(_)) => {
                                let (resp, mut logs) = crate::admission::refusal(age_s);
                                logs.push(format!(
                                    "the start could not wait in the stage's queue, so it is refused: {e}"
                                ));
                                return (resp, logs);
                            }
                            Err(e) => return unavailable(&e, RETRY),
                        }
                    }
                }
                Ok(crate::admission::Look::Closed { age_s }) => {
                    return crate::admission::refusal(age_s);
                }
                Err(reply) => return reply,
            }
            match found {
                Some(run) => run,
                None => {
                    let new = NewRun {
                        linked_to,
                        deployed,
                        update_wait,
                        acting: acting.clone(),
                        report_after: words.report_after,
                    };
                    match create_run(&run_id, owner, prepared, new, deps).await {
                        Ok(run) => run,
                        Err(e) => return unavailable(&e, RETRY),
                    }
                }
            }
        }
        Err(e) => return unavailable(&e, RETRY),
    };
    // Issue 567: the tags of the start, on the run's search item before anything of the run runs, so the run's tag branch and the person's
    // first edit find them. A write that lost its condition is a repeat of this start, or the person edited first: both stand. A store error
    // starts nothing; the same start again writes the tags and starts the run.
    if let Some(plan) = &tag_plan {
        let spec = ham_core::runtag::dynamo::start_update(
            &run.run_id,
            &run.created_at,
            &plan.state.user,
            &plan.state.off,
            plan.inherited_from.as_deref(),
        );
        match deps.store.put_run_tags(owner, &run, &spec).await {
            Ok(()) | Err(StoreError::Conflict) => {}
            Err(e) => {
                let (resp, mut logs) = unavailable(
                    &e,
                    &format!("run {run_id} is recorded but did not start; {RETRY}"),
                );
                logs.extend(notes);
                return (resp, logs);
            }
        }
    }
    // Issue 1146 (protocol 1.74.0): a run whose request lists files to upload starts only when every one is under its own input with its
    // size. Until then the answer is 202 with the first missing file (in the order of the request) and a presigned PUT, and nothing is
    // started; the same start again (the same key and body) looks again. A run whose first session pinned a runtime has started and is not
    // looked at again. The caller owns the run: the claim of its key says so. A retry and a resume never come here with uploads: they refuse
    // such a stored request first (409 `uploads-not-carried`), because the files sit under the earlier run's id.
    // Issue 1176: the keys this call tagged `started`, which get the waiting tag back when the call starts no run.
    let mut tagged: Vec<String> = Vec::new();
    if !request.uploads.is_empty() && run.runtime_endpoint.is_none() {
        match first_missing_upload(&run_id, &request.uploads, &deps.blobs).await {
            // Issue 1176: every file is there; they are marked as the files of a run that starts before anything starts.
            Ok(None) => {
                if let Err(e) =
                    mark_uploads_started(&run_id, request, &deps.blobs, &mut tagged).await
                {
                    let (resp, mut logs) = unavailable(&e, RETRY);
                    logs.extend(put_waiting_back(&run_id, &tagged, &deps.blobs).await);
                    logs.extend(notes);
                    return (resp, logs);
                }
            }
            Ok(Some(item)) => {
                let keep = request.keep_uploads == Some(true);
                let older = if keep {
                    Vec::new()
                } else {
                    tag_older_uploads(&run_id, &request.uploads, item, &deps.blobs).await
                };
                let (resp, mut logs) =
                    upload_wanted(&run_id, run.status, item, keep, &deps.blobs).await;
                logs.extend(older);
                logs.extend(notes);
                return (resp, logs);
            }
            Err(e) => {
                let (resp, mut logs) = unavailable(&e, RETRY);
                logs.extend(notes);
                return (resp, logs);
            }
        }
    }
    // Step Functions keeps one execution per name, so a retry never starts a second one. Issue 1145: a held run starts its hold in place
    // of the run machine, with the same input on every try; the hold starts the run machine when the run's condition holds. The
    // stored run decides, so a run the stage queued during an update starts its hold, and so does every repeat of its start.
    let started = match &run.start_when {
        Some(_) => {
            deps.execution
                .start_hold(
                    &run_id,
                    &value!({ "runId": run_id, "hold": { "checks": 0 } }),
                )
                .await
        }
        None => {
            deps.execution
                .start(&run_id, &value!({ "runId": run_id }))
                .await
        }
    };
    if let Err(e) = started {
        let (resp, mut logs) = unavailable(
            &e,
            &format!("run {run_id} is recorded but did not start; {RETRY}"),
        );
        // Review of issue 1176: a start the service refused (or that the stage could not ask for) started nothing, so the files this call
        // tagged get the waiting tag back. A start whose answer was lost (`Unavailable`) may have started the run, which may hold for most
        // of a year: its files keep `started`, which the bucket expires after STARTED_UPLOADS_EXPIRE_DAYS, past the longest hold and run.
        if !matches!(e, StoreError::Unavailable(_)) {
            logs.extend(put_waiting_back(&run_id, &tagged, &deps.blobs).await);
        }
        logs.extend(notes);
        return (resp, logs);
    }
    // The search item: the run's own `createdAt` addresses it, so a retry reaches the same key and completes a first attempt's miss.
    // A failure is logged and never fails the start; the backfill makes the item later.
    notes.extend(
        crate::run_index::write_at_start(&deps.store, owner, &run, &request.prompt, &request.model)
            .await,
    );
    // The run waits for the stage's update: the stage queued it, or its own condition came true while a deploy held the stage.
    let waits_for_update = run.start_when.is_some() && run.update_wait.is_some();
    let (resp, _) = json(
        201,
        &StartRunResponse {
            run_id,
            status: run.status,
            upload: None,
            waits_for_update,
        },
    );
    (resp, notes)
}

/// Issue 1212: the quota read of a start (`crate::quota`): the row of the request's model on the request's engine, its `tpmQuotaCode` in its Region, in the
/// stage's own account. `Ok(Some(line))` is a read whose outcome lets the run start, with its one log line; `Ok(None)` a row without a code or a client that
/// reads no quota (no line); `Err` the 422 `model-quota-zero` of a quota of 0, with its line.
pub async fn model_quota<S: Store, B: Blobs, E: Execution>(
    request: &StartDirectRunRequest,
    deps: &Deps<S, B, E>,
) -> Result<Option<String>, Reply> {
    let engine = Engine::or_default(request.engine);
    let Some(row) = direct_models::builtin_catalog()
        .for_engine(engine)
        .and_then(|l| l.models().iter().find(|m| m.id == request.model))
    else {
        return Ok(None);
    };
    let Some(code) = row.tpm_quota_code.as_deref() else {
        return Ok(None);
    };
    let Some(q) = crate::quota::read(
        &deps.execution,
        &deps.account,
        request.model_region.as_deref().unwrap_or(&row.region),
        code,
        crate::quota::READ_BOUND,
    )
    .await
    else {
        return Ok(None);
    };
    if q.state == harness_protocol::api::v1::QuotaState::Zero {
        return Err(crate::quota::refusal(&row.name, &row.id, &q));
    }
    Ok(Some(crate::quota::start_line(&row.id, &q)))
}

/// Issue 1164: the repo-gateway's checks of a run's own `cc:` repository, asked at the start, in the gateway's order (`delivery::checks`): the stage's
/// repository-name rule (a name the harness gives its own repositories is covered whatever the rule says), then the allowlist entry of the target.
/// A refusal is 422 [`REPO_NOT_ALLOWED`](ham_core::allowlist::REPO_NOT_ALLOWED) with the gateway's own sentence and one log line; an allowlist that
/// cannot be read is the 503 of any other read. `--s3-only` and the other schemes are not asked here: the gateway decides them as before. Issue
/// 1201: the start and `POST /v1/direct/runs/check` ask the same functions ([`rule_reason`], [`entry_reason`]); the start refuses with the first
/// reason and reads the entry only when the rule covers the name. A `--new-repo` start is refused at once for a name outside the two forms
/// ([`new_repo_form_reply`], before any write), and is not asked here otherwise: the gateway writes the entry when it makes the repository.
///
/// Issue 1357: every `cc:` repository of `readRepos` gets the same checks, after the target, and every refused one is collected. One answer
/// names them all: the target's sentence when it is refused, then ` | `, then [`ham_core::allowlist::refused_for_read`] of the reads in the
/// request's order, with one log line for each part. A refused target with every read admitted keeps its own answer.
async fn repos_admitted<S: Store, B: Blobs, E: Execution>(
    request: &StartDirectRunRequest,
    deps: &Deps<S, B, E>,
) -> Result<(), Reply> {
    let mut parts = Vec::new();
    let mut logs = Vec::new();
    if let RunTarget::Repo {
        repo: repo @ RepoTarget::CodeCommit { .. },
    } = &request.target
        && let Some(why) = repo_refusal(repo, deps).await?
    {
        logs.push(format!("start refused for {repo}: {why}"));
        parts.push(why);
    }
    let mut reads = Vec::new();
    for item in &request.read_repos {
        if let Some(why) = repo_refusal(&item.repo, deps).await? {
            reads.push(why);
        }
    }
    if !reads.is_empty() {
        let why = ham_core::allowlist::refused_for_read(&reads);
        logs.push(format!("start refused for --read: {why}"));
        parts.push(why);
    }
    if parts.is_empty() {
        return Ok(());
    }
    let (resp, _) = error(
        422,
        ham_core::allowlist::REPO_NOT_ALLOWED,
        &parts.join(" | "),
    );
    Err((resp, logs))
}

/// The first reason the start gives a `cc:` repository, `None` when the stage admits it or it is no `cc:` repository: the rule's sentence,
/// else the entry's, which is read only when the rule covers the name.
async fn repo_refusal<S: Store, B: Blobs, E: Execution>(
    repo: &RepoTarget,
    deps: &Deps<S, B, E>,
) -> Result<Option<String>, Reply> {
    let RepoTarget::CodeCommit { name } = repo else {
        return Ok(None);
    };
    if let Some(why) = rule_reason(&deps.repo_names, name) {
        return Ok(Some(why));
    }
    Ok(entry_reason(repo, deps).await?.map(|r| r.message))
}

/// Whether the stage's repository-name rule covers the CodeCommit name `name`. Issue 1184: [`crate::handler::repo_name_covered`] is the one test of a
/// `cc:` name, shared with `ham-admin repos allow`: the rule's own entries, a name the earlier release made under a rule that lists the default entry,
/// and a name in the forms the harness gives its own repositories (the clauses of `delivery::checks::codecommit_name_in`).
fn rule_covers(names: &crate::repo_names::RepoNames, name: &str) -> bool {
    // COMPAT-CAH-DATA: the one test of the name also covers the earlier-prefix names.
    crate::handler::repo_name_covered(names, name)
}

/// Issue 1201: the rule's reason for the CodeCommit name `name`, `None` when the rule covers it. The sentence is the gateway's.
fn rule_reason(names: &crate::repo_names::RepoNames, name: &str) -> Option<String> {
    (!rule_covers(names, name)).then(|| names.refusal(name))
}

/// Issue 1201: the allowlist's reason for `repo`, `None` when its entry names it. The entry is the one `GET /v1/repos` lists; an allowlist that cannot
/// be read is the 503 of any other read.
async fn entry_reason<S: Store, B: Blobs, E: Execution>(
    repo: &RepoTarget,
    deps: &Deps<S, B, E>,
) -> Result<Option<StartCheckReason>, Reply> {
    match deps.store.repo_allow_get(repo).await {
        Ok(Some(i)) if i.target == *repo => Ok(None),
        Ok(Some(i)) => Ok(Some(StartCheckReason {
            rule: StartCheckRule::AllowlistTarget,
            message: format!(
                "refused: the allowlist entry {} names {}",
                repo.allowlist_key(),
                i.target
            ),
        })),
        Ok(None) => Ok(Some(StartCheckReason {
            rule: StartCheckRule::Allowlist,
            message: ham_core::allowlist::not_on_allowlist(repo),
        })),
        Err(e) => Err(unavailable(&e, RETRY)),
    }
}

/// Issue 1201: the form reason of a `--new-repo` target, `None` for a name in the two forms and for every other target. The sentence is the one the
/// repo-gateway gives when it would make the repository (`delivery::checks::check_new_repo_name`).
fn new_repo_form_reason(target: &RunTarget) -> Option<(&RepoTarget, String)> {
    match target {
        RunTarget::NewRepo {
            repo: repo @ RepoTarget::CodeCommit { name },
        } => harness_protocol::target::new_repo_refusal(name).map(|why| (repo, why)),
        _ => None,
    }
}

/// Issue 1201: the 422 of a `--new-repo` start whose name is outside the two forms, with one log line. No action on the stage makes such a name
/// right, so the start is refused before anything is written, the idempotency claim included, and reads no allowlist.
fn new_repo_form_reply(target: &RunTarget) -> Option<Reply> {
    let (repo, why) = new_repo_form_reason(target)?;
    let (resp, _) = error(422, ham_core::allowlist::REPO_NOT_ALLOWED, &why);
    Some((resp, vec![format!("start refused for {repo}: {why}")]))
}
/// Issue 1201: every reason the start checks would give `--repo` of `repo`, in the start's order: the rule, then the entry, which is also read after a rule
/// reason. A GitHub or GitLab target gets one `scheme` reason, the gateway's sentence.
async fn repo_reasons<S: Store, B: Blobs, E: Execution>(
    repo: &RepoTarget,
    deps: &Deps<S, B, E>,
) -> Result<Vec<StartCheckReason>, Reply> {
    let name = match repo {
        RepoTarget::CodeCommit { name } => name,
        RepoTarget::GitHub { .. } => {
            return Ok(vec![StartCheckReason {
                rule: StartCheckRule::Scheme,
                message: format!(
                    "refused: {repo} needs the tenant GitHub App (app mode), which is not installed"
                ),
            }]);
        }
        RepoTarget::GitLab { .. } => {
            return Ok(vec![StartCheckReason {
                rule: StartCheckRule::Scheme,
                message: format!(
                    "refused: {repo} is a GitLab target, which is not supported; repo-gateway makes no GitLab call"
                ),
            }]);
        }
    };
    let mut reasons = Vec::new();
    if let Some(message) = rule_reason(&deps.repo_names, name) {
        reasons.push(StartCheckReason {
            rule: StartCheckRule::RepoNames,
            message,
        });
    }
    reasons.extend(entry_reason(repo, deps).await?);
    Ok(reasons)
}

/// Issue 1201: the reasons of `target` and, for a `--new-repo` name refused for its form, what `--repo` of the same name would get.
async fn target_reasons<S: Store, B: Blobs, E: Execution>(
    target: &RunTarget,
    deps: &Deps<S, B, E>,
) -> Result<(Vec<StartCheckReason>, Option<StartCheckAsRepo>), Reply> {
    match target {
        RunTarget::S3Only => Ok((Vec::new(), None)),
        RunTarget::Repo { repo } => Ok((repo_reasons(repo, deps).await?, None)),
        RunTarget::NewRepo { repo } => match new_repo_form_reason(target) {
            Some((_, message)) => {
                let as_repo = repo_reasons(repo, deps).await?;
                Ok((
                    vec![StartCheckReason {
                        rule: StartCheckRule::NewRepoName,
                        message,
                    }],
                    Some(StartCheckAsRepo {
                        admissible: as_repo.is_empty(),
                        reasons: as_repo,
                    }),
                ))
            }
            // A name in the two forms is covered by every rule, and the gateway writes the entry of the repository it makes.
            None if matches!(repo, RepoTarget::CodeCommit { .. }) => Ok((Vec::new(), None)),
            None => Ok((repo_reasons(repo, deps).await?, None)),
        },
    }
}

/// Issue 1201: `POST /v1/direct/runs/check`. The body of a start goes through [`prepare`], every check of a start that needs no write (a 400 stays the
/// start's 400), and the answer is 200 with every repository reason a start of the same body would get ([`StartCheckResponse`]). Issue 1422: the
/// start's compute rule ([`compute_refusal`]) comes before the repository, as in the start, and its refusal is the start's own reply: an `instances`
/// start on a stage with no Instances runtime gets the 422 `compute-unavailable` and no repository reason. The route writes
/// nothing (no idempotency claim, run, goal, event, object, execution, hold, search item or allowlist entry) and needs no Idempotency-Key. It reads
/// CodeCommit only through the repo-gateway, one ref, and only then (issue 1336, [`base_reason`]): for a `cc:` target that names `baseRef`, once
/// the target's and the reads' reasons came out empty, so an answer never says whether a repository the caller may not run on exists. Its one log
/// line starts with `start check for <target>:`.
pub(crate) async fn check_direct_run<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let request: StartDirectRunRequest = match parse_body("StartDirectRunRequest", &req.body) {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    let prepared = match prepare(request, Route::Start, caller, deps).await {
        Ok(p) => p,
        Err(reply) => return reply,
    };
    // It reads the parent's search item and writes nothing.
    let link = prepared
        .request
        .continue_from
        .as_ref()
        .map_or(Link::None, |c| Link::FollowUp(&c.run_id));
    if let Err(reply) = plan_start_tags(&prepared.request, link, caller, deps).await {
        return reply;
    }
    let target = prepared.request.target.clone();
    let word = match &target {
        RunTarget::Repo { repo } | RunTarget::NewRepo { repo } => repo.to_string(),
        RunTarget::S3Only => "s3-only".to_string(),
    };
    // Issue 1422: the start's compute rule, in the start's place (after the tags, before the repository): its refusal is the start's own reply,
    // so a check of an `instances` start on a stage without the runtime is the start's 422 `compute-unavailable`. Its log line is the check's.
    if let Some((resp, logs)) = compute_refusal(&prepared.request, deps).await {
        // The sentence of the reply this service just wrote (no request body: the bytes of the answer, named as such) goes in the check's line.
        let answer: &str = &resp.body;
        let message = serde_json::from_str::<ApiError>(answer)
            .map(|e| e.message)
            .unwrap_or_default();
        let line = format!("start check for {word}: refused: {message}");
        return (resp, std::iter::once(line).chain(logs).collect());
    }
    let (mut reasons, as_repo) = match target_reasons(&target, deps).await {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    // Issue 1357: the start refuses for every `--read` repository the stage does not admit, so the check gives their reasons too, after the
    // target's: each reason of each read, as `repo_reasons` gives it, reads `refused for --read: <why>`.
    for item in &prepared.request.read_repos {
        match repo_reasons(&item.repo, deps).await {
            Ok(rs) => reasons.extend(rs.into_iter().map(|r| StartCheckReason {
                rule: r.rule,
                message: ham_core::allowlist::refused_for_read(&[r.message]),
            })),
            Err(reply) => return reply,
        }
    }
    // Issue 1336: a missing base branch that no `--after` run creates.
    if reasons.is_empty() {
        let knows_rule = req
            .query
            .get(harness_protocol::api::v1::CHECK_BASE_QUERY)
            .map(String::as_str)
            == Some(harness_protocol::api::v1::CHECK_BASE_QUERY_VALUE);
        match base_reason(&prepared.request, caller, deps).await {
            Ok(None) => {}
            Ok(Some(_)) if !knows_rule => {
                return error(
                    409,
                    harness_protocol::api::v1::CHECK_BASE_NEEDS_UPDATE_CODE,
                    harness_protocol::api::v1::CHECK_BASE_NEEDS_UPDATE,
                );
            }
            Ok(Some(reason)) => reasons.push(reason),
            Err(reply) => return reply,
        }
    }
    let line = if reasons.is_empty() {
        format!("start check for {word}: admissible")
    } else {
        let all: Vec<&str> = reasons.iter().map(|r| r.message.as_str()).collect();
        format!("start check for {word}: refused: {}", all.join(" | "))
    };
    let machine = match reasons.is_empty() {
        true => machine_words(&prepared.request, deps).await,
        false => None,
    };
    let check = StartCheckResponse {
        target,
        admissible: reasons.is_empty(),
        reasons,
        as_repo,
    };
    let answer = ham_core::rust_machine::StartCheckAnswer { check, machine };
    let (resp, _) = json(200, &answer);
    (resp, vec![line])
}

/// Issue 637: the sentence of a check about the machine of Rust work, `None` when the rule has nothing to say for this request: an explicit word,
/// the rule switched off, or an empty start commit whose test command runs no `cargo`. The check reads no repository, so what only the start
/// finds out stands in the sentence as its condition. A lookup of the stage that fails says nothing and refuses nothing.
async fn machine_words<S: Store, B: Blobs, E: Execution>(
    r: &StartDirectRunRequest,
    deps: &Deps<S, B, E>,
) -> Option<String> {
    use ham_core::rust_machine::{WARNING, applies, runs_cargo, sent_container};
    let cargo = runs_cargo(r.test_command.as_deref());
    let starts_empty = !matches!(r.target, RunTarget::Repo { .. }) && r.continue_from.is_none();
    if !applies(r.compute.as_ref()) || (starts_empty && !cargo) {
        return None;
    }
    let instances = deps.execution.instances_available().await.ok()?;
    let stays = match sent_container(r.compute.as_ref(), r.test_command.as_deref()) {
        Some(f) => format!("{} matches the container signal \"{}\"", f.path, f.signal),
        None if !instances => "the stage has no Instances machines".to_string(),
        None => String::new(),
    };
    Some(match (stays.is_empty(), cargo) {
        (true, true) => "A start would run on an Instances machine, because the test command runs cargo, unless the work needs containers, the stage is full or EC2 has no free capacity.".to_string(),
        (true, false) => "A start would run on an Instances machine if its start commit holds a Cargo.toml, unless the work needs containers, the stage is full or EC2 has no free capacity.".to_string(),
        (false, true) => format!("A start would run on the microVM, because {stays}, and the test command runs cargo: {WARNING}."),
        (false, false) => format!("A start would run on the microVM, because {stays}; if its start commit holds a Cargo.toml, {WARNING}."),
    })
}

/// Issue 1336: the code of a check whose base branch the repo-gateway could not be asked about (503).
pub const BASE_REF_UNREAD: &str = "base-ref-unread";

/// Issue 1336: the reason of a start check whose `cc:` target does not hold the request's `baseRef` and whose `--after` run does not create it,
/// or `None`. Only a run of an existing `cc:` repository that names a base and continues no run is asked about: a follow-up starts from the
/// head the earlier run delivered, whatever has become of the branch. A base `harness/X` with `startWhen.afterRun` X is the branch run X
/// creates (`delivery::checks::harness_ref`); when run X, read as [`prepare`] reads it, targets the same `cc:` repository, the base is
/// admissible with no call. Any other base is asked of the repo-gateway (`Execution::base_exists`, its operation `base-exists`), whose sentence
/// the reason carries. A call that does not answer is the 503 [`BASE_REF_UNREAD`]; nothing is written.
async fn base_reason<S: Store, B: Blobs, E: Execution>(
    r: &StartDirectRunRequest,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Result<Option<StartCheckReason>, Reply> {
    let (
        RunTarget::Repo {
            repo: repo @ RepoTarget::CodeCommit { .. },
        },
        Some(base),
    ) = (&r.target, &r.base_ref)
    else {
        return Ok(None);
    };
    if r.continue_from.is_some() {
        return Ok(None);
    }
    if let Some(after) = r.start_when.as_ref().and_then(|w| w.after_run.as_deref()) {
        let branch = base.strip_prefix("refs/heads/").unwrap_or(base);
        if branch == format!("harness/{after}") {
            // Issue 1396: the earlier run is read as the caller may use it (any run for a controller of the stage).
            match owned(&deps.store, after, deps.caller(caller)).await {
                Ok(Some(run)) if matches!(&run.target, RunTarget::Repo { repo: other } if other == repo) =>
                {
                    return Ok(None);
                }
                Ok(_) => {}
                Err(e) => return Err(unavailable(&e, RETRY)),
            }
        }
    }
    match deps.execution.base_exists(repo, base).await {
        Ok(crate::handler::BaseRead::Missing(message)) => Ok(Some(StartCheckReason {
            rule: StartCheckRule::BaseRef,
            message,
        })),
        Ok(crate::handler::BaseRead::Exists | crate::handler::BaseRead::NotAsked) => Ok(None),
        Err(e) => {
            let (resp, _) = error(
                503,
                BASE_REF_UNREAD,
                "the check could not ask whether the base branch exists; check again",
            );
            Err((
                resp,
                vec![format!("start check: the base read failed ({e})")],
            ))
        }
    }
}

/// Issue 1365: why a start cannot take its `requiredBaseSha`, in one sentence that names the member, or `None`. The commit is 40 lowercase
/// hex characters and pins the tip of `baseRef` of an existing repository; a follow-up starts from the head an earlier run delivered, and
/// each later run of a series starts from the branch as it is then, so neither takes it. Issue 1503: the one follow-up that takes it is a
/// review of a later commit of the source run's own repository ([`ham_core::review::later_head`]).
fn required_base_refusal(r: &StartDirectRunRequest, sha: &str) -> Option<String> {
    if !harness_protocol::direct::required_base_sha_ok(sha) {
        return Some(
            "requiredBaseSha is not a full commit: it must be 40 lowercase hex characters (ham sends it from --base <branch>@<commit>)"
                .to_string(),
        );
    }
    let later = ham_core::review::later_head(r).is_some();
    if r.continue_from.is_some() && !later {
        return Some(
            "requiredBaseSha goes with continueFrom only in a review of a later commit of that run (ham continue <runId> --review --head <commit>: the s3-only target, baseRef harness/<runId> and the review's first line with the same run and commit); any other follow-up starts from the head the earlier run delivered".to_string(),
        );
    }
    if r.schedule.is_some() {
        return Some(
            "requiredBaseSha does not go with schedule: each later run of a series starts from the branch as it is then".to_string(),
        );
    }
    if later {
        return None;
    }
    if !matches!(r.target, RunTarget::Repo { .. }) {
        return Some(
            "requiredBaseSha pins the branch tip of an existing repository (--repo cc:<name>); this target has none".to_string(),
        );
    }
    if r.base_ref.is_none() {
        return Some(
            "requiredBaseSha needs baseRef, the branch whose tip must be that commit".to_string(),
        );
    }
    None
}

/// Protocol 1.84.0: the answer to a start that sets `tags`, `schedule` or `externalRef`, or `None`. A value that breaks the member's own check
/// (`harness_protocol::planned`) is a 400 `invalid-request` with the check's sentence. Tags are served: a list the protocol's check
/// takes is held to the rules of a tag edit next ([`ham_core::runtag::edit::start_tags`] on a run with no tags, which also scans for a
/// credential shape), and a tag those rules refuse is a 422 [`INVALID_TAGS`] with the rule's text. Row R43: `schedule` is served, so a
/// schedule that passes its check gets `None` and the start goes on as a held run. Issue 757: `externalRef` is served, so a ticket key that
/// passes its check gets `None` and the start goes on (the Run item and the search item keep it). A request without the three members gets
/// `None` and is answered as before.
fn planned_refusal(r: &StartDirectRunRequest) -> Option<Reply> {
    use harness_protocol::planned::{check_start_tags, external_ref_refusal, schedule_refusal};
    let invalid = |why: &str| error(400, "invalid-request", why);
    if !r.tags.is_empty() {
        if let Err(why) = check_start_tags(&r.tags) {
            return Some(invalid(&why));
        }
        if let Err(e) = start_tags(&TagState::default(), "", &r.tags) {
            return Some(error(422, INVALID_TAGS, &start_tag_refusal(&e)));
        }
    }
    if let Some(s) = &r.schedule {
        // Row R43: the member is served. Its own check is the one refusal; a schedule that passes it starts a held run (`create_run`).
        if let Some(why) = schedule_refusal(s, r.start_when.is_some(), now_epoch_s()) {
            return Some(invalid(&why));
        }
    }
    if let Some(why) = r.external_ref.as_ref().and_then(external_ref_refusal) {
        return Some(invalid(&why));
    }
    None
}

/// Issue 567: the code of a start whose tags the rules of a tag edit refuse (422, with the rule's text).
pub const INVALID_TAGS: &str = "invalid-tags";

/// Issue 567: the person's lists a start with tags leaves on the run, and the run whose lists it took in.
struct StartTagPlan {
    state: TagState,
    inherited_from: Option<String>,
}

/// Issue 567: how a new run is linked to the run it names in `continueFrom`, which decides what its request's `tags` are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Link<'a> {
    /// A run that continues no run: its tags are new.
    None,
    /// A follow-up (`continueFrom` of `POST /v1/direct/runs`, `ham continue`): it starts with the source run's lists, and its tags are new.
    FollowUp(&'a str),
    /// The retry of a blocked run or the resume of a stopped one: the route sends the run's stored request, whose tags
    /// were put on that run at its start and may have been edited since, so they are no new tags. The new run takes that run's lists as
    /// they are, the person's removals included.
    Again(&'a str),
}

impl<'a> Link<'a> {
    /// The run the new Run item names in `continueFrom`.
    pub(crate) fn run_id(self) -> Option<&'a str> {
        match self {
            Link::None => None,
            Link::FollowUp(id) | Link::Again(id) => Some(id),
        }
    }
}

/// Issue 567: the plan of a start's tags, before anything is written; `None` for a start without them. The state the run starts with is empty
/// for a new run; a follow-up, a retry and a resume start with what the run they name gives them (`runtag::edit::inherit` of its search item,
/// the copy the tag branch makes for a run without tags). The tags of a new run and of a follow-up are added to it by [`start_tags`], the
/// rules of a tag edit, so a list past its cap is refused here with the rule's text (422 [`INVALID_TAGS`]). A retry and a resume
/// ([`Link::Again`]) add nothing: the plan is the copy alone, so a tag the person removed stays removed and a run that already holds the most tags (12) can still be retried or resumed;
/// with nothing to copy the plan is `None` and the tag branch makes its copy as for a run without tags. A store error is the retry answer.
async fn plan_start_tags<S: Store, B: Blobs, E: Execution>(
    request: &StartDirectRunRequest,
    link: Link<'_>,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Result<Option<StartTagPlan>, Reply> {
    if request.tags.is_empty() {
        return Ok(None);
    }
    let mut base = TagState::default();
    let mut inherited_from = None;
    if let Some(parent_id) = link.run_id() {
        let parent = owned(&deps.store, parent_id, deps.caller(caller))
            .await
            .map_err(|e| unavailable(&e, RETRY))?;
        if let Some(parent) = parent {
            // Issue 1396: the parent's own owner partition, which is the caller's for its own runs.
            let read = deps
                .store
                .get_run_tag_state(&parent.owner_principal_arn, &parent)
                .await
                .map_err(|e| unavailable(&e, RETRY))?;
            if let Some(read) = read {
                let lists = inherit(&TagState {
                    auto: Vec::new(),
                    user: read.item.run_tags_user.unwrap_or_default(),
                    off: read.item.run_tags_off.unwrap_or_default(),
                });
                base.user = lists.user;
                base.off = lists.off;
                inherited_from = Some(parent_id.to_string());
            }
        }
    }
    if let Link::Again(_) = link {
        if inherited_from.is_none() || (base.user.is_empty() && base.off.is_empty()) {
            return Ok(None);
        }
        return Ok(Some(StartTagPlan {
            state: base,
            inherited_from,
        }));
    }
    let repository = ham_core::run_index::target_text(&request.target);
    match start_tags(&base, &repository, &request.tags) {
        Ok(state) => Ok(Some(StartTagPlan {
            state,
            inherited_from,
        })),
        Err(e) => Err(error(422, INVALID_TAGS, &start_tag_refusal(&e))),
    }
}

/// The request object first, then the Run item, root Goal and `run.created` in one transaction, so a run never exists without
/// its request. `linked_to` is the id the Run item keeps in `continueFrom` (see [`start_prepared`]).
/// The backend version a new run's Run item records (issue 1135): the version the stage reports now, by the rule of every answer's header
/// (`version::reported_version`: the release label when it names the source tree the stage runs and is no older than the compiled version,
/// else the compiled version).
pub fn backend_version_of(deployed: &crate::handler::DeployedAs) -> String {
    crate::version::reported_version(
        deployed.label.as_deref(),
        deployed.source_tree.as_deref(),
        crate::version::VERSION,
    )
}

/// What a new Run item records besides its request: the run it continues or retries (`continueFrom`), the deployment it is created on,
/// and its wait for the stage's update.
struct NewRun<'a> {
    linked_to: Option<&'a str>,
    deployed: crate::handler::DeployedAs,
    update_wait: Option<UpdateWait>,
    /// Issue 1396: the controller that starts this run from another owner's run (`actingPrincipalArn`).
    acting: Option<String>,
    /// Issue 1527: [`StartWords::report_after`].
    report_after: bool,
}

async fn create_run<S: Store, B: Blobs, E: Execution>(
    run_id: &str,
    owner: &str,
    Prepared {
        request, canonical, ..
    }: &Prepared,
    new: NewRun<'_>,
    deps: &Deps<S, B, E>,
) -> Result<RunItem, StoreError> {
    let NewRun {
        linked_to,
        deployed,
        update_wait,
        acting,
        report_after,
    } = new;
    let request_uri = deps.blobs.put(&s3::request_key(run_id), canonical).await?;
    let now = now_rfc3339();
    let run = RunItem {
        backend_version: Some(backend_version_of(&deployed)),
        // Issue 1396: the controller that started the run from another owner's run; the run is that owner's.
        acting_principal_arn: acting,
        cancel_requested_at: None,
        pause_wait: None,
        run_id: run_id.to_string(),
        owner_principal_arn: owner.to_string(),
        prompt_sha256: sha256_hex(request.prompt.as_bytes()),
        target: request.target.clone(),
        base_ref: request.base_ref.clone(),
        // Issue 1365: the commit the run must start from, as the request named it; the summary names it beside `baseRef`.
        required_base_sha: request.required_base_sha.clone(),
        // Issue 1399 (protocol 1.90.0): the inputs a follow-up keeps, written on every run this stage creates, `{}` for a start without any,
        // so an absent member means a run stored before 1.90.0. A retry, a resume and a follow-up get the ones of their own request.
        start_inputs: Some(harness_protocol::start_inputs::StartInputs::of(request)),
        status: GoalStatus::Active,
        phase: GoalPhase::Planning,
        budget: None,
        // The direct line has no engine policy; the field stays on the item for its readers.
        engine_policy_version: 0,
        created_at: now.clone(),
        deployment_digest: deployed.digest,
        source_tree: deployed.source_tree,
        version: 1,
        runtime_version: None,
        runtime_endpoint: None,
        aborted: None,
        delivery_problem: None,
        report_after,
        // The id of the source run (a follow-up) or of the blocked run (a retry); the stored request of a follow-up keeps the head control-api
        // resolved beside its own `continueFrom`.
        continue_from: linked_to.map(str::to_string),
        status_reason: None,
        resume_mode: None,
        slice: None,
        // The total time the request named; absent means the default, which the run's slices apply.
        max_run_s: request.max_run_s,
        // The engine the request named, stored as sent; absent means Cline, as in the stored request.
        engine: request.engine,
        // Written by run-session when it goes on from a copy it read back from a stopped session's storage.
        recovered_copy: None,
        // Issue 1135: the version the stage reports now; the delivery names it in the run's evidence.
        // Issue 1145: the condition of a held run; run-session removes it in the write that launches the run. A run that waits for
        // the stage's update alone holds the time of its request (`updateWait.since`, a time already reached), so the hold of this release
        // waits for the update (the rule of a held run whose time comes during an update), and the hold of a release that predates the
        // queue, which ignores `updateWait`, starts it at once as before. The hold, the cancel and the launch treat it as every held run.
        start_when: match (&request.start_when, &request.schedule, &update_wait) {
            (Some(w), _, _) => Some(Box::new(w.clone())),
            // Row R43: the first run of a series waits for its first start; the hold starts it then and holds the next run.
            (None, Some(s), _) => Some(Box::new(harness_protocol::api::v1::StartWhen {
                at: Some(s.first_at.clone()),
                after_run: None,
            })),
            (None, None, Some(wait)) => Some(Box::new(harness_protocol::api::v1::StartWhen {
                at: Some(wait.since.clone()),
                after_run: None,
            })),
            (None, None, None) => None,
        },
        update_wait,
        // Issue 1157: the number of files the request lists in `uploads`, for the run's summary and its end; none for a request without.
        uploads: (!request.uploads.is_empty())
            .then(|| u32::try_from(request.uploads.len()).unwrap_or(u32::MAX)),
        // Issue 1245: the watch session the request names; a retry and a resume send the stored request, so the new run joins it. A new run
        // starts with no acknowledgment.
        watch_session: request.watch_session.clone(),
        watch_acks: Vec::new(),
        // Protocol 1.84.0: the person's tags of the start, as the request gave them, for the run's summary (`startTags`). Row R43:
        // the schedule of the first run of a series, which run-session copies onto every next run of it.
        start_tags: request.tags.clone(),
        schedule: request.schedule.clone().map(Box::new),
        scheduled_from: None,
        // Issue 757: the ticket the request names, as it named it (checked by `planned::external_ref_refusal`), written once in the
        // creation; the run's summary and the search item carry it. A retry and a resume send the stored request, so they keep it.
        external_ref: request.external_ref.clone().map(Box::new),
        // Issue 773: the ask for the stage's test-account access, which `prepare` granted (an operator on a stage with the authority); only
        // `true` is stored. A resume and a retry clear it in the stored request before `prepare`, so a new run asks again.
        test_account: request.test_account.filter(|on| *on),
    };
    let goal = GoalItem {
        run_id: run_id.to_string(),
        task_id: None,
        objective: head_bytes(&request.prompt, OBJECTIVE_ITEM_MAX_BYTES).to_string(),
        requirements: vec![],
        spec_sha256: String::new(),
        acceptance_sha256: String::new(),
        status: GoalStatus::Active,
        phase: GoalPhase::Planning,
        last_blocker_fingerprint: None,
        same_blocker_streak: 0,
        empty_turn_streak: 0,
        exec_failure_streak: 0,
        ladder_rung: 0,
        evaluator_verdicts: vec![],
        token_budget: None,
        tokens_used: 0,
        wall_clock_budget_s: None,
        time_used_s: 0,
        turn_count: 0,
        version: 1,
    };
    let created = Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: new_ulid(),
        run_id: run_id.to_string(),
        task_id: None,
        agent_id: None,
        seq: 0,
        ts: now,
        event_type: EventType::RunCreated,
        authority: Authority::Harness,
        payload: Payload::Inline {
            value: value!({
                "target": request.target,
                "requestUri": request_uri,
                "requestSha256": sha256_hex(canonical),
                "mode": "direct",
            }),
        },
    };
    match deps.store.create_run(&run, &goal, &created).await {
        Ok(()) => Ok(run),
        // A concurrent retry created it first.
        Err(StoreError::Conflict) => deps.store.get_run(run_id).await?.ok_or_else(|| {
            StoreError::Unavailable(format!("run {run_id} conflicted but is absent"))
        }),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod b803_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use harness_protocol::api::v1::StartDirectRunRequest;
    use serde_json::json;

    const FABLE: &str = "global.anthropic.claude-fable-5-2";

    /// The committed catalog with the Fable row given a record, as it reads after the live call.
    fn smoked() -> direct_models::Catalog {
        let text = include_str!("../../../engine/catalog/models.json");
        let mut v: serde_json::Value = serde_json::from_str(text).unwrap();
        let row = v["models"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|r| r["id"] == FABLE)
            .unwrap();
        row["smokeRecordId"] = json!("s6:test-record");
        direct_models::Catalog::parse(&v.to_string()).unwrap()
    }

    /// The committed catalog with the Fable row's record taken off, as the row read before its live checks.
    fn unsmoked() -> direct_models::Catalog {
        let text = include_str!("../../../engine/catalog/models.json");
        let mut v: serde_json::Value = serde_json::from_str(text).unwrap();
        let row = v["models"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|r| r["id"] == FABLE)
            .unwrap()
            .as_object_mut()
            .unwrap();
        for member in ["smokeRecordId", "smokedAt", "reasoning", "alternateRoutes"] {
            row.remove(member);
        }
        direct_models::Catalog::parse(&v.to_string()).unwrap()
    }

    fn request(model: &str, sharing: Option<bool>) -> StartDirectRunRequest {
        let mut v = json!({"prompt": "p", "target": {"mode": "s3-only"}, "model": model});
        if let Some(s) = sharing {
            v["providerSharing"] = json!(s);
        }
        serde_json::from_value(v).unwrap()
    }

    fn status_and_body(reply: &Reply) -> (u16, serde_json::Value) {
        let text = reply.0.body.clone();
        (reply.0.status, serde_json::from_str(&text).unwrap())
    }

    #[test]
    fn b803_a_request_for_a_sharing_model_without_the_member_is_a_400_with_the_plain_reason() {
        let models = smoked();
        for sharing in [None, Some(false)] {
            let reply = refusal_with(&models, &request(FABLE, sharing)).unwrap();
            let (status, body) = status_and_body(&reply);
            assert_eq!(status, 400, "{body}");
            assert_eq!(body["code"], "provider-sharing-required", "{body}");
            let message = body["message"].as_str().unwrap();
            for want in [
                "Claude Fable 5.2",
                FABLE,
                "needs AWS data review",
                "prompts and answers",
                "30 days",
                "providerSharing",
            ] {
                assert!(message.contains(want), "{want:?} missing: {message}");
            }
        }
    }

    #[test]
    fn b803_the_member_makes_the_request_pass_and_other_models_never_need_it() {
        let models = smoked();
        assert!(refusal_with(&models, &request(FABLE, Some(true))).is_none());
        for id in [
            "global.anthropic.claude-sonnet-5-5",
            "us.anthropic.claude-opus-5-5",
        ] {
            for sharing in [None, Some(true)] {
                assert!(
                    refusal_with(&models, &request(id, sharing)).is_none(),
                    "{id}"
                );
            }
        }
    }

    #[test]
    fn b803_an_unknown_or_unsmoked_model_keeps_its_422_before_the_sharing_check() {
        let models = unsmoked();
        let reply = refusal_with(&models, &request(FABLE, None)).unwrap();
        assert_eq!(status_and_body(&reply).0, 422);
        assert_eq!(status_and_body(&reply).1["code"], "model-not-smoked");
        let reply = refusal_with(&models, &request("us.nobody.model", Some(true))).unwrap();
        assert_eq!(status_and_body(&reply).1["code"], "unknown-model");
    }

    #[test]
    fn b803_the_provider_sharing_refusal_function_is_pure_and_public() {
        let models = smoked();
        let list = models.default_list();
        assert!(provider_sharing_refusal(list, &request(FABLE, None)).is_some());
        assert!(provider_sharing_refusal(list, &request(FABLE, Some(true))).is_none());
    }
}

#[cfg(test)]
mod b866_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;

    const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
    const OTHER_RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Z";
    const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
    const OTHER_HEAD: &str = "1111111111111111111111111111111111111111";

    fn evidence(run: &str, outcome: &str, head: &str) -> Vec<u8> {
        serde_json::to_vec(
            &json!({"schemaVersion": 1, "runId": run, "outcome": outcome, "headSha": head}),
        )
        .unwrap()
    }

    fn word(outcome: DirectOutcome) -> String {
        serde_json::to_value(outcome)
            .unwrap()
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn b866_keeps_earlier_records_names_each_reason() {
        let done = evidence(RUN, &word(DirectOutcome::ReportedDone), HEAD);
        // The one case in which the records may be taken out.
        assert_eq!(
            keeps_earlier_records(GoalStatus::Complete, RUN, HEAD, Some(&done)),
            None
        );
        // A run that did not end complete keeps them, whatever its evidence says.
        let mut reasons = BTreeSet::new();
        for status in [
            GoalStatus::Paused,
            GoalStatus::Stalled,
            GoalStatus::Blocked,
            GoalStatus::Active,
        ] {
            let why = keeps_earlier_records(status, RUN, HEAD, Some(&done)).unwrap();
            assert!(why.contains("complete"), "{status:?}: {why}");
            reasons.insert(why);
        }
        // Every way the evidence cannot be used, each with a reason of its own.
        let stopped = evidence(RUN, &word(DirectOutcome::StoppedByUser), HEAD);
        let cases: [(&str, Option<Vec<u8>>, &str); 9] = [
            ("no evidence", None, "no evidence"),
            ("no JSON", Some(b"done".to_vec()), "JSON object"),
            ("a JSON array", Some(b"[1]".to_vec()), "JSON object"),
            (
                "another run",
                Some(evidence(OTHER_RUN, "reported_done", HEAD)),
                "another run",
            ),
            (
                "no run",
                Some(b"{\"outcome\":\"reported_done\"}".to_vec()),
                "another run",
            ),
            ("stopped by the user", Some(stopped), "did not report done"),
            (
                "a word this build does not know",
                Some(evidence(RUN, "reported_done_twice", HEAD)),
                "did not report done",
            ),
            (
                "another head",
                Some(evidence(RUN, "reported_done", OTHER_HEAD)),
                "another head",
            ),
            (
                "no head",
                Some(format!("{{\"runId\":\"{RUN}\",\"outcome\":\"reported_done\"}}").into_bytes()),
                "another head",
            ),
        ];
        for (name, bytes, want) in cases {
            let why = keeps_earlier_records(GoalStatus::Complete, RUN, HEAD, bytes.as_deref())
                .unwrap_or_else(|| panic!("{name}: the records must stay"));
            assert!(why.contains(want), "{name}: {why}");
            reasons.insert(why);
        }
        assert_eq!(reasons.len(), 6, "one reason per rule: {reasons:?}");
        // The allow-list is the enum's own word.
        for outcome in DirectOutcome::ALL {
            let kept = keeps_earlier_records(
                GoalStatus::Complete,
                RUN,
                HEAD,
                Some(&evidence(RUN, &word(outcome), HEAD)),
            );
            assert_eq!(
                kept.is_none(),
                outcome == DirectOutcome::ReportedDone,
                "{outcome:?}"
            );
        }
    }
}
