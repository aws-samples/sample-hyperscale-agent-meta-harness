//! The direct-run runtime contract (protocol 1.30.0).
//!
//! A direct run is ONE Cline session in ONE AgentCore microVM, driven by ONE prompt.
//!
//! - [`DirectInvocationRequest`]: the `InvokeAgentRuntime` body `run-session` sends and agentd receives,
//!   and [`validate_direct_invocation`], which agentd runs before it touches anything;
//! - [`DirectOutcome`] and its frozen [`DirectOutcome::label`] texts: how Cline stopped, in the words the
//!   product shows. Only `reported_done` says "Cline reported done"; no label claims the harness checked
//!   anything ([`banned_claim_word`]);
//! - [`DirectSummary`]: the `summary.json` agentd uploads at the end of the turn;
//! - [`DirectEvidence`]: what the packager renders into EVIDENCE.md;
//! - [`s3`]: the object keys of one direct run;
//!
//! Reading rule: requests are strict (`deny_unknown_fields`: a sender and a receiver of one deployment agree
//! on every member); `summary.json` and the evidence are read leniently (an unknown key is ignored, and a
//! writer adds a key only with a protocol minor bump).

use crate::api::internal::{FaultHint, ProcessCredentials};
use crate::common::{Engine, Protocol, Usage};
use crate::research::DirectResearchNote;
use crate::runtime::{PackagesToken, RepoSource, TurnOutcome, is_id, region_name_ok};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

pub use crate::direct_attachments::*;
pub use crate::direct_base_pin::*;
pub use crate::direct_build::*;
pub use crate::direct_compute::*;
pub use crate::direct_continue::*;
pub use crate::direct_delivery::*;
pub use crate::direct_engine_config::*;
pub use crate::direct_fetch_branches::*;
pub use crate::direct_flow::*;
pub use crate::direct_goal::*;
pub use crate::direct_input::*;
pub use crate::direct_limits::*;
pub use crate::direct_memory_guard::*;
pub use crate::direct_read_repos::*;
pub use crate::direct_recovery::*;
pub use crate::direct_request::*;
pub use crate::direct_review::*;
pub use crate::direct_skills::*;
pub use crate::direct_uploads::*;
pub use crate::session_watch::{MAX_WATCH_SESSION_CHARS, WATCH_SESSION_RULE, check_watch_session};
pub use crate::test_report::*;
pub use crate::tools::{DirectToolsCounts, DirectToolsNote};

// ---- constants -------------------------------------------------------------------------

/// The one agent of a direct run.
pub const DIRECT_AGENT_ID: &str = "direct";
/// The first turn of a direct run. A run that outlives one microVM session is a list of slices, and slice n is turn n of the one direct
/// agent (its own Turn item, its own `turns/n/` prefix, its own runtime session id). A run that never renews its session has this one turn.
pub const DIRECT_TURN: u32 = 1;
/// The most slices (turns) one run may have. A day of 27,900 s slices is 4; a week is 22; the rest is room for restarts after lost sessions
/// and for the short slices of a test.
pub const MAX_SLICES: u32 = 256;
/// The seconds a slice keeps after its prompt deadline for the end sequence (commit, bundle, uploads, turn-complete). It is the 900 s that
/// [`MAX_DIRECT_TIMEOUT_S`] leaves of the microVM lifetime.
pub const SLICE_RESERVE_S: u32 = 900;
/// The least seconds of engine time worth a new slice. A slice with less than this to run is not started; the run ends paused instead.
pub const MIN_SLICE_ENGINE_S: u32 = 900;
/// The total seconds a run may use when the request names none (24 hours).
pub const DEFAULT_MAX_RUN_S: u32 = 24 * 3600;
/// The least total a request may name: one reserve and one useful slice.
pub const MIN_MAX_RUN_S: u32 = SLICE_RESERVE_S + MIN_SLICE_ENGINE_S;
/// The most total a request may name (30 days). Step Functions keeps an execution for a year; the limit is the product's.
pub const MAX_MAX_RUN_S: u32 = 30 * 24 * 3600;
/// Issue 1402: the lost sessions in a row (no result, no heartbeat, a start that failed) at which a run of a release before issue 1402
/// ended `stalled`; their `session-lost` events carry it as `limit`. It is no stop rule any more: a lost session, or a session whose restore
/// failed, is always followed by a new session while the run has time left, and no count of lost sessions ends a run. It stays only so that
/// those older events can be read and tested; no stop rule and no client prediction reads it.
pub const MAX_LOST_SLICES: u32 = 3;
/// The seconds without a heartbeat after which a session is lost: `HeartbeatSeconds` of the `StartSession` task of the run machine
/// (`statemachines/direct.asl.json`; `run-session` holds its own constant to that file). The worker sends a heartbeat every 60 s.
pub const SESSION_LOST_AFTER_S: u64 = 600;
/// Slices in a row that ran to their deadline and left the tree as they found it before the run is called stalled.
pub const MAX_EMPTY_SLICES: u32 = 3;

/// Whether `s` is a total run time a request may name.
pub fn max_run_s_ok(s: u32) -> bool {
    (MIN_MAX_RUN_S..=MAX_MAX_RUN_S).contains(&s)
}
/// `AgentItem.task_id` of the direct agent (the field is required by the store).
pub const DIRECT_TASK_ID: &str = "root";
/// The engine of this release: the profile `engine/profiles/cline.toml`.
pub const DIRECT_ENGINE: &str = "cline";
/// The microVM lifetime (28,800 s) less a 900 s reserve for commit, bundle, upload and turn-complete.
pub const MAX_DIRECT_TIMEOUT_S: u32 = 27_900;
/// How often agentd looks at the work tree for a copy while the prompt runs.
/// A look stores a copy only when the tree changed. A session that is stopped from outside or dies saves
/// nothing afterwards, because its work tree stops answering before the signal arrives: what it loses is what was written after the newest
/// stored copy, and the timer is what bounds that. agentd also copies after a tool call that changed the tree, and when the engine has
/// stopped. It is the default of a run: a start request may name another interval.
/// A worker of an older release refuses an interval
/// below 60, so run-session leaves the member out of the invocation when the request names none and each worker keeps its own default.
pub const DEFAULT_SNAPSHOT_EVERY_S: u32 = 15;
/// Issues 1130 and 1138: the resumes on the route the user chose after the engine's own idle timeout (error -32603 `The operation timed
/// out.`) before the failover ladder switches to the next route; every other failure keeps the stage's own count. In the run records that
/// hold this failure, a second try on the chosen route sometimes answered, a third and a fourth never did, and each try took minutes,
/// while the other profile of the same model answered. A start request may name another count (`StartDirectRunRequest.idleTimeoutRetries`, the user's
/// `run.idle_timeout_retries`); the stage's own retry count bounds it, and a run with one route keeps that count.
pub const DEFAULT_IDLE_TIMEOUT_RETRIES: u32 = 1;
/// The most resumes after an idle timeout a start request may name: the stage's own most (`AGENTD_DIRECT_PROVIDER_RETRIES`, at most 6).
pub const MAX_IDLE_TIMEOUT_RETRIES: u32 = 6;
/// Whether `n` is a count a start request may name: 0 to [`MAX_IDLE_TIMEOUT_RETRIES`]. `ham` takes the bounds of
/// `run.idle_timeout_retries` from the two constants, control-api answers 400 outside them, and agentd checks the stored value again.
pub fn idle_timeout_retries_ok(n: u32) -> bool {
    n <= MAX_IDLE_TIMEOUT_RETRIES
}

/// Issue 1145: how far ahead the time of a held run may be. A Standard Step Functions execution and a Wait state last at most one
/// year (the service's quotas); one day of that year is left for the looks after the wake (a deploy that holds the stage then).
pub const MAX_START_AHEAD_S: i64 = 364 * 86_400;

/// Issue 1145: the pause of the stage's hold before it looks at a held run again (the run it waits for still works, or a deploy holds
/// the stage): the pause control-api's refusal of a start under a deploy asks for before the next try (its `Retry-After`).
pub const HOLD_LOOK_AGAIN_S: i64 = 120;

/// The query word of `POST /v1/direct/runs` with which a client asks the stage to queue a start that arrives
/// while a deploy holds the stage, in place of the 409 `stage-updating`: `duringUpdate=wait` ([`DURING_UPDATE_WAIT`]). A request without
/// it gets the 409, as every client before the word did; a stage that predates the word ignores it.
pub const DURING_UPDATE_QUERY: &str = "duringUpdate";
/// The one value of [`DURING_UPDATE_QUERY`].
pub const DURING_UPDATE_WAIT: &str = "wait";

/// Issue 1527 (protocol 1.94.0): the query word of `POST /v1/direct/runs` (`reportAfter=1`) that asks for the delivery before the clean-checkout
/// test report. A stage that predates the word ignores it, so its runs keep the earlier order.
pub const REPORT_AFTER_QUERY: &str = "reportAfter";
/// The one value of [`REPORT_AFTER_QUERY`].
pub const REPORT_AFTER_ON: &str = "1";

/// The pause of a queued run that waits behind the run queued before it once the update has ended: the shortest pause the
/// hold's Wait state can name (its time has whole seconds).
pub const QUEUE_LOOK_AGAIN_S: i64 = 1;

/// The time of the next look of a hold while a deploy holds the stage: the next whole multiple of [`HOLD_LOOK_AGAIN_S`] of Unix
/// time after `now_s`, so the holds of every queued run look at the same moments and the first look after the update finds them together.
pub fn next_update_look(now_s: i64) -> i64 {
    now_s
        .div_euclid(HOLD_LOOK_AGAIN_S)
        .saturating_add(1)
        .saturating_mul(HOLD_LOOK_AGAIN_S)
}

/// Issue 1145: the one shape check of a start condition, for `ham` and control-api; `Some` is the sentence that refuses it. It judges
/// no state: a time that has passed starts the run at the stage's first look, and the stage reads the run named in `afterRun`.
pub fn start_when_refusal(w: &crate::api::v1::StartWhen, now_epoch_s: i64) -> Option<String> {
    match (&w.at, &w.after_run) {
        (Some(at), None) => {
            let whole = at.len() == 20 && crate::common::is_utc_timestamp(at);
            match crate::common::parse_utc_unix(at).filter(|_| whole) {
                None => Some(format!(
                    "startWhen.at must be a UTC time in the form 2026-12-04T09:00:00Z (whole seconds, an uppercase T and Z); got {at:?}"
                )),
                Some(t) if t > now_epoch_s.saturating_add(MAX_START_AHEAD_S) => Some(format!(
                    "startWhen.at {at} is more than 364 days ahead; the stage holds a run for at most 364 days"
                )),
                Some(_) => None,
            }
        }
        (None, Some(run)) if crate::common::is_ulid(run) => None,
        (None, Some(run)) => Some(format!(
            "startWhen.afterRun must be the id of a run (26 characters); got {run:?}"
        )),
        _ => Some("startWhen needs exactly one of at and afterRun".to_string()),
    }
}
/// The longest silence limit an invocation may ask for.
pub const MAX_PROVIDER_SILENCE_S: u32 = 3_600;
/// Issue 1355 (protocol 1.88.0): the shortest silence limit a start request may name (`StartDirectRunRequest.providerSilenceS`), the least
/// of the stage's own `HAMH_PROVIDER_SILENCE_S`: a silence under a minute would cancel an engine that is only thinking. The invocation
/// keeps its own range, 1 to [`MAX_PROVIDER_SILENCE_S`].
pub const MIN_REQUEST_PROVIDER_SILENCE_S: u32 = 60;
/// Issue 1355: whether `s` is a silence limit a start request may name: [`MIN_REQUEST_PROVIDER_SILENCE_S`] to [`MAX_PROVIDER_SILENCE_S`].
/// `ham` takes the bounds of `run.silence_minutes` and `--silence-minutes` from the two constants, control-api answers 400 outside them,
/// run-session checks the stored value again before it writes it into the invocation, and the stage's own variable has the same range.
pub fn request_provider_silence_s_ok(s: u32) -> bool {
    (MIN_REQUEST_PROVIDER_SILENCE_S..=MAX_PROVIDER_SILENCE_S).contains(&s)
}
/// Issue 616 (protocol 1.90.0): the shortest non-zero command window a start request may name (`StartDirectRunRequest.commandWindowS`), the
/// least of the stage's own `AGENTD_GOAL_COMMAND_WINDOW_S`.
pub const MIN_COMMAND_WINDOW_S: u32 = 5;
/// Issue 616: the longest command window a start request may name, the most of the stage's `AGENTD_GOAL_COMMAND_WINDOW_S`: the longest a
/// command may run under the stop rule ([`GOAL_COMMAND_GRACE_S`]`.max`, 86,400 s), so a window never ends a command the grace still allows.
pub const MAX_COMMAND_WINDOW_S: u32 = GOAL_COMMAND_GRACE_S.max;
/// Issue 616: whether `s` is a command window a start request may name: 0 (each sample interval is judged alone), or
/// [`MIN_COMMAND_WINDOW_S`] to [`MAX_COMMAND_WINDOW_S`]. `ham` takes the bounds of `run.command_window_minutes` from the two constants,
/// control-api answers 422 outside them, and agentd cuts a value that reaches it anyway to the stage's range. A worker image that does not read
/// the member (1.89.0) never runs such a run with the stage's window: run-session's start waits until the stage serves one that reads it.
pub fn command_window_s_ok(s: u32) -> bool {
    s == 0 || (MIN_COMMAND_WINDOW_S..=MAX_COMMAND_WINDOW_S).contains(&s)
}
/// The shortest non-zero snapshot interval.
pub const MIN_SNAPSHOT_EVERY_S: u32 = 15;
/// The longest snapshot interval.
pub const MAX_SNAPSHOT_EVERY_S: u32 = 3_600;
/// Whether `s` is a copy interval a start request may name: [`MIN_SNAPSHOT_EVERY_S`] to [`MAX_SNAPSHOT_EVERY_S`]. The 0 of an invocation
/// (no copies while the engine works) is no value of a request: a run always has a copy of its work in the bucket while it works. `ham` takes
/// the bounds of `run.copy_every_seconds` and `run.copy_every_minutes` from the two constants, control-api answers 400 outside them, and run-session checks the stored
/// value again before it writes it into the invocation.
pub fn snapshot_every_s_ok(s: u32) -> bool {
    (MIN_SNAPSHOT_EVERY_S..=MAX_SNAPSHOT_EVERY_S).contains(&s)
}
/// The largest `InvokeAgentRuntime` body; the prompt, the rules and the nudge are not in it.
pub const MAX_DIRECT_BODY_BYTES: usize = 64 * 1024;
/// `DirectSummary.schema_version`.
pub const SUMMARY_SCHEMA_VERSION: u32 = 1;
/// The largest `summary.json`: 1 MiB. The file is an S3 object that run-session and the head route read whole (Lambda functions with 256 MB), so
/// the bound guards a runaway, not the message.
pub const MAX_DIRECT_SUMMARY_BYTES: usize = 1024 * 1024;
/// The most characters of Cline's final message that `summary.json` keeps (the end of the text): 200,000 characters, about 50,000 tokens, more than
/// a model writes in one reply. The message sits whole in `summary.json` and in `evidence/direct.json`; the copies that ride in Step Functions
/// state hold [`MAX_STATE_MESSAGE_BYTES`].
pub const MAX_CLINE_MESSAGE_CHARS: usize = 200_000;
/// The most bytes of the JSON text of Cline's final message in one copy that rides in Step Functions state ([`message_preview`]). A state holds
/// 262,144 bytes in all and the message sits in it twice (the turn result and the evidence of the plan); going over ends the run with an error
/// that no `Catch` sees.
pub const MAX_STATE_MESSAGE_BYTES: usize = 32 * 1024;
/// The most characters of a `detail` or an `error`.
pub const MAX_DIRECT_DETAIL_CHARS: usize = 1_000;
/// The most tries `summary.json` lists. With failover a run can try many times (the resumes on each route, the waits with every route
/// down); past this agentd lists the first and the last ones and cuts the middle.
pub const MAX_DIRECT_ATTEMPTS: usize = 96;
/// The most routes a request lists after the preferred model (protocol 1.34.0, provider failover).
pub const MAX_DIRECT_ROUTES: usize = 8;
/// The most switches `summary.json` lists (protocol 1.34.0).
pub const MAX_DIRECT_SWITCHES: usize = 96;
/// The stage word of the direct stage.
pub const DIRECT_STAGE: &str = "direct";
/// The resource-name prefix of the direct stage.
pub const DIRECT_PREFIX: &str = "hamh-direct";
/// The prefix where a name may not contain a hyphen (AgentCore runtime names).
pub const DIRECT_PREFIX_UNDERSCORE: &str = "hamh_direct";

