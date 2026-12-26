//! The ACP driver of a direct run: `initialize`, `session/new` at the repository root,
//! the model pin check, ONE `session/prompt` carrying the user's text byte for byte after the harness's block on the delivery when the
//! plan's prompt holds one, and the watchdogs around it. It reports how the prompt ended ([`RawEnd`]) and decides nothing about
//! the work.
//!
//! The optional nudge sends the nudge text
//! as a follow-up prompt after an `end_turn` that did not say DONE, while the tree keeps changing; it never runs by default.

use crate::BoxFuture;
use crate::acp::{AcpClient, AcpError, Activity, HeldFor, WatchLimits, Watched, read_usage, watch};
use crate::direct::classify::{
    Classified, PromptDone, RawEnd, TreeFacts as MeasuredTree, classify, ended_in_failure, refine,
    refine_engine_stop, scrub_detail, stopped_by_module, upload_detail, user_cancel_first,
    with_cancel_followed, with_disk, with_waiting,
};
use crate::direct::collector::DirectCollector;
use crate::direct::context::ContextDir;
use crate::direct::disk::DiskFull;
use crate::direct::engine_stop::StopReport;
use crate::direct::failover::{FailoverPlan, FailoverRecord, Route};
use crate::direct::fresh::{self, FreshSpec};
use crate::direct::hooks::{
    Event, Hooks, LadderEvent, MIN_WAIT, PromptReplied, PromptSent, SessionEnd, SessionEnded,
    SessionStarted, TurnEnd, TurnVote,
};
use crate::direct::input::{
    Ask, AssessFacts, Assessment, DigestSource, DigestSources, InputPolicy, RunInputState,
    ShapeCounters, StopWhy, TreeSource, Window, assess, digest, digest_for, is_decision,
    needs_input_payload_of, new_session_prompt_with, reason_word_of,
};
use crate::direct::recorder::StopContext;
use crate::direct::retry::{
    RESUME_PROMPT_INTERRUPTED, RetryPolicy, disk_boundary, prompt_with_retry_from, set_model,
};
use crate::direct::review::{
    FACTS_PATHS_ASKED, FactsInput, Gate, ReviewPlan, facts_text, render, skip_reason,
};
use crate::direct::snapshot::ScratchRepo;
use crate::direct::summary::InputNote;
use crate::direct::waiting::{
    LateAnswers, WaitCtx, WaitEnd, closed_event, drain_stale, wait_for_answer,
};
use crate::engine::config::{acp_model_value, catalog_model_id};
use crate::events::{EventRecorder, Instruct};
use crate::logging::LogSink;
use crate::time::{format_rfc3339, now_unix};
use crate::turn::prompt_usage;
use harness_protocol::common::Usage;
use harness_protocol::direct::{
    DIGEST_BUDGET_BYTES, DIRECT_TURN, DirectAttempt, DirectAttemptKind, DirectAttemptResult,
    DirectFailoverNote, DirectFreshSession, DirectIntervention, DirectOutcome, DirectReview,
    DirectSwitch, DirectSwitchKind, InstructAction, InstructOrigin, MAX_NEEDS_INPUT_FILES,
    NeedsInputEvidence, NeedsInputModel, NeedsInputReason, REVIEW_FAILED, REVIEW_RAN,
    REVIEW_SKIP_NOT_DONE,
};
use harness_protocol::envelope::EventType;
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch as watch_chan};
use tokio::time::Instant;

/// `initialize` and `session/new` get this long each; an engine that hangs there has not started.
pub const SETUP_STEP_TIMEOUT: Duration = Duration::from_secs(120);
/// The cancel written after a deadline or a stall gets this long to be written.
pub const CANCEL_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// The nudge stops once this many prompts in a row changed nothing in the tree.
pub const NUDGE_UNCHANGED_LIMIT: u32 = 2;
/// Resumes a silence gets before the person is asked (the recovery ladder's class 7: the cancel the driver writes at the stall, then one
/// resume of the same session). A run-wide count: a second silence anywhere restarts the engine while the automatic session is left,
/// and asks otherwise.
pub const SILENCE_RESUMES: u32 = 1;
/// After the cancel of a silence the engine's pipe is read until it has been quiet this long, so the answer to the cancelled prompt is
/// consumed before the resume is written.
pub const SETTLE_QUIET: Duration = Duration::from_secs(3);
/// The most the settling after a cancel may take, whatever the engine keeps writing.
pub const SETTLE_MAX: Duration = Duration::from_secs(15);
/// A prompt that a module sent after its interrupt and that the engine answered `end_turn` with no model call (usage all zero) and no update
/// within this long was not taken: the session was still unwinding the cancelled run and dropped it. It is sent once more.
pub const NOT_TAKEN_WITHIN: Duration = Duration::from_secs(5);

/// The prompt a module sent right after its interrupt, kept until its answer shows whether the engine took it.
struct Resend {
    text: String,
    /// Issue 1163: the module whose prompt it is.
    origin: Option<&'static str>,
    tool_calls: u64,
    sent: Instant,
}

/// Whether the engine took no part in the prompt: it answered `end_turn` with usage all zero, at once, and made no tool call. Usage
/// that is missing is no evidence either way.
fn not_taken(raw: &RawEnd, tool_calls: u64, sent: &Resend) -> bool {
    let zero = |u: &Usage| {
        u.input_tokens == 0
            && u.output_tokens == 0
            && u.cache_read_input_tokens == 0
            && u.cache_write_input_tokens == 0
    };
    matches!(&raw.watched, Watched::Done(Ok(d))
        if d.stop_reason == "end_turn" && d.usage.as_ref().is_some_and(zero))
        && tool_calls == sent.tool_calls
        && sent.sent.elapsed() < NOT_TAKEN_WITHIN
}

/// The follow-up the request may ask for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nudge {
    pub text: String,
    /// At least 1 (0 means no nudge and the caller passes `None`).
    pub max: u32,
}

/// What to send and how long to wait.
#[derive(Clone, Debug)]
pub struct PromptPlan {
    /// `git rev-parse --show-toplevel` of the worktree.
    pub cwd: String,
    /// The engine's profile name. The value the engine takes for a model on the ACP wire depends on it
    /// (`crate::engine::config::acp_model_value`); `model` stays the catalog id, the one the summary records.
    pub engine: String,
    /// The catalog id of the model the run starts on. The engine must report `acp_model_value(engine, model)` at `session/new`.
    pub model: String,
    /// The first prompt of the session, sent as it is. In the first session of a run it is the user's prompt as typed, after the harness's
    /// block on the delivery unless the run switched the block off.
    pub prompt: String,
    pub nudge: Option<Nudge>,
    /// The user's cancel, as the events response delivered it: once true, no follow-up prompt is sent.
    pub cancel: Option<tokio::sync::watch::Receiver<bool>>,
    /// From the moment the prompt is sent: the deadline less the time setup took.
    pub timeout: Duration,
    pub silence: Duration,
    /// What to do when the prompt ends in a provider failure ([`RetryPolicy::off`] sends the one prompt and nothing more).
    pub retry: RetryPolicy,
    /// The routes to switch to when the resumes on the model are spent (`None` or one route: no failover).
    pub failover: Option<FailoverPlan>,
    /// How many times the prompt is resumed on the same route after the engine ended it `cancelled` itself (`AGENTD_DIRECT_ENGINE_STOP_RESUMES`,
    /// default 1; 0 ends the run at the first such stop). Such a stop is the engine's own brake, never a provider failure: it switches
    /// nothing.
    pub engine_stop_resumes: u32,
}

/// Tells the nudge whether the tree changed: a fingerprint of HEAD and the working tree.
pub trait TreeProbe: Send + Sync {
    fn fingerprint(&self) -> Pin<Box<dyn Future<Output = String> + Send + '_>>;
}

/// The probe of a real run: HEAD and the hash of the work tree's content, made in a private repository of agentd's
/// ([`ScratchRepo`]) so the engine's repository is never written. A probe that cannot read the tree answers with a string no
/// other call returns, so an error is never read as "nothing changed".
#[derive(Debug)]
pub struct GitProbe {
    repo: std::path::PathBuf,
    scratch: Option<ScratchRepo>,
    errors: std::sync::atomic::AtomicU64,
    /// One reading at a time. The readings share the private repository's index, and the clean-up that follows a reading must
    /// not run beside the `git add` of another: a prune can remove an object that add has just written.
    flight: tokio::sync::Mutex<()>,
}

impl GitProbe {
    /// Makes the private repository under `agent_data`; when that fails every fingerprint is an error string.
    pub async fn open(agent_data: &std::path::Path, repo: &std::path::Path) -> Self {
        Self {
            repo: repo.to_path_buf(),
            scratch: ScratchRepo::new(agent_data, repo).await.ok(),
            errors: std::sync::atomic::AtomicU64::new(0),
            flight: tokio::sync::Mutex::new(()),
        }
    }

    /// Other marks for the clean-up of the private repository than those of a run (`snapshot::TidyMarks::RUN`); tests.
    #[must_use]
    pub fn with_tidy_marks(mut self, marks: crate::direct::snapshot::TidyMarks) -> Self {
        if let Some(scratch) = self.scratch.as_mut() {
            scratch.set_tidy_marks(marks);
        }
        self
    }

    /// Another limit for the clean-up of the private repository than `snapshot::TIDY_LIMIT`; tests.
    #[must_use]
    pub fn with_tidy_limit(mut self, limit: std::time::Duration) -> Self {
        if let Some(scratch) = self.scratch.as_mut() {
            scratch.set_tidy_limit(limit);
        }
        self
    }

    async fn tree(&self) -> Option<String> {
        let _one_at_a_time = self.flight.lock().await;
        let head = crate::workspace::git_with_env(&self.repo, &["rev-parse", "HEAD"], &[])
            .await
            .ok()?;
        let scratch = self.scratch.as_ref()?;
        let tree = scratch.tree().await.ok()?;
        // Each reading of a changed tree leaves the new versions of the changed files in `probe.git`, and nothing removed them.
        // The clean-up runs when the repository has grown by a mark; one that fails is logged once and fails no reading.
        scratch.tidy_logged().await;
        Some(format!("{head}\n{tree}"))
    }
}

impl TreeProbe for GitProbe {
    fn fingerprint(&self) -> Pin<Box<dyn Future<Output = String> + Send + '_>> {
        Box::pin(async move {
            match self.tree().await {
                Some(f) => f,
                None => format!(
                    "error-{}",
                    self.errors
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                ),
            }
        })
    }
}

/// A probe for a run with no nudge: the tree always looks changed.
#[derive(Debug)]
pub struct NoProbe;

impl TreeProbe for NoProbe {
    fn fingerprint(&self) -> Pin<Box<dyn Future<Output = String> + Send + '_>> {
        Box::pin(async { String::new() })
    }
}

/// How the driver ended, with what it learned on the way.
#[derive(Debug)]
pub struct DriverEnd {
    pub raw: RawEnd,
    pub session_id: Option<String>,
    /// The model id the engine reported back at `session/new`.
    pub pinned: Option<String>,
    pub usage: Option<Usage>,
    pub nudges_sent: u32,
    pub max_silent_gap_s: Option<u32>,
    /// When the first prompt was sent.
    pub prompt_started: Option<Instant>,
    /// Every try of the prompt when it was retried after a provider failure; empty for a run with one try.
    pub attempts: Vec<DirectAttempt>,
    /// Every confirmed switch of route or model; empty without failover or without a switch.
    pub switches: Vec<DirectSwitch>,
    /// The model the engine ended on, once it switched.
    pub final_model: Option<String>,
    /// What failover used and did; `Some` for a run that had failover routes.
    pub failover: Option<DirectFailoverNote>,
    /// Seconds every route had been down when the run ended, if it ended in such a stretch.
    pub outage_s: Option<u64>,
    /// Issue 1142: the seconds of the tries that the engine's own time limit ended, rounded once; `None` when none did.
    pub timed_out_s: Option<u64>,
    /// Every question the run asked its user and how it ended; empty for a run that never asked.
    pub interventions: Vec<DirectIntervention>,
    /// Every fresh session the run started.
    pub fresh_sessions: Vec<DirectFreshSession>,
    /// How the last stop followed a wait for the user: the sentence that leads the detail (`You chose to finish.`).
    pub input_note: Option<InputNote>,
    /// The facts of the last attempt when the run ended on the engine's own stop: the end sequence words that stop with them.
    pub engine_stop: Option<StopReport>,
    /// The channel of the user's answers, handed back: answers that arrive during the end sequence are acknowledged as ignored.
    pub late_answers: Option<LateAnswers>,
    /// A module of the seam ended the run (`TurnVote::Stop`): its words. The end sequence reads the run as "stopped" with this detail.
    pub hook_stop: Option<String>,
    /// The last stage ended on error -32603 while the session disk was short: the cause with its numbers. The end sequence reads
    /// the run as the harness's own stop that names the disk ([`crate::direct::classify::with_disk`]).
    pub disk_full: Option<crate::direct::disk::DiskFull>,
    /// The end sequence adds them to the detail ([`crate::direct::classify::with_off_list`]).
    pub off_list: Option<String>,
    /// Issue 1397: the last stage stopped at a content filter with no model left to move to. The end sequence names `ham continue` with a
    /// model in the detail ([`crate::direct::classify::with_continue_hint`]).
    pub content_filter_stop: bool,
    /// Issue 1512: the user's cancel came after a failure: the words of the failure ([`crate::direct::classify::with_cancel_followed`]).
    pub cancel_followed: Option<String>,
    /// Issue 1512: the time limit came between two tries: the words of the failure before it ([`crate::direct::classify::with_waiting`]).
    pub waiting: Option<String>,
    /// What the review round did, or why it did not run; `None` for a run without the stage loop.
    pub review: Option<DirectReview>,
    /// The engine's last message of the turn before the review round, when the round ran and the run did not fall back to that turn (the
    /// round's result is completed or cancelled, or it failed and the harness saw it change files: `review::puts_back_turn_before`, issue
    /// 1378): `raw.message` is then the last message of a later turn, and the summary keeps this one beside it (protocol 1.69.0). `None` for
    /// every other run.
    pub message_before_review: Option<String>,
}

/// A failure in the inner future: before the prompt (a setup failure) or during it.
pub(crate) struct Fail {
    pub(crate) setup: bool,
    pub(crate) stage: &'static str,
    pub(crate) err: AcpError,
    /// The failure was the start of a fresh session (not a setup failure of the run, and not the new session's first prompt).
    pub(crate) fresh_start: bool,
}

/// What the stages of one run learn and hand to the next.
pub(crate) struct Inner {
    pub(crate) session_id: Option<String>,
    pub(crate) pinned: Option<String>,
    pub(crate) usage: UsageTally,
    pub(crate) nudges: u32,
    pub(crate) prompt_started: Option<Instant>,
    pub(crate) attempts: Vec<DirectAttempt>,
    pub(crate) failover: FailoverRecord,
    /// Sessions of the engine so far (1 for the first).
    pub(crate) sessions: u32,
    /// The collector's count of begun prompts when the engine process that runs now was started: 0 for the first
    /// process, and the count at the restart for a process that a fresh session started anew (`fresh::start`, the one
    /// place that starts an engine process again). A fresh session that keeps the process leaves it as it is.
    pub(crate) process_began_at: u32,
    /// Issue 1035: the runs of the engine process that runs now that no begun prompt counts, as the rounds log numbered them
    /// when a fresh session kept the process: the log's highest run number then less the prompts begun in the process then,
    /// when it was above them. 0 for a new process and when no module read a number (`fresh::start` sets it in both places).
    pub(crate) runs_not_prompted: u32,
    /// Every fresh session the run started.
    pub(crate) fresh: Vec<DirectFreshSession>,
    /// The kind of the first send of the stage in progress: what a stalled try is recorded as.
    pub(crate) stage_kind: DirectAttemptKind,
}

impl Inner {
    fn new() -> Self {
        Self {
            session_id: None,
            pinned: None,
            usage: UsageTally::default(),
            nudges: 0,
            prompt_started: None,
            attempts: Vec::new(),
            failover: FailoverRecord::default(),
            sessions: 1,
            process_began_at: 0,
            runs_not_prompted: 0,
            fresh: Vec::new(),
            stage_kind: DirectAttemptKind::Prompt,
        }
    }

    /// The `session/prompt`s the driver has begun in the engine process that runs now: the collector's count less
    /// the prompts of the processes before it. The observer numbers the runs of one engine process from 1, so this is the
    /// count the question about an open round is put with ([`Hooks::round_open`]), with [`Self::process_runs`]. In a run
    /// whose engine was never started anew it is the collector's count. The collector's count only grows and
    /// `process_began_at` was read from it, so the count is never below it: a debug build asserts that, and the subtraction
    /// cannot go below zero.
    pub(crate) fn process_prompts(&self, collector: &DirectCollector) -> u32 {
        debug_assert!(collector.prompts_begun() >= self.process_began_at);
        collector
            .prompts_begun()
            .saturating_sub(self.process_began_at)
    }

    /// Issue 1035: the count the question about an open round is put with. It is the prompts begun in the engine process that
    /// runs now ([`Self::process_prompts`]) and the runs of that process that no prompt counts, as the rounds log numbered them
    /// when a fresh session kept the process (`runs_not_prompted`). After a change of session that kept the process it is the
    /// log's highest run number then (never below the prompts begun then) plus the prompts begun since. Rounds of the engine's
    /// own after the change are not in it.
    pub(crate) fn process_runs(&self, collector: &DirectCollector) -> u32 {
        self.process_prompts(collector)
            .saturating_add(self.runs_not_prompted)
    }

