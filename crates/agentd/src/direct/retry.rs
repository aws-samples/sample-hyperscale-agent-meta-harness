//! The first slice of provider failover: the one `session/prompt` of a direct run ends in a JSON-RPC error, and
//! agentd sends ONE fixed sentence on the same engine session ([`RESUME_PROMPT`]), at most a few times, with a wait that doubles.
//! The engine keeps its conversation and the work tree stays as it is, so the model picks up where the failed request left off.
//!
//! Why on the same session, with no restart: the failures this slice exists for end the prompt, not the engine. Measured on the
//! 3.0.71 binary against a fake Bedrock: a prompt that ended
//! `-32603` leaves the session usable (the next `session/prompt` runs and keeps the history), and a helper agent (the engine's helper-agent tool)
//! whose request timed out turned the main agent's otherwise finished prompt into the same `-32603 The operation timed out.`. Since fork patch
//! 0022 (issue 1505) the pinned engine answers such a prompt; a main agent's own failure still ends it as before.
//! A dead engine (a closed pipe) and a silent one (the 900 s watchdog) need a restart; that is the second slice.
//!
//! What this module decides: which failures are worth another try ([`classify_failure`]), how many ([`RetryPolicy::allowed`]) and
//! how long to wait ([`RetryPolicy::pause_before`]). The loop that applies it is [`prompt_with_retry`]; it records every try
//! ([`DirectAttempt`]), writes a `turn.progress` event and a log line for each retry, and stops at once for the user's cancel.
//! It never reads the work: whether the work is done is not its question.

use crate::acp::{AcpClient, AcpError, Activity};
use crate::direct::classify::{PromptDone, scrub_detail, with_note};
use crate::direct::collector::DirectCollector;
use crate::direct::disk::{self, DiskCheck, Limits, Reading};
use crate::direct::driver::{AuditSink, PromptPlan, send_prompt};
use crate::direct::engine_stop::{AttemptFacts, StopReport, Verdict};
use crate::direct::failover::{
    FRUITLESS_PROMPTS_MAX, FRUITLESS_WITHIN, FailoverPlan, FailoverRecord, HandedOver, Ladder,
    LadderPolicy, Next, Outage, ProbeAnswer, Route, RouteProbe, StopWhy, detail_with_note,
};
use crate::direct::local_fault::{self, Tally};
use crate::direct::slice::Spent;
use crate::direct::storage_watch::{Seen, StorageWatch, StorageWrite};
use crate::engine::config::acp_model_value;
use crate::engine::direct::{
    MODEL_IDLE_MARGIN_S, MODEL_IDLE_MAX_MS, MODEL_IDLE_MIN_MS, ModelIdleLimit,
};
use crate::engine::faults::{header_wait_ms, idle_limit_value, is_idle_timeout};
use crate::logging::LogSink;
use crate::time::{format_rfc3339, now_unix};
use harness_protocol::common::Usage;
use harness_protocol::direct::{
    DirectAttempt, DirectAttemptKind, DirectAttemptResult, DirectSwitch, DirectSwitchKind,
    MAX_DIRECT_SWITCHES,
};
use serde_json::{Value, json};
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;

mod disk_stop;
mod routes;

use disk_stop::{disk_stopped, short_disk};
pub(crate) use routes::set_model;
use routes::{leave_blocked_model, walk_ladder};

/// The sentence sent after a provider failure. One fixed line: it says what happened and asks the model to look at the tree and
/// go on. It names no marker and does not ask for a verdict.
pub const RESUME_PROMPT: &str = "A previous attempt on this work tree was interrupted by a provider failure. Inspect the work tree and continue the task.";
/// The sentence sent after the engine ended the prompt `cancelled` with no cancel from agentd (its own brake: a loop guard or the mistake
/// limit): the cause is not known to be the provider, so it is not named.
pub const RESUME_PROMPT_INTERRUPTED: &str = "A previous attempt on this work tree was interrupted. Inspect the work tree and continue the task.";

/// Issue 1233: whether `prompt` is the ladder's resume after a provider failure: [`RESUME_PROMPT`] alone (as before, whoever sent it), or
/// the resume that carries the words of a module ([`crate::direct::hooks::resume_with`], a user's `--next` message). `origin` is the
/// prompt's [`crate::direct::hooks::PromptSent::origin`]: a resume of the ladder has none, so a module's own prompt that begins with the
/// sentence and goes on is none of these. The goal loop's boundary of issue 1139 reads it.
pub fn is_provider_resume(prompt: &str, origin: Option<&str>) -> bool {
    prompt == RESUME_PROMPT
        || (origin.is_none()
            && prompt
                .strip_prefix(RESUME_PROMPT)
                .is_some_and(|rest| rest.starts_with("\n\n")))
}

/// Issue 1130: the words agentd puts after the engine's own request-timeout text (`crate::engine::faults::is_idle_timeout`). Issue 1142:
/// they say whose limit it is (the engine's: the launch carried no limit of the harness on one model request) and that the provider
/// returned no error (the engine's error carries no status of the provider). Issue 1195: a launch of the first engine in a direct run carries the
/// harness's limit, and its tries get [`idle_limit_set_words`] in their place; these words stay for a plan that carries no limit.
pub const IDLE_LIMIT_WORDS: &str = "The engine gives this text when its own time limit ends one model request; the harness set no such \
                                    limit, and the provider returned no error.";

/// Issue 1517: how [`IDLE_LIMIT_WORDS`] and [`IDLE_LIMIT_SET_HEAD`] both begin; a next session reads it back ([`stored_idle_timeout`]).
const IDLE_LIMIT_HEAD: &str =
    "The engine gives this text when its own time limit ends one model request;";

/// Issue 1195: how the words of a try begin when the launch carried the harness's own idle limit of one model request
/// (`CLINE_MODEL_IDLE_TIMEOUT_MS`, [`crate::engine::direct::model_idle_limit`]); [`idle_limit_set_words`] goes on with the value.
pub const IDLE_LIMIT_SET_HEAD: &str = "The engine gives this text when its own time limit ends one model request; the harness set this limit to ";

/// Issue 1195: the words in place of [`IDLE_LIMIT_WORDS`] and of the measurement of another case when the launch carried `limit`: the
/// value the harness set, the silence limit it was made from, and that the provider returned no error.
pub fn idle_limit_set_words(limit: ModelIdleLimit) -> String {
    let set_s = limit.ms() / 1_000;
    let silence = limit.silence_s();
    let held = if set_s + MODEL_IDLE_MARGIN_S == silence {
        String::new()
    } else {
        format!(
            ", held to the engine's {} to {} s",
            MODEL_IDLE_MIN_MS / 1_000,
            MODEL_IDLE_MAX_MS / 1_000
        )
    };
    format!(
        "{IDLE_LIMIT_SET_HEAD}{set_s} s for this run (its silence limit, {silence} s, less {MODEL_IDLE_MARGIN_S} s{held}), and the \
         provider returned no error."
    )
}

/// [`IDLE_LIMIT_WORDS`], the limit's value ([`crate::engine::faults::idle_limit_value`] of the run's engine and the engine's text
/// `message`) and what agentd
/// measured: how long the engine had sent nothing before the error (`silent`, the longer of the two last silences,
/// [`crate::acp::Activity::error_gap`]; left out when it is zero, as while a tool call ran) and how long the attempt ran. The files the
/// attempt changed stay in the work tree: a failed try resets nothing.
///
/// For a launch that carried `limit` (issue 1195), and an engine text that names no value of its own, the words name the limit the harness
/// set ([`idle_limit_set_words`]) in place of [`IDLE_LIMIT_WORDS`] and the measurement of another case; the silence and the try's length
/// stay. The engine's error carries no start time of the request; the silence before the error is the measure of the request's silent span.
pub fn idle_limit_note_with(
    engine: &str,
    message: &str,
    silent: Duration,
    ran: Duration,
    limit: Option<ModelIdleLimit>,
) -> String {
    let ran = ran.as_secs();
    let head = match limit {
        Some(l) if header_wait_ms(message).is_none() => idle_limit_set_words(l),
        _ => format!("{IDLE_LIMIT_WORDS} {}", idle_limit_value(engine, message)),
    };
    match silent.as_secs() {
        0 => {
            format!("{head} This attempt ran {ran} s; the files it changed stay in the work tree.")
        }
        s => format!(
            "{head} The engine sent nothing for the last {s} s of this attempt, which ran {ran} s; the \
             files it changed stay in the work tree."
        ),
    }
}

/// The most retries a setting may ask for (`AGENTD_DIRECT_PROVIDER_RETRIES`): a mistake cannot loop for hours.
pub const MAX_CONFIGURED_RETRIES: u32 = 6;
/// A wait is never longer than this, whatever the provider asked for.
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(120);