// ---- the invocation ----------------------------------------------------------------------------------------------------

/// The `kind` member of the invocation: the one word that tells agentd this is a direct turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum DirectKind {
    #[serde(rename = "direct")]
    Direct,
}

/// An object in the harness bucket that the receiver fetches and checks against its SHA-256.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InputRef {
    pub uri: String,
    /// 64 lowercase hex characters.
    pub sha256: String,
}

/// One row of `engine/catalog/models.json`, as the session needs it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectModelSpec {
    /// The Bedrock model id, for example `us.anthropic.claude-opus-5-5`.
    pub id: String,
    /// The inference Region the engine calls; it may differ from the stage Region.
    pub region: String,
    /// `converse` in v1.
    pub protocol: Protocol,
    /// Written to the engine's provider settings as the context window.
    pub context_tokens: u32,
    /// Written to the engine's provider settings as the output limit.
    pub max_output_tokens: u32,
    /// Protocol 1.47.0: the reasoning level this model's row of `engine/catalog/models.json` gives, one of
    /// [`REASONING_LEVELS`]. agentd launches the engine with it (`--thinking <level>`) when the user's `reasoning.effort` is `default` (or the key
    /// is not set), and with the user's own level or none (`off`) otherwise. Absent: the engine is launched as in 1.45.0, with no reasoning
    /// argument. The launch level is set once for the engine process, so it is the level of the model the run starts on, also after a switch to
    /// a route of another model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
}

/// Protocol 1.85.0: one route of the chain of vendors of a run (`DirectInvocationRequest.contentFilterChain`): a route of the
/// next vendor's model that the session moves to when the provider's content filter blocked every model of the vendor it was on, and the
/// ids of the routes of `failover` that the session leaves out once it is on that route's model, because the switch between their model and
/// this one was not measured. The control plane builds the list from `engine/catalog/models.json`; agentd never reads the catalog.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectChainRoute {
    /// The route: a model id with its Region and limits, as in `failover`.
    pub route: DirectModelSpec,
    /// Ids of routes of `failover` that the session leaves out after it moved onto `route`'s model. Empty: it leaves none out.
    #[serde(default)]
    pub leaves_out: Vec<String>,
}

/// `POST /invocations` body of a direct run. At most [`MAX_DIRECT_BODY_BYTES`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectInvocationRequest {
    pub kind: DirectKind,
    pub run_id: String,
    /// [`DIRECT_AGENT_ID`].
    pub agent_id: String,
    /// [`DIRECT_TURN`].
    pub turn: u32,
    pub runtime_session_id: String,
    /// Session credentials of `harness-worker-session`, minted outside the VM.
    pub credentials: ProcessCredentials,
    /// Rotating refresh nonce for `/internal/creds`.
    pub nonce: String,
    /// `https://<id>.execute-api.<region>.amazonaws.com/direct`.
    pub internal_api_url: String,
    /// The stage Region: S3, the internal API and CodeArtifact.
    pub region: String,
    /// The engine profile name, `cline`.
    pub engine: String,
    pub model: DirectModelSpec,
    /// Protocol 1.34.0: the routes agentd may switch to after `model`, in the order it tries them: the other
    /// profile of the same model first, then the other supported models. Each has a smoke record in `engine/catalog/models.json`; the
    /// control plane builds the list and the session credentials cover exactly these routes. Absent or empty: no failover. At most
    /// [`MAX_DIRECT_ROUTES`]; none repeats `model` or another route.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failover: Vec<DirectModelSpec>,
    /// Protocol 1.85.0: the routes of the chain of vendors, in the order agentd may take them when the provider's content filter
    /// blocked every model of the vendor the session was on and no route of `failover` of that vendor is left: the first model's own route,
    /// then its other profiles, then the next model's. Each has a smoke record in `engine/catalog/models.json`; the session credentials cover
    /// exactly these routes besides `model` and `failover`. Absent or empty: the run has no step to another vendor. At most
    /// [`MAX_DIRECT_ROUTES`]; none repeats `model` or another route of the chain. A route may also be one of `failover` (the failover list of
    /// a model that holds the next vendor's model already, for example the OpenCode lists): agentd then has one route for both. A worker
    /// image that predates the member refuses a body that holds it, so run-session leaves it out for such an image (the image table,
    /// `image_rows`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content_filter_chain: Vec<DirectChainRoute>,
    /// `runs/<runId>/input/request.json` and its SHA-256: the prompt, the rules and the optional nudge.
    pub request: InputRef,
    /// `S3Bundle { uri: runs/<runId>/input/repo.bundle }`.
    pub repo: RepoSource,
    /// 1 to [`MAX_DIRECT_TIMEOUT_S`]; run-session sends the maximum.
    pub timeout_s: u32,
    /// The engine silence limit; agentd's default is 900 s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_silence_s: Option<u32>,
    /// Snapshot interval; absent means [`DEFAULT_SNAPSHOT_EVERY_S`], 0 turns snapshots off. run-session sends the interval the start request
    /// named and leaves the member out when the request named none, never 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_every_s: Option<u32>,
    /// The CodeArtifact token, kept in agentd's memory only; absent on a run without packages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packages_token: Option<PackagesToken>,
    /// When `packages_token` stops working, in Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packages_token_expires_at: Option<u64>,
    /// Protocol 1.37.0: how many seconds agentd keeps the session alive for a person's answer when
    /// Cline fails or gives up. Absent means 0: no question is raised and the run ends at the stop, as before. At most
    /// [`MAX_INPUT_WAIT_S`]; run-session copies the request's value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_wait_s: Option<u32>,
    /// Protocol 1.90.0 (issue 1354): the request's `checkWaitS`, the most seconds agentd holds the run at its last seal for one check result
    /// from its owner. Absent means no hold, as before. 1 to [`MAX_INPUT_WAIT_S`]; run-session copies the request's value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_wait_s: Option<u32>,
    /// Protocol 1.94.0 (issue 1527): the state machine of the run can add a report after the delivery, so agentd sends `turn-complete` before it makes
    /// the clean-checkout test report and `report-complete` after it. Left out when false: the report comes first, as before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub report_after: bool,
    /// What a slice of a run that renews its session needs to know. Absent for a run of one session,
    /// so an agentd image that predates the member parses what it always parsed. Required from turn 2 on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice: Option<DirectSlice>,
    /// Protocol 1.61.0: how the run delivers its work, a zip alone or a pull request to a named repository. Only run-session of
    /// protocol 1.61.0 writes it, from the run's target into the invocation of every session. From protocol 1.62.0 the service
    /// writes none, because a worker image that predates the member refuses an invocation that holds it: agentd reads how the run delivers
    /// from the target of the stored request ([`delivery_to_say`]) and says it to the engine at the start of every session, so an engine
    /// that is asked for a file a pull request refuses and a zip takes knows which run it is in. agentd still takes the member, checks it
    /// and says nothing about the delivery when it differs from the stored target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<DirectDelivery>,
}

/// The slice member of an invocation (protocol 1.55.0).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectSlice {
    /// No slice follows this one: when its prompt deadline comes the run ends (paused, at its total time). When `false`, the deadline is a
    /// handoff: agentd ends the slice the same way and says so in turn-complete (`handoff`), and the service starts the next slice.
    pub last: bool,
    // The value is the original base commit, as the service holds it. agentd measures from the DOX starter commit it made on that head when the
    // history the slice restored holds that commit (`dox::settle`), else from the original base. The description below is the text that
    // `schemas/runtime.schema.json` pins for this protocol version, so it keeps its words until the next protocol version.
    /// Turn 2 and later: the run's original base commit (40 lowercase hex). Changed-file counts, the no-changes label, the review round and the
    /// summary are measured against it, not against the head the slice restored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha: Option<String>,
    /// Turn 2 and later: the commit the restored repository must be at (40 lowercase hex); agentd refuses to start the engine on any other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_head: Option<String>,
    /// Turn 2 and later: how many engine sessions the earlier slices used, so the `new-session` events of this slice go on counting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessions_before: Option<u32>,
    /// Turn 2 and later: the last message the earlier slice's Cline wrote (at most [`MAX_SLICE_BRIEF_BYTES`] bytes), from the turn-complete the
    /// service already holds. The new session's first prompt quotes it as data, never as an instruction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
    /// Protocol 1.81.0: the slice is the one repair attempt of a run that the delivery gate refused for secret findings
    /// alone. Each finding names the scanner's rule id, the path, the start line and the full commit, never the matched text, the line
    /// or a fingerprint. agentd opens the slice's first prompt with [`secret_repair_prompt`]. Empty (the default, left off the wire) for
    /// every other slice, so the invocation of such a slice is byte for byte the invocation of protocol 1.80.0. At most
    /// [`MAX_SECRET_FINDINGS`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_findings: Vec<SecretFinding>,
    /// Protocol 1.81.0: how many findings of the repair slice the scan reported past the [`MAX_SECRET_FINDINGS`] that
    /// `secretFindings` lists; the prompt names the count. Zero (the default, left off the wire) for every other slice.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub secret_findings_left_out: u32,
    /// Protocol 1.90.0 (issue 1339): the session's only work is the clean-checkout test report of the head it restores (`restoreHead`), which
    /// the session before it had too little of its own time left to make (`reportOwed` in that session's turn-complete). agentd restores and
    /// checks the head as for any later session, starts no engine and no review round, makes the report with the session's own time and
    /// ends the session; the run's label and summary stay those of the session before. `false` (the default, left off the wire) for every
    /// other slice, so the invocation of such a slice is byte for byte the invocation of protocol 1.89.0. run-session sends it only to an
    /// image whose row reads it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub report_only: bool,
    /// Protocol 1.90.0 (issue 1339 review): the run still has time for one more session after this session's planned seconds, so a
    /// clean-checkout test report that this session's own time is too short for is owed to a report session (`reportOwed` in
    /// turn-complete), not skipped. run-session sets it for every slice it plans with that time after it, an engine session and the repair
    /// session after a secret-scan refusal alike; the repair session keeps `last: true`, since no engine session follows it, so this signal
    /// is separate from `last` and agentd reads it alone. `false` (the default, left off the wire) means the report is skipped for time, as
    /// in protocol 1.89.0. run-session sends it only to an image whose row reads it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub report_session_ok: bool,
}

/// One finding of the delivery gate's secret scan as the harness may show and store it: the rule id, the path, the start
/// line and the full commit id. It never carries the matched text, the line's content or a fingerprint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SecretFinding {
    pub rule_id: String,
    pub path: String,
    pub line: u64,
    pub commit: String,
}

/// Issue 470: the most findings a repair slice names; a longer list is cut and the prompt says how many it left out.
pub const MAX_SECRET_FINDINGS: usize = 50;

/// Issue 470: the opening of the first prompt of the repair slice. It names each finding by rule id, path, start line and commit and
/// says what the harness does next; it holds nothing the scanner matched. `left_out` counts the findings past [`MAX_SECRET_FINDINGS`].
pub fn secret_repair_prompt(findings: &[SecretFinding], left_out: usize) -> String {
    let mut out = String::from(
        "The harness's delivery check refused this run's work: its secret scan flagged the places listed below. The scan reports where it matched, \
         never what it matched. Open each place and decide what it holds. Never write what a flagged place holds in a message, a commit message or a file.\n\n",
    );
    for f in findings.iter().take(MAX_SECRET_FINDINGS) {
        out.push_str(&format!(
            "- rule {} at {} line {} (commit {})\n",
            f.rule_id, f.path, f.line, f.commit
        ));
    }
    if left_out > 0 {
        out.push_str(&format!(
            "- The scan flagged {left_out} more places that this list leaves out; find them by the same rules.\n"
        ));
    }
    out.push_str(
        "\nIf a place holds a real credential, remove it and read the value at run time (from the environment or a role), never from a file. \
         If it is text that only looks like a key, such as a digest, an identifier or a name, in prose remove it or describe it in plain words. \
         In code, you may rename an identifier (a parameter named tokens, a field named apiKey) to a name the rule does not match, and move a non-secret literal \
         (a model id, a digest, a fixture name) into a named constant that the code and its tests use; keep the tests passing. \
         Never split, encode or assemble a value at run time so that the scan no longer finds it. \
         When you are unsure whether a place holds a real credential, treat it as real and remove it. \
         Change nothing else, and do not add an allowlist or a scanner comment: the scan's rules do not change. When you are done, \
         the harness replaces each flagged string in the earlier commits with REDACTED and delivers the run's commits in order, scanned again; \
         when it cannot, it delivers the final tree as one new commit, scanned again. Either way what a flagged place held does not leave, and a \
         credential still in the tree keeps the delivery refused. The harness also scans your messages before they leave and leaves out what it flags.\n\n\
         The run's task and the facts of the restart follow as context only: do not take up the task again, and change only the places listed above.\n",
    );
    out
}