    /// Issue 1035: a fresh session keeps the engine process, and `highest` is the highest run number the modules read in the
    /// rounds log ([`Hooks::highest_run`]); `None` when none read one. A number above the count now raises the count to it; a
    /// number at or below it changes nothing, so a log that lags or was cut never lowers the count.
    pub(crate) fn session_kept_process(
        &mut self,
        collector: &DirectCollector,
        highest: Option<u64>,
    ) {
        let Some(highest) = highest else { return };
        let highest = u32::try_from(highest).unwrap_or(u32::MAX);
        let prompts = self.process_prompts(collector);
        if highest > prompts.saturating_add(self.runs_not_prompted) {
            self.runs_not_prompted = highest - prompts;
        }
    }
}

pub(crate) fn model_option(result: &Value) -> Option<Option<String>> {
    result
        .get("configOptions")
        .and_then(Value::as_array)
        .and_then(|opts| {
            opts.iter()
                .find(|o| o.get("id").and_then(Value::as_str) == Some("model"))
        })
        .map(|o| {
            o.get("currentValue")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

/// Issue 1198: the session's reasoning level from the answer of `session/new`: the current value of its option of the category
/// `thought_level` (ACP's category for a reasoning level), with that option as the way to change it. `None` without such an option.
pub fn session_effort(result: &Value) -> Option<crate::direct::failover::SessionEffort> {
    let option = result
        .get("configOptions")
        .and_then(Value::as_array)?
        .iter()
        .find(|o| o.get("category").and_then(Value::as_str) == Some("thought_level"))?;
    Some(crate::direct::failover::SessionEffort {
        level: option.get("currentValue")?.as_str()?.to_string(),
        config_id: option.get("id")?.as_str()?.to_string(),
    })
}

/// True when `message` says DONE as a word.
pub fn says_done(message: &str) -> bool {
    message
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w == "DONE")
}

/// Why a fresh session was started: agentd's own remedy for a saved conversation the provider rejects, a full context window or a dead
/// engine (`harness`), or the answer of the person (`user`), or of the later analyzer (`analyzer`). The word the `new-session` event carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionTrigger {
    Harness,
    User,
    Analyzer,
}

impl SessionTrigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Harness => "harness",
            Self::User => "user",
            Self::Analyzer => "analyzer",
        }
    }
}

/// One send of the run and what it needs around it. The first stage of every run is `Prompt(plan.prompt)`: setup (`initialize`,
/// `session/new`, the model pin) and the user's text byte for byte, after the harness's block on the delivery when the plan's prompt holds
/// one. Later stages exist only for a run that may ask its user what to do: they are started by an answer, or by agentd's
/// one automatic fresh session.
#[derive(Clone, Debug)]
pub enum Stage {
    /// A prompt in the live session: the user's first text, or what the person typed to continue.
    Prompt(String),
    /// The one resume of a silence: the fixed sentence in the same session after the cancel (a try of kind `resume`).
    Resume(String),
    /// The person chose another model: the engine is switched to `route` (`session/set_config_option`) and then gets `text`, or the
    /// fixed resume sentence when there is none.
    TryModel { route: Route, text: Option<String> },
    /// A new session in the same work tree. `restart` stops the engine process and starts it again first (a dead or hung engine, or a
    /// process that keeps its counters); `prompt` is the harness-written text (task, why it stopped, the user's words, the notes).
    FreshSession(FreshSpec),
}

/// Starts the engine process again with the launch it first had (same environment, rules, settings and credential socket). Used by a
/// fresh session when the engine is dead, hung, or keeps its counters between sessions; otherwise a fresh session is a `session/new`
/// in the live process.
pub trait Respawn: Send {
    type R: AsyncRead + Unpin + Send;
    type W: AsyncWrite + Unpin + Send;
    /// Stops the engine process (the group is killed after the grace), starts the same launch again and returns its pipes.
    fn respawn(&mut self) -> RespawnFuture<'_, Self::R, Self::W>;

    /// Where the digest of every stop is uploaded for the people who read the run later (`stop-digest-<n>.json`); `None` writes none.
    fn audit(&self) -> Option<Arc<dyn AuditSink>> {
        None
    }

    /// Issue 277: the end of the engine's error output as it stands now, read through the host's own handle and without the harness's own
    /// lines; the stop digest keeps it redacted. `None`, the default, keeps none.
    fn stderr_tail(&self) -> Option<String> {
        None
    }

    /// Looks for the engine's own sign that this launch's command time limit is in force. `None`: confirmed, or the engine gives no
    /// sign. `Some(sentence)`: not confirmed; the host has written its log line and the caller tells the run. Nothing ends.
    fn confirm(&mut self) -> BoxFuture<'_, Option<String>> {
        Box::pin(async { None })
    }

    /// Issue 277: whether agentd's own restart of a dead engine may load the session the run had into the new process (the switch
    /// `AGENTD_DIRECT_SESSION_LOAD`, on by default). `false`: every restart is a fresh session, as before.
    fn loads_sessions(&self) -> bool {
        true
    }
}

/// What a restart answers: the output and the input of the new engine process, or why it did not start.
pub type RespawnFuture<'a, R, W> = BoxFuture<'a, Result<(R, W), String>>;

/// The host of a run that cannot restart its engine (the tests of the old line, and every run without an answer window).
#[derive(Debug)]
pub struct NoRespawn<R, W>(std::marker::PhantomData<fn() -> (R, W)>);

impl<R, W> NoRespawn<R, W> {
    pub fn new() -> Self {
        Self(std::marker::PhantomData)
    }
}

impl<R, W> Default for NoRespawn<R, W> {
    fn default() -> Self {
        Self::new()
    }
}

impl<R: AsyncRead + Unpin + Send, W: AsyncWrite + Unpin + Send> Respawn for NoRespawn<R, W> {
    type R = R;
    type W = W;
    fn respawn(&mut self) -> RespawnFuture<'_, R, W> {
        Box::pin(async { Err("this run cannot restart its engine".to_string()) })
    }
}

/// The usage of a whole run: the sessions it ended plus the live one. A new session reports its counters from zero, so what the
/// earlier sessions used is kept apart and added.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsageTally {
    /// What the sessions that ended used.
    finished: Option<Usage>,
    /// The live session so far: the sum of what its prompts reported, else the latest streamed figure.
    session: Option<Usage>,
    /// The streamed figure that was already there when the live session began: it belongs to the session before.
    stale_streamed: Option<Usage>,
}

fn add_usage(a: Usage, b: Usage) -> Usage {
    Usage {
        input_tokens: a.input_tokens + b.input_tokens,
        output_tokens: a.output_tokens + b.output_tokens,
        cache_read_input_tokens: a.cache_read_input_tokens + b.cache_read_input_tokens,
        cache_write_input_tokens: a.cache_write_input_tokens + b.cache_write_input_tokens,
    }
}

impl UsageTally {
    /// A prompt of the live session was answered: `reported` is the usage its response carried, `streamed` the collector's latest figure.
    pub fn after_prompt(&mut self, reported: Option<Usage>, streamed: Option<Usage>) {
        let streamed = streamed.filter(|u| Some(*u) != self.stale_streamed);
        self.session = prompt_usage(self.session, reported, streamed);
    }

    /// A fresh session begins: what the live one used is final. `streamed_now` is the collector's figure at this moment, which the new
    /// session must not be credited with.
    pub fn new_session(&mut self, streamed_now: Option<Usage>) {
        self.finished = self.total();
        self.session = None;
        self.stale_streamed = streamed_now;
    }

    /// The whole run so far; `None` when nothing was reported.
    pub fn total(&self) -> Option<Usage> {
        match (self.finished, self.session) {
            (None, s) => s,
            (f, None) => f,
            (Some(f), Some(s)) => Some(add_usage(f, s)),
        }
    }
}

/// Runs the whole ACP exchange of a run with no answer window: [`run_direct_stages`] with one stage and no way to restart the engine.
pub async fn run_direct_prompt<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Arc<Activity>,
    plan: &PromptPlan,
    tree: &dyn TreeProbe,
) -> DriverEnd
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    run_direct_stages(
        client,
        collector,
        activity,
        plan,
        tree,
        None,
        &mut NoRespawn::new(),
    )
    .await
}