/// What kind of failure ended a try, which decides how many more tries it gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryClass {
    /// The provider or the network failed in a way that passes: a timeout, a throttle, a 5xx, a cut stream.
    Transient,
    /// The provider refused the request or the shape is unknown. The same request would fail again, but on an engine that
    /// ends the prompt with a helper agent's failure the main agent may have finished, so one more try is worth its small cost.
    Permanent,
    /// The provider refuses the route itself: the model is not found, or access to it is denied. The same route cannot work, so
    /// there is no resume on it, and with failover the route is out for the session.
    Unavailable,
    /// Another try cannot help: the output limit was hit, the provider refused the request's credentials,
    /// or the failure is not a provider failure this slice handles.
    Never,
    /// The provider's content filter blocked the model's response (issue 1151): the engine's sentence says another try is unlikely to
    /// help. No resume on the route; with failover the ladder moves the session to another model of the same vendor
    /// ([`crate::direct::failover::Ladder::failed`]) unless the request switched that off (`contentFilterSwitch`).
    ContentFilter,
    /// The conversation the engine replays is what the provider refuses, not the route: a 400 that names a message of the history
    /// (`messages.7.content.0.toolUse.input is invalid`), or a context that no longer fits. Another try, another route and another model
    /// would send the same history; the remedy is a fresh session from a digest. No
    /// resume, no switch, no exclusion: agentd ends the run and raises the `notify` event (`reason: history_unusable`) for the owner of that
    /// remedy.
    HistoryUnusable,
    /// The engine ended the prompt `cancelled` itself (nobody asked): its own brake (the loop guard, the mistake limit), not a provider
    /// failure. It has its own resume count ([`PromptPlan::engine_stop_resumes`]), is never answered with a switch of route or model, and
    /// never reaches the ladder.
    EngineStop,
}

impl RetryClass {
    /// The word `summary.json` and the progress event carry.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transient => "transient",
            Self::Permanent => "permanent",
            Self::Unavailable => "unavailable",
            Self::Never => "never",
            Self::ContentFilter => "content_filter",
            Self::EngineStop => "engine_stop",
            Self::HistoryUnusable => "history_unusable",
        }
    }
}

/// How the failure of the prompt is retried.
#[derive(Clone, Debug)]
pub struct RetryPolicy {
    max_transient: u32,
    max_permanent: u32,
    base_pause: Duration,
    /// Each wait is a random wait between half and all of the plain wait ([`equal_jitter`]), so that runs that failed together do not
    /// retry together; `false` waits the plain wait (the tests' policy).
    jitter: bool,
    /// One line per retry for the runtime log (CloudWatch).
    log: Option<Arc<dyn LogSink>>,
    /// The measurement of the session's two disks; `None` measures nothing.
    disk: Option<DiskCheck>,
    /// The watch of the session's storage; `None` makes no test write of its own.
    storage: Option<StorageWatch>,
    /// Issue 1198: a content filter at the reasoning effort `xhigh` or `max` first gets one more try on the same model at `high`
    /// ([`crate::direct::failover::LadderPolicy::lower_effort`]); `false` from the request's `contentFilterLowerEffort: false`.
    lower_effort: bool,
    /// Issue 1195: the idle limit of one model request the launch carried (`CLINE_MODEL_IDLE_TIMEOUT_MS`); the detail of a try that the
    /// engine's limit ended names it ([`idle_limit_note_with`]). `None`: the launch carried none, and the detail says so.
    model_idle: Option<ModelIdleLimit>,
    /// Issue 1428: where each disk stop's machine report goes as the audit copy `disk-stop-<n>.txt` ([`Self::with_audit`]); `None`
    /// stores none.
    audit: Option<StopAudit>,
    /// Issue 1512: what the session before this one spent on a chain it could not finish ([`Self::with_spent`]).
    spent: Spent,
}

/// Issue 1428: the audit sink of the run's disk stops, and how many the run has had: the number of the next `disk-stop-<n>.txt`.
#[derive(Clone)]
struct StopAudit {
    sink: Arc<dyn AuditSink>,
    stops: Arc<std::sync::atomic::AtomicU32>,
}

impl std::fmt::Debug for StopAudit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StopAudit")
            .field("stops", &self.stops)
            .finish_non_exhaustive()
    }
}

/// Issue 1428: how long the audit copy of a disk stop's machine report may take to store; a put that takes longer is given up, as the
/// put of a stop's digest is.
const DISK_STOP_UPLOAD_LIMIT: Duration = Duration::from_secs(30);

impl RetryPolicy {
    /// No retry: one prompt, as before this slice.
    pub fn off() -> Self {
        Self::new(0, Duration::from_secs(5))
    }

    /// `max_retries` tries for a transient failure and at most one for a permanent one, waits from `base_pause`, no jitter.
    pub fn new(max_retries: u32, base_pause: Duration) -> Self {
        Self {
            max_transient: max_retries,
            max_permanent: max_retries.min(1),
            base_pause,
            jitter: false,
            log: None,
            disk: None,
            storage: None,
            lower_effort: true,
            model_idle: None,
            audit: None,
            spent: Spent::default(),
        }
    }

    /// The policy of a real run: each wait is a random wait between half and all of the plain wait, so that runs that failed together do
    /// not retry together.
    pub fn standard(max_retries: u32, base_pause: Duration) -> Self {
        Self {
            jitter: true,
            ..Self::new(max_retries.min(MAX_CONFIGURED_RETRIES), base_pause)
        }
    }

    /// Issue 1512: the first prompt of the session goes on with a chain that the session before it left between two tries: `spent` resumes on
    /// the run's model are gone. Only the session's first prompt counts them; a later prompt starts a chain of its own.
    pub fn with_spent(mut self, spent: Spent) -> Self {
        self.spent = spent;
        self
    }

    /// The runtime log for the retry lines.
    pub fn with_log(mut self, log: Arc<dyn LogSink>) -> Self {
        self.log = Some(log);
        self
    }

    /// The measurement of the session's two disks: at each prompt boundary (one notice per crossing of an early mark) and, fresh,
    /// after a prompt failed with error -32603 (a short disk stops the call at once, [`prompt_with_retry_from`]).
    pub fn with_disk(mut self, check: DiskCheck) -> Self {
        self.disk = Some(check);
        self
    }

    /// Issue 1428: the audit sink of the run (`stop-digest-<n>.json` goes there too): each disk stop stores the machine report it logs
    /// as `disk-stop-<n>.txt`, `n` counting the run's disk stops from 1. A put that fails is logged by the sink and changes nothing
    /// in the stop.
    pub fn with_audit(mut self, sink: Arc<dyn AuditSink>) -> Self {
        self.audit = Some(StopAudit {
            sink,
            stops: Arc::default(),
        });
        self
    }

    /// The watch of the session's storage: each prompt boundary wakes it (one test write of the worker's own, which no prompt
    /// waits for), and the fresh measurement after a -32603 makes that write beside it, so that a stop whose numbers show room names
    /// the refusal and not a full disk. The decision to stop is the disk check's, as before.
    pub fn with_storage(mut self, watch: StorageWatch) -> Self {
        self.storage = Some(watch);
        self
    }

    /// Issue 1198: the one more try at `high` after a content filter at `xhigh` or `max`, on (the default) or off.
    pub fn with_lower_effort(mut self, on: bool) -> Self {
        self.lower_effort = on;
        self
    }

    /// Issue 1198: whether a content filter at `xhigh` or `max` first gets one more try on the same model at `high`.
    pub fn lower_effort(&self) -> bool {
        self.lower_effort
    }

    /// Issue 1195: the idle limit of one model request that the launch carried (`engine::direct::model_idle_limit`, the same call that
    /// wrote the variable), which the detail of a try that the engine's limit ended names. `None` keeps the words of a launch with none.
    pub fn with_model_idle_limit(mut self, limit: Option<ModelIdleLimit>) -> Self {
        self.model_idle = limit;
        self
    }

    /// One line of the runtime log, when the policy has one.
    fn log_line(&self, line: &str) {
        if let Some(log) = &self.log {
            log.line(line);
        }
    }

    /// The worker's own test write beside a fresh measurement: whether the storage refused it. `false` without a watch.
    async fn storage_refused(&self) -> bool {
        match &self.storage {
            Some(watch) => watch.test_now(Seen::EngineError).await == StorageWrite::Refused,
            None => false,
        }
    }

    /// How many retries a failure of this class gets.
    pub fn allowed(&self, class: RetryClass) -> u32 {
        match class {
            RetryClass::Transient => self.max_transient,
            RetryClass::Permanent => self.max_permanent,
            RetryClass::Unavailable
            | RetryClass::Never
            | RetryClass::ContentFilter
            | RetryClass::EngineStop
            | RetryClass::HistoryUnusable => 0,
        }
    }

    /// The wait before retry number `retry_no` (1 for the first): the base, doubled each time, at most 60 s; a `retryAfterS` in the
    /// error raises it (never lowers it) up to [`MAX_RETRY_AFTER`].
    pub fn pause_before(&self, retry_no: u32, err: &AcpError) -> Duration {
        let doubled = self
            .base_pause
            .saturating_mul(2u32.saturating_pow(retry_no.saturating_sub(1)))
            .min(Duration::from_secs(60).max(self.base_pause));
        match retry_after(err) {
            Some(asked) => doubled.max(asked.min(MAX_RETRY_AFTER)),
            None => doubled,
        }
    }