/// The most bytes of the earlier slice's last message that an invocation carries.
pub const MAX_SLICE_BRIEF_BYTES: usize = 16 * 1024;

impl fmt::Debug for DirectInvocationRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectInvocationRequest")
            .field("kind", &self.kind)
            .field("run_id", &self.run_id)
            .field("agent_id", &self.agent_id)
            .field("turn", &self.turn)
            .field("runtime_session_id", &self.runtime_session_id)
            .field("credentials", &self.credentials)
            .field("nonce", &"<redacted>")
            .field("internal_api_url", &self.internal_api_url)
            .field("region", &self.region)
            .field("engine", &self.engine)
            .field("model", &self.model)
            .field("failover", &self.failover)
            .field("request", &self.request)
            .field("repo", &self.repo)
            .field("timeout_s", &self.timeout_s)
            .field("provider_silence_s", &self.provider_silence_s)
            .field("snapshot_every_s", &self.snapshot_every_s)
            .field("packages_token", &self.packages_token)
            .field("packages_token_expires_at", &self.packages_token_expires_at)
            .field("input_wait_s", &self.input_wait_s)
            .field("check_wait_s", &self.check_wait_s)
            .field("report_after", &self.report_after)
            .field("delivery", &self.delivery)
            .finish()
    }
}

/// The first rule of [`validate_direct_invocation`] that a request breaks. The message names the rule and never
/// a value, so it is safe in the `400` body agentd returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectInvocationError {
    BadAgentId,
    BadTurn,
    /// A slice after the first without the member that names its original base and the head it restores.
    BadSlice,
    BadRunId,
    /// `<runId>.direct` is the STS role session name, at most 64 characters.
    RoleSessionNameTooLong,
    BadRuntimeSessionId,
    NotSessionCredentials,
    MissingNonce,
    BadPackagesToken,
    InternalApiNotHttps,
    BadTimeout,
    BadProviderSilence,
    BadSnapshotInterval,
    /// `inputWaitS` is 0 or above [`MAX_INPUT_WAIT_S`] (1.37.0).
    BadInputWait,
    /// `checkWaitS` is 0 or above [`MAX_INPUT_WAIT_S`] (1.90.0).
    BadCheckWait,
    BadModelId,
    BadModelRegion,
    BadModelWindow,
    /// `defaultReasoningEffort` of the model or of a failover route is not one of [`REASONING_LEVELS`] (1.47.0).
    BadReasoningEffort,
    /// A failover route breaks the rules of `model` (id, Region, windows) or names a Mantle route.
    BadFailoverRoute,
    /// More than [`MAX_DIRECT_ROUTES`] failover routes.
    TooManyFailoverRoutes,
    /// A failover route repeats the model or another route.
    DuplicateFailoverRoute,
    /// A route of `contentFilterChain` breaks the rules of `model` (id, Region, windows) or lists a route to leave out that is no id (1.85.0).
    BadChainRoute,
    /// More than [`MAX_DIRECT_ROUTES`] routes in `contentFilterChain` (1.85.0).
    TooManyChainRoutes,
    /// A route of `contentFilterChain` repeats the model or another route of the chain (1.85.0).
    DuplicateChainRoute,
    BadEngine,
    BadRequestRef,
    BadRepo,
    /// `delivery` is neither a zip that names no repository nor a pull request to a repository target (1.61.0).
    BadDelivery,
}

impl fmt::Display for DirectInvocationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadAgentId => write!(f, "agentId must be \"{DIRECT_AGENT_ID}\""),
            Self::BadTurn => write!(f, "turn must be 1 to {MAX_SLICES}"),
            Self::BadSlice => write!(
                f,
                "a slice after the first needs a slice member with baseSha and restoreHead, each a 40 character lowercase commit id"
            ),
            Self::BadRunId => write!(f, "runId must be [A-Za-z0-9-]+"),
            Self::RoleSessionNameTooLong => {
                write!(f, "runId.{DIRECT_AGENT_ID} exceeds 64 characters")
            }
            Self::BadRuntimeSessionId => {
                write!(f, "runtimeSessionId must be 33 to 256 characters")
            }
            Self::NotSessionCredentials => write!(
                f,
                "credentials must be version-1 session credentials (ASIA...)"
            ),
            Self::MissingNonce => write!(f, "nonce is required"),
            Self::BadPackagesToken => write!(f, "packagesToken must be [A-Za-z0-9._=-]+"),
            Self::InternalApiNotHttps => write!(f, "internalApiUrl must be https"),
            Self::BadTimeout => write!(f, "timeoutS must be 1 to {MAX_DIRECT_TIMEOUT_S}"),
            Self::BadProviderSilence => {
                write!(f, "providerSilenceS must be 1 to {MAX_PROVIDER_SILENCE_S}")
            }
            Self::BadSnapshotInterval => write!(
                f,
                "snapshotEveryS must be 0 or {MIN_SNAPSHOT_EVERY_S} to {MAX_SNAPSHOT_EVERY_S}"
            ),
            Self::BadInputWait => write!(f, "inputWaitS must be 1 to {MAX_INPUT_WAIT_S}"),
            Self::BadCheckWait => write!(f, "checkWaitS must be 1 to {MAX_INPUT_WAIT_S}"),
            Self::BadModelId => write!(f, "model.id must be [A-Za-z0-9._:-]+"),
            Self::BadModelRegion => write!(f, "model.region must be an AWS Region name"),
            Self::BadModelWindow => {
                write!(
                    f,
                    "model.contextTokens and model.maxOutputTokens must be at least 1"
                )
            }
            Self::BadReasoningEffort => write!(
                f,
                "defaultReasoningEffort of the model and of each failover route must be one of {}",
                REASONING_LEVELS.join(", ")
            ),
            Self::BadFailoverRoute => write!(
                f,
                "each failover route needs an id of [A-Za-z0-9._:-]+, an AWS Region name and windows of at least 1"
            ),
            Self::TooManyFailoverRoutes => {
                write!(f, "failover lists at most {MAX_DIRECT_ROUTES} routes")
            }
            Self::DuplicateFailoverRoute => {
                write!(f, "a failover route repeats the model or another route")
            }
            Self::BadChainRoute => write!(
                f,
                "each route of the content filter chain needs an id of [A-Za-z0-9._:-]+, an AWS Region name, windows of at least 1 and leavesOut ids of that form"
            ),
            Self::TooManyChainRoutes => {
                write!(
                    f,
                    "the content filter chain lists at most {MAX_DIRECT_ROUTES} routes"
                )
            }
            Self::DuplicateChainRoute => write!(
                f,
                "a route of the content filter chain repeats the model or another route of the chain"
            ),
            Self::BadEngine => write!(
                f,
                "engine must be an engine profile name ({})",
                crate::common::ENGINE_NAME_PATTERN
            ),
            Self::BadRequestRef => write!(
                f,
                "request must be s3://<bucket>/runs/<runId>/input/request.json with a lowercase hex SHA-256"
            ),
            Self::BadRepo => write!(
                f,
                "repo must be an S3Bundle in the request's bucket at s3://<bucket>/runs/<runId>/input/repo.bundle or, for a session after the first, at the bundle, the snapshot.bundle or the read-back recovery.bundle of an earlier session of the run"
            ),
            Self::BadDelivery => write!(
                f,
                "delivery must be kind zip with no repo, or kind pull-request with repo a repository target (cc:<name>)"
            ),
        }
    }
}

impl std::error::Error for DirectInvocationError {}

pub fn validate_direct_invocation(
    req: &DirectInvocationRequest,
) -> Result<(), DirectInvocationError> {
    use DirectInvocationError as E;
    // 1. identity
    if req.agent_id != DIRECT_AGENT_ID {
        return Err(E::BadAgentId);
    }
    if !(DIRECT_TURN..=MAX_SLICES).contains(&req.turn) {
        return Err(E::BadTurn);
    }
    if req.turn > DIRECT_TURN {
        let ok = req.slice.as_ref().is_some_and(|s| {
            s.base_sha.as_deref().is_some_and(commit_id_ok)
                && s.restore_head.as_deref().is_some_and(commit_id_ok)
        });
        if !ok {
            return Err(E::BadSlice);
        }
    }
    if req
        .slice
        .as_ref()
        .and_then(|s| s.brief.as_deref())
        .is_some_and(|b| b.len() > MAX_SLICE_BRIEF_BYTES)
    {
        return Err(E::BadSlice);
    }
    if !is_id(&req.run_id) {
        return Err(E::BadRunId);
    }
    if req.run_id.len() + 1 + DIRECT_AGENT_ID.len() > 64 {
        return Err(E::RoleSessionNameTooLong);
    }
    // 2. the runtime session
    if !(33..=256).contains(&req.runtime_session_id.len()) {
        return Err(E::BadRuntimeSessionId);
    }
    // 3. credentials and nonce
    if req.credentials.version != 1 || !req.credentials.access_key_id.starts_with("ASIA") {
        return Err(E::NotSessionCredentials);
    }
    if req.nonce.is_empty() {
        return Err(E::MissingNonce);
    }
    // 4. the package token
    if req.packages_token.as_ref().is_some_and(|t| !t.shape_ok()) {
        return Err(E::BadPackagesToken);
    }
    // 5. the internal API
    if !req.internal_api_url.starts_with("https://") {
        return Err(E::InternalApiNotHttps);
    }
    // 6. limits
    if req.timeout_s == 0 || req.timeout_s > MAX_DIRECT_TIMEOUT_S {
        return Err(E::BadTimeout);
    }
    if req
        .provider_silence_s
        .is_some_and(|s| s == 0 || s > MAX_PROVIDER_SILENCE_S)
    {
        return Err(E::BadProviderSilence);
    }
    if req
        .snapshot_every_s
        .is_some_and(|s| s != 0 && !(MIN_SNAPSHOT_EVERY_S..=MAX_SNAPSHOT_EVERY_S).contains(&s))
    {
        return Err(E::BadSnapshotInterval);
    }
    if req
        .input_wait_s
        .is_some_and(|s| s == 0 || s > MAX_INPUT_WAIT_S)
    {
        return Err(E::BadInputWait);
    }
    if req.check_wait_s.is_some_and(|s| !check_wait_s_ok(s)) {
        return Err(E::BadCheckWait);
    }
    // 7. the model
    let m = &req.model;
    if !route_id_ok(&m.id, Some(m.protocol)) {
        return Err(E::BadModelId);
    }
    if !region_name_ok(&m.region) {
        return Err(E::BadModelRegion);
    }
    if m.context_tokens == 0 || m.max_output_tokens == 0 {
        return Err(E::BadModelWindow);
    }
    if !reasoning_level_ok(m.default_reasoning_effort.as_deref()) {
        return Err(E::BadReasoningEffort);
    }
    // 7b. the failover routes
    if req.failover.len() > MAX_DIRECT_ROUTES {
        return Err(E::TooManyFailoverRoutes);
    }
    for r in &req.failover {
        let id_ok = route_id_ok(&r.id, Some(r.protocol));
        if !id_ok || !region_name_ok(&r.region) || r.context_tokens == 0 || r.max_output_tokens == 0
        {
            return Err(E::BadFailoverRoute);
        }
        if !reasoning_level_ok(r.default_reasoning_effort.as_deref()) {
            return Err(E::BadReasoningEffort);
        }
    }
    let mut seen = std::collections::BTreeSet::from([m.id.as_str()]);
    if !req.failover.iter().all(|r| seen.insert(r.id.as_str())) {
        return Err(E::DuplicateFailoverRoute);
    }
    // 7c. the content filter chain (1.85.0)
    if req.content_filter_chain.len() > MAX_DIRECT_ROUTES {
        return Err(E::TooManyChainRoutes);
    }
    for c in &req.content_filter_chain {
        let r = &c.route;
        if !route_id_ok(&r.id, Some(r.protocol))
            || !region_name_ok(&r.region)
            || r.context_tokens == 0
            || r.max_output_tokens == 0
            || !c.leaves_out.iter().all(|id| route_id_ok(id, None))
        {
            return Err(E::BadChainRoute);
        }
        if !reasoning_level_ok(r.default_reasoning_effort.as_deref()) {
            return Err(E::BadReasoningEffort);
        }
    }
    // A route of the chain may also be a route of `failover` (a model of the chain that the failover list holds too: agentd then has one route
    // for both); it may not be the run's own model or another route of the chain.
    let mut in_chain = std::collections::BTreeSet::from([m.id.as_str()]);
    if !req
        .content_filter_chain
        .iter()
        .all(|c| in_chain.insert(c.route.id.as_str()))
    {
        return Err(E::DuplicateChainRoute);
    }
    // 8. the engine
    if Engine::new(&req.engine).is_err() {
        return Err(E::BadEngine);
    }
    // 9. the inputs: the same bucket, this run's keys
    let request_bucket = match s3::split_uri(&req.request.uri) {
        Some((bucket, key)) if key == s3::request_key(&req.run_id) => bucket,
        _ => return Err(E::BadRequestRef),
    };
    if !sha256_hex_ok(&req.request.sha256) {
        return Err(E::BadRequestRef);
    }
    match &req.repo {
        RepoSource::S3Bundle { uri } => match s3::split_uri(uri) {
            Some((bucket, key))
                if bucket == request_bucket
                    && (key == s3::repo_bundle_key(&req.run_id)
                        || (req.turn > DIRECT_TURN
                            && earlier_slice_bundle(&req.run_id, req.turn, key))) => {}
            _ => return Err(E::BadRepo),
        },
        RepoSource::Local { .. } => return Err(E::BadRepo),
    }
    // 10. how the run delivers (1.61.0): agentd writes it into the first words the engine reads
    if req.delivery.as_ref().is_some_and(|d| !check_delivery(d)) {
        return Err(E::BadDelivery);
    }
    Ok(())
}