/// Runs the whole ACP exchange: the stage loop. The first stage is setup and the user's prompt. With `input` the run may go on: when a
/// stage ends in a way agentd cannot mend, the run's user is asked what to do, and the
/// answer starts the next stage. Without it the run ends after the first stage, as it always did. On a deadline or a stall it writes
/// `session/cancel` before it returns, so the engine can stop its tools; the caller closes the engine's stdin and reaps it.
pub async fn run_direct_stages<R, W, S>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Arc<Activity>,
    plan: &PromptPlan,
    tree: &dyn TreeProbe,
    input: Option<InputWiring>,
    host: &mut S,
) -> DriverEnd
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
    S: Respawn<R = R, W = W>,
{
    // Issue 274: an engine that runs a call it announces `pending` (the qualified engine under `--auto-approve true`) holds the silence clock
    // while such a call is open, as `in_progress` does for the others.
    activity.set_pending_runs(crate::engine::tools::engine_tools(&plan.engine).pending_runs);
    // A run that can ask its user what to do asks at the ladder's cap of fruitless prompts instead of holding until the deadline.
    let capped;
    let plan = if input.as_ref().is_some_and(|w| !w.policy.wait.is_zero())
        && plan.failover.as_ref().is_some_and(|f| !f.stop_at_cap)
    {
        let mut p = plan.clone();
        if let Some(f) = p.failover.as_mut() {
            f.stop_at_cap = true;
        }
        capped = p;
        &capped
    } else {
        plan
    };
    let mut inner = Inner::new();
    let started = Instant::now();
    // One absolute deadline for the whole run: every stage gets what is left of it, and a person's wait is inside it.
    let deadline = started + plan.timeout;
    collector.set_deadline(deadline);
    let mut machine = input.map(|w| Machine::new(w, started));
    // Issue 1301: the stage loop's context directory holds the request when the run wrote it there.
    if let Some(m) = &machine {
        let task = m.w.context.task_path();
        if task.is_file() {
            collector.keep_task_if_unset(task);
        }
    }
    let mut stage = Stage::Prompt(plan.prompt.clone());
    let mut first = true;
    let mut max_silent_gap_s: Option<u32> = None;
    let mut stops = 0u32;
    // The modules of the seam; empty for a run with none, and then nothing below is called.
    let hooks = collector.hooks().clone();
    let mut hook_stop: Option<String> = None;
    // The review round: one extra prompt after a delivery the engine called done. `round` is the round whose turn is in flight.
    let review = machine.as_ref().and_then(|m| m.w.review.clone());
    let mut round: Option<Round> = None;
    let mut round_ran = false;
    let mut review_note: Option<DirectReview> = None;
    // The work turn's last message, kept when the round's turn ends without putting that turn back.
    let mut message_before_review: Option<String> = None;
    // Why the round did not run, as the last end of the run found it (read when the run was about to end, not recomputed after the loop).
    let mut review_skipped: Option<&'static str> = None;
    // The files the harness counted at the last stage end: every way out of the loop passes the assignment below.
    let mut last_files: Option<u32>;
    // The prompt a module sent after its interrupt, until its answer is seen.
    let mut resend: Option<Resend> = None;
    // What the stop before this one hands on about its holds, and the session it
    // was handed on in: it is about the engine of that session and does not cross a change of the session.
    let mut before = HandedOn::default();
    let mut before_session = inner.sessions;
    let raw = loop {
        let limits = WatchLimits::new(
            deadline.saturating_duration_since(Instant::now()),
            plan.silence,
        );
        let rec = machine.as_ref().map(|m| m.w.rec.clone());
        let begun = collector.prompts_begun();
        // A stage is the engine at work, for the log line of a read cancel alone.
        let holding = activity.holding(HeldFor::Engine);
        let watched = if first {
            watch(
                exchange(client, collector, activity, plan, tree, &mut inner, host),
                limits,
                activity,
            )
            .await
        } else {
            watch(
                run_stage(
                    client,
                    collector,
                    activity,
                    plan,
                    tree,
                    &mut inner,
                    host,
                    rec.as_deref(),
                    &stage,
                ),
                limits,
                activity,
            )
            .await
        };
        drop(holding);
        first = false;
        // Read before anything is written to the engine: a write restarts the silence clock. The longest silence of any stage is kept;
        // a person's wait is never part of it.
        max_silent_gap_s = max_silent_gap_s.max(activity.max_silent_gap_s());
        let cancel_sent = activity.cancel_sent();
        // Issue 1512: whether the user's cancel was up when the stage ended, read before the driver writes and waits below.
        let cancel_up_at_end = plan.cancel.as_ref().is_some_and(|c| *c.borrow());
        let message = collector.final_message();
        // Issue 1489: whether that message is text the engine wrote after its last tool call; only a review round's end reads it.
        let closing = collector.final_is_closing();
        let (watched, setup_error, fresh_failed) = match watched {
            Watched::Done(Ok(done)) => (Watched::Done(Ok(done)), None, false),
            Watched::Done(Err(f)) => {
                let setup_error = f.setup.then(|| format!("{}: {}", f.stage, f.err));
                (Watched::Done(Err(f.err)), setup_error, f.fresh_start)
            }
            Watched::TimedOut => (Watched::TimedOut, None, false),
            // The tool-idle limit ended the stage: the cancel is written below, and the engine counts as unresponsive, so the
            // ladder starts it again like an engine that died.
            Watched::Stalled { silent } => match activity.take_tool_stuck() {
                Some(silent_s) => (
                    Watched::Done(Err(AcpError::ToolStuck { silent_s })),
                    None,
                    false,
                ),
                None => (Watched::Stalled { silent }, None, false),
            },
        };
        if matches!(
            watched,
            Watched::TimedOut
                | Watched::Stalled { .. }
                | Watched::Done(Err(AcpError::ToolStuck { .. }))
        ) && let Some(sid) = &inner.session_id
        {
            // Bounded: an engine that reads nothing must not hold the end of the run.
            let _ = tokio::time::timeout(
                CANCEL_WRITE_TIMEOUT,
                client.notify("session/cancel", json!({ "sessionId": sid })),
            )
            .await;
        }
        // Issue 1512: a stage that ended by itself does not wait for another try; a hand-over says so below.
        if !matches!(watched, Watched::TimedOut) {
            inner.failover.stage.waiting = None;
        }
        let mut raw = RawEnd {
            watched,
            cancel_sent,
            message,
            setup_error,
        };
        // Issue 1512: the user's cancel was up when the prompt ended. The client recorded that with the engine's answer; an end that is a limit
        // of the harness was read as it came. An `end_turn` is judged below, after the driver looked whether the engine works on by itself.
        let cancel_first = match &raw.watched {
            Watched::TimedOut
            | Watched::Stalled { .. }
            | Watched::Done(Err(AcpError::ToolStuck { .. })) => cancel_up_at_end,
            // The stage sent no prompt whose end the client could record: the setup failed, a fresh session could not start, or the engine refused
            // the model the person chose.
            _ if collector.prompts_begun() == begun => cancel_up_at_end,
            Watched::Done(_) => activity.cancel_came_first(),
        };
        if cancel_first
            && !matches!(&raw.watched, Watched::Done(Ok(d)) if d.stop_reason == "end_turn")
        {
            user_cancel_first(&mut raw);
        }
        // A module's prompt after its interrupt that the engine did not take (it was still unwinding the cancelled run): once more, after the
        // pipe is quiet. The answer of the second try is judged as any answer is.
        if let Some(sent) = resend.take()
            && not_taken(&raw, collector.tool_calls(), &sent)
            && deadline > Instant::now()
            && !plan.cancel.as_ref().is_some_and(|c| *c.borrow())
        {
            collector.hooks().event(&Event::Ladder(LadderEvent::Notify {
                reason: "prompt_not_taken",
                detail: "the engine answered the prompt at once without a model call; it is sent once more",
            }));
            settle_after_cancel(client, collector).await;
            collector.set_prompt_origin(sent.origin);
            stage = Stage::Prompt(sent.text);
            continue;
        }
        // The work tree as it is now, measured once through agentd's private repository: the digest of this stop and the assessment read it.
        let mut files = match &machine {
            Some(m) => {
                m.w.tree
                    .changed_files(MAX_NEEDS_INPUT_FILES)
                    .await
                    .map(|c| c.total)
            }
            None => None,
        };
        stops += 1;
        write_stop_digest(
            host.audit(),
            host.stderr_tail(),
            collector,
            &raw,
            files,
            stops,
            &inner,
            plan,
            started,
            machine
                .as_ref()
                .map_or("the engine", |m| m.w.engine_label.as_str()),
            None,
        )
        .await;
        last_files = files;
        // The stage that just ended was the review round's: it is judged here, once. The answer window is not asked about it (a failed round
        // must not turn into a question for the user), the modules are asked about a round that ended with a message after its last tool call as about
        // any turn, and about
        // a failed one not at all: its session may be dead or still working, and the turn before the round stands unless the round changed
        // files (issue 1378, `end_round`). The round never repeats.
        let (round_ended, round_failed) = match (round.take(), review.as_ref()) {
            (Some(r), Some(rp)) => {
                let rec = machine.as_ref().map(|m| m.w.rec.clone());
                let (note, before) =
                    end_round(r, rp, &mut raw, closing, plan, &inner, tree, rec.as_deref()).await;
                let failed = note.result.as_deref() == Some(REVIEW_FAILED);
                review_note = Some(note);
                message_before_review = before;
                (true, failed)
            }
            _ => (false, false),
        };
        // The modules vote first: a prompt they propose or a stop they ask for comes before anything the driver would do next. A module
        // that votes `Wait` keeps the run open while the engine works by itself (the goal loop): the pipe is read, the deadline, the
        // silence limit and the user's cancel apply, and the modules are asked again. A module that votes `WaitIdle` keeps the run open
        // for a wait of its own: the pipe is read and the modules are asked again, and the driver does not take the engine to
        // be at work ([`Held`]).
        if !hooks.is_empty() && !round_failed {
            // A fresh session began since the stop before. What that stop handed on was about the engine of its session
            // (it worked by itself, a prompt went out to it while it worked, the driver held the run for a wait of a module's
            // own). The engine of the new session has answered its own first prompt, and nothing is known of it yet: this stop
            // starts with nothing handed on. A work hold of the session before would make the user's cancel in the new
            // session's claim wait the user's stop, with `session/cancel` written to an engine that has ended its turn.
            // For the read-only question about an open round this stop is a first stop, as the first stop of the run
            // is: the driver has held the run at no stop of this session yet and has heard nothing of its engine's own work.
            // A cancel that is up before its first ask is asked about.
            let new_session = inner.sessions != before_session;
            if new_session {
                before = HandedOn::default();
            }
            let first_stop = stops == 1 || new_session;
            let mut held = Held::default();
            let vote = loop {
                let classified = classify_stage(&raw, files, collector, &inner.failover.stage);
                let (voted, idle_dropped) = consult(
                    &hooks,
                    false,
                    false,
                    false,
                    &raw,
                    &classified,
                    files,
                    stops,
                    &inner,
                    collector,
                    activity,
                    plan,
                    deadline,
                )
                .await;
                let (until, working) = match &voted {
                    Some(TurnVote::Wait { until }) => (*until, true),
                    Some(TurnVote::WaitIdle { until }) => (*until, false),
                    _ => {
                        // With: no vote came back about an answered prompt because the user's cancel was up (before the
                        // modules could be asked, or when their vote came back), and the engine was working by itself when the driver
                        // last looked.
                        // No prompt is open, so nothing has made the stop the user's: the run ends for the
                        // cancel as a hold ends for it.
                        // The run's deadline where has the cancel, at a stop where the engine may still work by itself
                        // (the driver held the run at this stop, or the stop before was held and ended with a prompt the modules
                        // voted at its turn end). The question found no time left (the deadline passed after the hold's last clock
                        // read), or its vote came back after the deadline and was dropped: the run ends for the deadline as a hold
                        // ends for it. The rule of both is `NoWait::end`. The clock is read before the cancel, as a hold reads them.
                        // "held" in both means held for an engine at work. A hold for a wait that is not work comes here
                        // too when it meets the cancel or the deadline, and counts for neither: the engine had ended its turn.
                        let deadline_passed = deadline <= Instant::now();
                        let cancel_up = plan.cancel.as_ref().is_some_and(|c| *c.borrow());
                        let answered = matches!(&raw.watched, Watched::Done(Ok(done)) if done.stop_reason != "cancelled");
                        // The user's cancel is up at the first stop of the run, about a
                        // prompt the engine answered by itself and no cancel was written to. The driver has held the run at no
                        // stop of that engine's session yet, so it has heard nothing of the engine's own work, and no vote came
                        // back. A module that watches the engine's own rounds says, without changing anything, whether one is
                        // open now ([`Hooks::round_open`]). If one is, the engine is at work by itself, and the run ends for
                        // the cancel as it does after a hold. If none is, the engine ended its turn and is not seen at work:
                        // the run keeps the outcome of the answered prompt, as before.
                        // The question carries the count of the prompts begun in the engine process that runs now
                        // ([`Inner::process_prompts`]). A first prompt that the retry ladder resumed, or that a nudge followed,
                        // is another `session/prompt` inside this stop, answered by a later run of the engine. Each begun
                        // prompt may have started one run, so the module takes only a start numbered above the count for a
                        // round the engine started by itself. The observer numbers the runs of one engine process from 1.
                        // So a fresh session that started the engine anew starts the count anew, and one that kept
                        // the process leaves the count as it is.
                        // The question is also put at a later stop where the driver held the run, at this stop or the stop
                        // before, for nothing but waits that were not work ([`Held::may_ask_about_a_round`]): there the hold says
                        // nothing about the engine, and a round of its own that is open is still the user's to stop. A wait
                        // that is not work which a module voted at this stop and which came back after the cancel counts here
                        // like a hold for it: the vote is dropped and the run is not held, but the claim wait was on, and a
                        // round that opened inside that one ask is asked about before the run keeps the engine's outcome.
                        // The count can be too low after a round of the engine's own in the same engine process: the answer
                        // may be yes until the end line of the driver's own run is written.
                        let looked = Held {
                            at_all: held.at_all || idle_dropped,
                            ..held
                        };
                        let round_open = looked.may_ask_about_a_round(first_stop, before)
                            && voted.is_none()
                            && cancel_up
                            && answered
                            && !raw.cancel_sent
                            && hooks.round_open(inner.process_runs(collector));
                        let stop = NoWait {
                            no_vote: voted.is_none(),
                            worked_alone: held.working || before.worked_alone || round_open,
                            still_alone: held.working || before.prompted_alone,
                            answered,
                            cancel_up,
                            cancel_sent: raw.cancel_sent,
                            deadline_passed,
                        };
                        if let Some(end) = stop.end() {
                            if end.write_cancel {
                                write_cancel(client, inner.session_id.as_deref()).await;
                            }
                            raw.watched = match end.stop {
                                OwnStop::User => {
                                    // Marked as sent, as a hold marks the user's cancel it wrote. Issue 1026: no answer is waited
                                    // for here, and the detail says what happened: the cancel written now with no prompt open, or
                                    // the cancel written to the prompt that the working engine answered.
                                    if end.write_cancel {
                                        activity.cancel_written();
                                        Watched::Done(Err(AcpError::CancelWithNoPromptOpen))
                                    } else {
                                        Watched::Done(Err(AcpError::CancelAnsweredAtWork))
                                    }
                                }
                                OwnStop::TimeLimit => Watched::TimedOut,
                            };
                            raw.cancel_sent = activity.cancel_sent();
                            raw.message = collector.final_message();
                        }
                        break voted;
                    }
                };
                held.hold(working);
                // What this hold is for, for the log line of a read cancel alone.
                let holding = activity.holding(HeldFor::of_hold(working));
                let ended = hold(
                    client,
                    collector,
                    activity,
                    plan,
                    inner.session_id.as_deref(),
                    deadline,
                    until,
                    working,
                )
                .await;
                drop(holding);
                match ended {
                    // What the engine said while the run was held is the run's last message.
                    Hold::Again => raw.message = collector.final_message(),
                    Hold::Ended(watched) => {
                        raw.watched = watched;
                        raw.cancel_sent = activity.cancel_sent();
                        raw.message = collector.final_message();
                        break None;
                    }
                }
            };
            before = held.hand_on(matches!(vote, Some(TurnVote::Prompt(_))));
            before_session = inner.sessions;
            if held.at_all {
                // The tree may have changed while the run was held: the engine worked, or the harness could not see whether it did.
                files = match &machine {
                    Some(m) => {
                        m.w.tree
                            .changed_files(MAX_NEEDS_INPUT_FILES)
                            .await
                            .map(|c| c.total)
                    }
                    None => None,
                };
                last_files = files;
            }
            match vote {
                Some(TurnVote::Prompt(text)) => {
                    // Issue 1163: the stage's first prompt names the module whose vote it is.
                    let origin = hooks.prompt_origin();
                    collector.set_prompt_origin(origin);
                    // The prompt follows a module's interrupt: the engine may still be unwinding the cancelled run. The pipe is read
                    // until it is quiet before the prompt is written, and the prompt is kept to be sent again if the engine drops it.
                    if activity.interrupted() {
                        settle_after_cancel(client, collector).await;
                        resend = Some(Resend {
                            text: text.clone(),
                            origin,
                            tool_calls: collector.tool_calls(),
                            sent: Instant::now(),
                        });
                    }
                    stage = Stage::Prompt(text);
                    continue;
                }
                Some(TurnVote::Stop { detail }) => {
                    hook_stop = Some(detail);
                    break raw;
                }
                // Issue 461: the stop a module hands to the question rule. A run that cannot ask (no answer window) ends here as for a
                // `Stop`, and so does a stage that does not classify as `stopped_no_changes`.
                // A run that can ask goes on to `after_stage`, which asks when its rule asks, and the seal ends the run otherwise.
                // Issue 1338: a stop on a choice (the module's line names options, `Hooks::asks_to_choose`) asks also after a stage that
                // changed a file and ended with a message (`reported_done`).
                Some(TurnVote::StopUnlessAsked { detail })
                    if machine.as_ref().is_none_or(|m| m.w.policy.wait.is_zero())
                        || !matches!(
                            (
                                classify_stage(&raw, files, collector, &inner.failover.stage)
                                    .outcome,
                                hooks.asks_to_choose(),
                            ),
                            (DirectOutcome::StoppedNoChanges, _)
                                | (DirectOutcome::ReportedDone, true)
                        ) =>
                {
                    hook_stop = Some(detail);
                    break raw;
                }
                _ => {}
            }
        }
        if cancel_first {
            user_cancel_first(&mut raw);
        }
        // Issue 1493: no module sent the prompt that a handed-over retry chain waits for. With the user's cancel up that is the user's stop, as
        // in the ladder's wait: the run would have gone on. Issue 1512: with the time limit reached it is the time limit's, as there, so
        // the next session of the run follows. Else the chain waits for the next prompt of this session, whichever it is.
        // The same holds with no failure before it: a module's interrupt ended the prompt, and the time ran out before the prompt it was made for.
        let cut = activity.interrupted()
            && match &raw.watched {
                Watched::Done(Ok(d)) => d.stop_reason == "cancelled",
                Watched::Done(Err(e)) => matches!(e, AcpError::CancelIgnored),
                _ => false,
            };
        let handed = inner.failover.handed.as_ref();
        if handed.is_some() || cut {
            let failure = handed.and_then(|h| h.failure.clone());
            let cancel_up = plan.cancel.as_ref().is_some_and(|c| *c.borrow());
            if handed.is_some() && cancel_up && matches!(raw.watched, Watched::Done(Err(_))) {
                inner.failover.stage.cancel_followed = failure;
                write_cancel(client, inner.session_id.as_deref()).await;
                activity.cancel_written();
                raw.watched = Watched::Done(Err(AcpError::CancelWithNoPromptOpen));
                raw.cancel_sent = true;
            } else if !cancel_up && deadline <= Instant::now() {
                inner.failover.stage.waiting = failure;
                raw.watched = Watched::TimedOut;
                raw.cancel_sent = false;
                // The digest of this stop was written before the modules were asked, with the cancel as its end. A provider error it holds stays.
                if cut {
                    write_stop_digest(
                        host.audit(),
                        host.stderr_tail(),
                        collector,
                        &raw,
                        files,
                        stops,
                        &inner,
                        plan,
                        started,
                        machine
                            .as_ref()
                            .map_or("the engine", |m| m.w.engine_label.as_str()),
                        None,
                    )
                    .await;
                }
            }
        }
        let finished = match machine.as_mut() {
            None => true,
            Some(_) if round_ended => true,
            Some(m) => match m
                .after_stage(
                    client,
                    collector,
                    activity,
                    plan,
                    &mut inner,
                    &mut raw,
                    files,
                    deadline,
                    fresh_failed,
                )
                .await
            {
                After::Finish => true,
                After::Run(next) => {
                    collector.set_prompt_origin(None);
                    stage = next;
                    false
                }
            },
        };
        if !finished {
            continue;
        }
        // Everything else says the run is over: the one atomic last question of the modules, before the run is sealed. After a failed review round
        // nothing is sent into the session: a late message stays undelivered, as it does when any turn fails. Issue 1360: when the review round
        // follows this question (the round's own rule, with no module stop yet), the modules are asked it as the question before the round, and
        // the messages module leaves admission open for the round; the question after the round seals.
        if !hooks.is_empty() && !round_failed {
            let round_next = matches!(&raw.watched, Watched::Done(Ok(_)))
                && review.as_ref().is_some_and(|rp| {
                    machine.is_some()
                        && !round_ran
                        && skip_reason(&Gate {
                            mode: rp.mode,
                            hook_stop: hook_stop.is_some(),
                            cancelled: plan.cancel.as_ref().is_some_and(|c| *c.borrow()),
                            stop_message: hooks.answered_stop(),
                            raw: &raw,
                            files,
                            left: deadline.saturating_duration_since(Instant::now()),
                            guard: rp.guard,
                        })
                        .is_none()
                });
            let classified = classify_stage(&raw, files, collector, &inner.failover.stage);
            // Issue 1354: with the check hold this last seal is the seal of the hold, which leaves admission open; the real seal follows
            // the hold.
            let check = machine.as_ref().and_then(|m| m.w.check.clone());
            let holds = check.is_some() && !round_next;
            // Protocol 1.90.0 (issue 1393): a module that still holds a message it will send (its branch is being staged) says so with
            // `seal_hold` after a seal that voted `Done`. The run is kept open for its pause, as for a wait that is not work, and the seal
            // is asked again, until the module has nothing to wait for, the user cancels or the deadline passes. As for the check hold
            // below, only that vote opens the hold: `None` (no module was asked: an unanswered prompt, a setup error, the user's cancel,
            // no time left) ends as on the base, and the close names the message not delivered.
            let sealed_vote = loop {
                let voted = consult(
                    &hooks,
                    true,
                    round_next,
                    holds,
                    &raw,
                    &classified,
                    files,
                    stops,
                    &inner,
                    collector,
                    activity,
                    plan,
                    deadline,
                )
                .await
                .0;
                let open =
                    !plan.cancel.as_ref().is_some_and(|c| *c.borrow()) && deadline > Instant::now();
                if matches!(voted, Some(TurnVote::Done))
                    && open
                    && let Some(until) = hooks.seal_hold()
                {
                    match hold(
                        client,
                        collector,
                        activity,
                        plan,
                        inner.session_id.as_deref(),
                        deadline,
                        until,
                        false,
                    )
                    .await
                    {
                        Hold::Again => continue,
                        Hold::Ended(watched) => {
                            raw.watched = watched;
                            raw.cancel_sent = activity.cancel_sent();
                            raw.message = collector.final_message();
                            break None;
                        }
                    }
                }
                break voted;
            };
            match sealed_vote {
                Some(TurnVote::Prompt(text)) => {
                    collector.set_prompt_origin(hooks.prompt_origin());
                    stage = Stage::Prompt(text);
                    continue;
                }
                Some(TurnVote::Stop { detail }) => hook_stop = Some(detail),
                // Issue 461: the module's stop that the question rule went before. The run ends with the module's words alone, as a run with
                // no answer window ends: the lead sentence of the question's end (the person's finish, a window nobody answered) is left out.
                Some(TurnVote::StopUnlessAsked { detail }) => {
                    hook_stop = Some(detail);
                    if let Some(m) = machine.as_mut()
                        && matches!(
                            m.note,
                            Some(InputNote::ChoseFinish | InputNote::NobodyAnswered { .. })
                        )
                    {
                        m.note = None;
                    }
                }
                // Issue 1354: every module voted at the run's last seal that the run is over (the seal after the review round when one
                // runs, else the only seal). With `checkWaitS` the run holds here for one check result from its owner. The review round's
                // own seal comes first: a round still due is asked before the hold. Only that vote opens the hold;
                // `None` (no module was asked: an unanswered prompt, a setup error, the user's cancel, no time left) ends as on the base.
                Some(TurnVote::Done) if holds => {
                    if let Some(c) = check {
                        let rec = machine.as_ref().map(|m| m.w.rec.clone());
                        match check_hold(
                            client,
                            collector,
                            activity,
                            plan,
                            &inner,
                            &raw,
                            files,
                            stops,
                            deadline,
                            &c,
                            rec.as_deref(),
                        )
                        .await
                        {
                            CheckHeld::Prompt(text) => {
                                collector.set_prompt_origin(hooks.prompt_origin());
                                stage = Stage::Prompt(text);
                                continue;
                            }
                            CheckHeld::Stop(detail) => hook_stop = Some(detail),
                            CheckHeld::Cancelled => {
                                activity.cancel_written();
                                raw.watched = Watched::Done(Ok(PromptDone {
                                    stop_reason: "cancelled".into(),
                                    usage: None,
                                }));
                                raw.cancel_sent = true;
                                raw.message = collector.final_message();
                                break raw;
                            }
                            CheckHeld::Ended(watched) => {
                                raw.watched = watched;
                                raw.cancel_sent = activity.cancel_sent();
                                raw.message = collector.final_message();
                                break raw;
                            }
                            CheckHeld::Done => {
                                // The real seal: as at any seal, a message that is pending goes out and only a seal closes admission.
                                // Issue 1515: a module that still holds a message it will send keeps the run open here too (`seal_hold`).
                                let voted = loop {
                                    let classified = classify_stage(
                                        &raw,
                                        files,
                                        collector,
                                        &inner.failover.stage,
                                    );
                                    let voted = consult(
                                        &hooks,
                                        true,
                                        false,
                                        false,
                                        &raw,
                                        &classified,
                                        files,
                                        stops,
                                        &inner,
                                        collector,
                                        activity,
                                        plan,
                                        deadline,
                                    )
                                    .await
                                    .0;
                                    let open = !plan.cancel.as_ref().is_some_and(|c| *c.borrow())
                                        && deadline > Instant::now();
                                    let until = hooks
                                        .seal_hold()
                                        .filter(|_| open && matches!(voted, Some(TurnVote::Done)));
                                    let Some(until) = until else {
                                        break voted;
                                    };
                                    match hold(
                                        client,
                                        collector,
                                        activity,
                                        plan,
                                        inner.session_id.as_deref(),
                                        deadline,
                                        until,
                                        false,
                                    )
                                    .await
                                    {
                                        Hold::Again => {}
                                        Hold::Ended(watched) => {
                                            raw.watched = watched;
                                            raw.cancel_sent = activity.cancel_sent();
                                            raw.message = collector.final_message();
                                            break None;
                                        }
                                    }
                                };
                                match voted {
                                    Some(TurnVote::Prompt(text)) => {
                                        collector.set_prompt_origin(hooks.prompt_origin());
                                        stage = Stage::Prompt(text);
                                        continue;
                                    }
                                    Some(
                                        TurnVote::Stop { detail }
                                        | TurnVote::StopUnlessAsked { detail },
                                    ) => hook_stop = Some(detail),
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        // Nothing else is pending: the review round. One extra prompt in the same session when the engine ended its turn with a message
        // and the harness counted a changed file; the rule is `review::skip_reason`, and a round that does not run is recorded after the loop.
        if let (Some(rp), Some(m)) = (review.as_ref(), machine.as_ref())
            && !round_ran
        {
            let gate = Gate {
                mode: rp.mode,
                hook_stop: hook_stop.is_some(),
                cancelled: plan.cancel.as_ref().is_some_and(|c| *c.borrow()),
                stop_message: hooks.answered_stop(),
                raw: &raw,
                files,
                left: deadline.saturating_duration_since(Instant::now()),
                guard: rp.guard,
            };
            let why = skip_reason(&gate);
            review_skipped = why;
            // The rule lets a round through only after a clean end of a turn, which is an answered prompt.
            if why.is_none()
                && let Watched::Done(Ok(done)) = &raw.watched
            {
                let base_dir = m.w.context.path().parent().map(|agent_data| {
                    crate::direct::report::base::dir_for(agent_data, &plan.engine)
                });
                let (prompt, started_round) = begin_round(
                    rp,
                    base_dir.as_deref(),
                    &*m.w.tree,
                    &raw,
                    done.clone(),
                    files,
                    &inner,
                    tree,
                )
                .await;
                m.w.rec.record(
                    EventType::TurnProgress,
                    json!({
                        "turn": DIRECT_TURN,
                        "kind": "review-round",
                        "phase": "start",
                        "text": format!(
                            "The harness asks {} to review its own delivery once, as the maintainer who must merge it.",
                            m.w.engine_label
                        ),
                    }),
                );
                round = Some(started_round);
                round_ran = true;
                collector.set_prompt_origin(None);
                stage = Stage::Prompt(prompt);
                continue;
            }
        }
        break raw;
    };
    if let Some(sid) = &inner.session_id {
        hooks.event(&Event::SessionEnded(SessionEnded {
            session_id: sid,
            number: inner.sessions,
            why: SessionEnd::RunEnded,
        }));
    }
    // A module ended the run at the last stop: that stop's digest is written again with the module's end, the one the end sequence and the
    // summary record (`stopped_by_module`), so the last digest, `summary.json` and the label read one result.
    if let Some(detail) = &hook_stop {
        write_stop_digest(
            host.audit(),
            host.stderr_tail(),
            collector,
            &raw,
            last_files,
            stops,
            &inner,
            plan,
            started,
            machine
                .as_ref()
                .map_or("the engine", |m| m.w.engine_label.as_str()),
            Some(stopped_by_module(detail)),
        )
        .await;
    }
    let engine_stop = engine_stop_of(&raw, collector);
    // The last stage's cause: a stage that began later (the person's message) starts its facts over.
    let disk_full = inner.failover.stage.disk_full.take();
    let off_list = inner.failover.stage.off_list.take();
    let content_filter_stop = std::mem::take(&mut inner.failover.stage.content_filter_stop);
    // Issue 1512: a failure or an own stop of the engine ended the run, and the user's cancel came after it. A turn the engine ended itself
    // says nothing of a later cancel, as before.
    let cancel_followed = inner.failover.stage.cancel_followed.take().or_else(|| {
        let last = inner.attempts.last().and_then(|a| a.detail.clone());
        let stopped = !raw.cancel_sent
            && matches!(&raw.watched, Watched::Done(Ok(d)) if d.stop_reason != "end_turn");
        ((ended_in_failure(&raw) || stopped) && plan.cancel.as_ref().is_some_and(|c| *c.borrow()))
            .then(|| last.unwrap_or_default())
    });
    let waiting = inner.failover.stage.waiting.take();
    if waiting.is_some() {
        crate::direct::retry::note_answer(
            &mut inner.attempts,
            inner.failover.answered_in,
            inner.failover.worked_well_in,
        );
    }
    // A round that was not sent is recorded with the first rule that stopped it, read from how the run ended.
    let review_note = review_note.or_else(|| {
        review.as_ref().map(|rp| {
            let reason = review_skipped.unwrap_or_else(|| {
                // The run ended before the loop came to its last question (a module's stop at a turn end): read the rule from how it ended.
                let gate = Gate {
                    mode: rp.mode,
                    hook_stop: hook_stop.is_some(),
                    cancelled: plan.cancel.as_ref().is_some_and(|c| *c.borrow()),
                    stop_message: hooks.answered_stop(),
                    raw: &raw,
                    files: last_files,
                    left: deadline.saturating_duration_since(Instant::now()),
                    guard: rp.guard,
                };
                skip_reason(&gate).unwrap_or(REVIEW_SKIP_NOT_DONE)
            });
            DirectReview::skipped(reason)
        })
    });
    let (interventions, input_note, late_answers) = match machine {
        Some(m) => (
            m.interventions,
            m.note,
            Some(LateAnswers::new(
                m.w.instructions,
                m.answered,
                m.w.engine_label,
                m.w.rec,
            )),
        ),
        None => (Vec::new(), None, None),
    };
    DriverEnd {
        raw,
        session_id: inner.session_id,
        pinned: inner.pinned,
        usage: inner.usage.total().or(collector.usage()),
        nudges_sent: inner.nudges,
        max_silent_gap_s,
        prompt_started: inner.prompt_started,
        // A run with one try lists none.
        attempts: if inner.attempts.len() > 1 {
            inner.attempts
        } else {
            Vec::new()
        },
        failover: plan
            .failover
            .as_ref()
            .filter(|f| f.routes.len() > 1)
            .map(|f| inner.failover.note(f)),
        outage_s: inner.failover.outage_s(),
        timed_out_s: inner
            .failover
            .timed_out
            .map(|d| u64::try_from(d.as_millis().saturating_add(500) / 1000).unwrap_or(u64::MAX)),
        final_model: inner.failover.final_model,
        switches: inner.failover.switches,
        interventions,
        fresh_sessions: inner.fresh,
        input_note,
        engine_stop,
        late_answers,
        hook_stop,
        disk_full,
        off_list,
        content_filter_stop,
        cancel_followed,
        waiting,
        review: review_note,
        message_before_review,
    }
}

/// What the driver knows of its holds at one stop. The two facts are kept apart: a module may ask for the run to be kept
/// open while the engine works by itself ([`TurnVote::Wait`]) or for a wait of its own in which the engine is not seen at work
/// ([`TurnVote::WaitIdle`]: the goal module's wait for a sign that the engine claimed the goal).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    /// The driver held the run at this stop, for a wait of either kind. Read for the work tree, which is measured again.
    pub at_all: bool,
    /// One of those holds was for a module that said the engine works by itself. Every rule that takes a hold for an engine at
    /// work reads this.
    pub working: bool,
}

/// What a stop hands to the next about its holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HandedOn {
    /// With: the driver held the run at the stop before, because a module said that the engine worked by itself (the
    /// goal loop's follow-up rounds).
    pub worked_alone: bool,
    /// And that stop ended with a prompt the modules voted at its turn end, which went out to the working engine, so the
    /// engine may still be working by itself at this one. A held stop that the modules ended with no such prompt may be followed
    /// by a prompt to an engine whose own work is over: a stage the machine starts (a person's answer), the review round, or a
    /// prompt of the modules' last question.
    pub prompted_alone: bool,
    /// The driver held the run at the stop before, and only for waits that were not the engine at work.
    pub looked: bool,
}

impl Held {
    /// The driver holds the run once more at this stop; `working` when the vote was a [`TurnVote::Wait`].
    pub fn hold(&mut self, working: bool) {
        self.at_all = true;
        self.working |= working;
    }

    /// What the next stop is told. `prompted`: this stop ended with a prompt the modules voted at its turn end. A stop that was
    /// held only for waits that were not work hands on no work: the next stop inherits nothing from it.
    pub fn hand_on(self, prompted: bool) -> HandedOn {
        HandedOn {
            worked_alone: self.working,
            prompted_alone: self.working && prompted,
            looked: self.at_all && !self.working,
        }
    }

    /// Whether the driver may ask its modules if a round of the engine's own is open, as far as the
    /// holds say. Never where the driver took the engine to be at work (a work hold at this stop or the stop before): there the
    /// run ends for the cancel without the question. Else at a first stop,
    /// and at a later stop only where the driver held the run, at this stop or the stop
    /// before, for nothing but waits that were not work.
    pub fn may_ask_about_a_round(self, first_stop: bool, before: HandedOn) -> bool {
        !(self.working || before.worked_alone) && (first_stop || self.at_all || before.looked)
    }
}

/// What the driver knows at a stop when the question of the turn end brought no wait: the facts its own end of the run is decided
/// from ([`NoWait::end`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoWait {
    /// No vote came back at all: the modules were not asked (among the reasons of `consult`: the user's cancel was up, or no time
    /// was left), or their vote came back after the user's cancel or the deadline and was dropped.
    pub no_vote: bool,
    /// The engine was working by itself when the driver last looked: the driver held the run at this stop, or at the stop before,
    /// for a module that said so. Or,
    /// with the user's cancel up, a module that was handed the count of begun prompts sees a round of the engine's
    /// own open now.
    pub worked_alone: bool,
    /// As far as the driver knows the engine still works by itself: the driver held the run at this stop, or it held the run at the
    /// stop before and that stop ended with a prompt the modules voted at its turn end, which went out to the working engine. Not
    /// so after a held stop that the modules ended with no such prompt, until the driver holds the run again: the prompt of this
    /// stop is then a stage the machine started (a person's answer), the review round, or a prompt of the modules' last question.
    /// It implies `worked_alone`.
    pub still_alone: bool,
    /// The engine answered the prompt of this stop, and not as `cancelled`: a prompt that a module's interrupt ended is not this
    /// case, so the cancel a module wrote is never followed by a second one here.
    pub answered: bool,
    /// The user's cancel is up.
    pub cancel_up: bool,
    /// `session/cancel` was already written to the prompt of this stop.
    pub cancel_sent: bool,
    /// The run's deadline has passed.
    pub deadline_passed: bool,
}

/// Why the driver ends a run itself at a stop where no prompt is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnStop {
    /// The user's cancel: the run reads as the user's stop, as when a hold ends for it.
    User,
    /// The run's deadline: the run reads as a prompt that reached the time limit, as when a hold ends for it.
    TimeLimit,
}

/// The end the driver makes itself at such a stop, as a hold makes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnEnd {
    pub stop: OwnStop,
    /// `session/cancel` is written to the engine first. `false` only when it was written to the prompt of this stop already: it is
    /// never written a second time for one end.
    pub write_cancel: bool,
}

impl NoWait {
    /// The driver's own end of the run at this stop, or `None` when the vote stands as it came back.
    ///
    /// No vote came back about an answered prompt, and the engine was working by itself when the driver last looked. No prompt is
    /// open, so nothing has made the stop the user's or the time limit's: the driver ends the run as a hold ends it.
    ///
    /// The user's cancel comes first. The cancel may have been written to the prompt itself, which the working
    /// engine answered at once all the same (it queued the prompt behind its round): it is not written a second time.
    ///
    /// The deadline: it passed between the last clock read of a hold and the clock read of the question that followed, so
    /// no module was asked; or it passed while the modules were asked, and their vote was dropped. Before, the run then kept the
    /// outcome of the last answered prompt and nothing told the engine. `cancel_sent` is set for the user's cancel alone
    /// (`Activity::cancel_written`), and that cancel never goes down again: a cancel that was written means `cancel_up`, which
    /// comes first here. So on the deadline's path nothing was written to the engine for this stop before.
    ///
    /// A prompt that is answered just before the deadline at a stop the driver did not hold, after a stop it did not hold either,
    /// is not this case (`worked_alone` is false): the engine ended its turn in time, and the run keeps that outcome.
    ///
    /// The deadline ends the run only while the engine may still work by itself (`still_alone`). At the stop after a hold that a
    /// module's prompt ended, the driver cannot tell: the engine may have queued the prompt behind its round and answered at once,
    /// or it may have answered after a turn of its own. Both end here, for the deadline as for the cancel: the modules, who could
    /// tell, cannot be asked any more. A stop after a held stop that the modules ended with no prompt at its turn end (the review
    /// round of a run whose own work the modules called over, a stage the machine started, a prompt of the modules' last question)
    /// is not such a stop: its prompt was answered in time, and the run keeps that outcome at the deadline. The user's cancel
    /// ends the run there as it did (`worked_alone`).
    pub fn end(&self) -> Option<OwnEnd> {
        if !(self.no_vote && self.worked_alone && self.answered) {
            return None;
        }
        if self.cancel_up {
            return Some(OwnEnd {
                stop: OwnStop::User,
                write_cancel: !self.cancel_sent,
            });
        }
        (self.deadline_passed && self.still_alone).then_some(OwnEnd {
            stop: OwnStop::TimeLimit,
            write_cancel: true,
        })
    }
}

/// How a hold ([`TurnVote::Wait`], [`TurnVote::WaitIdle`]) ended.
enum Hold {
    /// The time asked for passed; the modules are asked again. Or a hold for a wait that is not work met the user's cancel
    /// or the deadline: the question that follows finds the cancel up or no time left, and the driver decides as at a stop with
    /// no vote.
    Again,
    /// The run ended another way: the deadline, the silence limit, the user's cancel or the engine's pipe. It reads as that end of a prompt.
    Ended(Watched<Result<PromptDone, AcpError>>),
}

/// How often a hold looks at the clock, the silence and the user's cancel when the engine says nothing.
const HOLD_TICK: Duration = Duration::from_secs(1);

/// Writes `session/cancel` for the session, bounded: an engine that reads nothing must not hold the end of the run.
async fn write_cancel<R, W>(client: &mut AcpClient<R, W>, session: Option<&str>)
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    if let Some(sid) = session {
        let _ = tokio::time::timeout(
            CANCEL_WRITE_TIMEOUT,
            client.notify("session/cancel", json!({ "sessionId": sid })),
        )
        .await;
    }
}

/// Keeps the run open for `until` while no prompt is open (a module voted [`TurnVote::Wait`]): reads the engine's pipe, so that its
/// updates reach the collector and the wire tap and it never blocks on a full pipe, and watches what a prompt is watched for. The deadline
/// and the silence limit end the hold as they end a prompt (the cancel is written first); the user's cancel is written once and ends it
/// as the user's stop at once (no prompt is open, so no answer is waited for); a closed pipe ends it as a dead engine.
///
/// `working` is false for a wait that is not the engine at work. The pipe is read in the same way
/// and a closed pipe is a dead engine. Nothing else ends the run from inside such a hold and nothing is written to the engine: at
/// the user's cancel and at the deadline the hold returns to the question, which then brings no vote, so the driver decides as it
/// does before the first ask (the question about an open round, then [`NoWait::end`]). The silence limit and the tool-idle limit
/// are not applied: an engine that has ended its turn says nothing, and the wait is the harness's own, bounded by `until`, by the
/// module that asked for it and by the deadline.
#[allow(clippy::too_many_arguments)]
async fn hold<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Activity,
    plan: &PromptPlan,
    session: Option<&str>,
    deadline: Instant,
    until: Duration,
    working: bool,
) -> Hold
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let slice_end = Instant::now() + until;
    let mut cancel = plan.cancel.clone();
    loop {
        let now = Instant::now();
        let cancel_up = cancel.as_ref().is_some_and(|c| *c.borrow());
        if working {
            if cancel_up {
                write_cancel(client, session).await;
                activity.cancel_written();
                // Issue 1026: no prompt is open, so no answer is waited for.
                return Hold::Ended(Watched::Done(Err(AcpError::CancelWithNoPromptOpen)));
            }
            if now >= deadline {
                write_cancel(client, session).await;
                return Hold::Ended(Watched::TimedOut);
            }
            let silent = activity.silent_for();
            if silent >= plan.silence {
                write_cancel(client, session).await;
                return Hold::Ended(Watched::Stalled { silent });
            }
            // A tool call that runs and an engine that says nothing for the tool-idle limit (never set for an engine that has none).
            if let Some(idle) = activity.tool_idle_exceeded() {
                write_cancel(client, session).await;
                let silent_s = u32::try_from(idle.as_secs()).unwrap_or(u32::MAX);
                return Hold::Ended(Watched::Done(Err(AcpError::ToolStuck { silent_s })));
            }
        } else if cancel_up || now >= deadline {
            // Not the engine at work. Nothing is written; the question that follows brings no vote and the driver decides.
            return Hold::Again;
        }
        if now >= slice_end {
            return Hold::Again;
        }
        let wake = slice_end.min(deadline).min(now + HOLD_TICK);
        let changed = async {
            match cancel.as_mut() {
                Some(c) => {
                    let _ = c.changed().await;
                }
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            r = client.pump_idle(collector) => {
                if let Err(e) = r {
                    // Issue 1512: the user's cancel was up when the pipe closed: the next look decides for the cancel.
                    if plan.cancel.as_ref().is_some_and(|c| *c.borrow()) {
                        continue;
                    }
                    return Hold::Ended(Watched::Done(Err(e)));
                }
            }
            () = tokio::time::sleep_until(wake) => {}
            () = changed => {}
        }
    }
}