    /// A random wait between half and all of `d` ([`equal_jitter`] with a fresh draw); `d` when the policy has no jitter.
    pub fn jittered(&self, d: Duration) -> Duration {
        self.jittered_with(d, random_u64())
    }

    /// [`RetryPolicy::jittered`] with the draw given: `equal_jitter(d, draw)` on a policy with jitter, `d` on one without.
    pub fn jittered_with(&self, d: Duration, draw: u64) -> Duration {
        if self.jitter {
            equal_jitter(d, draw)
        } else {
            d
        }
    }

    /// [`RetryPolicy::jittered`], never shorter than the wait the provider asked for in `err` (its `retryAfterS`, at most
    /// [`MAX_RETRY_AFTER`]): only the ask is capped, never the whole wait.
    pub fn jittered_after(&self, d: Duration, err: &AcpError) -> Duration {
        self.jittered_after_with(d, err, random_u64())
    }

    /// [`RetryPolicy::jittered_after`] with the draw given.
    pub fn jittered_after_with(&self, d: Duration, err: &AcpError, draw: u64) -> Duration {
        self.jittered_with(d, draw)
            .max(retry_after(err).map_or(Duration::ZERO, |asked| asked.min(MAX_RETRY_AFTER)))
    }
}

/// Equal jitter: a wait between half and all of `d`, `d/2 + draw/u64::MAX * d/2` in nanoseconds. `draw` 0 gives the lower half (an odd
/// count of nanoseconds rounds it down) and `u64::MAX` gives `d`; zero stays zero. A `d` of more than `u64::MAX` nanoseconds (about 584
/// years) is returned as it is.
pub fn equal_jitter(d: Duration, draw: u64) -> Duration {
    let n = d.as_nanos();
    if n > u128::from(u64::MAX) {
        return d;
    }
    let lo = n / 2;
    let span = n - lo;
    let nanos = lo + span * u128::from(draw) / u128::from(u64::MAX);
    // `nanos` is at most `n`, which fits a u64 here.
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

/// A random number from the standard library: the hash of a counter under the random keys of a [`RandomState`], which the standard library
/// seeds from the system's randomness. The counter makes each draw differ within one process.
fn random_u64() -> u64 {
    static DRAWS: AtomicU64 = AtomicU64::new(0);
    RandomState::new().hash_one(DRAWS.fetch_add(1, Ordering::Relaxed))
}

/// The seconds the provider asked to wait (`data.retryAfterS` and its spellings), when it is a number.
pub fn retry_after(err: &AcpError) -> Option<Duration> {
    let AcpError::Rpc {
        data: Some(Value::Object(data)),
        ..
    } = err
    else {
        return None;
    };
    [
        "retryAfterS",
        "retryAfter",
        "retryAfterSeconds",
        "retry_after",
    ]
    .iter()
    .find_map(|k| data.get(*k))
    .and_then(Value::as_f64)
    .filter(|s| s.is_finite() && *s >= 0.0)
    .map(Duration::from_secs_f64)
}

/// The words of the engine's sentence for a response the provider's content filter blocked (issue 1151): "Model returned no content because
/// the response was blocked by a content filter. Retrying is unlikely to help — try rephrasing the request." They make
/// [`RetryClass::ContentFilter`]; another use of "blocked by a content filter" stays [`RetryClass::Never`].
const CONTENT_FILTER_WORDS: &str = "the response was blocked by a content filter";

/// Words in an error that mean another try changes nothing: a filter blocked the answer (other than [`CONTENT_FILTER_WORDS`]), the output
/// limit was reached.
const NEVER_WORDS: [&str; 2] = ["blocked by a content filter", "maximum output token limit"];

/// Words in an error that mean the conversation no longer fits the model's window ([`RetryClass::HistoryUnusable`]). They stay a rule
/// after [`is_window_stop`]: Bedrock's own input-too-long error is a `ValidationException` (400), a name that covers many causes; the
/// engine fork adds the class `context_window_exceeded` to it only when it ends the turn as a window overflow (patch 0009), and an engine
/// that sets no class leaves its words alone to tell it apart. A refused replay ([`names_a_message`]) has no field of its own.
const HISTORY_WORDS: [&str; 4] = [
    "context window",
    "too long for requested model",
    "context length",
    "maximum context",
];

/// True when `text` (lower case) names a message of the replayed history, as the provider does when one is malformed:
/// `messages.7.content.0.toolUse.input is invalid`.
fn names_a_message(text: &str) -> bool {
    text.match_indices("messages.").any(|(i, m)| {
        text[i + m.len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
    })
}

/// AWS exception names (without the `Exception` suffix, lower case) and engine error names that pass.
const TRANSIENT_NAMES: [&str; 15] = [
    "econnreset",
    "epipe",
    "etimedout",
    "econnrefused",
    "throttling",
    "toomanyrequests",
    "serviceunavailable",
    "internalserver",
    "modelstreamerror",
    "modeltimeout",
    "modelnotready",
    "timeouterror",
    "connectionclosed",
    // The session credentials are renewed through agentd; a request signed just before the renewal is refused once.
    "expiredtoken",
    "requestexpired",
];

/// Names of an error that mean the route itself is refused (lower case, without the `Exception` suffix).
const UNAVAILABLE_NAMES: [&str; 3] = ["accessdenied", "resourcenotfound", "modelnotfound"];

/// Issue 277 (review): the names of a token that expired (lower case, without the `Exception` suffix). agentd renews the session
/// credentials, so these stay [`RetryClass::Transient`] whatever status carries them, 401 included; they are also in [`TRANSIENT_NAMES`].
const EXPIRED_NAMES: [&str; 2] = ["expiredtoken", "requestexpired"];

/// The keys of a JSON-RPC error's `data` that may hold the provider's error name, in the order they are read: the first that holds
/// a string is the name. [`classify_failure`] and the stop digest (`recorder::DigestProviderError::of`) read the same list.
pub const ERROR_NAME_KEYS: [&str; 4] = ["errorName", "errorType", "name", "code"];

/// The provider's error name in `data`, as given: the string of the first of [`ERROR_NAME_KEYS`] that holds one. [`classify_failure`]
/// reads it and the stop digest stores it (only when it is a safe word), so both name the same key.
pub fn error_name(data: Option<&serde_json::Map<String, Value>>) -> Option<&str> {
    ERROR_NAME_KEYS
        .iter()
        .find_map(|k| data.and_then(|d| d.get(*k)).and_then(Value::as_str))
}

/// Issue 20: true when the error `data` says that the model's context window ended the turn, whatever the error's text says. The engine
/// fork (its patch 0009) puts the provider failure's structure in `data`: Bedrock's `stopReason` `model_context_window_exceeded` (compared as
/// the fork compares it: trimmed, lower case, `-` read as `_`), the error name `ModelContextWindowExceeded` (the first of
/// [`ERROR_NAME_KEYS`] that holds a name, as [`error_name`] reads it) and the class `context_window_exceeded`. Any one of the three is
/// enough.
pub fn is_window_stop(data: Option<&serde_json::Map<String, Value>>) -> bool {
    let field = |k: &str| data.and_then(|d| d.get(k)).and_then(Value::as_str);
    field("stopReason")
        .is_some_and(|r| r.trim().to_lowercase().replace('-', "_") == WINDOW_STOP_REASON)
        || error_name(data) == Some(WINDOW_ERROR_NAME)
        || field("errorClass") == Some(WINDOW_ERROR_CLASS)
}

/// Bedrock's `stopReason` for a response the context window ended, after the fork's normalisation ([`is_window_stop`]).
const WINDOW_STOP_REASON: &str = "model_context_window_exceeded";
/// The error name the fork gives that stop (patch 0009).
const WINDOW_ERROR_NAME: &str = "ModelContextWindowExceeded";
/// The class the fork gives a full window (patch 0009).
const WINDOW_ERROR_CLASS: &str = "context_window_exceeded";

/// Issue 20: true for a -32603 whose `data` passes [`is_window_stop`]; the stop's reason (`AssessFacts::window_stop`, set by the
/// driver) reads the same fact as [`classify_failure`].
pub fn is_window_error(err: &AcpError) -> bool {
    matches!(err, AcpError::Rpc { code: -32603, data, .. } if is_window_stop(data.as_ref().and_then(Value::as_object)))
}

/// Issue 277: names of an error (lower case, without the `Exception` suffix) that say the request's signature or credentials were
/// refused. The pinned engine sends its own auth-required error (-32000) only when its text test of the error matches; one it does not
/// recognise comes as -32603 with these names (fork patch 0009). Every try and every route of a run signs with the same session
/// credentials, so such a failure is [`RetryClass::Never`]: no resume, no switch. A token that expired is not here: agentd renews the
/// session credentials, so `ExpiredToken` and `RequestExpired` stay in [`TRANSIENT_NAMES`], also with status 401 ([`EXPIRED_NAMES`]).
const AUTH_NAMES: [&str; 5] = [
    "unrecognizedclient",
    "invalidsignature",
    "incompletesignature",
    "missingauthenticationtoken",
    "signaturedoesnotmatch",
];

/// Words that mean the route itself is refused: the model id is not valid for this account, Region or call.
const UNAVAILABLE_WORDS: [&str; 5] = [
    "model identifier is invalid",
    "on-demand throughput",
    "is not authorized to perform: bedrock",
    "don't have access to the model",
    "could not resolve the foundation model",
];

/// The class of a failure that ended the prompt. Only a JSON-RPC internal error (-32603), the code the engine uses for a failed model
/// request, is retried here; every other error is [`RetryClass::Never`], and so is a -32603 whose name or status says the credentials
/// were refused. A replayed history the provider refuses is [`RetryClass::HistoryUnusable`] whatever
/// the retry flag says.
pub fn classify_failure(err: &AcpError) -> RetryClass {
    // Issue 1151: an engine's own stop for a content-filter block is the same block as the first engine's error.
    if matches!(err, AcpError::EngineBlocked { .. }) {
        return RetryClass::ContentFilter;
    }
    let AcpError::Rpc {
        code: -32603,
        message,
        data,
    } = err
    else {
        return RetryClass::Never;
    };
    let data = data.as_ref().and_then(Value::as_object);
    // Issue 20: the provider's own field for a full window comes before every rule on words, the retry flag, the status and the name,
    // so a full window is never resumed or switched as a 5xx.
    if is_window_stop(data) {
        return RetryClass::HistoryUnusable;
    }
    let text = message
        .strip_prefix("Internal error: ")
        .unwrap_or(message)
        .to_lowercase();
    if text.contains(CONTENT_FILTER_WORDS) {
        return RetryClass::ContentFilter;
    }
    if NEVER_WORDS.iter().any(|w| text.contains(w)) {
        return RetryClass::Never;
    }
    if HISTORY_WORDS.iter().any(|w| text.contains(w)) || names_a_message(&text) {
        return RetryClass::HistoryUnusable;
    }
    if is_idle_timeout(message) {
        return RetryClass::Transient;
    }
    let flag = data
        .and_then(|d| d.get("isRetryable"))
        .and_then(Value::as_bool);
    let (status, name) = status_and_name(data);
    // Issue 277: a refused signature or credential (an authentication name, or HTTP 401) gets no resume and no switch. A token that
    // expired is renewed by agentd and stays transient, also at 401.
    let expired = name.as_deref().is_some_and(|n| EXPIRED_NAMES.contains(&n));
    if (status == Some(401) && !expired) || name.as_deref().is_some_and(|n| AUTH_NAMES.contains(&n))
    {
        return RetryClass::Never;
    }
    if flag == Some(true)
        || name
            .as_deref()
            .is_some_and(|n| TRANSIENT_NAMES.contains(&n))
        || status.is_some_and(|s| s >= 500 || matches!(s, 408 | 409 | 424 | 425 | 429))
    {
        return RetryClass::Transient;
    }
    if status == Some(404)
        || name
            .as_deref()
            .is_some_and(|n| UNAVAILABLE_NAMES.contains(&n))
        || UNAVAILABLE_WORDS.iter().any(|w| text.contains(w))
    {
        return RetryClass::Unavailable;
    }
    RetryClass::Permanent
}

/// The HTTP status (`statusCode`, else `status`) and the provider's error name ([`error_name`], lower case, without the `Exception`
/// suffix) of a -32603's `data`, as [`classify_failure`] and [`is_throttle`] read them.
fn status_and_name(data: Option<&serde_json::Map<String, Value>>) -> (Option<u64>, Option<String>) {
    let field = |k: &str| data.and_then(|d| d.get(k));
    let status = field("statusCode")
        .or_else(|| field("status"))
        .and_then(Value::as_u64);
    let name = error_name(data).map(|n| n.to_lowercase().trim_end_matches("exception").to_string());
    (status, name)
}

/// Issue 295: how many times the engine sent the failed request itself: the whole number in `data.attempts` of an error -32603. Fork patch
/// 0009 writes it only from the AI SDK's `RetryError`, an exhausted chain (6 for a 503 the chain gave up on, 3 for a compaction call).
/// `None` for another code, no data, no such field, or a value that is no whole number (a string, a fraction, a negative number).
pub fn engine_attempts(err: &AcpError) -> Option<u64> {
    let AcpError::Rpc {
        code: -32603,
        data: Some(data),
        ..
    } = err
    else {
        return None;
    };
    data.get("attempts").and_then(Value::as_u64)
}

/// Issue 295: the engine sent the request more than once on this route before it gave up ([`engine_attempts`] 2 or more), in any phase:
/// another resume here replays the whole history through the same chain again.
pub fn route_spent(err: &AcpError) -> bool {
    engine_attempts(err).is_some_and(|n| n >= 2)
}

/// Issue 295: a -32603 that is a throttle: status 429, or the error name `throttling` or `toomanyrequests` (read as
/// [`classify_failure`] reads them). It only picks the words of the log line of a spent route; it changes no count.
pub fn is_throttle(err: &AcpError) -> bool {
    let AcpError::Rpc {
        code: -32603, data, ..
    } = err
    else {
        return false;
    };
    let (status, name) = status_and_name(data.as_ref().and_then(Value::as_object));
    status == Some(429) || name.is_some_and(|n| n == "throttling" || n == "toomanyrequests")
}

/// Issue 295: the log line of a failure whose spent route the ladder gave fewer resumes ([`crate::direct::failover::Ladder::spent_lowered`]).
fn spent_line(err: &AcpError, allowed: u32, route: &str) -> String {
    let n = engine_attempts(err).unwrap_or_default();
    let throttle = if is_throttle(err) { ", a throttle" } else { "" };
    format!(
        "direct turn route spent: the engine sent the request {n} times itself{throttle}; {allowed} resumes on {route} before the next route"
    )
}

/// The progress event of a retry and the log line share these words.
fn retry_note(attempt: u32, of: u32, class: RetryClass, backoff: Duration, detail: &str) -> String {
    format!(
        "provider failure: try {attempt} of {of} follows in {} s ({}): {detail}",
        backoff.as_secs(),
        class.as_str()
    )
}

/// Waits `d`, or less when the user's cancel arrives; `true` when the wait ended because of it.
async fn pause(d: Duration, cancel: Option<&watch::Receiver<bool>>) -> bool {
    let Some(cancel) = cancel else {
        tokio::time::sleep(d).await;
        return false;
    };
    let mut cancel = cancel.clone();
    let sleep = tokio::time::sleep(d);
    tokio::pin!(sleep);
    loop {
        if *cancel.borrow() {
            return true;
        }
        tokio::select! {
            () = &mut sleep => return false,
            changed = cancel.changed() => if changed.is_err() {
                sleep.await;
                return false;
            },
        }
    }
}

/// The failover plan of a run that has another route to go to.
pub(crate) fn failover_of(plan: &PromptPlan) -> Option<&FailoverPlan> {
    plan.failover.as_ref().filter(|f| f.routes.len() > 1)
}

/// Waits `total` in pieces of at most the failover plan's `wait_slice`, marking the engine's silence clock between them (agentd is the one waiting, so the
/// provider-silence watchdog must not count it), or less when the user's cancel arrives; `true` when the wait ended because of it.
async fn wait_marking(total: Duration, plan: &PromptPlan, activity: &Activity) -> bool {
    let slice = failover_of(plan).map_or(total, |f| f.wait_slice);
    let mut left = total;
    while !left.is_zero() {
        let piece = left.min(slice.max(Duration::from_millis(1)));
        if pause(piece, plan.cancel.as_ref()).await {
            return true;
        }
        activity.touch();
        left = left.saturating_sub(piece);
    }
    false
}

/// Issue 1512: how a try ended, for [`model_answered`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TryEnd {
    /// The engine ended the turn by itself, whatever its stop reason.
    Finished,
    /// The prompt was cut while it was at work: a cancel of the user or of a module, whether the engine answered it with `cancelled`, with the
    /// provider's error (issue 1517) or not at all, or the engine's own stop.
    Cut,
    /// The provider or the engine failed it.
    Failed,
    /// The provider refused what the request holds ([`RetryClass::Permanent`]) within [`FRUITLESS_WITHIN`].
    Refused,
}

/// Issue 1512: the one place that says what counts as an answer of the model. An answer ends an outage: the route's resumes are given back
/// ([`Ladder::answered`]; issue 1517: while another route is usable only long work does, [`Ladder::worked_well`]), whoever spent them, and the notice of the outage closes.
/// No answer leaves the chain of retries as it is, for the next prompt and for the next session.
///
/// * A finished turn is an answer.
/// * A cut prompt is one when the model had written anything (`wrote`) or started a tool call, or, in a run with more than one route, when it had
///   worked as long as the longest wait (`long`): the provider had taken the request, and nobody knows how it would have ended.
/// * A failed prompt that nobody cut is one only when a tool call had completed. Words alone are none: a stream that breaks after a few words
///   each time would be sent again without end.
/// * A quick refusal is none, whatever came before it: it is no outage, and the same history would be refused again after each short call.
pub fn model_answered(end: TryEnd, facts: &AttemptFacts, wrote: bool, long: bool) -> bool {
    match end {
        TryEnd::Finished => true,
        TryEnd::Cut => wrote || facts.tool_calls > 0 || long,
        TryEnd::Failed => facts.completed > 0,
        TryEnd::Refused => false,
    }
}

/// The words after the detail of a stored try that failed, or that the engine stopped, although the model had answered in it ([`note_answer`]).
const ANSWERED_NOTE: &str = "the model had worked in this try";

/// Issue 1517: the words on the latest try that set the counts of its route to 0 ([`Ladder::worked_well`]), in place of [`ANSWERED_NOTE`].
const WORKED_WELL_NOTE: &str = "the model had worked for a long time in this try";

/// Issue 1512: a session ended between two tries: try `n`, the latest in which the model had answered, says so in its detail, because the summary
/// stores no tool calls of a try. The next session reads it back ([`stored_answer`]) and counts no failure before it. Issue 1517: `well` is the
/// latest try that set the counts of its route to 0 ([`stored_long_work`]).
pub fn note_answer(attempts: &mut [DirectAttempt], n: Option<u32>, well: Option<u32>) {
    for a in attempts {
        let note = if Some(a.n) == well {
            WORKED_WELL_NOTE
        } else if Some(a.n) == n {
            ANSWERED_NOTE
        } else {
            continue;
        };
        a.detail = Some(with_note(a.detail.as_deref().unwrap_or_default(), note));
    }
}

/// The end of the detail of a stored try that was cut before the model answered ([`cut_unanswered`]); its result is `ok` when the engine
/// acknowledged the cancel.
const CUT_UNANSWERED: &str = "the prompt was cancelled before the model answered";

/// Issue 1512: the chain a cut prompt leaves for the next one; `None` when there is nothing to go on with: no failure, no stop of the engine, no
/// open notice, and no resume that an earlier session spent.
fn handed_over(chain: HandedOver) -> Option<HandedOver> {
    (chain.failure.is_some()
        || chain.engine_stops > 0
        || chain.outage.notice_id.is_some()
        || chain.ladder.retry_progress().0 > 0)
        .then_some(chain)
}

/// Whether the stored try, a failure or a stop of the engine, came after an answer of the model.
pub fn stored_answer(a: &DirectAttempt) -> bool {
    has_note(a, ANSWERED_NOTE) || stored_long_work(a)
}

/// Issue 1517: whether the stored try set the counts of its route to 0.
pub fn stored_long_work(a: &DirectAttempt) -> bool {
    has_note(a, WORKED_WELL_NOTE)
}

/// `with_note` can begin the note in upper case and end it with a full stop.
fn has_note(a: &DirectAttempt, note: &str) -> bool {
    a.detail
        .as_deref()
        .is_some_and(|d| d.trim_end_matches('.').ends_with(&note[1..]))
}

/// Issue 1517: whether the engine's own idle limit ended the stored try: its detail holds the words of [`idle_limit_note_with`].
pub fn stored_idle_timeout(a: &DirectAttempt) -> bool {
    a.detail
        .as_deref()
        .is_some_and(|d| d.contains(IDLE_LIMIT_HEAD))
}

/// Whether the stored try was cut before the model answered.
pub fn cut_unanswered(a: &DirectAttempt) -> bool {
    a.detail
        .as_deref()
        .is_some_and(|d| d.ends_with(CUT_UNANSWERED))
}

fn cancel_up(plan: &PromptPlan) -> bool {
    plan.cancel.as_ref().is_some_and(|c| *c.borrow())
}

/// The small test request of `route`; `None` when the user's cancel came first, which ends it at once.
async fn probed(probe: &dyn RouteProbe, route: &Route, plan: &PromptPlan) -> Option<ProbeAnswer> {
    tokio::select! {
        biased;
        true = pause(Duration::MAX, plan.cancel.as_ref()) => None,
        answer = probe.probe(route) => Some(answer),
    }
}

/// The outage is over: its notice, when one is open, closes `recovered`, and the next one starts the count again.
fn outage_over(outage: &mut Outage, collector: &DirectCollector) {
    let over = std::mem::take(outage);
    if let Some(id) = over.notice_id {
        collector.record_outage_recovered(&id, over.waited.as_secs());
    }
}

/// The user stopped the run while it waited: there is no prompt in flight to cancel, so the cancel is recorded and the answer is the
/// engine's `cancelled`, which the classifier reads as the user's stop.
async fn cancelled_while_waiting<R, W>(
    client: &mut AcpClient<R, W>,
    activity: &Activity,
    session_id: &str,
) -> Result<(PromptDone, Option<Usage>), AcpError>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    activity.cancel_written();
    let _ = client
        .notify("session/cancel", json!({ "sessionId": session_id }))
        .await;
    Ok((
        PromptDone {
            stop_reason: "cancelled".into(),
            usage: None,
        },
        None,
    ))
}