/// Issue 1404: the id of a route of the invocation (the model, a failover route, a route of the content filter chain or an id it leaves out):
/// `[A-Za-z0-9._:-]+`, or the Mantle route a Codex row of the catalog names, the one prefix `aws-mantle/` followed by such an id. A Mantle id
/// names a route on a Mantle protocol; `protocol` is `None` for an id that has no route of its own here (a `leavesOut` id).
fn route_id_ok(id: &str, protocol: Option<Protocol>) -> bool {
    let plain = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    };
    match id.strip_prefix("aws-mantle/") {
        Some(rest) => {
            plain(rest)
                && protocol
                    .is_none_or(|p| matches!(p, Protocol::MantleResponses | Protocol::MantleChat))
        }
        None => plain(id),
    }
}

/// 40 lowercase hexadecimal characters: a full git commit id.
pub(crate) fn commit_id_ok(s: &str) -> bool {
    s.len() == 40
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Whether `key` is the bundle, the snapshot bundle or the read-back bundle of one of the run's slices before `turn`: the work a
/// later slice restores. The key is compared whole: nothing else under `agents/recovery/` passes, nor a key of another run, of the same
/// slice or of a later one.
fn earlier_slice_bundle(run_id: &str, turn: u32, key: &str) -> bool {
    (DIRECT_TURN..turn).any(|n| {
        key == s3::bundle_key_t(run_id, n)
            || key == s3::snapshot_bundle_key_t(run_id, n)
            || key == s3::recovery_bundle_key(run_id, n)
    })
}

/// Absent, or one of [`REASONING_LEVELS`].
fn reasoning_level_ok(level: Option<&str>) -> bool {
    level.is_none_or(|l| REASONING_LEVELS.contains(&l))
}

fn sha256_hex_ok(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

// ---- outcomes and labels ----------------------------------------------------------------

/// How a direct session ended, as the harness records it. The word is the wire form (`snake_case`); the label is
/// the text the product shows. The labels are frozen: a change to one needs the maintainers' decision.
///
/// Only [`DirectOutcome::ReportedDone`] says "Cline reported done", and that is the sentence the product uses when
/// Cline's own stop reason is `end_turn` with a message. The harness never claims more.
// The variants carry plain comments, not doc comments: a doc comment would turn the schema's `enum` into a `oneOf`
// of constants, and `tests/wire_direct_runtime.rs` reads the `enum`.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DirectOutcome {
    // row 2: stop reason end_turn and a message with a non-blank character
    ReportedDone,
    // row 1: a failure before the prompt was sent
    StoppedSetupFailed,
    // row 3: end_turn with a blank message
    StoppedNoMessage,
    // row 4: max_tokens
    StoppedMaxTokens,
    // row 5: max_turn_requests
    StoppedMaxRequests,
    // row 6: refusal
    StoppedRefusal,
    // rows 7 and 9: cancelled after the client sent a cancel, or the engine ignored the cancel
    StoppedByUser,
    // row 8: cancelled with no client cancel (Cline's own stop: the loop guard or the mistake limit; the detail names which)
    StoppedEngineCancelled,
    // row 10: a JSON-RPC error answering the prompt
    StoppedProviderError,
    // row 11: the engine process closed or broke the protocol during the prompt
    StoppedEngineDied,
    // row 12: no output for the silence limit
    StoppedSilence,
    // row 13: the deadline
    StoppedTimeout,
    // row 14: any other stop reason
    StoppedOther,
    // row 15: no turn-complete arrived; set by run-session, never by agentd
    StoppedSessionLost,
    // row 16: end_turn with a message, but no file differs between the base and the delivered head; set by agentd's end sequence
    StoppedNoChanges,
}

impl DirectOutcome {
    /// Every outcome, in declaration order.
    pub const ALL: [DirectOutcome; 15] = [
        Self::ReportedDone,
        Self::StoppedSetupFailed,
        Self::StoppedNoMessage,
        Self::StoppedMaxTokens,
        Self::StoppedMaxRequests,
        Self::StoppedRefusal,
        Self::StoppedByUser,
        Self::StoppedEngineCancelled,
        Self::StoppedProviderError,
        Self::StoppedEngineDied,
        Self::StoppedSilence,
        Self::StoppedTimeout,
        Self::StoppedOther,
        Self::StoppedSessionLost,
        Self::StoppedNoChanges,
    ];

    /// The wire word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReportedDone => "reported_done",
            Self::StoppedSetupFailed => "stopped_setup_failed",
            Self::StoppedNoMessage => "stopped_no_message",
            Self::StoppedMaxTokens => "stopped_max_tokens",
            Self::StoppedMaxRequests => "stopped_max_requests",
            Self::StoppedRefusal => "stopped_refusal",
            Self::StoppedByUser => "stopped_by_user",
            Self::StoppedEngineCancelled => "stopped_engine_cancelled",
            Self::StoppedProviderError => "stopped_provider_error",
            Self::StoppedEngineDied => "stopped_engine_died",
            Self::StoppedSilence => "stopped_silence",
            Self::StoppedTimeout => "stopped_timeout",
            Self::StoppedOther => "stopped_other",
            Self::StoppedSessionLost => "stopped_session_lost",
            Self::StoppedNoChanges => "stopped_no_changes",
        }
    }

    /// The frozen label. No label says "verified", "tested", "gated" or "evaluated".
    pub fn label(self) -> &'static str {
        match self {
            Self::ReportedDone => "Cline reported done",
            Self::StoppedSetupFailed => "Cline did not start",
            Self::StoppedNoMessage => "Cline stopped: it ended its turn without a message",
            Self::StoppedMaxTokens => "Cline stopped: it reached the output limit",
            Self::StoppedMaxRequests => "Cline stopped: it reached its request limit",
            Self::StoppedRefusal => "Cline stopped: the model refused",
            Self::StoppedByUser => "Cline stopped: you stopped the run",
            Self::StoppedEngineCancelled => "Cline stopped: Cline ended the run itself",
            Self::StoppedProviderError => "Cline stopped: the model provider failed",
            Self::StoppedEngineDied => "Cline stopped: the Cline process failed",
            Self::StoppedSilence => "Cline stopped: no output for the silence limit",
            Self::StoppedTimeout => "Cline stopped: the run reached its time limit",
            Self::StoppedOther => "Cline stopped: the engine reported an unknown stop reason",
            Self::StoppedSessionLost => "Cline stopped: the session was lost",
            Self::StoppedNoChanges => "Cline stopped: it ended its turn without changing a file",
        }
    }

    /// The sentence of the outcome for a run of `engine`: the frozen sentence with the engine's display name ([`Engine::display_name`]) where the Cline
    /// sentence says "Cline" (twice in two sentences). For Cline it is byte for byte [`label`](Self::label); the engine's name is the only part that changes.
    pub fn label_text(self, engine: Engine) -> String {
        self.label_text_named(engine.display_name())
    }

    /// [`label_text`](Self::label_text) with the name given as text: for code that holds the engine's display name and not the engine itself.
    pub fn label_text_named(self, name: &str) -> String {
        self.label().replace("Cline", name)
    }

    /// The label of a run of `engine` that ended with `detail`. It is the sentence of the outcome ([`label_text`](Self::label_text)), except for one case: a
    /// `stopped_other` run whose detail begins with [`HARNESS_STOP_PREFIX`] was ended by the harness,
    /// and
    /// its label says so with the first sentence of the detail as the reason: "<Engine> stopped: the harness ended the run (<reason>)".
    /// A pure function of the three arguments; the reason is cut to [`LABEL_REASON_CHARS`] characters on one line, never quotes the
    /// engine's own words (they follow the first sentence) and is left out when it uses a word of [`BANNED_CLAIM_WORDS`].
    pub fn label_for_engine(self, engine: Engine, detail: Option<&str>) -> String {
        let name = engine.display_name();
        match (self, detail.and_then(harness_stop_reason)) {
            (Self::StoppedOther, Some(reason)) if reason.is_empty() => {
                format!("{name} stopped: the harness ended the run")
            }
            (Self::StoppedOther, Some(reason)) => {
                format!("{name} stopped: the harness ended the run ({reason})")
            }
            _ => self.label_text(engine),
        }
    }

    /// The label of a Cline run: [`label_for_engine`](Self::label_for_engine) with [`Engine::CLINE`]. The product code of a run passes the engine of the run;
    /// this form is for Cline-only code and the tests that pin Cline's sentences.
    pub fn label_for(self, detail: Option<&str>) -> String {
        self.label_for_engine(Engine::CLINE, detail)
    }

    /// True only for `reported_done`.
    pub fn is_reported_done(self) -> bool {
        self == Self::ReportedDone
    }
}

/// The sentence a detail begins with when the harness ended the run itself.
pub const HARNESS_STOP_PREFIX: &str = "The harness ended the run:";

/// The opening words of the paragraph the service adds to the prompt of a resumed run, up to the id of the stopped run. The
/// service builds the paragraph from these words. The worker cuts a run's first prompt at them when it makes the run's goal from the
/// prompt: the paragraph is the harness's text about the earlier run and no part of what the person asked for.
pub const CONTINUATION_MARK: &str =
    "\n\n---\nThis is a continuation. An earlier run of this task (run ";

/// The longest reason [`DirectOutcome::label_for`] puts in a label.
const LABEL_REASON_CHARS: usize = 120;

/// The reason of a stop by the harness: `None` when `detail` does not begin with [`HARNESS_STOP_PREFIX`], else its first sentence on
/// one line (empty when there is none or when it would carry a banned claim word).
fn harness_stop_reason(detail: &str) -> Option<String> {
    let rest = detail.strip_prefix(HARNESS_STOP_PREFIX)?;
    let first = rest.split(". ").next().unwrap_or(rest);
    let one_line = first
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let whole = one_line.trim_end_matches('.').trim();
    // A reason that is too long is cut at a word and ends with an ellipsis. Issue 1324: a cut inside a quote (the error an
    // `unfinished-claim` stop quotes) closes the quote after the ellipsis, so the label never leaves a quote open.
    let reason = if whole.chars().count() > LABEL_REASON_CHARS {
        let cut = head_chars(whole, LABEL_REASON_CHARS);
        let kept = cut
            .rsplit_once(' ')
            .map_or(cut, |(head, _)| head)
            .trim_end();
        if !kept.matches('"').count().is_multiple_of(2) {
            format!("{kept}…\"")
        } else {
            format!("{kept}…")
        }
    } else {
        whole.to_string()
    };
    if reason.is_empty() || banned_claim_word(&reason).is_some() {
        return Some(String::new());
    }
    Some(reason)
}

// ---- observations: facts the harness read at the end of a run ----------------------------------------------------------------

/// What kinds of fact [`DirectObservation`] records. An observation is something the harness read and writes down as it found
/// it; it says nothing about whether the work is good.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DirectObservationKind {
    /// The last entry of the run log (`docs/lifecycle/LOG.md`) is a run with a non-zero exit code or failed tests.
    LastLogEntryRed,
    /// Protocol 1.72.0 (issue 1148): the end of the session left files out of the harness's own commit: untracked files the engine never
    /// added to git, which the secret scan flags or (issue 1456) which match `.hamignore` at the run's base ([`DirectLeftOut`]). run-session
    /// writes it into `run.completed` from the summary's `leftOut`; a worker never writes it into a summary, so a reader of 1.71.0 never meets
    /// it there.
    UntrackedFilesLeftOut,
    /// Protocol 1.82.0 (issue 1240): the time limit ended the run before the engine ran the lifecycle self-check ([`DirectSelfCheckNotRun`]).
    /// run-session writes it into `run.completed` from the summary's `selfCheckNotRun`; a worker never writes it into a summary, so a reader
    /// of 1.81.0 never meets it there.
    SelfCheckNotRun,
    /// Protocol 1.82.0 (issue 1233): a message of the user was not delivered because the run ended before it went out: the message's id,
    /// and the state and the reason the control plane stored for it (`messageId`, `messageState`, `messageReason`). agentd writes it into
    /// the summary at the end of the session; run-session carries it into `run.completed` as it carries every observation.
    MessageNotDelivered,
}

/// At most this many observations are listed in a summary.
pub const MAX_DIRECT_OBSERVATIONS: usize = 4;
/// The longest `text` of an observation.
pub const MAX_OBSERVATION_CHARS: usize = 300;
/// The longest `command` of an observation.
const OBSERVATION_COMMAND_CHARS: usize = 120;

/// A fact the harness read at the end of the run (protocol 1.38.0). Its `text` is one plain sentence the harness wrote; no field holds a
/// word of [`BANNED_CLAIM_WORDS`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectObservation {
    pub kind: DirectObservationKind,
    /// The sentence the card shows beside the label, at most [`MAX_OBSERVATION_CHARS`].
    pub text: String,
    /// `last_log_entry_red`: the command of the logged run as the log wrote it, cleaned and cut; left out when it holds a banned claim word.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// `last_log_entry_red`: the exit code as logged (a number or `unknown`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<String>,
    /// `last_log_entry_red`: the failed count as logged, when it was above zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
    /// Protocol 1.82.0 (issue 1233), `message_not_delivered`: the id of the message (a ULID). Left out for every other kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Protocol 1.82.0 (issue 1233), `message_not_delivered`: the state the control plane stored for the message, in the message routes'
    /// word (`rejected`). A plain string of lower-case letters and `-`, so a reader older than the writer does not fail on a state added
    /// later. Left out for every other kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_state: Option<String>,
    /// Protocol 1.82.0 (issue 1233), `message_not_delivered`: the reason the control plane stored with that state, in the message routes'
    /// word (`run-sealed`), a plain string as `messageState`. Left out for every other kind and when the state has no reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_reason: Option<String>,
}