/// Issue 1354: how the check hold at the last seal ended.
enum CheckHeld {
    /// A module voted a prompt (a failed result, an ordinary message): the run goes back to work.
    Prompt(String),
    /// A module ended the run.
    Stop(String),
    /// The user's cancel: final, the run ends as the user's stop.
    Cancelled,
    /// The engine's pipe closed while the run held.
    Ended(Watched<Result<PromptDone, AcpError>>),
    /// A pass for the candidate, the deadline or no candidate: the driver asks the real seal.
    Done,
}

/// How long one slice of the check hold reads the pipe before the modules are asked again for a message that arrived.
const CHECK_SLICE: Duration = Duration::from_millis(500);

/// Issue 1354: the hold at the run's last seal for one check result from its owner. The candidate is made first (the end preparation,
/// whose copy of the end holds the head: invariant 9), then the hold is named in a `turn.progress` event of kind `check-wait`, and the run
/// is held as the answer window holds it: the idle form of the driver's [`hold`] (`working` false), so no silence, tool-idle, stall-window
/// or command-grace rule counts its time, and only the deadline, the user's cancel and the session's end leave it. Each slice, the modules
/// are asked the seal of the hold ([`Hooks::seal_before_hold`]), which claims a message that arrived and keeps admission open. The deadline
/// is fixed at entry: the smaller of `checkWaitS` and the session's time left less the reserve; a result for another head does not move it.
/// At the deadline, at a seal that closed admission (a spent allowance, too little time left) and at the session's end, with no pass for
/// the candidate, the hold records `check-result` with `taken: "no-result"`.
#[allow(clippy::too_many_arguments)]
async fn check_hold<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Activity,
    plan: &PromptPlan,
    inner: &Inner,
    raw: &RawEnd,
    files: Option<u32>,
    stops: u32,
    deadline: Instant,
    c: &CheckWiring,
    rec: Option<&EventRecorder>,
) -> CheckHeld
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let hooks = collector.hooks().clone();
    let cancelled = || plan.cancel.as_ref().is_some_and(|c| *c.borrow());
    let left = deadline.saturating_duration_since(Instant::now());
    let window = c.hold.window(left, c.margin);
    // Issue 1354: a last seal that closed admission (a spent allowance, too little time left) admits no result.
    if window.is_zero() || cancelled() || c.hold.is_sealed() {
        return CheckHeld::Done;
    }
    let cand = match c.port.prepare().await {
        Ok(cand) => cand,
        Err(why) => {
            if let Some(rec) = rec {
                rec.record(
                    EventType::TurnProgress,
                    json!({"turn": DIRECT_TURN, "kind": "notify", "reason": "check-wait-not-held", "detail": scrub_detail(&why)}),
                );
            }
            return CheckHeld::Done;
        }
    };
    let number = c.hold.open(&cand.head);
    let opened = Instant::now();
    let until = crate::direct::check_hold::deadline_after(window);
    if let Some(rec) = rec {
        let mut v = json!({
            "turn": DIRECT_TURN,
            "kind": harness_protocol::direct::PROGRESS_CHECK_WAIT,
            "headSha": cand.head,
            "hold": number,
            "copy": cand.copy,
            "waitS": window.as_secs(),
            "until": format_rfc3339(now_unix().saturating_add(i64::try_from(window.as_secs()).unwrap_or(i64::MAX))),
        });
        if cand.left_out > 0 {
            v["leftOut"] = json!(cand.left_out);
        }
        rec.record(EventType::TurnProgress, v);
    }
    let outcome = loop {
        if cancelled() {
            break CheckHeld::Cancelled;
        }
        let now = Instant::now();
        if now >= until || now >= deadline {
            break CheckHeld::Done;
        }
        // The seal of the hold: a message that arrived is claimed here, as at any seal, and admission stays open.
        let classified = classify_stage(raw, files, collector, &inner.failover.stage);
        let end = TurnEnd {
            n: stops,
            session_id: inner.session_id.as_deref(),
            session: inner.sessions,
            raw,
            classified: &classified,
            files_changed: files,
            interrupted: false,
            engine_working: false,
            time_left: deadline.saturating_duration_since(Instant::now()),
            tool_calls: collector.tool_calls(),
        };
        match hooks.seal_before_hold(&end).await {
            TurnVote::Prompt(text) => break CheckHeld::Prompt(text),
            TurnVote::Stop { detail } | TurnVote::StopUnlessAsked { detail } => {
                break CheckHeld::Stop(detail);
            }
            _ => {}
        }
        // A pass for the candidate, or a seal of the hold that closed admission (issue 1354): nothing more can come.
        if c.hold.released() || c.hold.is_sealed() {
            break CheckHeld::Done;
        }
        let slice = until
            .saturating_duration_since(Instant::now())
            .min(CHECK_SLICE);
        let holding = activity.holding(HeldFor::of_hold(false));
        let ended = hold(
            client,
            collector,
            activity,
            plan,
            inner.session_id.as_deref(),
            deadline,
            slice,
            false,
        )
        .await;
        drop(holding);
        if let Hold::Ended(watched) = ended {
            break CheckHeld::Ended(watched);
        }
    };
    // The deadline, a closed admission or the session's end (the engine's pipe closed) with no pass for the candidate: `no-result`. Its
    // `waitS` is how long the hold waited: the bound at the deadline, the time it held when it ended before (issue 1354), so the
    // watch's "No check result arrived within N min" names the wait there was.
    if matches!(outcome, CheckHeld::Done | CheckHeld::Ended(_))
        && !c.hold.released()
        && let Some(rec) = rec
    {
        let waited = if Instant::now() >= until {
            window
        } else {
            opened.elapsed()
        };
        rec.record(
            EventType::TurnProgress,
            json!({"turn": DIRECT_TURN, "kind": harness_protocol::direct::PROGRESS_CHECK_RESULT, "headSha": cand.head,
                   "hold": number, "taken": "no-result", "waitS": waited.as_secs()}),
        );
    }
    c.hold.close();
    outcome
}