/// Issue 135: the reason word of the `notify` event a ladder stop raises when the Region rule had left routes out
/// and no switch record took the note ([`region_stop`]).
pub const REGION_BOUND_REASON: &str = "region_bound";

/// The first words of that event's `detail`; the ladder's note of the routes it left out follows.
pub const REGION_STOP_WORDS: &str =
    "No route that keeps the session in its Region was left, so the run stopped switching";

/// Issue 135: the ladder stops with no route left (`StopWhy::NoRouteRemains`, or the loop finds no usable route while it waits) while
/// its note of the routes the Region rule left out is pending: no switch record took it, so the stop says it. The note goes into the detail of the last attempt (`summary.json`
/// `attempts`), into one `notify` event of the reason [`REGION_BOUND_REASON`] and into the log. Nothing when no note is pending.
fn region_stop(
    ladder: &mut Ladder,
    collector: &DirectCollector,
    attempts: &mut [DirectAttempt],
    policy: &RetryPolicy,
) {
    let Some(note) = ladder.take_region_note() else {
        return;
    };
    let sentence = detail_with_note(REGION_STOP_WORDS, &note);
    if let Some(a) = attempts.last_mut() {
        a.detail = Some(detail_with_note(
            a.detail.as_deref().unwrap_or_default(),
            &note,
        ));
    }
    collector.record_notify(REGION_BOUND_REASON, None, &sentence);
    policy.log_line(&format!("direct turn ladder stop: {sentence}"));
}