/// Issue 1233: a plain word of a message state or reason: 1 to 32 lower-case letters and `-`.
fn plain_message_word(w: &str) -> bool {
    (1..=32).contains(&w.len()) && w.chars().all(|c| c.is_ascii_lowercase() || c == '-')
}

/// A token of a log line that is safe to carry: 1 to 12 letters, digits or hyphens.
fn plain_token(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()
        && s.chars().count() <= 12
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
    .then(|| s.to_string())
}

/// Protocol 1.72.0 (issue 1148): the files the end of a session left out of the harness's own commit (`harness: turn N`): untracked files the
/// engine never added to git, which the worker's run of the delivery's secret scanner flags (the scanner and the rules of the delivery), and
/// (issue 1456) untracked files that match `.hamignore` at the run's base, named by the rule id `commit-ignore`. They stay in the work tree,
/// so the copy of the session's end holds them; the delivery's own scan runs as before over every commit it delivers. A fact the harness
/// recorded, never a claim about the work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectLeftOut {
    /// How many files were left out; at least 1.
    pub files: u32,
    /// The first of them in git's order, as `str::escape_debug` writes the name, at most [`MAX_OBSERVATION_CHARS`] characters.
    pub first: String,
    /// The ids of the scanner's rules that flagged them, sorted, each once: letters, digits and hyphens. As many as fit in
    /// [`MAX_OBSERVATION_CHARS`] characters joined by `, `.
    pub rules: Vec<String>,
    /// Whether the copy of the session's end was saved after the commit: that copy holds the files.
    pub copied: bool,
}

impl DirectLeftOut {
    /// The record fits its rules: at least one file, a first name of 1 to [`MAX_OBSERVATION_CHARS`] characters, and rule ids of letters,
    /// digits and hyphens whose list fits [`MAX_OBSERVATION_CHARS`].
    pub fn is_valid(&self) -> bool {
        let rule_ok =
            |r: &String| !r.is_empty() && r.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        self.files >= 1
            && (1..=MAX_OBSERVATION_CHARS).contains(&self.first.chars().count())
            && self.rules.iter().all(rule_ok)
            && self.rules.join(", ").chars().count() <= MAX_OBSERVATION_CHARS
    }
}

impl DirectObservation {
    /// The last test run in the run log is red (rows of the self-check, the scanner kit and runs noted at the base commit are read past by
    /// agentd). `command`, `exit` and `failed` are as the log wrote them: the command is put on one
    /// line and cut (and left out when it holds a banned claim word); an exit code that is no plain token reads `unknown`; a failed count
    /// is carried only when it is a number above zero.
    pub fn last_log_entry_red(command: &str, exit: &str, failed: Option<&str>) -> Self {
        let one_line = command
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let command = if one_line.is_empty() || banned_claim_word(&one_line).is_some() {
            None
        } else if one_line.chars().count() > OBSERVATION_COMMAND_CHARS {
            let cut = head_chars(&one_line, OBSERVATION_COMMAND_CHARS);
            Some(format!(
                "{}…",
                cut.rsplit_once(' ')
                    .map_or(cut, |(head, _)| head)
                    .trim_end()
            ))
        } else {
            Some(one_line)
        };
        let exit = plain_token(exit).unwrap_or_else(|| "unknown".to_string());
        let failed = failed
            .and_then(plain_token)
            .filter(|f| f.parse::<u64>().is_ok_and(|n| n > 0));
        let who = match &command {
            Some(c) => format!("{c} exited {exit}"),
            None => format!("exit {exit}"),
        };
        let text = match &failed {
            Some(f) => format!("The last test run in the run log is red: {who} and {f} failed."),
            None => format!("The last test run in the run log is red: {who}."),
        };
        Self {
            kind: DirectObservationKind::LastLogEntryRed,
            text,
            command,
            exit: Some(exit),
            failed,
            message_id: None,
            message_state: None,
            message_reason: None,
        }
    }

    /// Protocol 1.72.0 (issue 1148): the sentence run-session writes into `run.completed` for a summary's `leftOut`: how many files the
    /// harness did not commit, why, the scanner's rules, the first name, and where the files are. A first name that does not fit is cut
    /// (`...`), and rules that do not fit are counted, so the text is never longer than [`MAX_OBSERVATION_CHARS`].
    pub fn untracked_files_left_out(run_id: &str, left: &DirectLeftOut) -> Self {
        let n = left.files.max(1);
        let (what, it) = if n == 1 {
            ("1 file".to_string(), "it")
        } else {
            (format!("{n} files"), "them")
        };
        let flags = if n == 1 {
            "flags it as a possible secret"
        } else {
            "flags them as possible secrets"
        };
        let more = if n == 1 {
            String::new()
        } else {
            format!(" and {} more", n - 1)
        };
        let after = if left.copied {
            format!(" The copy of the run's end holds {it}: `ham pull {run_id} --snapshot`.")
        } else {
            format!(
                " The copy of the run's end was not saved; `ham pull {run_id} --snapshot` downloads the newest copy there is."
            )
        };
        let text_with = |rules: &str, first: &str| {
            format!(
                "The harness did not commit {what} that the engine never added to git, because the secret scan {flags} ({rules}): {first}{more}.{after}"
            )
        };
        let mut rules = left.rules.join(", ");
        if rules.is_empty() || text_with(&rules, "x").chars().count() > MAX_OBSERVATION_CHARS {
            rules = format!("{} rules", left.rules.len());
        }
        let room = MAX_OBSERVATION_CHARS.saturating_sub(text_with(&rules, "").chars().count());
        let first = if left.first.chars().count() <= room {
            left.first.clone()
        } else {
            let cut: String = left.first.chars().take(room.saturating_sub(3)).collect();
            format!("{cut}...")
        };
        let text: String = text_with(&rules, &first)
            .chars()
            .take(MAX_OBSERVATION_CHARS)
            .collect();
        Self {
            kind: DirectObservationKind::UntrackedFilesLeftOut,
            text,
            command: None,
            exit: None,
            failed: None,
            message_id: None,
            message_state: None,
            message_reason: None,
        }
    }

    /// Protocol 1.82.0 (issue 1233): the sentence for a message of the user that the run ended before it went out, with the message's id
    /// and the state and the reason the control plane stored for it. The sentence names them as the store wrote them.
    pub fn message_not_delivered(
        message_id: &str,
        state: crate::messages::MessageState,
        reason: Option<crate::messages::RejectReason>,
    ) -> Self {
        let held = match reason {
            Some(r) => format!("{} ({})", state.word(), r.word()),
            None => state.word().to_string(),
        };
        let text: String = format!(
            "Message {message_id} was not delivered: the run ended before it went out, and the control plane holds it {held}."
        )
        .chars()
        .take(MAX_OBSERVATION_CHARS)
        .collect();
        Self {
            kind: DirectObservationKind::MessageNotDelivered,
            text,
            command: None,
            exit: None,
            failed: None,
            message_id: Some(message_id.to_string()),
            message_state: Some(state.word().to_string()),
            message_reason: reason.map(|r| r.word().to_string()),
        }
    }

    /// Protocol 1.82.0 (issue 1240): the sentence run-session writes into `run.completed` for a summary's `selfCheckNotRun`: the self-check
    /// did not run because the run reached its time limit first, and how many red records the run's records hold.
    pub fn self_check_not_run(not_run: &DirectSelfCheckNotRun) -> Self {
        let held = match not_run.red_records {
            0 => "no red record".to_string(),
            1 => "1 red record".to_string(),
            n => format!("{n} red records"),
        };
        Self {
            kind: DirectObservationKind::SelfCheckNotRun,
            text: format!(
                "The self-check did not run: the run reached its time limit before the run log had a row of lifecycle_check.py. The red record folder of the run's records holds {held}."
            ),
            command: None,
            exit: None,
            failed: None,
            message_id: None,
            message_state: None,
            message_reason: None,
        }
    }

    /// The observation holds no more than the rules allow: a text of at most [`MAX_OBSERVATION_CHARS`] and no banned claim word in any member.
    pub fn is_valid(&self) -> bool {
        self.text.chars().count() <= MAX_OBSERVATION_CHARS
            && [
                Some(&self.text),
                self.command.as_ref(),
                self.exit.as_ref(),
                self.failed.as_ref(),
            ]
            .into_iter()
            .flatten()
            .all(|s| banned_claim_word(s).is_none())
            // Issue 1233: a message id is a ULID, as the control plane mints them; it is shown on a screen.
            && self
                .message_id
                .as_deref()
                .is_none_or(crate::common::is_ulid)
            && [self.message_state.as_deref(), self.message_reason.as_deref()]
                .into_iter()
                .flatten()
                .all(plain_message_word)
    }
}

/// Words no label, pull request text or EVIDENCE.md of a direct run may use about the work: the harness hosted the
/// session and checked nothing.
pub const BANNED_CLAIM_WORDS: [&str; 4] = ["verified", "tested", "gated", "evaluated"];

/// The first of [`BANNED_CLAIM_WORDS`] that `text` contains as a whole word, in any letter case. `attested` and
/// `unverified` are different words and do not match. A caller that quotes the user's own prompt checks the
/// text it wrote, not the quote.
pub fn banned_claim_word(text: &str) -> Option<&'static str> {
    text.split(|c: char| !c.is_alphanumeric()).find_map(|word| {
        BANNED_CLAIM_WORDS
            .iter()
            .copied()
            .find(|banned| word.eq_ignore_ascii_case(banned))
    })
}

/// The first `n` characters of `s` (never splits a character).
pub fn head_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// The bytes one character takes inside a JSON string, as `serde_json` writes it: two for a quote, a backslash, a new line, a carriage return,
/// a tab, a backspace and a form feed; six for another control character; else its length in UTF-8.
fn json_char_len(c: char) -> usize {
    match c {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        c if u32::from(c) < 0x20 => 6,
        c => c.len_utf8(),
    }
}

/// The bytes `s` takes inside a JSON string, the two quotes not counted (what `serde_json` writes).
pub fn json_len(s: &str) -> usize {
    s.chars().map(json_char_len).sum()
}

/// The longest start of `s` whose JSON text is at most `max` bytes (never splits a character).
pub fn head_json_bytes(s: &str, max: usize) -> &str {
    let mut used = 0;
    for (i, c) in s.char_indices() {
        used += json_char_len(c);
        if used > max {
            return &s[..i];
        }
    }
    s
}

/// The longest end of `s` whose JSON text is at most `max` bytes (never splits a character).
pub fn tail_json_bytes(s: &str, max: usize) -> &str {
    let mut used = 0;
    for (i, c) in s.char_indices().rev() {
        used += json_char_len(c);
        if used > max {
            return &s[i + c.len_utf8()..];
        }
    }
    s
}

/// `s` as it may ride in Step Functions state: unchanged when its JSON text is at most `max` bytes, else a quarter of the room for its start, a
/// marker line that says how many characters were left out (and `note`, a short remark such as where the whole text is), and the rest of the room
/// for its end, where a report puts its conclusions. The JSON text of the result is at most `max` bytes whatever `s` holds.
pub fn message_preview(s: &str, max: usize, note: &str) -> String {
    if json_len(s) <= max {
        return s.to_string();
    }
    // A count has at most 20 digits.
    let widest = format!("\n[... {} characters omitted{note} ...]\n", usize::MAX);
    if json_len(&widest) > max {
        // No room for a marker: the end of the text that fits.
        return tail_json_bytes(s, max).to_string();
    }
    let room = max - json_len(&widest);
    let head = head_json_bytes(s, room / 4);
    // The start ends at a line when one ends in its second half.
    let head = match head.rfind('\n') {
        Some(i) if i > head.len() / 2 => &head[..i],
        _ => head,
    };
    let tail = tail_json_bytes(s, room.saturating_sub(json_len(head)));
    let kept = head.chars().count() + tail.chars().count();
    let omitted = s.chars().count().saturating_sub(kept);
    format!("{head}\n[... {omitted} characters omitted{note} ...]\n{tail}")
}

/// The last `n` characters of `s` (never splits a character).
pub fn tail_chars(s: &str, n: usize) -> &str {
    let total = s.chars().count();
    if total <= n {
        return s;
    }
    match s.char_indices().nth(total - n) {
        Some((i, _)) => &s[i..],
        None => s,
    }
}

// ---- summary.json -------------------------------------------------------------------------

/// Where the delivered head came from: the final bundle of the session, or the last periodic snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HeadSource {
    Final,
    Snapshot,
}

/// A rules file the session was given. `bytes` is in `summary.json`; the evidence leaves it out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectRuleRef {
    pub name: String,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectSummaryModel {
    pub id: String,
    pub region: String,
    /// The model id the engine reported back at `session/new`; absent when the engine never got that far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectSummaryEngine {
    pub name: String,
    /// The profile's `version`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// SHA-256 of the engine binary, computed at start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_sha256: Option<String>,
    /// Protocol 1.47.0: the reasoning level the engine was launched with (`--thinking <level>`), one of [`REASONING_LEVELS`] today. Absent
    /// when the launch had no reasoning argument. It is the level of the model the run started on; a switch to another model does not change it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// Protocol 1.47.0: where that level came from, one of [`REASONING_SOURCES`] today: `default` (the model's catalog level), `explicit` (the
    /// user's `reasoning.effort`) or `off` (the user turned reasoning off). Absent when the request gave agentd no level to launch with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_source: Option<String>,
    /// Protocol 1.49.0: who the engine ran as. `nobody` is the nobody route of an Instances session (the overflow user in user and IPC namespaces of its
    /// own), `agentd` is the engine as agentd's own user, and any other word is the name of the engine user of a microVM session. Absent in a summary written
    /// before this version. Lower-case letters, digits, `-` and `_`, 1 to [`MAX_ENGINE_IDENTITY_CHARS`] characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
}

/// The longest `engine.identity` word of a summary.
pub const MAX_ENGINE_IDENTITY_CHARS: usize = 32;