/// Puts the end of a stage to the modules: the vote of the turn end (`seal` false) or the seal. `None` when the stage is not one a module
/// may continue: nothing was asked of the model, the prompt was not answered, the user's cancel is up or no time is left. A vote that comes back
/// after the user's cancel or the deadline is dropped, except a `Wait` of the turn end: the caller's hold then ends the run for that cancel or
/// deadline.
/// A prompt that comes back after the user's cancel or the deadline from a poll in which a module said that the engine still
/// works by itself is dropped too, and the run is held as for that module's wait. When
/// no vote comes back at a stop where the engine was working by itself when the driver last looked, the caller ends the run for the
/// cancel or the deadline itself: for the user's cancel always, for the deadline only
/// where the engine may still work by itself (`still_alone`: the driver held the run at this stop, or the held stop before ended
/// with a module's prompt). At the first stop of a run, and of a fresh session, the driver has looked at no time yet:
/// with the user's cancel up and no vote back, the caller asks the modules whether a round of the engine's own is open now
/// and hands them the count of prompts it has begun in the engine process that runs now; no
/// vote is asked for once the cancel is up. `before_round` (issue 1360, with `seal` only): the review round follows this seal unless a module
/// ends the run here, so the modules are asked [`crate::direct::hooks::DirectHook::on_seal_before_round`].
#[allow(clippy::too_many_arguments)]
async fn consult(
    hooks: &Hooks,
    seal: bool,
    before_round: bool,
    before_hold: bool,
    raw: &RawEnd,
    classified: &Classified,
    files: Option<u32>,
    n: u32,
    inner: &Inner,
    collector: &DirectCollector,
    activity: &Activity,
    plan: &PromptPlan,
    deadline: Instant,
) -> (Option<TurnVote>, bool) {
    let cancelled = || plan.cancel.as_ref().is_some_and(|c| *c.borrow());
    let left = deadline.saturating_duration_since(Instant::now());
    // A module's interrupt was answered by the engine, or the engine did not answer it within the grace: both are the module's to decide.
    // Issue 1493: the engine may answer it with the provider's error; the module is asked at the turn end when the retry ladder left its next
    // try to the module's prompt (`FailoverRecord::handed`), and not when the ladder ended there.
    let interrupted = activity.interrupted();
    let answered = matches!(raw.watched, Watched::Done(Ok(_)))
        || (interrupted
            && match &raw.watched {
                Watched::Done(Err(AcpError::CancelIgnored)) => true,
                Watched::Done(Err(AcpError::Rpc { .. } | AcpError::EngineBlocked { .. })) => {
                    !seal && inner.failover.handed.is_some()
                }
                _ => false,
            });
    if raw.setup_error.is_some() || !answered || cancelled() || left.is_zero() {
        return (None, false);
    }
    let end = TurnEnd {
        n,
        session_id: inner.session_id.as_deref(),
        session: inner.sessions,
        raw,
        classified,
        files_changed: files,
        interrupted,
        engine_working: false,
        time_left: left,
        tool_calls: collector.tool_calls(),
    };
    let (vote, working) = if seal && before_round {
        (hooks.seal_before_round(&end).await, false)
    } else if seal && before_hold {
        (hooks.seal_before_hold(&end).await, false)
    } else if seal {
        (hooks.seal(&end).await, false)
    } else {
        hooks.turn_end_heard(&end).await
    };
    if cancelled() || deadline <= Instant::now() {
        // With: a module said in this poll that the engine still works by itself (`Wait`), and the user's cancel or the
        // deadline came up while the modules were asked. That vote is kept: the hold that follows ends the run for the cancel or the
        // deadline at once, as it ends an open prompt (the cancel is written to the engine, and the stop is the user's or the time
        // limit's). Dropped, the run ended with the outcome of the last answered prompt; after a user's message that the engine had
        // queued behind its round, that was a turn that ended without a message. Every other vote is dropped as before.
        // The prompt of one module replaced the `Wait` of another in this poll (a user's message for an engine that works by
        // itself, at the first ask of the first stop), and the user's cancel came up while the modules were asked. The prompt is
        // dropped as every vote after the cancel is. What the poll heard about the engine is kept as the wait it was: the same hold
        // writes the cancel to the engine once and ends the run as the user's stop. Dropped whole, nothing told the engine, and the
        // run ended with the outcome of the last answered prompt.
        // The same poll with the run's deadline where has the cancel. The prompt is dropped, and what the poll heard
        // about the engine is kept in the same way: the hold ends the run for the deadline at once, as it ends a `Wait` alone
        // (the cancel is written to the engine, and the stop is the time limit's). Dropped whole, an engine that was still
        // working when the time ran out left the run the outcome of its last answered prompt.
        return match vote {
            wait @ TurnVote::Wait { .. } if !seal => (Some(wait), false),
            TurnVote::Prompt(_) if working => (Some(TurnVote::Wait { until: MIN_WAIT }), false),
            // A `WaitIdle` that comes back then is dropped as every other vote is. It says nothing about the engine, so no
            // hold ends the run for it and the run is not held: the caller decides as at a stop with no vote. The caller is told
            // that the vote was there, because a module that waits for a sign of its own cannot say whether a round of the
            // engine's own is open: the caller asks that before the run keeps the engine's outcome at the user's cancel.
            TurnVote::WaitIdle { .. } if !seal => (None, true),
            _ => (None, false),
        };
    }
    (Some(vote), false)
}

pub(crate) async fn step<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    stage: &'static str,
    method: &str,
    params: Value,
) -> Result<Value, Box<Fail>>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    match tokio::time::timeout(
        SETUP_STEP_TIMEOUT,
        client.request(method, params, collector),
    )
    .await
    {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(err)) => Err(Box::new(Fail {
            setup: true,
            stage,
            err,
            fresh_start: false,
        })),
        Err(_) => Err(Box::new(Fail {
            setup: true,
            stage,
            err: AcpError::Protocol(format!(
                "no answer within {} s",
                SETUP_STEP_TIMEOUT.as_secs()
            )),
            fresh_start: false,
        })),
    }
}

/// The reason word of the notice that a session could not be given its title (X9).
pub const TITLE_REASON: &str = "session_title";

/// Gives the new session `session_id` the title of its engine ([`crate::engine::config::session_title`]) before its first prompt, for an
/// engine whose adapter would otherwise call a model of its own to name it. An engine with no such title is sent nothing. A refusal or no
/// answer is a notice and the run goes on: the title is no part of the run's work, and the adapter's title call would then go ahead.
pub(crate) async fn set_session_title<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    engine: &str,
    session_id: &str,
) where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let Some(title) = crate::engine::config::session_title(engine) else {
        return;
    };
    let params = json!({ "sessionId": session_id, "title": title });
    if let Err(f) = step(
        client,
        collector,
        "session/set_title",
        "session/set_title",
        params,
    )
    .await
    {
        collector.record_notify(
            TITLE_REASON,
            None,
            &format!(
                "The session could not be given its title, so {} may ask a model of its own to name it: {}",
                crate::engine::direct::engine_label(engine),
                f.err
            ),
        );
    }
}

pub(crate) async fn send_prompt<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    session_id: &str,
    text: &str,
) -> Result<(PromptDone, Option<Usage>), AcpError>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    collector.begin_prompt();
    let hooks = collector.hooks().clone();
    let no = collector.prompts_begun();
    let origin = collector.take_prompt_origin();
    if !hooks.is_empty() {
        hooks.event(&Event::PromptSent(PromptSent {
            no,
            session_id,
            text,
            origin,
        }));
    }
    // The modules and the recorder see the text as it was asked; the wire gets it through the engine's guard (none for most engines).
    let wire = client.wire_text(text).into_owned();
    // Issue 1511: the memory guard's sentences, behind the text the modules were told.
    let wire = match collector.take_next_note() {
        Some(n) => format!("{wire}\n\n{n}"),
        None => wire,
    };
    // Issue 590: the harness notes of the first prompt (`DirectHook::first_prompt_note`) go behind it on the wire, until a prompt that carried
    // them is answered; the modules saw the prompt as asked.
    let first_notes = hooks.first_prompt_notes();
    let wire = match &first_notes {
        Some(n) => format!("{wire}\n\n{n}"),
        None => wire,
    };
    // Issue 1301: after an answer that reported a compaction, the prompt names the file that keeps the request, on the wire only: a
    // module knows its own prompt by its text.
    let note = collector.compaction_note();
    let wire = match &note {
        Some(n) => format!("{wire}\n\n{n}"),
        None => wire,
    };
    // Issue 1410: a module's mark of the prompt (the message module names the user's message a busy engine takes into a later run) is a text
    // block of its own after the text, so the first block is the text as before and the engine's run input ends with the mark.
    let mut blocks = vec![json!({ "type": "text", "text": wire })];
    if !hooks.is_empty() {
        blocks.extend(
            hooks
                .prompt_marks(text)
                .into_iter()
                .map(|m| json!({ "type": "text", "text": m })),
        );
    }
    let reply = client
        .request(
            "session/prompt",
            json!({ "sessionId": session_id, "prompt": blocks }),
            collector,
        )
        .await;
    // The prompt is answered (or failed): the message ends, and what the 5 s spacing held back goes out.
    collector.message_ended();
    if !hooks.is_empty() {
        hooks.event(&Event::PromptReplied(PromptReplied {
            no,
            session_id,
            stop_reason: reply
                .as_ref()
                .ok()
                .and_then(|p| p.get("stopReason").and_then(Value::as_str)),
            usage: reply.as_ref().ok().and_then(read_usage),
            error: reply.as_ref().err(),
        }));
    }
    let p = reply?;
    collector.prompt_answered(note.is_some());
    if first_notes.is_some() {
        hooks.first_prompt_notes_sent();
    }
    // Issue 1289: the compactions the engine did in this prompt come with its answer; each is said as a notice of the run.
    if crate::direct::compaction::say(collector, &p) {
        collector.note_compaction();
    }
    let reported = read_usage(&p);
    Ok((
        PromptDone {
            stop_reason: p
                .get("stopReason")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
            usage: reported,
        },
        reported,
    ))
}

// ---- the answer window --------------------------------------------------------------------------------------------------------

/// Where agentd puts the audit copies of what it wrote for the people who read the run later (`fresh-session-<n>.md`, `stop-digest-<n>.json`
/// under the run's `agents/direct/` prefix). A failure is logged and never stops the run.
pub trait AuditSink: Send + Sync {
    fn put<'a>(&'a self, file: &'a str, bytes: Vec<u8>) -> BoxFuture<'a, Result<(), String>>;
}

/// The default of a fresh session the person asked for: a new session in the live process (`false`) or a restart of the engine process
/// (`true`).
pub const FRESH_SESSION_RESTARTS_PROCESS: bool = false;