/// The wake-up spread of an outage wait: a random wait between half and all of the scheduled one ([`equal_jitter`]), and at least 5 s.
pub fn outage_wait_with(plain: Duration, draw: u64) -> Duration {
    equal_jitter(plain, draw).max(Duration::from_secs(5))
}

/// How long a stretch with every route down lasts before the run says so once (the signed ladder's `alarmAfterS`).
const OUTAGE_ALARM_AFTER: Duration = Duration::from_secs(900);

/// A prompt boundary: measures the session's two disks and announces each crossing of an early mark once (`notify`, reason
/// `disk_low`). It deletes nothing. A run with no disk check measures nothing.
///
/// The first boundary of a session also writes its reading to the log (`direct turn disk reading: ...`) and, when the
/// workspace check is on and the folder reads above `disk::NOTE_ABOVE_MB`, says the note about the session's storage: two `notify`
/// events with the reason `disk_note`, after the crossings, each with its log line (`direct turn disk note: ...`). The note uses the
/// reading this boundary takes anyway: it makes no reading, no write and no call of its own, and it raises no ladder event.
pub(crate) async fn disk_boundary(
    policy: &RetryPolicy,
    collector: &DirectCollector,
    record: &mut FailoverRecord,
) {
    // The storage is tested by the watch's own task; the prompt does not wait for it.
    if let Some(watch) = &policy.storage {
        watch.wake(Seen::PromptBoundary);
    }
    let Some(check) = &policy.disk else {
        return;
    };
    let reading = check.probe.measure().await;
    let first = record.folder_note.first_reading(&check.limits, &reading);
    if first.is_some() {
        policy.log_line(&format!(
            "direct turn disk reading: {}",
            crate::direct::disk::reading_words(&reading)
        ));
    }
    for note in check.crossings(&mut record.disk, &reading) {
        collector.record_notify("disk_low", None, &note);
        policy.log_line(&format!("direct turn disk low: {note}"));
    }
    for row in first.unwrap_or_default() {
        collector.record_note(crate::direct::disk::NOTE_REASON, &row);
        policy.log_line(&format!("direct turn disk note: {row}"));
    }
}