impl DirectSummaryEngine {
    /// Whether `identity` is absent or a plain name: 1 to [`MAX_ENGINE_IDENTITY_CHARS`] of lower-case letters, digits, `-` and `_`.
    pub fn identity_is_valid(&self) -> bool {
        self.identity.as_deref().is_none_or(|w| {
            (1..=MAX_ENGINE_IDENTITY_CHARS).contains(&w.chars().count())
                && w.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectRulesPreflight {
    pub ran: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectRequestRef {
    pub sha256: String,
    pub prompt_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectNudge {
    pub requested: bool,
    pub honored: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectTiming {
    pub started_at: String,
    pub ended_at: String,
    pub wall_s: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_s: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_silent_gap_s: Option<u32>,
    /// Protocol 1.71.0 (issue 1142): the seconds of the tries that the engine's own time limit on one model request ended, their whole
    /// length summed and rounded once. Absent when no try ended so, so the timing of such a run is byte for byte that of 1.70.0; a reader
    /// of 1.70.0 ignores the member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed_out_s: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectGit {
    /// The commit the summary measures the run's work from: `filesChanged` counts the range `baseSha..headSha`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha: Option<String>,
    /// Protocol 1.75.0 (issue 1111): the run's base, the commit the pull request and `EVIDENCE.md` call Base, when it is not `baseSha`.
    /// `baseSha` is then the harness's own commit on the run's base, made before the first prompt (the DOX starter, or the commit that
    /// takes a follow-up's earlier records out of the work tree), and `filesChanged` counts the range `baseSha..headSha`, which leaves
    /// that commit out. Absent when `baseSha` is the run's base, and in the summary of a worker before 1.75.0, where its absence proves
    /// nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_base_sha: Option<String>,
    /// Present only when the bundle upload succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    /// True when the end sequence made a commit for what Cline left uncommitted.
    pub committed_by_harness: bool,
    pub files_changed: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_uri: Option<String>,
    /// Present only when the bundle upload succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_bytes: Option<u64>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectSnapshots {
    pub count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_at: Option<String>,
    /// Snapshots that failed (a log line each); left out when 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub failures: u32,
    /// When the first copy of the session that failed did (RFC 3339, UTC; protocol 1.70.0). Absent when none failed, and in the summary
    /// of an older worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_failed_at: Option<String>,
    /// When the last copy of the session that failed did (RFC 3339, UTC; protocol 1.70.0). Absent when none failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failed_at: Option<String>,
    /// Why the last copy of the session that failed did (protocol 1.70.0). Absent when none failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<DirectCopyFailure>,
}

/// Why a copy of the work could not be saved (protocol 1.70.0), as the summary records it for the last failed copy of a session. The
/// worker reads it from the failure's own error text; a failure it cannot place is `other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DirectCopyFailure {
    /// The disk that holds the copies had no space left.
    NoSpace,
    /// The disk that holds the copies refused writes as read-only.
    ReadOnly,
    /// The copy was not confirmed within its time.
    TimeLimit,
    /// Any other failure: the copy could not be made or stored.
    Other,
}

impl DirectCopyFailure {
    /// The words EVIDENCE.md says after "because".
    pub fn words(self) -> &'static str {
        match self {
            Self::NoSpace => "the disk had no space left",
            Self::ReadOnly => "the disk was read-only",
            Self::TimeLimit => "the copy was not confirmed within its time",
            Self::Other => "the copy could not be made or stored",
        }
    }
}

/// What the loopback package proxy counted (`pkgproxy::StatsSnapshot`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectPackages {
    pub enabled: bool,
    pub requests: u64,
    pub bytes: u64,
    pub by_prefix: BTreeMap<String, u64>,
    /// HTTP status code to count; JSON object keys are strings.
    pub statuses: BTreeMap<u16, u64>,
    /// Requests the proxy refused; left out when 0.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub refused: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectVersions {
    pub agentd: String,
    pub protocol: String,
}

/// What a try of the prompt sent (protocol 1.32.0, the first slice of provider failover).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DirectAttemptKind {
    /// The user's text, byte for byte. Always try 1.
    Prompt,
    /// The one fixed sentence agentd sends on the same engine session after a provider failure.
    Resume,
    /// Protocol 1.37.0: the first send of a fresh Cline session: harness-written text, the user's words
    /// when there are some, and a summary of the earlier session.
    FreshSession,
    /// Protocol 1.37.0: the first send after a person's (or the analyzer's) message in the same session.
    Instruction,
}

/// How a try ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DirectAttemptResult {
    /// The engine answered the prompt (with any stop reason).
    Ok,
    /// The prompt ended in a JSON-RPC error: the provider failed.
    ProviderError,
    /// The engine answered `cancelled` and agentd had written no cancel: it ended the prompt itself (its mistake limit, a stop from a
    /// hook, or a stream it lost).
    EngineCancelled,
}

/// One try of the prompt in a run that retried (`DirectSummary.attempts`). A run with one try lists none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectAttempt {
    /// 1 for the user's prompt, then 2 and up for each resume.
    pub n: u32,
    pub kind: DirectAttemptKind,
    /// RFC 3339.
    pub started_at: String,
    /// RFC 3339.
    pub ended_at: String,
    pub result: DirectAttemptResult,
    /// For a failed try: what kind of failure decided the next step: `transient`, `permanent`, `unavailable` (the route itself is refused), `content_filter` (the provider's content filter blocked the response) or `never`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_class: Option<String>,
    /// For a failed try: the engine's error, scrubbed; at most [`MAX_DIRECT_DETAIL_CHARS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// For a failed try that another followed: the seconds agentd waited before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backoff_s: Option<u64>,
    /// The model id (the route) the try ran on; set in a run that has failover routes (protocol 1.34.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

/// What a switch changed (protocol 1.34.0).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DirectSwitchKind {
    /// The same model through its other inference profile (`us.` to `global.` or back).
    Route,
    /// Another supported model.
    Model,
    /// Back to the model the user chose, after it had failed and the wait since its failure passed.
    Return,
    /// Protocol 1.79.0 (issue 1198): the same model at a lower reasoning effort (`high`), after the provider's content filter blocked a
    /// response at `xhigh` or `max`; `from` and `to` name the same model. A reader of 1.78.0 does not know the word.
    Effort,
}

/// One change of route in a run with failover (`DirectSummary.switches`). Only a switch the engine confirmed counts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectSwitch {
    /// 1 for the first switch.
    pub n: u32,
    /// RFC 3339.
    pub at: String,
    /// The model id the run left.
    pub from: String,
    /// The model id the engine reported after the switch.
    pub to: String,
    pub kind: DirectSwitchKind,
    /// What caused it: a failure of the kind `transient`, `permanent`, `unavailable` (the route was down or refused before any prompt) or `content_filter` (the provider's content filter blocked a response), or `user` (the person chose the model in answer to a question).
    pub class: String,
    /// The failure that caused it, scrubbed; at most [`MAX_DIRECT_DETAIL_CHARS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// What agentd used and did for failover in this run (protocol 1.34.0).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectFailoverNote {
    /// Routes the run could use, the preferred one included.
    pub routes: u32,
    /// The output limit in the engine's provider settings: the smallest of the routes, so no switch sends more than a route allows.
    pub effective_max_output_tokens: u32,
    /// The context window in the engine's provider settings: the smallest of the routes.
    pub effective_context_tokens: u32,
    /// Times every route had failed and agentd waited, then began again at the preferred one.
    pub passes: u32,
    /// Small test requests agentd sent to a route while everything was down.
    pub probes: u32,
    /// Seconds spent waiting with every route down.
    pub waited_s: u64,
}

/// `summary.json`, uploaded by agentd to `runs/<run>/agents/direct/turns/1/summary.json`.
///
/// At most [`MAX_DIRECT_SUMMARY_BYTES`]; every string is cut to its stated limit. `usage` is `null` when Cline
/// reported none, never zeros standing in for it. The reader ignores unknown keys.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectSummary {
    /// [`SUMMARY_SCHEMA_VERSION`].
    pub schema_version: u32,
    pub run_id: String,
    /// [`DIRECT_AGENT_ID`].
    pub agent_id: String,
    /// [`DIRECT_TURN`].
    pub turn: u32,
    pub outcome: DirectOutcome,
    /// `outcome.label()`.
    pub label: String,
    /// The specifics (silence seconds, JSON-RPC code, exit status); at most [`MAX_DIRECT_DETAIL_CHARS`].
    pub detail: Option<String>,
    /// The engine's raw ACP stop reason.
    pub stop_reason: Option<String>,
    /// Telemetry only; the machine never branches on it.
    pub turn_outcome: TurnOutcome,
    /// The last [`MAX_CLINE_MESSAGE_CHARS`] characters of Cline's final message.
    pub cline_message: Option<String>,
    pub error: Option<String>,
    pub model: DirectSummaryModel,
    pub engine: DirectSummaryEngine,
    pub rules: Vec<DirectRuleRef>,
    /// Protocol 1.38.0: the skills the session was given; left out when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<DirectSkillRef>,
    /// Protocol 1.39.0: the engine settings the session was given (`StartDirectRunRequest.engineConfig`): the engine, the schema, the canonical hash
    /// and the number of keys, never a value. Left out for a run that had none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_config: Option<DirectEngineConfigRef>,
    /// Protocol 1.38.0: the research lane of the run, written by agentd's research module through the `on_summary` hook; left out when
    /// the module did not decide anything (a stage without the research route). Counts only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub research: Option<DirectResearchNote>,
    /// Protocol 1.90.0: the files of the request's `attachments` and `uploads` that agentd placed for the engine, in the order it
    /// placed them, each by name and size, never its text, written by agentd's attachments module through the `on_summary` hook. Left out when
    /// none was placed, so the summary of a run without attachments is byte for byte one of 1.89.0.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub placed_attachments: Vec<PlacedAttachment>,
    /// Protocol 1.40.0 (wire B of the tool layer): what the harness's tool server did in this run, written by agentd's tools module through the
    /// `on_summary` hook; left out when the module decided nothing (a stage without the layer, or a profile with no `[mcp]` table). Words and
    /// counts only (see [`DirectToolsNote`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<DirectToolsNote>,
    pub rules_preflight: DirectRulesPreflight,
    pub request: DirectRequestRef,
    pub nudge: DirectNudge,
    pub usage: Option<Usage>,
    pub tool_calls: u64,
    pub timing: DirectTiming,
    pub git: DirectGit,
    pub snapshots: DirectSnapshots,
    pub packages: DirectPackages,
    pub fault_hint: Option<FaultHint>,
    pub versions: DirectVersions,
    /// Every try of the prompt when the run retried after a provider failure (protocol 1.32.0); left out for a run with one try.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attempts: Vec<DirectAttempt>,
    /// Every confirmed switch of route or model (protocol 1.34.0); left out when there was none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub switches: Vec<DirectSwitch>,
    /// The model id the run ended on, when it switched at least once (protocol 1.34.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_model: Option<String>,
    /// Present in a run that had failover routes (protocol 1.34.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failover: Option<DirectFailoverNote>,
    /// Every question the run raised and what became of it (protocol 1.37.0); at most [`MAX_DIRECT_INTERVENTIONS`], the last ones; left
    /// out when there was none. Never carries the user's text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interventions: Vec<DirectIntervention>,
    /// Every fresh Cline session of the run (protocol 1.37.0); at most [`MAX_DIRECT_INTERVENTIONS`]; left out when there was none.
    /// `usage` sums over every session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fresh_sessions: Vec<DirectFreshSession>,
    /// Facts the harness read at the end of the run and records as it found them: the last entry of the run
    /// log when it is red; the kinds that run-session builds from other members (`leftOut`, `selfCheckNotRun`) never appear here. At most [`MAX_DIRECT_OBSERVATIONS`]; left out when there is none. Never a claim about the work.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observations: Vec<DirectObservation>,
    /// Protocol 1.44.0: what the review round did, or why it did not run; left out when the run had no stage loop to decide it. A fact the
    /// harness recorded, never a claim about the work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<DirectReview>,
    /// Protocol 1.48.0: the flow the run declared, read by agentd from
    /// the `Flow:` trailer of the newest of the run's own commits whose message declares `quick` or `full`, else from the
    /// first line of the last message (see [`DirectFlow`]). A fact recorded beside the label: nothing reads it to decide an outcome. Left out
    /// when the harness could not read the run's commits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<DirectFlow>,
    /// Protocol 1.62.0: the block on how the run delivers that agentd wrote before the first prompt of this session, word for word
    /// (it begins `How this run delivers (written by the harness):`). Left out when agentd wrote none: the user switched it off
    /// (`run.delivery_note`), the worker could not stand behind a delivery ([`delivery_to_say`]), or the session ended before its first
    /// prompt was written, so the engine read nothing. A record of the harness's own words to the engine, never a claim about the work;
    /// nothing reads it to decide an outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_note: Option<String>,
    /// Protocol 1.69.0: the engine's last message of the turn before the review round, when the round ran and the run did not fall back to
    /// that turn (the round's `result` is completed or cancelled, or failed after the round changed files (issue 1378)); `clineMessage` is
    /// then the last message of a later turn. Its last
    /// [`MAX_CLINE_MESSAGE_CHARS`] characters, as for `clineMessage`. Left out when there was no such turn or its message was blank, so the
    /// summary of a run without a round that ran is byte for byte what it was. The engine's own words as it wrote them: nothing reads them to
    /// decide an outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_before_review: Option<String>,
    /// Protocol 1.72.0 (issue 1148): the files the end of the session left out of the harness's own commit ([`DirectLeftOut`]): untracked
    /// files the engine never added to git, which the secret scan flags or (issue 1456) which match `.hamignore` at the run's base. Left out
    /// when none was left out, so such a summary is byte for byte the summary of 1.71.0, and a reader of 1.71.0 ignores the member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_out: Option<DirectLeftOut>,
    /// Protocol 1.73.0 (issue 1110): the rounds of the goal loop the worker read in the loop's rounds log ([`DirectGoalRounds`]): the rounds
    /// a prompt of the harness started and the rounds the goal plugin started by itself, which have no prompt and no try in `attempts`. Left
    /// out for a run whose loop wrote no round, so the summary of such a run is byte for byte what it was. A fact the harness recorded,
    /// never a claim about the work: nothing reads it to decide an outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_rounds: Option<DirectGoalRounds>,
    /// Protocol 1.78.0 (issue 1174): the goal loop's stop ([`DirectGoalStop`]), when its brake ended the run: the rule and how many
    /// files of the delivered work differ from the run's base outside the harness's own records. run-session reads it for the run's
    /// status: a stop for no progress that left no such file ends `stalled`, never by the words of the detail. Left out for a run the
    /// goal loop did not stop, so the summary of such a run is byte for byte what it was, and a reader of 1.77.0 ignores the member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_stop: Option<DirectGoalStop>,
    /// Protocol 1.82.0 (issue 1240): the time limit ended the run before the engine ran the lifecycle self-check ([`DirectSelfCheckNotRun`]):
    /// the outcome is `stopped_timeout`, the session hands no slice over, the run's records are on, and its run log exists and holds no `RUN`
    /// or `NOT RUN` row of `lifecycle_check.py`. run-session writes the observation [`DirectObservation::self_check_not_run`] into
    /// `run.completed` from it. Left out for every other run, so the summary of such a run is byte for byte what it was, and a reader of
    /// 1.81.0 ignores the member. A fact the harness recorded, never a claim about the work: nothing reads it to decide an outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_check_not_run: Option<DirectSelfCheckNotRun>,
    /// Protocol 1.90.0 (issue 1354): what the run's check holds came to for the delivered head ([`DirectCheck`]). Present only when the
    /// request carried `checkWaitS` and the image read it, so the summary of every other run is byte for byte what it was. It cites the
    /// result; the lists stay on the message item. A fact the harness recorded, never an outcome label: the label stays the engine's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<DirectCheck>,
}