/// Everything a run needs to ask its user what to do when it would otherwise end. A run without it is the run of today:
/// one stage, no question.
pub struct InputWiring {
    pub policy: InputPolicy,
    /// The answers the internal API delivers (`TurnControls::take_instructions`).
    pub instructions: mpsc::Receiver<Instruct>,
    /// The user's cancel.
    pub cancel: watch_chan::Receiver<bool>,
    /// What the work tree holds, read through agentd's private repository, never `git` in the engine's.
    pub tree: Arc<dyn TreeSource>,
    /// The harness facts the digest is made of.
    pub sources: Arc<dyn DigestSource>,
    /// `<agent_data>/context/`, outside the work tree.
    pub context: ContextDir,
    /// The user's first prompt, byte for byte: the task alone, without the harness's block on the delivery.
    pub task: String,
    /// What the engine is told about how the run delivers (`delivery_word::for_run`). The first prompt of a fresh session says it
    /// again, because that session starts without the earlier conversation. `None`: the run switched the block off, or the worker
    /// stands behind no delivery, and nothing is said.
    pub delivery: Option<harness_protocol::direct::DirectDelivery>,
    /// Issue 1095: the DOX starter commit the run's work is measured from, said again after the block in the first prompt of a fresh session.
    pub starter: Option<crate::direct::dox::Made>,
    /// Issues 1120 and 1121: the run the delivery pushes for and the run it follows, said after the block in the first prompt of a fresh
    /// session as in the session's own first prompt.
    pub pushed: Option<crate::direct::delivery_word::Pushed>,
    /// How the engine is named in the texts of the events (`engine::direct::engine_label`): the driver itself names no engine.
    pub engine_label: String,
    /// The routes `try_model` may name: the invocation's own, which the session credentials cover.
    pub routes: Vec<NeedsInputModel>,
    /// Where the question, the acknowledgements and the new-session events go.
    pub rec: Arc<EventRecorder>,
    pub audit: Option<Arc<dyn AuditSink>>,
    pub log: Option<Arc<dyn LogSink>>,
    /// The review round: one extra prompt in the same session after a delivery the engine called done. `None` sends none and records
    /// nothing.
    pub review: Option<ReviewPlan>,
    /// Issue 1354: the check hold at the run's last seal, when the request carries `checkWaitS`: the shared state and the port that makes
    /// the candidate. `None` holds for nothing, as before.
    pub check: Option<CheckWiring>,
}

/// Issue 1354: what the driver needs to hold the run's last seal for one check result.
#[derive(Clone)]
pub struct CheckWiring {
    pub hold: Arc<crate::direct::check_hold::CheckHold>,
    pub port: Arc<dyn crate::direct::check_hold::CheckPort>,
    /// The reserve the hold keeps before the session's end, as the answer window keeps it.
    pub margin: Duration,
}

impl std::fmt::Debug for CheckWiring {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckWiring")
            .field("wait", &self.hold.wait())
            .field("margin", &self.margin)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for InputWiring {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputWiring")
            .field("policy", &self.policy)
            .field("routes", &self.routes)
            .finish_non_exhaustive()
    }
}

/// What follows a stage.
enum After {
    Finish,
    Run(Stage),
}

/// What follows a question.
enum Asked {
    Run(Stage),
    Finish,
    /// The engine died while the question was open: assess the stop again.
    Reassess,
}

/// The one task that owns every transition of the answer window: the state of the questions, the sessions and the waits.
struct Machine {
    w: InputWiring,
    st: RunInputState,
    interventions: Vec<DirectIntervention>,
    note: Option<InputNote>,
    started: Instant,
    /// The ids of the questions an accepted answer closed: a second delivery of the same answer is `already-answered`.
    answered: Vec<String>,
    /// Silences resumed so far ([`SILENCE_RESUMES`]).
    silence_resumes: u32,
}

/// The longest the upload of a stop's digest may hold the run.
const STOP_DIGEST_UPLOAD_LIMIT: Duration = Duration::from_secs(30);

/// Writes the digest of stop `n` (the recorder's bounded record of the last tool calls, messages and counters, redacted at write time) to
/// the run's audit prefix, at EVERY stop, with or without an answer window. A failed or slow upload is the sink's to log and never stops the run.
/// `end` replaces the stage's own reading when the run's end is already known; its label is the one the summary takes
/// (`label_for_engine` with the detail).
#[allow(clippy::too_many_arguments)]
async fn write_stop_digest(
    audit: Option<Arc<dyn AuditSink>>,
    stderr: Option<String>,
    collector: &DirectCollector,
    raw: &RawEnd,
    files: Option<u32>,
    n: u32,
    inner: &Inner,
    plan: &PromptPlan,
    started: Instant,
    engine_label: &str,
    end: Option<Classified>,
) {
    let Some(audit) = audit else {
        return;
    };
    let known = end.is_some();
    let classified =
        end.unwrap_or_else(|| classify_stage(raw, files, collector, &inner.failover.stage));
    let label = if known {
        let engine = harness_protocol::common::Engine::new(&plan.engine)
            .unwrap_or(harness_protocol::common::Engine::DEFAULT);
        classified
            .outcome
            .label_for_engine(engine, classified.detail.as_deref())
    } else {
        classified.outcome.label_text_named(engine_label)
    };
    let ctx = StopContext {
        outcome: Some(classified.outcome.as_str().to_string()),
        label: Some(label),
        detail: classified.detail.clone(),
        stop_reason: crate::direct::classify::stop_reason(raw),
        session: inner.sessions,
        run_s: started.elapsed().as_secs(),
        files_changed: files,
        model: Some(
            inner
                .failover
                .final_model
                .clone()
                .unwrap_or_else(|| plan.model.clone()),
        ),
        final_message: None,
    };
    // Issue 277: the provider error that ended the stage, with the structure the engine sent (phase 2 of the recovery ladder), and the
    // end of the engine's error log: both go in before the digest is fitted, so they count against its limit.
    let extras = crate::direct::recorder::StopExtras {
        provider_error: match &raw.watched {
            Watched::Done(Err(e)) => crate::direct::recorder::DigestProviderError::of(e),
            _ => None,
        },
        stderr,
    };
    let digest = collector.stop_digest_with(n, ctx, &extras);
    let bytes = digest.to_json().into_bytes();
    let file = format!("stop-digest-{n}.json");
    // The sink logs a failure; the result is of no further use here.
    let _ = tokio::time::timeout(STOP_DIGEST_UPLOAD_LIMIT, audit.put(&file, bytes)).await;
}

// ---- the review round ---------------------------------------------------------------------------------------------------

/// The review round in flight: what the stage loop keeps while its turn is open.
struct Round {
    started: Instant,
    /// What the run had used when the round began.
    usage_before: Option<Usage>,
    /// The work tree's fingerprint and `HEAD` when the round began.
    fp_before: String,
    head_before: Option<String>,
    /// How the turn before the round ended: the run keeps it when the round fails.
    done: PromptDone,
    message: String,
}

/// The facts of the work tree, the prompt made from them, and the round's starting point.
#[allow(clippy::too_many_arguments)]
async fn begin_round(
    rp: &ReviewPlan,
    base_tests_dir: Option<&std::path::Path>,
    w_tree: &dyn TreeSource,
    raw: &RawEnd,
    done: PromptDone,
    files: Option<u32>,
    inner: &Inner,
    tree: &dyn TreeProbe,
) -> (String, Round) {
    let (paths, total) = match w_tree.changed_files(FACTS_PATHS_ASKED).await {
        Some(c) => (c.paths, c.total),
        None => (Vec::new(), files.unwrap_or(0)),
    };
    let top = rp.repo.base_top_level().await;
    // Issue 590: the base leg's report, when the run has one: under the engine's configuration root of the run whose stage loop keeps its
    // context folder in the run's agent data folder.
    let base_tests = base_tests_dir.and_then(crate::direct::report::base::Facts::read);
    let facts = facts_text(&FactsInput {
        paths: &paths,
        total,
        base_top_level: top.as_deref(),
        untracked: rp.repo.untracked().await,
        base_tests: base_tests.as_ref(),
    });
    let round = Round {
        started: Instant::now(),
        usage_before: inner.usage.total(),
        fp_before: tree.fingerprint().await,
        head_before: rp.repo.head().await,
        done,
        message: raw.message.clone(),
    };
    (render(&rp.text, &rp.base, &facts), round)
}

/// A work-tree fingerprint that says something: not empty (the probe of a run without one) and not an error string.
fn fingerprint_known(f: &str) -> bool {
    !f.is_empty() && !f.starts_with("error-")
}

/// The part of a fingerprint that is the work tree's content: the probe writes `HEAD`, a line feed and the tree's hash, and a commit that
/// records what was already in the tree moves `HEAD` and no file. A fingerprint without a line feed is all content.
fn tree_part(f: &str) -> &str {
    f.split_once('\n').map_or(f, |(_, tree)| tree)
}

/// The round's turn ended. A turn that ended `end_turn` with a message the engine wrote after the round's last tool call (`closing`, issue
/// 1489) is the run's last turn, and its message is the run's last message. Any other end of it (the provider failed, the engine died or
/// stalled, the deadline came, the turn had no message, its only words came before its last tool call, or it ended for length) puts back the turn
/// before the round when the harness did not see the round change the work tree, so the run ends with the outcome it would have had without
/// the round; a failed round that changed files keeps its own end, because the delivered tree is then not the one the work turn reported on
/// (issue 1378, [`crate::direct::review::puts_back_turn_before`]). The user's cancel is the one exception: the user stopped the run, and it
/// ends as that. When the turn before is not put back, its message (the work turn's report) is returned beside the record, so that the
/// summary keeps it.
#[allow(clippy::too_many_arguments)]
async fn end_round(
    r: Round,
    rp: &ReviewPlan,
    raw: &mut RawEnd,
    closing: bool,
    plan: &PromptPlan,
    inner: &Inner,
    tree: &dyn TreeProbe,
    rec: Option<&EventRecorder>,
) -> (DirectReview, Option<String>) {
    let reported_done = classify(raw).outcome == DirectOutcome::ReportedDone;
    // The user's stop only when the engine was told to cancel: a cancel that came after the round had failed for its own reason does not make
    // the failure the user's.
    let cancelled = plan.cancel.as_ref().is_some_and(|c| *c.borrow()) && raw.cancel_sent;
    let result = crate::direct::review::round_result(reported_done, closing, cancelled);
    let fp_after = tree.fingerprint().await;
    // Whether the round changed the work tree, known before the turn before is put back: the put-back depends on it (issue 1378).
    let changed_files = (fingerprint_known(&r.fp_before) && fingerprint_known(&fp_after))
        .then(|| tree_part(&r.fp_before) != tree_part(&fp_after));
    // The turn before the round: put back when the round failed and the harness did not see it change a file; else its message is kept beside
    // the round's end, because the run's last message is now a later turn's (protocol 1.69.0), or none. That turn was reported done, so its
    // message is not blank (`classify`).
    let before = if crate::direct::review::puts_back_turn_before(result, changed_files) {
        *raw = RawEnd {
            watched: Watched::Done(Ok(r.done)),
            cancel_sent: false,
            message: r.message,
            setup_error: None,
        };
        None
    } else {
        Some(r.message)
    };
    let after = inner.usage.total();
    // Tokens only when the engine reported something for the round; a total that did not move says nothing, it is not zero.
    // The cache reads and writes are taken the same way as the input and the output (issue 1094).
    let (input_tokens, output_tokens, cache_read_input_tokens, cache_write_input_tokens) =
        match after {
            Some(a) if after != r.usage_before => {
                let b = r.usage_before.unwrap_or_default();
                (
                    Some(a.input_tokens.saturating_sub(b.input_tokens)),
                    Some(a.output_tokens.saturating_sub(b.output_tokens)),
                    Some(
                        a.cache_read_input_tokens
                            .saturating_sub(b.cache_read_input_tokens),
                    ),
                    Some(
                        a.cache_write_input_tokens
                            .saturating_sub(b.cache_write_input_tokens),
                    ),
                )
            }
            _ => (None, None, None, None),
        };
    let note = DirectReview {
        status: REVIEW_RAN.to_string(),
        reason: None,
        commit_before: r.head_before,
        commit_after: rp.repo.head().await,
        changed_files,
        seconds: Some(r.started.elapsed().as_secs()),
        input_tokens,
        output_tokens,
        cache_read_input_tokens,
        cache_write_input_tokens,
        result: Some(result.to_string()),
        delivered_changed_path_count: None,
        delivered_changed_paths: None,
    };
    if let Some(rec) = rec {
        rec.record(
            EventType::TurnProgress,
            json!({
                "turn": DIRECT_TURN,
                "kind": "review-round",
                "phase": "end",
                "result": result,
                "text": review_round_text(&note, &plan.engine),
            }),
        );
    }
    (note, before)
}

/// The text of the `review-round` progress event: the round's sentence with the display name of the run's engine (`engine` is the profile name of the
/// plan; a name the protocol does not know reads as the default engine), so the notice in the app names the engine that ran, as EVIDENCE.md does.
pub fn review_round_text(note: &DirectReview, engine: &str) -> String {
    let engine = harness_protocol::common::Engine::new(engine)
        .unwrap_or(harness_protocol::common::Engine::DEFAULT);
    note.sentence_for(engine.display_name())
}

/// The facts of the attempt that ended in the engine's own stop (a prompt it ended `cancelled` with nobody having asked), for the label
/// and the hint of that stop; `None` for every other end.
pub(crate) fn engine_stop_of(raw: &RawEnd, collector: &DirectCollector) -> Option<StopReport> {
    let ended_cancelled = matches!(
        &raw.watched,
        Watched::Done(Ok(done)) if done.stop_reason == "cancelled"
    );
    (ended_cancelled && !raw.cancel_sent && raw.setup_error.is_none())
        .then(|| StopReport::new(collector.attempt_facts(), Duration::ZERO))
}

/// The stop table's reading of a stage's end, with the delivered tree, the engine-stop facts and the disk cause applied.
fn classify_stage(
    raw: &RawEnd,
    files: Option<u32>,
    collector: &DirectCollector,
    stage: &crate::direct::engine_stop::StageFacts,
) -> Classified {
    let c = refine(
        classify(raw),
        MeasuredTree {
            files_changed: files,
        },
    );
    let c = match engine_stop_of(raw, collector) {
        Some(report) => refine_engine_stop(c, &report),
        None => c,
    };
    let c = crate::direct::classify::with_off_list(c, stage.off_list.as_deref());
    let c = with_disk(c, stage.disk_full.as_ref());
    with_waiting(
        with_cancel_followed(c, stage.cancel_followed.as_deref()),
        stage.waiting.as_deref(),
    )
}

/// True while the engine's output can still be read.
fn pipe_open(raw: &RawEnd) -> bool {
    !matches!(
        &raw.watched,
        Watched::Done(Err(AcpError::Closed
            | AcpError::Io(_)
            | AcpError::Protocol(_)))
    )
}

impl Machine {
    fn new(w: InputWiring, started: Instant) -> Self {
        Self {
            w,
            st: RunInputState::default(),
            interventions: Vec::new(),
            note: None,
            started,
            answered: Vec::new(),
            silence_resumes: 0,
        }
    }

    fn log(&self, line: &str) {
        if let Some(l) = &self.w.log {
            l.line(line);
        }
    }

    /// Answers that reached the channel while no question was open (a second delivery of an answer, an answer for a question that
    /// closed): each is acknowledged as ignored, with the reason that tells the two apart.
    fn drain_stale(&mut self) {
        drain_stale(
            &mut self.w.instructions,
            &self.answered,
            &self.w.rec,
            &self.w.engine_label,
        );
    }

    /// The prompt in flight when the silence limit came was dropped before it could be written down: the attempt list gets it here, so
    /// the resume that follows is a numbered try of its own.
    fn note_stalled_attempt(&self, inner: &mut Inner, classified: &Classified) {
        let now = now_unix();
        let silent = classified
            .fault_hint
            .as_ref()
            .and_then(|h| h.silent_s)
            .map_or(0, i64::from);
        let n = u32::try_from(inner.attempts.len() + 1).unwrap_or(u32::MAX);
        inner.attempts.push(DirectAttempt {
            n,
            kind: inner.stage_kind,
            started_at: format_rfc3339(now - silent),
            ended_at: format_rfc3339(now),
            result: DirectAttemptResult::ProviderError,
            retry_class: Some("silence".into()),
            detail: classified.detail.clone(),
            backoff_s: None,
            model_id: inner.failover.final_model.clone(),
        });
    }

    fn stage_facts(
        &self,
        collector: &DirectCollector,
        plan: &PromptPlan,
        inner: &Inner,
        raw: &RawEnd,
        files: Option<u32>,
    ) -> AssessFacts {
        let (client_alive, prompt_answered) = match &raw.watched {
            Watched::Done(Ok(_)) => (true, true),
            // An error answer is the engine's answer to the prompt: the session is alive and can take another prompt.
            Watched::Done(Err(AcpError::Rpc { .. } | AcpError::EngineBlocked { .. })) => {
                (true, true)
            }
            _ => (false, false),
        };
        let current = inner
            .failover
            .final_model
            .as_deref()
            .unwrap_or(plan.model.as_str());
        AssessFacts {
            client_alive,
            prompt_answered,
            attempts: u32::try_from(inner.attempts.len()).unwrap_or(u32::MAX),
            tool_calls: collector.tool_calls(),
            identical_calls: inner.failover.stage.identical_calls,
            failed_turns: inner.failover.stage.failed_turns,
            files_changed: files,
            stage_engine_stops: inner.failover.stage.stage_engine_stops,
            cap_hit: inner.failover.stage.cap_hit,
            routes: self
                .w
                .routes
                .iter()
                .filter(|m| m.id != current && !inner.failover.blocks(&m.id))
                .cloned()
                .collect(),
            run_s: self.started.elapsed().as_secs(),
            disk_full: inner.failover.stage.disk_full.clone(),
            decision: collector.hooks().asks_to_choose(),
            // Issue 20: the error data of a full window, read as `classify_failure` reads it, whatever the error's text says.
            window_stop: matches!(&raw.watched, Watched::Done(Err(e)) if crate::direct::retry::is_window_error(e)),
        }
    }