/// Issue 1151: the answer of a prompt of `engine` as the ladder and the stop table read it. An answer whose stop reason is the engine's sign
/// of a content-filter block (`crate::engine::config::content_filter_stop`) is [`AcpError::EngineBlocked`]; every other result is as it came.
pub fn read_answer(
    engine: &str,
    result: Result<(PromptDone, Option<Usage>), AcpError>,
) -> Result<(PromptDone, Option<Usage>), AcpError> {
    match (&result, crate::engine::config::content_filter_stop(engine)) {
        (Ok((done, _)), Some(stop)) if done.stop_reason == stop => Err(AcpError::EngineBlocked {
            engine: harness_protocol::common::ENGINE_DISPLAY_NAMES
                .iter()
                .find(|(name, _)| *name == engine)
                .map_or(engine, |(_, shown)| shown)
                .to_string(),
            stop_reason: done.stop_reason.clone(),
        }),
        _ => result,
    }
}

/// The error is the engine's -32603, the code it uses for a failed model request.
fn is_internal_error(err: &AcpError) -> bool {
    matches!(err, AcpError::Rpc { code: -32603, .. })
}

/// What follows a try that ended without an answer.
enum Step {
    /// The resume goes out.
    Resume,
    /// The call ends with the result of the try.
    End,
    /// The user's cancel ended the wait: the call ends as the user's stop, and the answer the loop held is dropped.
    Cancelled,
}

/// The latest try says how long the run waits after it.
fn note_backoff(attempts: &mut [DirectAttempt], wait: Duration) {
    if let Some(a) = attempts.last_mut() {
        a.backoff_s = Some(wait.as_secs());
    }
}

/// The engine's own stop: resume on the same route and model while the count allows, then end. Never a switch, never an exclusion, never a
/// fruitless-switch count.
///
/// The guard's stop on a bounded wait that was sent again is no loop. It does not spend the automatic resume, at most three times in
/// one session of a run (the collector counts, and it lives for one session: a later session of the run starts its count at 0), and the prompt
/// is resumed like any other engine stop. A stage that allows no resume at all gets none here either.
#[allow(clippy::too_many_arguments)]
async fn after_engine_stop(
    collector: &mut DirectCollector,
    activity: &Activity,
    plan: &PromptPlan,
    attempts: &mut [DirectAttempt],
    record: &mut FailoverRecord,
    chain: &mut HandedOver,
    report: &StopReport,
    model_now: &str,
) -> Step {
    let (policy, most) = (&plan.retry, plan.engine_stop_resumes);
    chain.ladder.engine_stopped();
    record.stage.stage_engine_stops += 1;
    record.stage.last_shape = Some(report.shape);
    record.stage.identical_calls = Some(report.facts.identical_tail);
    record.stage.failed_turns = Some(report.facts.failed_tail);
    let forgiven = most > 0 && collector.forgive_wait_stop();
    if !forgiven {
        if chain.engine_stops >= most {
            return Step::End;
        }
        chain.engine_stops += 1;
    }
    let n = if forgiven { 1 } else { chain.engine_stops };
    let wait = policy.jittered(policy.pause_before(n, &AcpError::Closed));
    note_backoff(attempts, wait);
    let (what, wait_s) = (report.describe(), wait.as_secs());
    if forgiven {
        let note = format!(
            "the engine stopped the run itself ({what}) while it waited for a command that ran long; this stop is not counted; the model stays {model_now}; the run goes on in {wait_s} s"
        );
        collector.record_wait_stop(wait_s, &note);
        policy.log_line(&format!(
            "direct turn engine stop on a wait, not counted: {note}"
        ));
    } else {
        let hint = report.hint();
        let note = format!(
            "the engine stopped the run itself ({what}); the model stays {model_now}; one more try follows in {wait_s} s"
        );
        collector.record_engine_stop(hint, n, most, wait_s, &note);
        policy.log_line(&format!(
            "direct turn engine stop {n} of {most}: {hint}: {note}"
        ));
    }
    if wait_marking(wait, plan, activity).await {
        return Step::Cancelled;
    }
    Step::Resume
}

/// Sends `text` as the prompt of the session and, when it ends in a provider failure that deserves another try, the fixed
/// [`RESUME_PROMPT`] on the same session after a wait, up to the policy's count for the failure's class. With failover routes
/// ([`PromptPlan::failover`]) a spent route is followed by a switch of the engine to the next route (the other profile of the same
/// model, then the other models), and when every route has failed the loop waits, probes and begins again at the preferred route
/// instead of failing ([`Ladder`] decides each step).
///
/// `attempts` gets one entry per try and `record` one entry per confirmed switch. A cancel from the user during a wait ends the run
/// as the user's stop: a `cancelled` answer is returned without another prompt. Any error that is not retried, and the last error
/// after the last retry, is returned unchanged.
///
/// Issue 1493: a prompt that was interrupted for a user's message can end in a provider failure too (the engine answered the cancel with the provider's
/// error). The user cancelled nothing, so the failure is judged as any other, and only where the resume would go out the call returns the
/// error: the message goes in the place of the resume, on the same ladder ([`HandedOver`]). Issue 1512: an interrupt that the engine acknowledged
/// with `cancelled` before the model answered ([`model_answered`]) hands the chain over too, and leaves the notice of an outage open. The user's cancel that was up
/// when the client read the answer ends the call at once, whatever the answer is.
///
/// A call is a stage of the run: its attempts continue the numbers of
/// `attempts`, its budgets (resumes, the engine-stop resume) are its own, and `record.stage` holds what it learned
/// ([`FailoverRecord::begin_stage`] starts a stage over). The first send is an attempt of kind `Prompt`; use
/// [`prompt_with_retry_from`] for another kind.
#[allow(clippy::too_many_arguments)]
pub async fn prompt_with_retry<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Arc<Activity>,
    session_id: &str,
    text: &str,
    plan: &PromptPlan,
    attempts: &mut Vec<DirectAttempt>,
    record: &mut FailoverRecord,
) -> Result<(PromptDone, Option<Usage>), AcpError>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    prompt_with_retry_from(
        client,
        collector,
        activity,
        session_id,
        text,
        plan,
        attempts,
        record,
        DirectAttemptKind::Prompt,
    )
    .await
}

/// The answer of one prompt, or how it failed.
type Answer = Result<(PromptDone, Option<Usage>), AcpError>;

/// What the model did in one try, and when the try began.
#[derive(Clone, Copy, Debug)]
struct Work {
    facts: AttemptFacts,
    began: tokio::time::Instant,
    ran: Duration,
    wrote: bool,
    /// It ran as long as the longest wait, in a run with more than one route.
    long: bool,
}

/// Why a try is a reason for another: a JSON-RPC error (its class decides), or the engine ending the prompt `cancelled` with nobody having
/// asked. That second one is the engine's own brake (its loop guard or its mistake limit; a really cut model stream is a -32603), not a
/// provider failure: it has its own class and its own resumes and never moves the ladder.
#[derive(Debug)]
struct Failure {
    class: RetryClass,
    /// The error the ladder and the waits read.
    err: AcpError,
    detail: String,
    /// The model the try ran on.
    model: String,
    /// The engine's own stop; `None` when the prompt ended in an error.
    stop: Option<StopReport>,
    /// The short disk that caused it ([`short_disk`]).
    disk: Option<disk::DiskFull>,
}

/// The chain of tries this call goes on with.
fn start_chain(
    plan: &PromptPlan,
    attempts: &[DirectAttempt],
    record: &mut FailoverRecord,
) -> HandedOver {
    let policy = &plan.retry;
    let mut ladder = match failover_of(plan) {
        Some(f) => f.ladder(policy.clone()),
        None => Ladder::new(
            vec![Route {
                id: plan.model.clone(),
                region: String::new(),
                context_tokens: 0,
                max_output_tokens: 0,
            }],
            LadderPolicy::new(policy.clone()),
        ),
    };
    let mut chain = match record.handed.take() {
        // Issue 1493: the chain of the interrupted prompt before this one goes on.
        Some(h) => HandedOver {
            ladder: ladder.going_on(h.ladder),
            ..h
        },
        None => {
            // Issue 1512: the session's first prompt goes on with the chain the session before it left. The count is of the run's model; a route
            // that a message asked for has its own (issue 1517).
            if attempts.is_empty() && ladder.route(ladder.current()).id == plan.model {
                ladder.count_resumes(policy.spent);
            }
            HandedOver {
                ladder,
                engine_stops: 0,
                outage: Outage::default(),
                failure: None,
            }
        }
    };
    // Issue 1198: the level of the session, when its own option can change it between two prompts.
    let level = record.effort.as_ref().map(|e| e.level.as_str());
    chain.ladder.set_effort(level);
    chain
}