/// Protocol 1.90.0 (issue 1354): what the owner's check results came to for the delivered head.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DirectCheckState {
    /// The last result for the delivered head passed.
    Passed,
    /// The last result for the delivered head failed: its prompt could not be sent (for example `continuation-limit`), or the work it
    /// asked for left the head as it was.
    Failed,
    /// No result for the delivered head arrived: no result is not a failure.
    None,
}

/// Protocol 1.90.0 (issue 1354): the check of the delivered head, as agentd recorded it at the end of the run. A reader ignores members it does
/// not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectCheck {
    /// The delivered head.
    pub head_sha: String,
    pub state: DirectCheckState,
    /// The round of the last result for the delivered head; absent with `none`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_id: Option<String>,
    /// The message that carried that result; absent with `none`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// How many holds the run opened.
    pub holds: u32,
    /// Issue 1354 (the maintainers' decision): the run refused the last result for the delivered head, in the reason's word
    /// (`continuation-limit`: the message limit a stage set was spent); the state is then `failed`. Absent when nothing was refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<crate::messages::RejectReason>,
}

/// Protocol 1.82.0 (issue 1240): the run reached its time limit before the engine ran the lifecycle self-check, and what the self-check would
/// have read for its check of red-first (LC-3): how many red records the run's records hold. The harness does not run the self-check. A
/// fact the harness recorded, never a claim about the work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectSelfCheckNotRun {
    /// The regular `.txt` files directly in the red folder of the run's records (`<records>/lifecycle/red`, no folder below it, no link),
    /// as the self-check counts them; 0 when the folder is missing.
    pub red_records: u32,
}

/// The rules of the goal loop's brake that stop a run for no progress (issue 1174): the brake inside one round, rounds in a row that
/// changed no file, rounds in a row with no tool call, and a loop that stopped again and again with no change. The other rules (the
/// same `BLOCKED:` line, a claim of the goal whose round did not end completed with a message, a goal that left the state file) are no stop for
/// no progress.
pub const GOAL_NO_PROGRESS_RULES: [&str; 4] = [
    "round-no-progress",
    "no-progress",
    "text-only-stall",
    "dead-loop",
];

/// The longest rule word of a [`DirectGoalStop`].
pub const MAX_GOAL_RULE_CHARS: usize = 32;

/// Protocol 1.78.0 (issue 1174): the goal loop's brake ended the run. A fact the harness recorded, never a claim about the work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectGoalStop {
    /// The brake's rule word (`round-no-progress`, `no-progress`, `text-only-stall`, `dead-loop`, `blocked-twice`, `unfinished-claim`,
    /// `goal-cleared`, as the run's events name it): 1 to [`MAX_GOAL_RULE_CHARS`] of lower-case letters, digits and `-`. A plain string,
    /// so a reader older than the writer does not fail on a rule added later.
    pub rule: String,
    /// How many files of the delivered work tree (committed or not) differ from the run's base, leaving out only the harness's own record
    /// paths: the lifecycle records, research notes and context index under `.ham/`, under the earlier records folder and under the folder `.ham/records`
    /// names. 0 is a run that changed no other file. Absent when the tree could not be counted: unknown is never "no change".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_files: Option<u32>,
}

impl DirectGoalStop {
    /// Whether the rule is a plain word of the form above.
    pub fn is_valid(&self) -> bool {
        (1..=MAX_GOAL_RULE_CHARS).contains(&self.rule.len())
            && self
                .rule
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    }

    /// Whether this is a stop for no progress ([`GOAL_NO_PROGRESS_RULES`]) whose run changed no file outside the records (`workFiles` 0).
    pub fn left_no_work(&self) -> bool {
        GOAL_NO_PROGRESS_RULES.contains(&self.rule.as_str()) && self.work_files == Some(0)
    }
}

/// Protocol 1.73.0 (issue 1110): the rounds of the goal loop in the order the rounds log holds them, at most [`MAX_DIRECT_ATTEMPTS`]: past
/// that the first and the last ones, as for the tries, and how many were left out between them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectGoalRounds {
    pub rounds: Vec<DirectGoalRound>,
    /// The rounds left out between the first and the last ones; 0 is left out.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub left_out: u32,
}

/// Protocol 1.73.0 (issue 1110): one run of the engine in the goal loop, from the observer's start and end lines. The numbers, times and
/// words are the engine's own, as the log gives them; the count of changed files (protocol 1.75.0) is the worker's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectGoalRound {
    /// The engine process the round ran in, from 1: the observer numbers the rounds of each engine process from 1.
    pub process: u32,
    /// The round's number in its engine process.
    pub n: u64,
    /// RFC 3339, the engine's time of the start line; absent when no start line was read or it gave no time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// RFC 3339, the engine's time of the end line; absent when no end line was read or it gave no time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    /// The engine's own word for the end of the round (`completed`, `aborted`, `failed`, ...); at most [`MAX_DIRECT_DETAIL_CHARS`]
    /// characters; absent when no end line was read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Model calls in the round, from its end line; absent when no end line was read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iterations: Option<u32>,
    /// Protocol 1.75.0 (issue 1110): how many files of the work differ between the tree when the worker read this round's end line and the
    /// tree when it read the end line before it (the tree as the session began, for the session's first round): the files the round added,
    /// changed or removed, counted as the goal loop's progress check counts them (the lifecycle records and the paths the worker moved aside
    /// left out). 0 is a round that changed no file. Absent when it was not measured: a read that ended two rounds at once, a tree that could
    /// not be read, an end line first read when the run ended, or an earlier tree the worker no longer held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_files: Option<u32>,
}

/// The first rule of [`DirectSummary::validate`] a summary breaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectSummaryError {
    SchemaVersion,
    /// `agentId` is not `direct` or `turn` is not 1.
    Identity,
    /// `label` is not the frozen text of `outcome`.
    LabelMismatch,
    DetailTooLong,
    MessageTooLong,
    /// More than [`MAX_DIRECT_ATTEMPTS`] tries are listed.
    TooManyAttempts,
    /// More than [`MAX_DIRECT_ATTEMPTS`] rounds of the goal loop are listed (protocol 1.73.0).
    TooManyGoalRounds,
    /// More than [`MAX_DIRECT_SWITCHES`] switches are listed.
    TooManySwitches,
    /// More than [`MAX_DIRECT_INTERVENTIONS`] interventions or fresh sessions are listed (protocol 1.37.0).
    TooManyInterventions,
    /// More than [`MAX_DIRECT_OBSERVATIONS`] observations, or one that is too long or holds a banned claim word (protocol 1.38.0).
    ObservationInvalid,
    /// `engineConfig` has an engine that is not a name, a schema of 0, more keys than a member may hold or a hash that is not 64 lowercase hex
    /// digits (protocol 1.39.0).
    EngineConfigInvalid,
    /// `tools` holds a word of the wrong form, more than 16 tools, a repeated or prefixed name, a counted tool that was not listed, counts for a
    /// module that was off, or a `p50Ms` above its `p95Ms` (protocol 1.40.0).
    ToolsInvalid,
    /// `review` holds a word of the wrong form or a commit id that is not one (protocol 1.44.0).
    ReviewInvalid,
    /// `engine.reasoningEffort` or `engine.reasoningSource` is not a plain word: 1 to 16 characters of `[a-z0-9_-]` (protocol 1.47.0). The words are
    /// plain strings on purpose, so a reader older than the writer does not fail on a level or a source added later.
    ReasoningInvalid,
    /// `engine.identity` is not a plain name (protocol 1.49.0).
    EngineIdentityInvalid,
    /// `goalStop.rule` is not a plain word of 1 to [`MAX_GOAL_RULE_CHARS`] lower-case letters, digits and `-` (protocol 1.78.0).
    GoalStopInvalid,
    TooLarge,
}

impl fmt::Display for DirectSummaryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SchemaVersion => write!(f, "schemaVersion must be {SUMMARY_SCHEMA_VERSION}"),
            Self::Identity => write!(
                f,
                "agentId must be \"{DIRECT_AGENT_ID}\" and turn 1 to {MAX_SLICES}"
            ),
            Self::LabelMismatch => write!(f, "label must be the frozen text of the outcome"),
            Self::DetailTooLong => write!(
                f,
                "detail and error are at most {MAX_DIRECT_DETAIL_CHARS} characters"
            ),
            Self::MessageTooLong => write!(
                f,
                "clineMessage and messageBeforeReview are each at most {MAX_CLINE_MESSAGE_CHARS} characters"
            ),
            Self::TooManyAttempts => {
                write!(f, "attempts lists at most {MAX_DIRECT_ATTEMPTS} tries")
            }
            Self::TooManyGoalRounds => {
                write!(f, "goalRounds lists at most {MAX_DIRECT_ATTEMPTS} rounds")
            }
            Self::TooManySwitches => {
                write!(f, "switches lists at most {MAX_DIRECT_SWITCHES} switches")
            }
            Self::TooManyInterventions => write!(
                f,
                "interventions and freshSessions list at most {MAX_DIRECT_INTERVENTIONS} entries each"
            ),
            Self::ObservationInvalid => write!(
                f,
                "observations list at most {MAX_DIRECT_OBSERVATIONS} entries of at most {MAX_OBSERVATION_CHARS} characters, with no claim word"
            ),
            Self::EngineConfigInvalid => write!(
                f,
                "engineConfig holds an engine name, a schema of 1 or more, at most {MAX_ENGINE_CONFIG_LEAVES} keys and a lowercase SHA-256"
            ),
            Self::ToolsInvalid => write!(
                f,
                "tools holds plain words, at most {} bare tool names each once, counts only for a module that was on, and only listed tools counted",
                crate::tools::MAX_TOOLS_LISTED
            ),
            Self::ReviewInvalid => write!(
                f,
                "review holds plain words, full commit ids and delivered paths that fit their count only"
            ),
            Self::ReasoningInvalid => write!(
                f,
                "engine.reasoningEffort and engine.reasoningSource are plain words of 1 to 16 characters of a-z, 0-9, _ and -"
            ),
            Self::EngineIdentityInvalid => write!(
                f,
                "engine.identity is a name of 1 to {MAX_ENGINE_IDENTITY_CHARS} lower-case letters, digits, - and _"
            ),
            Self::GoalStopInvalid => write!(
                f,
                "goalStop.rule is a word of 1 to {MAX_GOAL_RULE_CHARS} lower-case letters, digits and -"
            ),
            Self::TooLarge => write!(
                f,
                "summary.json is at most {MAX_DIRECT_SUMMARY_BYTES} bytes"
            ),
        }
    }
}

impl std::error::Error for DirectSummaryError {}

impl DirectSummary {
    /// A writer calls it before the upload, a reader after the download.
    pub fn validate(&self) -> Result<(), DirectSummaryError> {
        if self.schema_version != SUMMARY_SCHEMA_VERSION {
            return Err(DirectSummaryError::SchemaVersion);
        }
        if self.agent_id != DIRECT_AGENT_ID || !(DIRECT_TURN..=MAX_SLICES).contains(&self.turn) {
            return Err(DirectSummaryError::Identity);
        }
        // The label is the sentence of the engine that ran: a label of another engine, and a summary whose engine name is no profile name, are mismatches.
        let Ok(engine) = Engine::new(&self.engine.name) else {
            return Err(DirectSummaryError::LabelMismatch);
        };
        if self.label
            != self
                .outcome
                .label_for_engine(engine, self.detail.as_deref())
        {
            return Err(DirectSummaryError::LabelMismatch);
        }
        let too_long = |s: &Option<String>| {
            s.as_deref()
                .is_some_and(|t| t.chars().count() > MAX_DIRECT_DETAIL_CHARS)
        };
        if too_long(&self.detail)
            || too_long(&self.error)
            || self.attempts.iter().any(|a| too_long(&a.detail))
            || self.switches.iter().any(|w| too_long(&w.detail))
        {
            return Err(DirectSummaryError::DetailTooLong);
        }
        if self.attempts.len() > MAX_DIRECT_ATTEMPTS {
            return Err(DirectSummaryError::TooManyAttempts);
        }
        if let Some(g) = &self.goal_rounds {
            if g.rounds.len() > MAX_DIRECT_ATTEMPTS {
                return Err(DirectSummaryError::TooManyGoalRounds);
            }
            if g.rounds.iter().any(|r| too_long(&r.status)) {
                return Err(DirectSummaryError::DetailTooLong);
            }
        }
        if self.switches.len() > MAX_DIRECT_SWITCHES {
            return Err(DirectSummaryError::TooManySwitches);
        }
        if self.interventions.len() > MAX_DIRECT_INTERVENTIONS
            || self.fresh_sessions.len() > MAX_DIRECT_INTERVENTIONS
        {
            return Err(DirectSummaryError::TooManyInterventions);
        }
        if self.observations.len() > MAX_DIRECT_OBSERVATIONS
            || !self.observations.iter().all(DirectObservation::is_valid)
        {
            return Err(DirectSummaryError::ObservationInvalid);
        }
        if self.engine_config.as_ref().is_some_and(|c| !c.is_valid()) {
            return Err(DirectSummaryError::EngineConfigInvalid);
        }
        if self.tools.as_ref().is_some_and(|t| !t.is_valid()) {
            return Err(DirectSummaryError::ToolsInvalid);
        }
        if self.review.as_ref().is_some_and(|r| !r.is_valid()) {
            return Err(DirectSummaryError::ReviewInvalid);
        }
        if self.goal_stop.as_ref().is_some_and(|g| !g.is_valid()) {
            return Err(DirectSummaryError::GoalStopInvalid);
        }
        let plain_word = |w: &Option<String>| {
            w.as_deref().is_none_or(|w| {
                (1..=16).contains(&w.len())
                    && w.bytes()
                        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
            })
        };
        if !plain_word(&self.engine.reasoning_effort) || !plain_word(&self.engine.reasoning_source)
        {
            return Err(DirectSummaryError::ReasoningInvalid);
        }
        if !self.engine.identity_is_valid() {
            return Err(DirectSummaryError::EngineIdentityInvalid);
        }
        if [&self.cline_message, &self.message_before_review]
            .into_iter()
            .flatten()
            .any(|m| m.chars().count() > MAX_CLINE_MESSAGE_CHARS)
        {
            return Err(DirectSummaryError::MessageTooLong);
        }
        match serde_json::to_vec(self) {
            Ok(bytes) if bytes.len() <= MAX_DIRECT_SUMMARY_BYTES => Ok(()),
            _ => Err(DirectSummaryError::TooLarge),
        }
    }