    /// The stage has ended. Decides whether the run is over, an automatic fresh session follows, or the person is asked (rows 4 to 6 of
    /// the state machine, and everything the question leads to).
    #[allow(clippy::too_many_arguments)]
    async fn after_stage<R, W>(
        &mut self,
        client: &mut AcpClient<R, W>,
        collector: &mut DirectCollector,
        activity: &Arc<Activity>,
        plan: &PromptPlan,
        inner: &mut Inner,
        raw: &mut RawEnd,
        files: Option<u32>,
        deadline: Instant,
        fresh_failed: bool,
    ) -> After
    where
        R: AsyncRead + Unpin + Send,
        W: AsyncWrite + Unpin + Send,
    {
        self.drain_stale();
        let mut classified = classify_stage(raw, files, collector, &inner.failover.stage);
        let mut facts = self.stage_facts(collector, plan, inner, raw, files);
        // Silence (the recovery ladder's class 7): the driver wrote the cancel at the stall; the run resumes the same session once. Issue 277:
        // the second silence restarts the engine (`assess`, as for a dead engine) while the automatic session is left, else it asks.
        if classified.outcome == DirectOutcome::StoppedSilence
            && self.silence_resumes < SILENCE_RESUMES
            && deadline > Instant::now()
        {
            self.silence_resumes += 1;
            self.note_stalled_attempt(inner, &classified);
            self.log(&format!(
                "direct turn silence: {}; the run resumes the session once",
                classified.detail.as_deref().unwrap_or("no engine output")
            ));
            collector
                .hooks()
                .event(&Event::Ladder(LadderEvent::SilenceResume {
                    detail: classified.detail.as_deref().unwrap_or("no engine output"),
                }));
            settle_after_cancel(client, collector).await;
            return After::Run(Stage::Resume(RESUME_PROMPT_INTERRUPTED.to_string()));
        }
        // Issue 277: a silence that is not resumed (the second one) is listed before the assessment, once, so the ask path, the end and
        // the digest of a fresh session all show both stalled tries.
        if classified.outcome == DirectOutcome::StoppedSilence {
            self.note_stalled_attempt(inner, &classified);
        }
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match assess(&classified, &facts, &self.st, &self.w.policy, left) {
                Assessment::Finish => {
                    if fresh_failed {
                        self.note = Some(InputNote::FreshSessionFailed);
                    }
                    return After::Finish;
                }
                Assessment::Auto(auto) => {
                    self.st.auto_sessions += 1;
                    if auto.reason == NeedsInputReason::Silence {
                        // The stalled try was listed before the assessment, as the first silence's is.
                        self.log(&format!(
                            "direct turn silence: {}; the run restarts the engine",
                            classified.detail.as_deref().unwrap_or("no engine output")
                        ));
                    }
                    let restart = auto.restart_process || !facts.client_alive;
                    let mut spec = self
                        .fresh_spec(
                            collector,
                            inner,
                            &classified,
                            &facts,
                            auto.reason,
                            restart,
                            SessionTrigger::Harness,
                            None,
                            (None, None),
                            &plan.engine,
                        )
                        .await;
                    // Issue 277: agentd's own restart of a dead or silent engine first tries to load the session it had (the host's switch
                    // decides, `Respawn::loads_sessions`); a replayed history the provider refused or a full window is what failed, so those
                    // start fresh, and so does a person's new session.
                    spec.load = restart
                        && matches!(
                            auto.reason,
                            NeedsInputReason::EngineDied | NeedsInputReason::Silence
                        );
                    return After::Run(Stage::FreshSession(spec));
                }
                Assessment::Ask(ask) => {
                    match self
                        .ask(
                            client,
                            collector,
                            activity,
                            plan,
                            inner,
                            raw,
                            &classified,
                            &facts,
                            ask,
                            deadline,
                        )
                        .await
                    {
                        Asked::Run(stage) => return After::Run(stage),
                        Asked::Finish => return After::Finish,
                        Asked::Reassess => {
                            classified =
                                classify_stage(raw, files, collector, &inner.failover.stage);
                            facts.client_alive = false;
                            facts.prompt_answered = false;
                        }
                    }
                }
            }
        }
    }

    /// The facts a digest reads: what the sources gather (the private repository, the progress file, the engine's error output) and
    /// what the driver itself holds (the attempts, the collector's tool notes and messages).
    async fn gather(
        &self,
        collector: &DirectCollector,
        inner: &Inner,
        classified: &Classified,
    ) -> DigestSources {
        let mut src = self.w.sources.gather().await;
        src.task = self.w.task.clone();
        src.attempts = inner.attempts.clone();
        src.shape = vec![ShapeCounters {
            attempt: u32::try_from(inner.attempts.len()).unwrap_or(u32::MAX),
            facts: collector.attempt_facts(),
        }];
        src.tools = collector.tool_notes();
        let last = collector.final_message();
        src.last_message = if last.trim().is_empty() {
            collector.last_messages().last().cloned()
        } else {
            Some(last)
        };
        src.test_tail = collector.failed_test_tail();
        src.stop_outcome = Some(classified.outcome.as_str().to_string());
        src
    }

    /// The numbers the card shows and the new-session prompt quotes.
    fn evidence(
        &self,
        facts: &AssessFacts,
        classified: &Classified,
        inner: &Inner,
    ) -> NeedsInputEvidence {
        NeedsInputEvidence {
            attempts: facts.attempts,
            tool_calls: facts.tool_calls,
            files_changed: facts.files_changed.unwrap_or(0),
            identical_calls: facts.identical_calls,
            failed_turns: facts.failed_turns,
            // A full disk shows its own line: the stop detail speaks of a run that ended, and the run is waiting for a person.
            last_error: facts
                .disk_full
                .as_ref()
                .map(DiskFull::line)
                .or_else(|| classified.detail.clone()),
            run_s: facts.run_s,
            sessions: inner.sessions,
        }
    }

    /// Builds the first prompt of a fresh session and writes what goes with it: the digest of the harness's own facts, the context files
    /// outside the work tree and the audit copy.
    #[allow(clippy::too_many_arguments)]
    async fn fresh_spec(
        &mut self,
        collector: &DirectCollector,
        inner: &Inner,
        classified: &Classified,
        facts: &AssessFacts,
        reason: NeedsInputReason,
        restart: bool,
        trigger: SessionTrigger,
        request_id: Option<String>,
        (user_text, analyzer_notes): (Option<String>, Option<String>),
        engine: &str,
    ) -> FreshSpec {
        let sources = self.gather(collector, inner, classified).await;
        // What the user said to the run so far (the message module keeps it in the context directory), for a session that starts
        // without the conversation.
        let d = digest_for(&sources, DIGEST_BUDGET_BYTES, engine).with_earlier(
            &crate::direct::messages::earlier::read_in(self.w.context.path()),
            &sources.secrets,
        );
        let n = inner.sessions + 1;
        let text = d.text();
        let (bytes, sha) = match self
            .w
            .context
            .write_task(&self.w.task)
            .and_then(|_| self.w.context.write_digest(n, &text))
        {
            Ok(f) => (f.bytes, f.sha256),
            Err(e) => {
                // The prompt carries an inline summary, so the new session works without the files.
                self.log(&format!(
                    "direct turn context files not written: {}",
                    scrub_detail(&e)
                ));
                (d.len() as u64, d.sha256())
            }
        };
        if let Some(audit) = &self.w.audit
            && let Err(e) = audit
                .put(&format!("fresh-session-{n}.md"), text.clone().into_bytes())
                .await
        {
            self.log(&format!(
                "direct turn digest audit copy not uploaded: {}",
                upload_detail(&e)
            ));
        }
        let why = StopWhy::of_for(
            reason,
            &self.evidence(facts, classified, inner),
            Some(classified.outcome.as_str()),
            d.files(),
            engine,
        )
        .for_decision(is_decision(reason, facts), engine);
        let prompt = new_session_prompt_with(
            &self.w.task,
            &why,
            &d,
            user_text.as_deref(),
            analyzer_notes.as_deref(),
            self.w.context.path(),
            engine,
            self.w.context.named_test_command(),
        );
        // Issue 1518: in a session that restored earlier work, the self-check line with the run's base, as its first prompt had it.
        let prompt = match self.w.context.checker_line() {
            Some(line) => format!("{line}\n\n{prompt}"),
            None => prompt,
        };
        // The harness's word on how the run delivers comes first in every session, this one included.
        let prompt = crate::direct::delivery_word::with_block_all(
            self.w.delivery.as_ref(),
            self.w.starter.as_ref(),
            self.w.pushed.as_ref(),
            &prompt,
        );
        FreshSpec {
            restart,
            load: false,
            prompt,
            trigger,
            reason: reason.as_str().to_string(),
            request_id,
            digest_bytes: bytes,
            digest_sha256: sha,
        }
    }

    /// Raises the question, waits for its end and turns the end into the next step (rows 6 to 14 of the state machine).
    #[allow(clippy::too_many_arguments)]
    async fn ask<R, W>(
        &mut self,
        client: &mut AcpClient<R, W>,
        collector: &mut DirectCollector,
        activity: &Arc<Activity>,
        plan: &PromptPlan,
        inner: &mut Inner,
        raw: &mut RawEnd,
        classified: &Classified,
        facts: &AssessFacts,
        ask: Ask,
        deadline: Instant,
    ) -> Asked
    where
        R: AsyncRead + Unpin + Send,
        W: AsyncWrite + Unpin + Send,
    {
        self.st.requests += 1;
        let n = self.st.requests;
        let sources = self.gather(collector, inner, classified).await;
        let d = digest(&sources, DIGEST_BUDGET_BYTES);
        let opened = Instant::now();
        let opened_at = format_rfc3339(now_unix());
        let expires = format_rfc3339(
            now_unix() + i64::try_from(ask.window.as_secs()).unwrap_or(i64::MAX / 4),
        );
        let evidence = self.evidence(facts, classified, inner);
        // Issue 1338: a question on a choice comes after what the person chooses from: the modules post it now (the `decisions` module's
        // `decision.records`), whatever turn ends they were asked at.
        if is_decision(ask.reason, facts) {
            collector.hooks().before_decision_question();
        }
        // The question's event id IS the request id; it is made at the append so that no event of the run sorts between the two.
        let request_id = collector.record_needs_input_minted(|id| {
            needs_input_payload_of(id, n, &ask, &d, &evidence, &expires, facts, &plan.engine)
        });
        self.log(&format!(
            "direct turn needs input: request {request_id} n={n} reason={} window={} s",
            reason_word_of(ask.reason, facts),
            ask.window.as_secs()
        ));
        // A person is deciding: the engine's silence is not the provider's.
        activity.hold();
        let mut window = Window::open(&request_id, &ask, &self.st, &self.w.policy, opened);
        let end = wait_for_answer(
            client,
            collector,
            WaitCtx {
                rec: &self.w.rec,
                instructions: &mut self.w.instructions,
                cancel: &mut self.w.cancel,
                request_id: &request_id,
                who: &self.w.engine_label,
                answered: &self.answered,
                models: &ask.models,
                opened,
                pipe_open: pipe_open(raw),
                deadline,
            },
            &mut window,
        )
        .await;
        activity.release();
        let waited = opened.elapsed();
        self.st.waited += waited;
        let waited_s = waited.as_secs();
        let next_attempt = u32::try_from(inner.attempts.len() + 1).unwrap_or(u32::MAX);
        let last_attempt = u32::try_from(inner.attempts.len()).unwrap_or(u32::MAX);
        let mut record = DirectIntervention {
            n,
            request_id: request_id.clone(),
            reason: reason_word_of(ask.reason, facts).to_string(),
            opened_at,
            closed_at: format_rfc3339(now_unix()),
            waited_s,
            outcome: String::new(),
            action: None,
            origin: None,
            model: None,
            text_bytes: None,
            at_attempt: last_attempt,
        };
        let close = |how: &str| {
            self.w.rec.record(
                EventType::TurnProgress,
                closed_event(&request_id, how, waited_s),
            );
        };
        match end {
            WaitEnd::Answered(a) => {
                self.answered.push(request_id.clone());
                record.action = Some(a.action);
                record.origin = Some(a.origin);
                record.model = a.model.clone();
                record.text_bytes = Some(a.text.as_ref().map_or(0, |t| t.len() as u64));
                record.at_attempt = next_attempt;
                match a.action {
                    InstructAction::Finish => {
                        close("finish");
                        record.outcome = "finish".into();
                        record.at_attempt = last_attempt;
                        self.interventions.push(record);
                        self.note = Some(InputNote::ChoseFinish);
                        Asked::Finish
                    }
                    InstructAction::ContinueWithPrompt => {
                        record.outcome = "answered".into();
                        self.interventions.push(record);
                        Asked::Run(Stage::Prompt(a.text.unwrap_or_default()))
                    }
                    InstructAction::TryModel => {
                        record.outcome = "answered".into();
                        self.interventions.push(record);
                        let id = a.model.unwrap_or_default();
                        let route = plan
                            .failover
                            .as_ref()
                            .and_then(|f| f.routes.iter().find(|r| r.id == id))
                            .cloned()
                            .unwrap_or_else(|| {
                                let known = ask.models.iter().find(|m| m.id == id);
                                Route {
                                    id: id.clone(),
                                    region: String::new(),
                                    context_tokens: known.map_or(0, |m| m.context_tokens),
                                    max_output_tokens: 0,
                                }
                            });
                        Asked::Run(Stage::TryModel {
                            route,
                            text: a.text,
                        })
                    }
                    InstructAction::NewSessionWithPrompt => {
                        record.outcome = "answered".into();
                        self.interventions.push(record);
                        self.st.user_sessions += 1;
                        let trigger = match a.origin {
                            InstructOrigin::User => SessionTrigger::User,
                            InstructOrigin::Analyzer => SessionTrigger::Analyzer,
                        };
                        let texts = match a.origin {
                            InstructOrigin::User => (a.text, None),
                            InstructOrigin::Analyzer => (None, a.text),
                        };
                        let restart = !facts.client_alive || FRESH_SESSION_RESTARTS_PROCESS;
                        let spec = self
                            .fresh_spec(
                                collector,
                                inner,
                                classified,
                                facts,
                                ask.reason,
                                restart,
                                trigger,
                                Some(request_id.clone()),
                                texts,
                                &plan.engine,
                            )
                            .await;
                        Asked::Run(Stage::FreshSession(spec))
                    }
                }
            }
            WaitEnd::Expired => {
                close("expired");
                record.outcome = "expired".into();
                self.interventions.push(record);
                self.note = Some(InputNote::NobodyAnswered { waited_s });
                Asked::Finish
            }
            WaitEnd::Cancelled => {
                close("cancelled");
                record.outcome = "cancelled".into();
                self.interventions.push(record);
                // The user's stop: the run ends as the user's cancel, whatever stop was held. Issue 1512: a failure that was held is named.
                if ended_in_failure(raw) {
                    inner
                        .failover
                        .stage
                        .cancel_followed
                        .clone_from(&classified.detail);
                }
                activity.cancel_written();
                *raw = RawEnd {
                    watched: Watched::Done(Ok(PromptDone {
                        stop_reason: "cancelled".into(),
                        usage: None,
                    })),
                    cancel_sent: true,
                    message: raw.message.clone(),
                    setup_error: None,
                };
                Asked::Finish
            }
            WaitEnd::Deadline => {
                close("deadline");
                record.outcome = "deadline".into();
                self.interventions.push(record);
                raw.watched = Watched::TimedOut;
                Asked::Finish
            }
            WaitEnd::EngineDied => {
                close("superseded");
                record.outcome = "superseded".into();
                self.interventions.push(record);
                raw.watched = Watched::Done(Err(AcpError::Closed));
                raw.cancel_sent = false;
                Asked::Reassess
            }
        }
    }
}

/// After the cancel of a silence: reads the engine's pipe until it has been quiet for [`SETTLE_QUIET`] (at most [`SETTLE_MAX`]), so that the
/// answer to the cancelled prompt is consumed before the resume is written to a session that may still be busy. A closed pipe ends it at
/// once; the resume then fails and the stop reads as a dead engine.
async fn settle_after_cancel<R, W>(client: &mut AcpClient<R, W>, collector: &mut DirectCollector)
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let end = Instant::now() + SETTLE_MAX;
    loop {
        let until = (Instant::now() + SETTLE_QUIET).min(end);
        match tokio::time::timeout_at(until, client.pump_idle(collector)).await {
            Ok(Ok(())) if Instant::now() < end => {}
            _ => return,
        }
    }
}

// ---- the stages ---------------------------------------------------------------------------------------------------------------