/// Sends one prompt: the answer, the try as the summary lists it, and what the model did in it.
#[allow(clippy::too_many_arguments)]
async fn send_try<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    session_id: &str,
    plan: &PromptPlan,
    n: u32,
    kind: DirectAttemptKind,
    text: &str,
    model: &str,
) -> (Answer, DirectAttempt, Work)
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let started = now_unix();
    let began = tokio::time::Instant::now();
    let sent = send_prompt(client, collector, session_id, text).await;
    let failover = failover_of(plan);
    let attempt = DirectAttempt {
        n,
        kind,
        started_at: format_rfc3339(started),
        ended_at: format_rfc3339(now_unix()),
        result: DirectAttemptResult::Ok,
        retry_class: None,
        detail: None,
        backoff_s: None,
        model_id: failover.map(|_| model.to_string()),
    };
    let ran = began.elapsed();
    let work = Work {
        facts: collector.attempt_facts(),
        began,
        ran,
        wrote: collector.model_wrote(),
        long: failover.is_some_and(|f| ran >= f.wait_cap),
    };
    (read_answer(&plan.engine, sent), attempt, work)
}

/// Why the prompt ended without an answer; `None` when it was answered, or when the engine acknowledged a cancel.
fn failure_of(
    result: &Answer,
    plan: &PromptPlan,
    activity: &Activity,
    record: &mut FailoverRecord,
    work: &Work,
    model: String,
) -> Option<Failure> {
    let err = match result {
        Ok((done, _)) if self_cancelled(done, activity, plan) => {
            let stop = StopReport::new(work.facts, work.ran);
            return Some(Failure {
                class: RetryClass::EngineStop,
                err: AcpError::Closed,
                detail: format!(
                    "the engine ended the prompt cancelled with no cancel request ({}); the model was not changed",
                    stop.describe()
                ),
                model,
                stop: Some(stop),
                disk: None,
            });
        }
        Ok(_) => return None,
        Err(e) => e,
    };
    let mut detail = scrub_detail(&err.to_string());
    // Issue 1130: the engine's own idle limit ended the request. The detail, which the switch, the progress line and the hold note repeat, says
    // so with what agentd measured.
    if let AcpError::Rpc { message, .. } = err
        && crate::direct::failover::is_idle_timeout(err)
    {
        let (gap, limit) = (activity.error_gap(), plan.retry.model_idle);
        let note = idle_limit_note_with(&plan.engine, message, gap, work.ran, limit);
        detail = scrub_detail(&format!("{detail} {note}"));
        // Issue 1142: the summary's timing sums the length of such tries.
        *record.timed_out.get_or_insert_default() += work.ran;
    }
    Some(Failure {
        class: classify_failure(err),
        err: err.clone(),
        detail,
        model,
        stop: None,
        disk: None,
    })
}

/// The end of a call whose prompt was answered, or cancelled by agentd.
#[allow(clippy::too_many_arguments)]
fn answered(
    result: &Answer,
    mut attempt: DirectAttempt,
    work: &Work,
    collector: &DirectCollector,
    activity: &Activity,
    attempts: &mut Vec<DirectAttempt>,
    record: &mut FailoverRecord,
    mut chain: HandedOver,
) {
    // Issue 1512: the engine acknowledged a cancel before the model answered. The notice of an outage stays open, and after a module's
    // interrupt the chain goes on with the next prompt.
    let unanswered = matches!(result, Ok((done, _)) if done.stop_reason == "cancelled")
        && !model_answered(TryEnd::Cut, &work.facts, work.wrote, work.long);
    attempt.detail = unanswered.then(|| CUT_UNANSWERED.to_string());
    attempts.push(attempt);
    if !unanswered {
        // The turn finished, or the model had answered when it was cut: the notice of an outage is over, and so is the chain.
        outage_over(&mut chain.outage, collector);
    } else if activity.interrupted() {
        record.handed = handed_over(chain);
    }
}

/// Issue 1493: the cancel was made for a user's message, the user's own was not up, and the provider failed the prompt: the failure is judged
/// as any other. Issue 1512: the order the client recorded decides; a user's cancel that came after the failure ends the wait after it.
fn interrupted_to_send(result: &Answer, collector: &DirectCollector, activity: &Activity) -> bool {
    activity.interrupted()
        && !activity.cancel_came_first()
        && matches!(
            result,
            Err(AcpError::Rpc { .. } | AcpError::EngineBlocked { .. })
        )
        && collector.hooks().interrupted_to_send()
}

/// Nothing explains the stop, no tool call completed and it came soon: it could be a provider fault that showed no output. The route is asked
/// once with a small test request; only a route that does not answer makes the stop a provider failure, whose words come back.
async fn ask_after_stop(
    plan: &PromptPlan,
    activity: &Activity,
    ladder: &Ladder,
    record: &mut FailoverRecord,
    report: &StopReport,
) -> Option<String> {
    let probe = failover_of(plan)?.probe.as_ref()?;
    if activity.cancel_sent() || !report.needs_probe() {
        return None;
    }
    record.probes += 1;
    let route = ladder.route(ladder.current());
    // Issue 1512: the user's cancel ends the question; the stop stays the engine's, and the wait after it ends for the cancel.
    let answer = probed(probe.as_ref(), route, plan).await;
    plan.retry.log_line(&format!(
        "direct turn probe of {} after an unexplained stop: {answer:?}",
        route.id
    ));
    let down = answer.as_ref().map(|a| matches!(a, ProbeAnswer::Down(_)));
    match answer {
        Some(ProbeAnswer::Down(why)) if report.verdict(down) == Verdict::ProviderFailure => {
            Some(scrub_detail(&format!(
                "the engine ended the prompt cancelled with no cancel request, and the route did not answer a small test request ({why})"
            )))
        }
        _ => None,
    }
}

/// What the work of failed try `n` gives back to the chain; whether the model had answered in it (issue 1512).
#[allow(clippy::too_many_arguments)]
fn credit_work(
    result: &Answer,
    failure: &Failure,
    work: &Work,
    n: u32,
    collector: &DirectCollector,
    activity: &Activity,
    record: &mut FailoverRecord,
    chain: &mut HandedOver,
) -> bool {
    // How the try ended. A stop of the engine that the probe found to be a provider failure counts as failed.
    let end = match (result, failure.class) {
        (_, RetryClass::EngineStop) | (Err(AcpError::CancelIgnored), _) => TryEnd::Cut,
        (_, RetryClass::Permanent) if work.ran <= FRUITLESS_WITHIN => TryEnd::Refused,
        // Issue 1517: the provider's error answered a cancel that was written to the prompt: what the model wrote before it was an answer.
        (Err(AcpError::Rpc { .. } | AcpError::EngineBlocked { .. }), _)
            if activity.cancel_sent() =>
        {
            TryEnd::Cut
        }
        _ => TryEnd::Failed,
    };
    let worked = model_answered(end, &work.facts, work.wrote, work.long);
    if worked {
        record.answered_in = Some(n);
        chain.ladder.answered();
        // Issue 1517: the model showed work in a try as long as the longest wait, and not into the engine's idle limit: a route that works well.
        if work.long
            && (work.wrote || work.facts.tool_calls > 0)
            && !crate::direct::failover::is_idle_timeout(&failure.err)
        {
            record.worked_well_in = Some(n);
            chain.ladder.worked_well();
        }
        chain.failure = None;
    }
    // A submission that ran as long as the longest wait ended the outage too, though without an answer it gives no resume back.
    if worked || work.long {
        outage_over(&mut chain.outage, collector);
    }
    worked
}

/// The ladder's decision after a provider failure; `None` when the call ends with it.
fn next_after_failure(
    collector: &DirectCollector,
    plan: &PromptPlan,
    record: &mut FailoverRecord,
    ladder: &mut Ladder,
    failure: &Failure,
    work: &Work,
) -> Option<Next> {
    let policy = &plan.retry;
    let (class, model) = (failure.class, &failure.model);
    // The history the engine replays is what the provider refuses: another try, another
    // route or another model would send the same history, and a route must not be excluded for it. The run ends here; the notify
    // event tells the owner of the fresh-session remedy what happened.
    if class == RetryClass::HistoryUnusable {
        let note = format!(
            "the provider refuses the conversation the engine replays, not the route {model}: {}",
            failure.detail
        );
        collector.record_notify("history_unusable", None, &note);
        policy.log_line(&format!("direct turn history unusable: {note}"));
        return None;
    }
    // A switch whose first attempt did nothing counts toward the hold, and a run that has made as many switches as the summary can
    // list stops switching.
    ladder.attempt_ended(work.facts.completed, work.ran);
    if ladder.fruitless_prompts() >= FRUITLESS_PROMPTS_MAX {
        record.stage.cap_hit = true;
        // A run that can ask its user does so now; the others hold and wait for the deadline.
        if failover_of(plan).is_some_and(|f| f.stop_at_cap) {
            policy.log_line(&format!(
                "direct turn stops at the cap: {} prompts in a row completed no tool call",
                ladder.fruitless_prompts()
            ));
            return None;
        }
    }
    if record.switches.len() >= MAX_DIRECT_SWITCHES {
        ladder.force_hold();
    }
    let now = tokio::time::Instant::now().into_std();
    let decision = ladder.failed(class, &failure.err, now);
    // Issue 295: the engine spent its own retries on the route, and the ladder gave the route fewer resumes for it.
    if ladder.spent_lowered() {
        policy.log_line(&spent_line(&failure.err, ladder.retry_progress().1, model));
    }
    // Issue 1151: a model the content filter blocked stays out for the session's later prompts, also when no switch follows.
    record.keep_blocked(ladder.blocked());
    if class == RetryClass::ContentFilter && record.blocks(model) {
        record.block_error = Some(failure.err.clone());
    }
    // Issue 1512: from here to the next prompt the run is between two tries, whatever the ladder does meanwhile. Only a time limit
    // that ends the stage here keeps the words (the driver drops them at every other end).
    record.stage.waiting = Some(failure.detail.clone());
    Some(decision)
}