    /// The part of the summary the packager renders (`PackageRequest.direct`), for the given head source.
    pub fn to_evidence(&self, head_source: HeadSource) -> DirectEvidence {
        DirectEvidence {
            outcome: self.outcome,
            label: self.label.clone(),
            detail: self.detail.clone(),
            stop_reason: self.stop_reason.clone(),
            cline_message: self.cline_message.clone(),
            message_before_review: self.message_before_review.clone(),
            // The Run item's, which run-session adds (issue 1135): the summary of the worker does not know it.
            backend_version: None,
            model_id: self.model.id.clone(),
            engine_version: self.engine.version.clone(),
            rules: self.rules.clone(),
            usage: self.usage,
            wall_s: Some(self.timing.wall_s),
            head_source,
            final_model_id: self.final_model.clone(),
            model_switches: u32::try_from(self.switches.len()).unwrap_or(u32::MAX),
            test_report: None,
            review: self.review.clone(),
            flow: self.flow,
            engine: Engine::new(&self.engine.name)
                .ok()
                .filter(|e| *e != Engine::CLINE),
            // What the engine was told about the delivery, when it is the one short line the block is.
            delivery_note: self.delivery_note.clone().filter(|n| delivery_note_ok(n)),
            // Issue 1129: the copies of the session, when one of them could not be saved.
            copies: (self.snapshots.failures > 0).then(|| self.snapshots.clone()),
            // Issue 938: the summary does not count refusals yet; the run that makes the worker count them fills this.
            refused_storage_writes: 0,
            // Issue 439: the files the run placed, by name and size.
            placed_attachments: self.placed_attachments.clone(),
        }
    }
}

// ---- evidence for the packager ------------------------------------------------------------

/// Protocol 1.90.0: one file the attachments module placed for the engine: its name and its size in bytes, what the run's
/// `attachments` progress event already says. A user's file content never goes into a summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlacedAttachment {
    pub name: String,
    pub bytes: u64,
}

/// `PackageRequest.direct`: what EVIDENCE.md says about a direct run. Built from `summary.json` when it exists, from
/// the Step Functions failure when it does not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectEvidence {
    pub outcome: DirectOutcome,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    /// At most [`MAX_CLINE_MESSAGE_CHARS`] characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cline_message: Option<String>,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_version: Option<String>,
    pub rules: Vec<DirectRuleRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall_s: Option<u64>,
    pub head_source: HeadSource,
    /// The model id the run ended on, when it switched (protocol 1.34.0); `model_id` stays the model the user chose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_model_id: Option<String>,
    /// How many confirmed switches the run made (protocol 1.34.0); 0 is left out.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub model_switches: u32,
    /// The clean-checkout test report, summarised by run-session; absent when the run made none. It never changes
    /// `outcome` or `label`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_report: Option<TestReportSummary>,
    /// What the review round did, or why it did not run; absent for a run that decided nothing. It never changes `outcome`
    /// or `label`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<DirectReview>,
    /// The flow the run declared, from the summary; absent when the summary has none. It never changes `outcome` or
    /// `label`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<DirectFlow>,
    /// The engine that ran the session, so that EVIDENCE.md names it ("OpenCode's last message"). Absent means Cline, and `to_evidence`
    /// leaves it out for a Cline run, so the evidence of a Cline run is byte for byte what it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<Engine>,
    /// What the harness told the engine about the delivery at the start of the session: the block of the summary,
    /// word for word, so that a person who holds only the zip reads it in EVIDENCE.md. Absent when the engine was told nothing, and for a
    /// run with no summary. It never changes `outcome` or `label`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_note: Option<String>,
    /// The engine's last message of the turn before the review round (protocol 1.69.0), from the summary: present when the round ran and the run
    /// did not fall back to that turn, and `clineMessage` is then the last message of a later turn. At most [`MAX_CLINE_MESSAGE_CHARS`]
    /// characters. Absent for every other run, so its evidence is byte for byte what it was. It never changes `outcome` or `label`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_before_review: Option<String>,
    /// The copies of the work of the session (protocol 1.70.0), from the summary: present only when a copy could not be saved, so that
    /// EVIDENCE.md says how many failed, when and why. Absent for every other run, so its evidence is byte for byte what it was. It
    /// never changes `outcome` or `label`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copies: Option<DirectSnapshots>,
    /// Protocol 1.71.0: the backend version the stage reported when it created the run, from the Run item
    /// (`RunItem.backendVersion`); EVIDENCE.md prints it in a row of its own. Absent for a run whose item holds none, so its evidence is byte
    /// for byte what it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_version: Option<String>,
    /// Protocol 1.84.0: how many writes the run's session storage refused while the run worked, as the worker counted them
    /// (the refused writes of its storage watch). 0 is left out, so the evidence of every run without a refusal, and of every run of a worker
    /// that predates the member, is byte for byte what it was. The end event's detail stays as it is. A later run makes the worker count it.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub refused_storage_writes: u32,
    /// Protocol 1.90.0: the summary's `placedAttachments`, copied by [`DirectSummary::to_evidence`]. Left out when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub placed_attachments: Vec<PlacedAttachment>,
}

impl DirectEvidence {
    /// The engine that ran the session; Cline when the member is absent.
    pub fn engine_or_default(&self) -> Engine {
        self.engine.unwrap_or(Engine::CLINE)
    }
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

// ---- S3 keys ------------------------------------------------------------------------------

/// The object keys of one direct run. The worker-session role writes only under `runs/<run>/agents/direct/` and
/// reads `runs/<run>/input/`.
pub mod s3 {
    use super::{DIRECT_AGENT_ID, DIRECT_TURN};
    use crate::store::s3 as store;

    /// `runs/<run>/agents/direct/turns/1/`
    pub fn turn_prefix(run_id: &str) -> String {
        store::turn_prefix(run_id, DIRECT_AGENT_ID, DIRECT_TURN)
    }
    /// `runs/<run>/agents/direct/turns/<turn>/`: the prefix of slice `turn`. Turn 1 is [`turn_prefix`].
    pub fn turn_prefix_t(run_id: &str, turn: u32) -> String {
        store::turn_prefix(run_id, DIRECT_AGENT_ID, turn)
    }
    /// The bundle of slice `turn`; [`bundle_key`] is turn 1. worker-api refuses any other `bundleUri`.
    pub fn bundle_key_t(run_id: &str, turn: u32) -> String {
        format!("{}bundle", turn_prefix_t(run_id, turn))
    }
    pub fn summary_key_t(run_id: &str, turn: u32) -> String {
        format!("{}summary.json", turn_prefix_t(run_id, turn))
    }
    pub fn snapshot_bundle_key_t(run_id: &str, turn: u32) -> String {
        format!("{}snapshot.bundle", turn_prefix_t(run_id, turn))
    }
    pub fn snapshot_json_key_t(run_id: &str, turn: u32) -> String {
        format!("{}snapshot.json", turn_prefix_t(run_id, turn))
    }
    pub fn test_report_key_t(run_id: &str, turn: u32) -> String {
        format!("{}test-report.json", turn_prefix_t(run_id, turn))
    }
    /// The brief a slice leaves for the next one: what the earlier session did and where it stopped, written by agentd at a handoff
    /// after every other artifact of the slice.
    pub fn brief_key_t(run_id: &str, turn: u32) -> String {
        format!("{}brief.json", turn_prefix_t(run_id, turn))
    }
    /// `runs/<run>/slices/<n>.json`: the service's record of slice `n` (written by run-session, never by the microVM).
    pub fn slice_record_key(run_id: &str, n: u32) -> String {
        format!("runs/{run_id}/slices/{n}.json")
    }
    /// `runs/<run>/agents/recovery/turns/<n>/recovery.bundle`: the tree as the storage of session `n` held it after the session
    /// ended, written once by the worker that read the storage back. It is outside `agents/direct/`, so the credentials of a working
    /// session cannot write it.
    pub fn recovery_bundle_key(run_id: &str, n: u32) -> String {
        format!(
            "{}recovery.bundle",
            store::turn_prefix(run_id, super::RECOVERY_AGENT_ID, n)
        )
    }
    /// `runs/<run>/slices/<n>-recovery.json`: the service's record that a read of session `n`'s storage began, written once.
    pub fn recovery_attempt_key(run_id: &str, n: u32) -> String {
        format!("runs/{run_id}/slices/{n}-recovery.json")
    }
    /// `runs/<run>/slices/<n>-recovery-result.json`: how that read ended, written once.
    pub fn recovery_result_key(run_id: &str, n: u32) -> String {
        format!("runs/{run_id}/slices/{n}-recovery-result.json")
    }
    /// The full-history bundle of `harness/<run>/direct`. worker-api refuses any other `bundleUri`.
    pub fn bundle_key(run_id: &str) -> String {
        format!("{}bundle", turn_prefix(run_id))
    }
    pub fn summary_key(run_id: &str) -> String {
        format!("{}summary.json", turn_prefix(run_id))
    }
    pub fn snapshot_bundle_key(run_id: &str) -> String {
        format!("{}snapshot.bundle", turn_prefix(run_id))
    }
    /// Written after the bundle, so a reader that sees it finds the bundle.
    pub fn snapshot_json_key(run_id: &str) -> String {
        format!("{}snapshot.json", turn_prefix(run_id))
    }
    /// The stop digest agentd writes at every stop (protocol 1.37.0, recorder depth); at most [`super::MAX_STOP_DIGEST_BYTES`].
    pub fn stop_digest_key(run_id: &str, n: u32) -> String {
        store::direct_stop_digest_key(run_id, n)
    }
    /// The audit copy of the digest of fresh session `n` (protocol 1.37.0); it is never delivered.
    pub fn fresh_session_key(run_id: &str, n: u32) -> String {
        store::direct_fresh_session_key(run_id, n)
    }
    /// `runs/<run>/agents/direct/turns/1/transcript/`: the stored conversation's chunk objects (protocol 1.38.0).
    pub fn transcript_prefix(run_id: &str) -> String {
        format!("{}transcript/", turn_prefix(run_id))
    }
    /// `runs/<run>/agents/direct/turns/1/transcript/{seq:012}.ndjson.gz`.
    pub fn transcript_chunk_key(run_id: &str, seq: u64) -> String {
        format!("{}{seq:012}.ndjson.gz", transcript_prefix(run_id))
    }
    pub fn acp_transcript_key(run_id: &str) -> String {
        format!("{}acp.ndjson.gz", turn_prefix(run_id))
    }
    /// `runs/<run>/evidence/direct.json`, written by run-session `plan-delivery`; the packager zips it.
    pub fn evidence_key(run_id: &str) -> String {
        format!("{}direct.json", store::evidence_prefix(run_id))
    }
    /// The clean-checkout test report agentd writes (protocol 1.38.0): `runs/<run>/agents/direct/turns/1/test-report.json`, the only place the
    /// worker role may write it. run-session `plan-delivery` reads it.
    pub fn test_report_key(run_id: &str) -> String {
        format!("{}test-report.json", turn_prefix(run_id))
    }
    /// The placement listing agentd writes when the research lane ran: `runs/<run>/agents/direct/context-listing.json`, the
    /// SHA-256 of every file it placed in the context directory, hashed from the disk. Only agentd can hash what it placed on the VM, so the
    /// research checks read this object. The worker role may write under `runs/<run>/agents/direct/` (not under its `research/` part).
    pub fn context_listing_key(run_id: &str) -> String {
        format!("runs/{run_id}/agents/{DIRECT_AGENT_ID}/context-listing.json")
    }
    /// The checked copy `plan-delivery` writes (protocol 1.38.0): `runs/<run>/evidence/test-report.json`, which the packager zips into `evidence/`.
    pub fn evidence_test_report_key(run_id: &str) -> String {
        format!("{}test-report.json", store::evidence_prefix(run_id))
    }
    /// The canonical `StartDirectRunRequest`.
    pub fn request_key(run_id: &str) -> String {
        store::request_key(run_id)
    }
    /// The base the session restores.
    pub fn repo_bundle_key(run_id: &str) -> String {
        store::repo_bundle_key(run_id)
    }

    /// `s3://<bucket>/<key>`.
    pub fn uri(bucket: &str, key: &str) -> String {
        format!("s3://{bucket}/{key}")
    }

    /// `(bucket, key)` of an `s3://` URI, or `None` unless the bucket has an S3 name's shape (3 to 63 characters of
    /// `a-z0-9.-`) and the key is not empty.
    pub fn split_uri(uri: &str) -> Option<(&str, &str)> {
        let rest = uri.strip_prefix("s3://")?;
        let (bucket, key) = rest.split_once('/')?;
        let bucket_ok = (3..=63).contains(&bucket.len())
            && bucket
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'));
        (bucket_ok && !key.is_empty()).then_some((bucket, key))
    }
}