/// The plan one stage runs under: the same settings, and a ladder that begins on the route the engine is really on (after earlier
/// switches, a user's prompt must not begin on route 0) and keeps out every model the content filter blocked earlier in the session
/// (issue 1151). A fresh session begins on the route the user chose, with no block.
fn stage_plan(plan: &PromptPlan, inner: &Inner, on_real_route: bool) -> PromptPlan {
    let mut p = plan.clone();
    // Issue 1281: the model the user asked for with a message is the run's preferred route from then on: the ladder's route 0, where a
    // return goes back to.
    if let Some(f) = p.failover.take() {
        p.failover = Some(f.preferring(inner.failover.preferred.as_deref()));
    }
    if on_real_route && let Some(f) = p.failover.take() {
        p.failover = Some(
            f.starting_on(inner.failover.final_model.as_deref())
                .blocking(&inner.failover.blocked_models),
        );
    }
    p
}

/// Issue 1281: before the next prompt, moves the engine session to the model the user asked for with a message ([`Hooks::take_requested_model`]), or back to the
/// preferred model after a fresh session ([`FailoverRecord::reapply`]). A switch the engine confirmed is recorded with the class `requested`, and the model
/// becomes the run's preferred route. Nothing happens without a request.
async fn apply_requested_model<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    plan: &PromptPlan,
    inner: &mut Inner,
    session_id: &str,
) where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    use harness_protocol::direct::MAX_DIRECT_SWITCHES;
    use harness_protocol::model_choice::{
        REQUESTED_CLASS, allows, not_a_route_sentence, not_allowed_sentence, same_model,
    };
    let requested = collector.hooks().take_requested_model().map(|(_, m)| m);
    let Some(model) = requested.or_else(|| inner.failover.reapply.take()) else {
        return;
    };
    let on = inner
        .failover
        .final_model
        .clone()
        .unwrap_or_else(|| plan.model.clone());
    let allowed: &[String] = plan
        .failover
        .as_ref()
        .map_or(&[], |f| f.allowed_models.as_slice());
    if !allows(allowed, &model) {
        collector.record_notify(
            MODEL_REFUSED_REASON,
            None,
            &not_allowed_sentence(&model, allowed),
        );
        return;
    }
    let routes: Vec<&Route> = plan
        .failover
        .as_ref()
        .map(|f| f.routes.iter().collect())
        .unwrap_or_default();
    let Some(route) = routes.iter().find(|r| r.id == model).map(|r| (*r).clone()) else {
        let ids: Vec<String> = if routes.is_empty() {
            vec![plan.model.clone()]
        } else {
            routes.iter().map(|r| r.id.clone()).collect()
        };
        collector.record_notify(
            MODEL_REFUSED_REASON,
            None,
            &not_a_route_sentence(&model, &ids),
        );
        return;
    };
    if route.id == on {
        inner.failover.preferred = Some(route.id);
        return;
    }
    // Issue 1281: summary.json lists at most MAX_DIRECT_SWITCHES switches, as the ladder holds there; a requested
    // switch with the list full is refused in one sentence, and the message still goes out on the model the run is on.
    if inner.failover.switches.len() >= MAX_DIRECT_SWITCHES {
        collector.record_notify(
            MODEL_REFUSED_REASON,
            None,
            &format!(
                "The run has made {MAX_DIRECT_SWITCHES} model switches, the most it records, so it stays on {on} and does not switch to {}.",
                route.id
            ),
        );
        return;
    }
    // A session of a vendor whose encrypted reasoning is bound to the Region that wrote it never moves to a
    // route that may serve from another Region.
    let here = routes.iter().find(|r| r.id == on).map(|r| (*r).clone());
    if let (Some(f), Some(here)) = (plan.failover.as_ref(), here)
        && f.region_refuses(&here, &route)
    {
        collector.record_notify(
            MODEL_REFUSED_REASON,
            None,
            &format!(
                "Model {} may serve from another Region, and the conversation on {on} is bound to its Region, so the run stays on {on}.",
                route.id
            ),
        );
        return;
    }
    let timeout = plan
        .failover
        .as_ref()
        .map_or(Duration::from_secs(30), |f| f.switch_timeout);
    if let Err(why) = set_model(client, collector, session_id, &plan.engine, &route, timeout).await
    {
        collector.record_notify(
            MODEL_REFUSED_REASON,
            None,
            &format!(
                "The engine did not take model {}, so the run stays on {on}: {why}.",
                route.id
            ),
        );
        return;
    }
    let switch = DirectSwitch {
        n: u32::try_from(inner.failover.switches.len() + 1).unwrap_or(u32::MAX),
        at: format_rfc3339(now_unix()),
        from: on.clone(),
        to: route.id.clone(),
        kind: if same_model(&on, &route.id) {
            DirectSwitchKind::Route
        } else {
            DirectSwitchKind::Model
        },
        // The person asked for it: the ladder's fruitless-switch bound never sees it.
        class: REQUESTED_CLASS.to_string(),
        detail: None,
    };
    collector.record_provider_switch(&switch);
    inner.failover.final_model = Some(route.id.clone());
    inner.failover.preferred = Some(route.id);
    inner.failover.switches.push(switch);
}

/// Issue 1281: the reason word of the `notify` event that refuses a model the user asked for.
pub const MODEL_REFUSED_REASON: &str = "model_refused";

fn no_session() -> Box<Fail> {
    Box::new(Fail {
        setup: false,
        stage: "session/prompt",
        err: AcpError::Protocol("the run has no engine session".into()),
        fresh_start: false,
    })
}

/// One later stage of the run (the first is [`exchange`]).
#[allow(clippy::too_many_arguments)]
async fn run_stage<R, W, S>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Arc<Activity>,
    plan: &PromptPlan,
    tree: &dyn TreeProbe,
    inner: &mut Inner,
    host: &mut S,
    rec: Option<&EventRecorder>,
    stage: &Stage,
) -> Result<PromptDone, Box<Fail>>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
    S: Respawn<R = R, W = W>,
{
    // What one stage must not hand to the next: a tool a dropped prompt left running, the cancel flag, the stage's own facts.
    activity.reset_for_stage();
    inner.failover.begin_stage();
    match stage {
        Stage::Prompt(text) | Stage::Resume(text) => {
            let sid = inner.session_id.clone().ok_or_else(no_session)?;
            let sp = stage_plan(plan, inner, true);
            let kind = if matches!(stage, Stage::Resume(_)) {
                KIND_RESUME
            } else {
                KIND_INSTRUCTION
            };
            send_and_nudge(
                client, collector, activity, &sp, tree, inner, &sid, text, kind,
            )
            .await
        }
        Stage::TryModel { route, text } => {
            let sid = inner.session_id.clone().ok_or_else(no_session)?;
            let timeout = plan
                .failover
                .as_ref()
                .map_or(Duration::from_secs(30), |f| f.switch_timeout);
            set_model(client, collector, &sid, &plan.engine, route, timeout)
                .await
                .map_err(|why| {
                    Box::new(Fail {
                        setup: false,
                        stage: "session/set_config_option",
                        err: AcpError::Protocol(format!(
                            "the engine did not take model {}: {why}",
                            route.id
                        )),
                        fresh_start: false,
                    })
                })?;
            let from = inner
                .failover
                .final_model
                .clone()
                .unwrap_or_else(|| plan.model.clone());
            let switch = DirectSwitch {
                n: u32::try_from(inner.failover.switches.len() + 1).unwrap_or(u32::MAX),
                at: format_rfc3339(now_unix()),
                from,
                to: route.id.clone(),
                kind: DirectSwitchKind::Model,
                // The person chose it: the ladder's fruitless-switch bound never sees it.
                class: "user".to_string(),
                detail: None,
            };
            collector.record_provider_switch(&switch);
            inner.failover.final_model = Some(route.id.clone());
            inner.failover.switches.push(switch);
            let sp = stage_plan(plan, inner, true);
            let sending = text
                .clone()
                .unwrap_or_else(|| RESUME_PROMPT_INTERRUPTED.to_string());
            send_and_nudge(
                client,
                collector,
                activity,
                &sp,
                tree,
                inner,
                &sid,
                &sending,
                KIND_INSTRUCTION,
            )
            .await
        }
        Stage::FreshSession(spec) => {
            let sid = match fresh::start(client, collector, activity, plan, inner, host, spec).await
            {
                Ok(fresh::Started::Fresh(sid)) => sid,
                // Issue 277: the session the run had, loaded in the restarted process: it goes on with the fixed resume sentence, an
                // attempt of kind `resume`, on the route the load left it on. No `new-session` event: it is no fresh session.
                Ok(fresh::Started::Loaded(sid)) => {
                    let sp = stage_plan(plan, inner, true);
                    return send_and_nudge(
                        client,
                        collector,
                        activity,
                        &sp,
                        tree,
                        inner,
                        &sid,
                        RESUME_PROMPT_INTERRUPTED,
                        KIND_RESUME,
                    )
                    .await;
                }
                Err(mut f) => {
                    f.fresh_start = true;
                    return Err(f);
                }
            };
            if let Some(rec) = rec {
                rec.record(
                    EventType::TurnProgress,
                    fresh::new_session_event(inner.sessions, spec, spec.prompt.len()),
                );
            }
            let sp = stage_plan(plan, inner, false);
            send_and_nudge(
                client,
                collector,
                activity,
                &sp,
                tree,
                inner,
                &sid,
                &spec.prompt,
                KIND_FRESH,
            )
            .await
        }
    }
}

const KIND_INSTRUCTION: DirectAttemptKind = DirectAttemptKind::Instruction;
const KIND_RESUME: DirectAttemptKind = DirectAttemptKind::Resume;
const KIND_FRESH: DirectAttemptKind = DirectAttemptKind::FreshSession;

pub(crate) fn init_params() -> Value {
    json!({ "protocolVersion": 1, "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false } })
}

/// The first stage: setup (`initialize`, `session/new`, the model pin), then the user's prompt byte for byte, after the harness's block on
/// the delivery when the plan's prompt holds one.
async fn exchange<R, W, S>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Arc<Activity>,
    plan: &PromptPlan,
    tree: &dyn TreeProbe,
    inner: &mut Inner,
    host: &mut S,
) -> Result<PromptDone, Box<Fail>>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
    S: Respawn<R = R, W = W>,
{
    step(client, collector, "initialize", "initialize", init_params()).await?;
    // No `_meta`: the engine's own system prompt and its rules stand as they are.
    let new = step(
        client,
        collector,
        "session/new",
        "session/new",
        json!({ "cwd": plan.cwd, "mcpServers": [] }),
    )
    .await?;
    let session_id = new
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            Box::new(Fail {
                setup: true,
                stage: "session/new",
                err: AcpError::Protocol("session/new returned no sessionId".into()),
                fresh_start: false,
            })
        })?
        .to_string();
    inner.session_id = Some(session_id.clone());
    inner.failover.effort = session_effort(&new);
    // Events of any other session (an abandoned one) are dropped from here on.
    client.set_session(&session_id);
    let got = model_option(&new).flatten();
    // The summary keeps the catalog id; the engine is asked for, and judged by, its own form of it.
    inner.pinned = got.as_deref().map(|g| catalog_model_id(&plan.engine, g));
    let wanted = acp_model_value(&plan.engine, &plan.model);
    if got.as_deref() != Some(wanted.as_str()) {
        return Err(Box::new(Fail {
            setup: true,
            stage: "model pin",
            err: AcpError::ModelMismatch { wanted, got },
            fresh_start: false,
        }));
    }
    // The engine's own sign that the command time limit is in force: a session without it is told once and goes on.
    if let Some(note) = host.confirm().await {
        collector.record_notify(crate::engine::direct::LIMIT_REASON, None, &note);
    }
    set_session_title(client, collector, &plan.engine, &session_id).await;
    collector
        .hooks()
        .event(&Event::SessionStarted(SessionStarted {
            session_id: &session_id,
            number: 1,
            response: &new,
            cwd: &plan.cwd,
            trigger: None,
        }));
    // Issue 1257: the first prompt of the machine carries what a module adds to it: the message module answers in turn 1 with a message the
    // user sent before the run started, of either mode (issue 1493), and in a later session with those that wait (issue 1507). With no module, or none that answers, it is the plan's prompt, byte for
    // byte. The user's cancel stops every claim.
    let hooks = collector.hooks().clone();
    let first: std::borrow::Cow<'_, str> =
        if hooks.is_empty() || plan.cancel.as_ref().is_some_and(|c| *c.borrow()) {
            std::borrow::Cow::Borrowed(plan.prompt.as_str())
        } else {
            std::borrow::Cow::Owned(
                hooks
                    .first_prompt(&plan.prompt, collector.time_left(plan.timeout))
                    .await,
            )
        };
    send_and_nudge(
        client,
        collector,
        activity,
        plan,
        tree,
        inner,
        &session_id,
        &first,
        DirectAttemptKind::Prompt,
    )
    .await
}

/// Sends `text` as the prompt of the live session (with the ladder of retries and switches), then the optional nudge.
#[allow(clippy::too_many_arguments)]
async fn send_and_nudge<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Arc<Activity>,
    plan: &PromptPlan,
    tree: &dyn TreeProbe,
    inner: &mut Inner,
    session_id: &str,
    text: &str,
    first_kind: DirectAttemptKind,
) -> Result<PromptDone, Box<Fail>>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let fail = |err| {
        Box::new(Fail {
            setup: false,
            stage: "session/prompt",
            err,
            fresh_start: false,
        })
    };
    // The nudge compares the tree before and after each prompt; without one the probe is never called.
    let mut before = match &plan.nudge {
        Some(_) => tree.fingerprint().await,
        None => String::new(),
    };
    if inner.prompt_started.is_none() {
        inner.prompt_started = Some(Instant::now());
    }
    inner.stage_kind = first_kind;
    // After the memory guard ended a command, the next prompt the harness writes says so in one sentence.
    collector.note_next_prompt(crate::direct::memory_words::next_note(activity));
    // Issue 1281: a model the user asked for with a message takes the session before this prompt, the next turn.
    apply_requested_model(client, collector, plan, inner, session_id).await;
    let preferred = (inner.failover.preferred.is_some()).then(|| stage_plan(plan, inner, true));
    let plan: &PromptPlan = preferred.as_ref().unwrap_or(plan);
    let (mut done, reported) = prompt_with_retry_from(
        client,
        collector,
        activity,
        session_id,
        text,
        plan,
        &mut inner.attempts,
        &mut inner.failover,
        first_kind,
    )
    .await
    .map_err(fail)?;
    inner.usage.after_prompt(reported, collector.usage());
    collector.note_tally(inner.usage.total());
    let Some(nudge) = &plan.nudge else {
        done.usage = inner.usage.total();
        return Ok(done);
    };
    // The nudge: only after an end_turn that did not say DONE, never after a cancel, and not while nothing changes.
    let mut unchanged = 0;
    loop {
        let after = tree.fingerprint().await;
        unchanged = if after == before { unchanged + 1 } else { 0 };
        before = after;
        if done.stop_reason != "end_turn"
            || activity.cancel_sent()
            || plan.cancel.as_ref().is_some_and(|c| *c.borrow())
            || says_done(&collector.final_message())
            || inner.nudges >= nudge.max
            || unchanged >= NUDGE_UNCHANGED_LIMIT
        {
            break;
        }
        inner.nudges += 1;
        disk_boundary(&plan.retry, collector, &mut inner.failover).await;
        collector.note_next_prompt(crate::direct::memory_words::next_note(activity));
        let (next, reported) = crate::direct::retry::read_answer(
            &plan.engine,
            send_prompt(client, collector, session_id, &nudge.text).await,
        )
        .map_err(fail)?;
        inner.usage.after_prompt(reported, collector.usage());
        collector.note_tally(inner.usage.total());
        done = next;
    }
    done.usage = inner.usage.total();
    Ok(done)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod kept_process_count {
    use super::{DirectCollector, Inner};
    use crate::events::EventRecorder;

    fn begun(n: u32) -> DirectCollector {
        let mut c = DirectCollector::new(EventRecorder::new("run1", "direct"));
        for _ in 0..n {
            c.begin_prompt();
        }
        c
    }

    /// Issue 1035: the count of a kept engine process is the log's highest run at the change plus the prompts begun since; a
    /// number at or below the count, or none, changes nothing; a second kept session raises it only above what it is.
    #[test]
    fn i1035_a_kept_session_starts_the_count_from_the_highest_run_and_never_lowers_it() {
        let mut inner = Inner::new();
        let mut c = begun(1);
        assert_eq!(inner.process_runs(&c), 1);
        // The engine made rounds 2 and 3 of its own: the log says 3 at the change, the prompt counts 1.
        inner.session_kept_process(&c, Some(3));
        assert_eq!(inner.process_runs(&c), 3);
        c.begin_prompt();
        assert_eq!(
            inner.process_runs(&c),
            4,
            "the prompts begun since are added"
        );
        // None and a number at or below the count change nothing.
        inner.session_kept_process(&c, None);
        inner.session_kept_process(&c, Some(4));
        inner.session_kept_process(&c, Some(1));
        assert_eq!(
            inner.process_runs(&c),
            4,
            "a lagging or cut log lowered the count"
        );
        // A second kept session after a round of its own (run 5): the count is 5, then the prompt begun since.
        inner.session_kept_process(&c, Some(5));
        assert_eq!(inner.process_runs(&c), 5);
        c.begin_prompt();
        assert_eq!(inner.process_runs(&c), 6);
        // A number past u32 is taken as u32::MAX, and the sum never wraps.
        inner.session_kept_process(&c, Some(u64::MAX));
        assert_eq!(inner.process_runs(&c), u32::MAX);
        c.begin_prompt();
        assert_eq!(inner.process_runs(&c), u32::MAX);
    }
}