/// What follows a failed try: a short disk ends the call, the engine's own stop has its own resumes, a provider failure goes to the ladder.
#[allow(clippy::too_many_arguments)]
async fn after_failure<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Activity,
    session_id: &str,
    plan: &PromptPlan,
    attempts: &mut [DirectAttempt],
    record: &mut FailoverRecord,
    chain: &mut HandedOver,
    failure: &Failure,
    work: &Work,
) -> Step
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    // The cause is written down first, then announced; nothing below it runs: no resume, no wait, no switch, no probe of a route, no later
    // prompt. The person decides (the question of the input machine, or the end of the run).
    if let Some(full) = &failure.disk {
        let line = format!(
            "direct turn disk full: {}; no resume, no switch of route",
            full.line()
        );
        disk_stopped(&plan.retry, collector, record, full.clone(), &line);
        return Step::End;
    }
    let ladder = &mut chain.ladder;
    ladder.healthy_for(work.began.elapsed());
    if let Some(stop) = &failure.stop
        && failure.class == RetryClass::EngineStop
    {
        let model = &failure.model;
        return after_engine_stop(
            collector, activity, plan, attempts, record, chain, stop, model,
        )
        .await;
    }
    let Some(decision) = next_after_failure(collector, plan, record, ladder, failure, work) else {
        return Step::End;
    };
    let goes_on = walk_ladder(
        client, collector, activity, session_id, plan, attempts, record, chain, failure, decision,
    )
    .await;
    if !goes_on {
        return Step::End;
    }
    // Issue 1512: the user's cancel came while the ladder waited, asked or switched routes: the stop names the failure it was working on.
    if cancel_up(plan) {
        record.stage.cancel_followed = Some(failure.detail.clone());
        return Step::Cancelled;
    }
    Step::Resume
}

/// Asks what else explains the failure: a short disk is its cause, and a route that does not answer after an unexplained stop makes the stop
/// a provider failure.
async fn explain(
    plan: &PromptPlan,
    activity: &Activity,
    ladder: &Ladder,
    record: &mut FailoverRecord,
    mut failure: Failure,
    cancelled: bool,
) -> Failure {
    if let Some(stop) = &failure.stop {
        if let Some(down) = ask_after_stop(plan, activity, ladder, record, stop).await {
            failure.class = RetryClass::Transient;
            failure.detail = down;
        }
    } else if let Some(check) = &plan.retry.disk
        && !cancelled
        && is_internal_error(&failure.err)
    {
        let seen = &mut record.stage.diagnosed;
        failure.disk = short_disk(plan, check, &failure.err, failure.class, seen).await;
    }
    failure
}

/// The failed try as the summary lists it.
fn failed_try(attempt: DirectAttempt, failure: &Failure, cut_unanswered: bool) -> DirectAttempt {
    let (word, mut detail) = match &failure.disk {
        Some(full) => (
            full.reason_word(),
            scrub_detail(&format!("{} ({})", failure.detail, full.line())),
        ),
        None => (failure.class.as_str(), failure.detail.clone()),
    };
    if cut_unanswered {
        detail = detail_with_note(&detail, CUT_UNANSWERED);
    }
    DirectAttempt {
        result: match failure.stop {
            Some(_) => DirectAttemptResult::EngineCancelled,
            None => DirectAttemptResult::ProviderError,
        },
        retry_class: Some(word.to_string()),
        detail: Some(detail),
        ..attempt
    }
}

/// [`prompt_with_retry`] with the kind of the attempt that sends `text` (a later send of the call is always `Resume`).
#[allow(clippy::too_many_arguments)]
pub async fn prompt_with_retry_from<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Arc<Activity>,
    session_id: &str,
    text: &str,
    plan: &PromptPlan,
    attempts: &mut Vec<DirectAttempt>,
    record: &mut FailoverRecord,
    first_kind: DirectAttemptKind,
) -> Result<(PromptDone, Option<Usage>), AcpError>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let mut chain = start_chain(plan, attempts, record);
    // The prompt of the next resume; `None` before the first send.
    let mut resume: Option<String> = None;
    // Issue 1151: no prompt goes to a model the content filter blocked earlier in the engine session.
    let ladder = &mut chain.ladder;
    if let Some(blocked) =
        leave_blocked_model(client, collector, session_id, plan, record, ladder).await?
    {
        record.stage.cancel_followed = Some(blocked);
        return cancelled_while_waiting(client, activity, session_id).await;
    }
    loop {
        let waiting = record.stage.waiting.take();
        // Each prompt is a boundary at which the session's disks are looked at.
        disk_boundary(&plan.retry, collector, record).await;
        // Issue 1512: the user's cancel came after the wait, while the modules gave words for the resume or the disks were read: the resume does not
        // go out. After a failed try the stop names its failure; after the engine's own stop there is none.
        if resume.is_some() && cancel_up(plan) {
            record.stage.cancel_followed = waiting;
            return cancelled_while_waiting(client, activity, session_id).await;
        }
        let (kind, sending) = match &resume {
            None => (first_kind, text),
            Some(resume) => (DirectAttemptKind::Resume, resume.as_str()),
        };
        // The numbers continue those of the earlier calls of the run; each try adds one attempt.
        let n = u32::try_from(attempts.len() + 1).unwrap_or(u32::MAX);
        let model = chain.ladder.route(chain.ladder.current()).id.clone();
        let (result, attempt, work) = send_try(
            client, collector, session_id, plan, n, kind, sending, &model,
        )
        .await;
        let Some(failure) = failure_of(&result, plan, activity, record, &work, model) else {
            answered(
                &result, attempt, &work, collector, activity, attempts, record, chain,
            );
            return result;
        };
        let user_first = activity.cancel_came_first();
        let interrupted = interrupted_to_send(&result, collector, activity);
        let cancelled = user_first || (activity.cancel_sent() && !interrupted);
        let failure = explain(plan, activity, &chain.ladder, record, failure, cancelled).await;
        let worked = credit_work(
            &result, &failure, &work, n, collector, activity, record, &mut chain,
        );
        let cut_unanswered = !worked && failure.err == AcpError::CancelIgnored;
        attempts.push(failed_try(attempt, &failure, cut_unanswered));
        // A failure after a cancel is not retried. Issue 1512: a module's interrupt that the engine did not answer hands the chain over as an
        // acknowledged one does, when the model had not answered. A provider error or a dead engine after an interrupt ends the stage.
        if cancelled {
            if cut_unanswered && activity.interrupted() && !user_first {
                record.handed = handed_over(chain);
            }
            return result;
        }
        if result.is_err() {
            chain.failure = Some(failure.detail.clone());
        }
        let step = after_failure(
            client, collector, activity, session_id, plan, attempts, record, &mut chain, &failure,
            &work,
        )
        .await;
        resume = match step {
            Step::End => return result,
            Step::Resume if interrupted => {
                record.handed = Some(chain);
                return result;
            }
            Step::Resume => Some(resume_text(collector, plan, &failure).await),
            Step::Cancelled => None,
        };
        // The loop goes on, or ends as the user's stop: the answer of this try, if it had one, is dropped.
        if result.is_ok() {
            collector.record_answer_dropped();
        }
        if resume.is_none() {
            return cancelled_while_waiting(client, activity, session_id).await;
        }
    }
}

/// Issue 1233: the prompt of the next resume. The resume is the next prompt of the run, so the modules are asked first
/// ([`crate::direct::hooks::Hooks::resume`]): a user's `--next` message that waits goes out with it, after the sentence, instead of
/// after the whole retry chain. With no module, or none that answers, it is the sentence itself, byte for byte. The user's cancel stops
/// every claim: the cancel is final.
async fn resume_text(collector: &DirectCollector, plan: &PromptPlan, failure: &Failure) -> String {
    let resume = match failure.stop {
        Some(_) => RESUME_PROMPT_INTERRUPTED,
        None => RESUME_PROMPT,
    };
    let hooks = collector.hooks();
    if hooks.is_empty() || cancel_up(plan) {
        return resume.to_string();
    }
    hooks
        .resume(resume, collector.time_left(plan.timeout))
        .await
}

/// The engine ended the prompt `cancelled` and neither agentd nor the user asked for it.
fn self_cancelled(done: &PromptDone, activity: &Activity, plan: &PromptPlan) -> bool {
    done.stop_reason == "cancelled" && !activity.cancel_sent() && !cancel_up(plan)
}
