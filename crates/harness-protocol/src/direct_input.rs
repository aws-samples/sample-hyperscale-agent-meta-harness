//! The user correction path of a direct run.
//!
//! When Cline fails or gives up, agentd raises a question (a `needs-input` event), keeps the Cline session and the work tree alive for a
//! bounded wait, and takes one answer from the user: a new prompt in the same session, a fresh session, another model, or finish. This
//! module holds the shared wire shapes: the constants, the closed enums, the event payloads, the summary members, the fold that turns
//! the event log into the question the screen shows, and the size bound that keeps the question inside one inline event.
//!
//! Everything here is re-exported from [`crate::direct`], so a caller writes `harness_protocol::direct::NeedsInputPayload`.
//!
//! Reading rule (as everywhere in `direct`): event payloads and `summary.json` are read leniently (an unknown member is ignored, a
//! writer adds a member only with a protocol minor bump); the request bodies ([`crate::api::v1::InputAnswer`]) are strict.
//! Reason, `why`, `how` and `trigger` are strings on the wire so a reader survives a word added later; the enums below give the
//! words their one spelling.

use crate::envelope::{Authority, Envelope, EventType, Payload};
use crate::goal::GoalStatus;
use crate::image_rows::OLDER_WORKER_CODE;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

// ---- constants ------------------------------

/// `turn.progress` kind of the question (and of the non-blocking outage notice).
pub const PROGRESS_NEEDS_INPUT: &str = "needs-input";
/// `turn.progress` kind: the machine took the user's answer.
pub const PROGRESS_INPUT_RECEIVED: &str = "input-received";
/// `turn.progress` kind: the machine did not take an answer, with a reason.
pub const PROGRESS_INPUT_IGNORED: &str = "input-ignored";
/// `turn.progress` kind: the question is closed.
pub const PROGRESS_INPUT_CLOSED: &str = "input-closed";
/// `turn.progress` kind: a fresh Cline session started in the same work tree.
pub const PROGRESS_NEW_SESSION: &str = "new-session";
/// Protocol 1.90.0 (issue 1354): `turn.progress` kind: the run's last seal holds for one check result from its owner (`checkWaitS`). Its
/// members: `headSha` (the head the hold names), `hold` (1, 2, ... within the run), `copy` (the count of the copy that holds the head, so
/// `ham pull <runId> --snapshot` downloads exactly that tree), `waitS`, `until` (RFC 3339 UTC) and, when the scan left files out of the
/// commit, `leftOut`.
pub const PROGRESS_CHECK_WAIT: &str = "check-wait";
/// Protocol 1.90.0 (issue 1354): `turn.progress` kind: what the run did with a check result, or that none came within the hold. Its members:
/// `messageId`, `roundId`, `headSha`, `outcome`, `hold` and `taken` (one of [`CHECK_TAKEN_WORDS`]); `no-result` names the hold alone. Never a
/// log reference.
pub const PROGRESS_CHECK_RESULT: &str = "check-result";
/// Protocol 1.93.0 (issue 1375): the `kind` of the payload of the harness's `run.waiting` event that says the service accepted an answer to a
/// question ([`AnswerAcceptedPayload`]). control-api writes it in the write that queues the answer's control, so the two are one fact. A client
/// that predates the kind shows nothing for it.
pub const ANSWER_ACCEPTED_KIND: &str = "answer-accepted";
/// Protocol 1.93.0 (issue 1375): the member of a `turn.progress` event of the direct agent that says the worker took an answer from the queue
/// ([`AnswerTakenPayload`]). The event has no `kind`, as the event of a saved copy has none: a client that predates it ignores such an event and
/// would show one of an unknown kind as raw text.
pub const ANSWER_TAKEN_MEMBER: &str = "answerTaken";
/// The words of `taken` in a [`PROGRESS_CHECK_RESULT`] event: a pass for the head of the hold (`released`), a fail for it (`returned-to-work`),
/// a pass for another head or outside a hold (`stale`), a fail for another head or outside a hold (`feedback`), and a hold that ended with
/// no result for its head (`no-result`).
pub const CHECK_TAKEN_WORDS: [&str; 5] = [
    "released",
    "returned-to-work",
    "stale",
    "feedback",
    "no-result",
];

/// The longest user text (an answer to a question, a message to a running Cline), in UTF-8 bytes. The text is stored in one
/// DynamoDB item (limit 400 KB) beside a few small attributes, so 256 KiB leaves more than 130 KB of room; it is not in any event, so there is no
/// other bound below the request. There is no limit in characters.
pub const MAX_INPUT_TEXT_BYTES: usize = 256 * 1024;
/// The largest `inputWaitS` a request may carry: the longest run. agentd cuts every window to the time its session has left less
/// [`INPUT_MARGIN_S`], so a value above that is not an error and has no effect beyond it.
pub const MAX_INPUT_WAIT_S: u32 = 2_592_000;
// The two numbers are one: the wait may be as long as the run.
const _: () = assert!(MAX_INPUT_WAIT_S == crate::direct::MAX_MAX_RUN_S);
/// Protocol 1.90.0 (issue 1354): the one check of `checkWaitS`, the most seconds a run waits at its last seal for one check result from its
/// owner: 1 to [`MAX_INPUT_WAIT_S`]. 0 is never sent (no member is no hold).
pub fn check_wait_s_ok(s: u32) -> bool {
    (1..=MAX_INPUT_WAIT_S).contains(&s)
}
/// What an interactive `ham` asks for (decision A: 30 minutes). The server default when a client sends nothing is 0.
pub const DEFAULT_CLIENT_INPUT_WAIT_S: u32 = 1_800;
/// The window is clamped to the remaining life of the run less this margin.
pub const INPUT_MARGIN_S: u64 = 900;
/// No question opens when less than this would be left after the clamp.
pub const INPUT_MIN_WINDOW_S: u64 = 300;
/// Questions per run (decision G; the memo said 2).
pub const MAX_INPUT_REQUESTS: u32 = 3;
/// Automatic fresh sessions per run (memo R3).
pub const MAX_AUTO_SESSIONS: u32 = 1;
/// Fresh sessions the user may request per run, counted apart from the automatic one.
pub const MAX_USER_SESSIONS: u32 = 3;
/// Every route down for this long raises the non-blocking outage notice (memo R5).
pub const OUTAGE_NOTICE_AFTER_S: u64 = 1_800;
/// The ladder stops after this many prompts in a row without a new tool call or changed file (memo phase 3).
pub const MAX_FRUITLESS_PROMPTS: u32 = 12;
/// The notes of a fresh session besides the user's task: 200,000 bytes, about 50K tokens, 5 percent of a window of a million tokens. Whole sections are
/// dropped from the end, never cut. The task itself is whole in the digest and outside this budget.
pub const DIGEST_BUDGET_BYTES: usize = 200_000;
/// The part of the digest that is also written into the prompt of a fresh session.
pub const INLINE_SUMMARY_BYTES: usize = 24_000;
/// The serialized `needs-input` payload is bounded to this many bytes: the inline event limit less 296 bytes for the rest of the event.
pub const NEEDS_INPUT_PAYLOAD_BUDGET: usize = crate::envelope::MAX_INLINE_PAYLOAD_BYTES - 296;
/// control-api accepts an answer this many seconds after `expiresAt`.
pub const INPUT_ADMISSION_GRACE_S: i64 = 30;
/// The stop digest written at every stop is at most this large.
pub const MAX_STOP_DIGEST_BYTES: usize = 256 * 1024;

/// The most characters of the one-line `text` of a `needs-input` event.
pub const MAX_NEEDS_INPUT_TEXT_CHARS: usize = 160;
/// The most characters of its `title`.
pub const MAX_NEEDS_INPUT_TITLE_CHARS: usize = 120;
/// The most bytes of `lastMessage` (the tail of Cline's last message).
pub const MAX_NEEDS_INPUT_LAST_MESSAGE_BYTES: usize = 1_200;
/// The most paths in `files`.
pub const MAX_NEEDS_INPUT_FILES: usize = 12;
/// The most characters of one path in `files`.
pub const MAX_NEEDS_INPUT_FILE_CHARS: usize = 120;
/// The most rows in `models`.
pub const MAX_NEEDS_INPUT_MODELS: usize = 8;
/// The most characters of `evidence.lastError`.
pub const MAX_NEEDS_INPUT_ERROR_CHARS: usize = 200;
/// The most characters of `question` (the analyst's human question, later).
pub const MAX_NEEDS_INPUT_QUESTION_CHARS: usize = 300;
/// The most interventions and fresh sessions `summary.json` lists.
pub const MAX_DIRECT_INTERVENTIONS: usize = 32;

// ---- enums -----------------------------------------------------------------------------------------------------------

/// What the user (or, later, the analyzer) asks the machine to do. Wire words: `continue_with_prompt`, `new_session_with_prompt`,
/// `try_model`, `finish`. One control carries all four so a person and the analyzer share one path.
// Plain comments on the variants: a doc comment would turn the schema's `enum` into a `oneOf` of constants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InstructAction {
    // a new prompt in the same Cline session (the text is required)
    ContinueWithPrompt,
    // a fresh Cline session in the same work tree (the text is optional)
    NewSessionWithPrompt,
    // another route of this run, then a prompt (the text is optional)
    TryModel,
    // end the run with what exists
    Finish,
}

impl InstructAction {
    /// Every action, in declaration order.
    pub const ALL: [InstructAction; 4] = [
        Self::ContinueWithPrompt,
        Self::NewSessionWithPrompt,
        Self::TryModel,
        Self::Finish,
    ];

    /// The wire word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ContinueWithPrompt => "continue_with_prompt",
            Self::NewSessionWithPrompt => "new_session_with_prompt",
            Self::TryModel => "try_model",
            Self::Finish => "finish",
        }
    }

    /// The action for a wire word.
    pub fn from_wire(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == word)
    }
}

/// Who answered. control-api always writes `user`; `analyzer` is written only inside agentd.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InstructOrigin {
    // a person, through control-api
    User,
    // the in-process analyzer, later
    Analyzer,
}

impl InstructOrigin {
    /// The serde default of a control stored without an origin.
    pub fn user() -> Self {
        Self::User
    }

    /// The wire word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Analyzer => "analyzer",
        }
    }
}

/// Why a question was raised (or, for `provider_outage`, a notice).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NeedsInputReason {
    // a second Cline stop of its own (loop guard or mistake limit), after the one resume
    EngineStop,
    // end_turn with a message and no changed file
    NoChanges,
    // end_turn with a blank message
    NoMessage,
    // stopped_max_tokens
    OutputLimit,
    // stopped_max_requests
    RequestLimit,
    // stopped_refusal, or a provider content filter
    Refused,
    // the provider rejected the saved conversation after the automatic fresh session
    ReplayRejected,
    // the conversation no longer fits the context window after the automatic fresh session
    ContextFull,
    // a provider error the ladder could not absorb
    ProviderError,
    // the ladder stopped on its cap of fruitless prompts
    CapHit,
    // the engine process died after the automatic restart
    EngineDied,
    // a second silence
    Silence,
    // an unknown stop reason
    OtherStop,
    // NOT blocking: every route down for 30 minutes
    ProviderOutage,
}

impl NeedsInputReason {
    /// Every reason, in declaration order.
    pub const ALL: [NeedsInputReason; 14] = [
        Self::EngineStop,
        Self::NoChanges,
        Self::NoMessage,
        Self::OutputLimit,
        Self::RequestLimit,
        Self::Refused,
        Self::ReplayRejected,
        Self::ContextFull,
        Self::ProviderError,
        Self::CapHit,
        Self::EngineDied,
        Self::Silence,
        Self::OtherStop,
        Self::ProviderOutage,
    ];

    /// The wire word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EngineStop => "engine_stop",
            Self::NoChanges => "no_changes",
            Self::NoMessage => "no_message",
            Self::OutputLimit => "output_limit",
            Self::RequestLimit => "request_limit",
            Self::Refused => "refused",
            Self::ReplayRejected => "replay_rejected",
            Self::ContextFull => "context_full",
            Self::ProviderError => "provider_error",
            Self::CapHit => "cap_hit",
            Self::EngineDied => "engine_died",
            Self::Silence => "silence",
            Self::OtherStop => "other_stop",
            Self::ProviderOutage => "provider_outage",
        }
    }

    /// The reason for a wire word.
    pub fn from_wire(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == word)
    }

    /// True when the machine waits for an answer; false only for the outage notice.
    pub fn is_blocking(self) -> bool {
        self != Self::ProviderOutage
    }
}

/// Why the machine did not take an answer (`input-ignored.why`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InputIgnoreWhy {
    WindowClosed,
    UnknownRequest,
    AlreadyAnswered,
    SessionDead,
    BadAction,
    BadModel,
    Limit,
}

impl InputIgnoreWhy {
    /// Every word, in declaration order.
    pub const ALL: [InputIgnoreWhy; 7] = [
        Self::WindowClosed,
        Self::UnknownRequest,
        Self::AlreadyAnswered,
        Self::SessionDead,
        Self::BadAction,
        Self::BadModel,
        Self::Limit,
    ];

    /// The wire word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WindowClosed => "window-closed",
            Self::UnknownRequest => "unknown-request",
            Self::AlreadyAnswered => "already-answered",
            Self::SessionDead => "session-dead",
            Self::BadAction => "bad-action",
            Self::BadModel => "bad-model",
            Self::Limit => "limit",
        }
    }
}

/// How a question closed (`input-closed.how`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InputClosedHow {
    Expired,
    Cancelled,
    Deadline,
    Finish,
    Superseded,
    Recovered,
}

impl InputClosedHow {
    /// Every word, in declaration order.
    pub const ALL: [InputClosedHow; 6] = [
        Self::Expired,
        Self::Cancelled,
        Self::Deadline,
        Self::Finish,
        Self::Superseded,
        Self::Recovered,
    ];

    /// The wire word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
            Self::Deadline => "deadline",
            Self::Finish => "finish",
            Self::Superseded => "superseded",
            Self::Recovered => "recovered",
        }
    }
}

/// Who started a fresh session (`new-session.trigger`, `freshSessions[].trigger`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NewSessionTrigger {
    Harness,
    User,
    Analyzer,
}

impl NewSessionTrigger {
    /// The wire word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Harness => "harness",
            Self::User => "user",
            Self::Analyzer => "analyzer",
        }
    }
}

// ---- event payloads --------------------------------------------------------------

/// One row of the `models` list of a question: a route of this run that `try_model` may name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NeedsInputModel {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub context_tokens: u32,
}

/// The numbers a card shows. Counters of the run so far.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NeedsInputEvidence {
    pub attempts: u32,
    pub tool_calls: u64,
    pub files_changed: u32,
    /// The shape counter (identical tool calls in a row at the end of the stage), when the collector has it.
    pub identical_calls: Option<u32>,
    /// The shape counter (failed tool calls in a row), when the collector has it.
    pub failed_turns: Option<u32>,
    /// Scrubbed, at most [`MAX_NEEDS_INPUT_ERROR_CHARS`] characters.
    pub last_error: Option<String>,
    pub run_s: u64,
    pub sessions: u32,
}

/// The `payload.value` of a `turn.progress` event of kind `needs-input`; the envelope's `eventId` IS [`Self::request_id`]. A client that
/// predates this event still shows [`Self::text`] in the agent's last column.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NeedsInputPayload {
    /// [`crate::direct::DIRECT_TURN`].
    #[serde(default = "default_turn")]
    pub turn: u32,
    /// [`PROGRESS_NEEDS_INPUT`].
    pub kind: String,
    /// One line, at most [`MAX_NEEDS_INPUT_TEXT_CHARS`] characters.
    #[serde(default)]
    pub text: String,
    /// Equal to the envelope's `eventId`.
    pub request_id: String,
    /// 1 for the first request of the run.
    #[serde(default = "default_turn")]
    pub n: u32,
    /// A [`NeedsInputReason`] wire word; a string so a reader survives a new code.
    pub reason: String,
    /// Plain English, at most [`MAX_NEEDS_INPUT_TITLE_CHARS`] characters.
    #[serde(default)]
    pub title: String,
    /// The wire word of the held stop (`DirectOutcome`).
    #[serde(default)]
    pub stop_outcome: Option<String>,
    #[serde(default)]
    pub evidence: NeedsInputEvidence,
    /// The tail of Cline's last message, at most [`MAX_NEEDS_INPUT_LAST_MESSAGE_BYTES`] bytes.
    #[serde(default)]
    pub last_message: Option<String>,
    /// The first [`MAX_NEEDS_INPUT_FILES`] changed paths.
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub files_total: u32,
    /// False only for the `provider_outage` notice: no window, no options.
    #[serde(default = "default_true")]
    pub blocking: bool,
    #[serde(default)]
    pub options: Vec<InstructAction>,
    /// The routes `try_model` may name (at most [`MAX_NEEDS_INPUT_MODELS`]); empty when it is not offered.
    #[serde(default)]
    pub models: Vec<NeedsInputModel>,
    /// The analyzer's human question, later; absent in v1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// Null in v1 for every reason (the member stays on the wire for the analyzer).
    #[serde(default)]
    pub recommended: Option<InstructAction>,
    #[serde(default)]
    pub can_continue: bool,
    /// The window actually opened (0 for a notice).
    #[serde(default)]
    pub wait_s: u32,
    /// RFC 3339 UTC, agentd's clock; null for a notice.
    #[serde(default)]
    pub expires_at: Option<String>,
    /// Protocol 1.93.0 (issue 1375): `true` on a blocking question: the worker that asks it writes an event when it takes an answer
    /// ([`ANSWER_TAKEN_MEMBER`]), so an answer without one was not taken. Absent on a notice and on a question of an earlier worker, whose
    /// silence says nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reports_taken: Option<bool>,
}

fn default_turn() -> u32 {
    1
}

fn default_true() -> bool {
    true
}

/// A `String` cut to its first `max` characters.
fn head_chars_owned(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// The last `max` bytes of `s`, starting on a character boundary.
pub fn tail_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

impl NeedsInputPayload {
    /// The payload with every member cut to its stated limit (see the `MAX_NEEDS_INPUT_*` constants). Never changes `kind`, `requestId`,
    /// `n`, `reason`, `blocking`, `options`, `canContinue`, `waitS`, `expiresAt` or `reportsTaken`.
    pub fn clamp(mut self) -> Self {
        self.text = head_chars_owned(&self.text, MAX_NEEDS_INPUT_TEXT_CHARS);
        self.title = head_chars_owned(&self.title, MAX_NEEDS_INPUT_TITLE_CHARS);
        if let Some(m) = self.last_message.take() {
            self.last_message =
                Some(tail_bytes(&m, MAX_NEEDS_INPUT_LAST_MESSAGE_BYTES).to_string());
        }
        self.files.truncate(MAX_NEEDS_INPUT_FILES);
        for f in &mut self.files {
            if f.chars().count() > MAX_NEEDS_INPUT_FILE_CHARS {
                *f = head_chars_owned(f, MAX_NEEDS_INPUT_FILE_CHARS);
            }
        }
        self.models.truncate(MAX_NEEDS_INPUT_MODELS);
        if let Some(e) = self.evidence.last_error.take() {
            self.evidence.last_error = Some(head_chars_owned(&e, MAX_NEEDS_INPUT_ERROR_CHARS));
        }
        if let Some(q) = self.question.take() {
            self.question = Some(head_chars_owned(&q, MAX_NEEDS_INPUT_QUESTION_CHARS));
        }
        self
    }

    /// The compact JSON size of the payload, the figure the inline event limit counts.
    pub fn json_len(&self) -> usize {
        serde_json::to_vec(self).map_or(usize::MAX, |v| v.len())
    }

    /// The payload cut to its limits ([`Self::clamp`]) and then shrunk until its compact JSON is at most `budget` bytes
    /// ([`NEEDS_INPUT_PAYLOAD_BUDGET`] for an event), in this order: `lastMessage` (halved by bytes at a character boundary, keeping its
    /// tail, then dropped), `files` (halved, then dropped; `filesTotal` stays), `evidence.lastError`, `question`, `title` to 80
    /// characters, and last the model names (the ids stay). `kind`, `text`, `requestId`, `n`, `reason`, `blocking`, `options`,
    /// `canContinue`, `waitS`, `expiresAt`, `reportsTaken` and the model ids are never dropped or changed.
    pub fn bounded(self, budget: usize) -> Self {
        let mut p = self.clamp();
        // 1. lastMessage
        while p.json_len() > budget {
            match p.last_message.take() {
                Some(m) if m.len() > 1 => {
                    p.last_message = Some(tail_bytes(&m, m.len() / 2).to_string());
                }
                _ => break,
            }
        }
        if p.json_len() > budget {
            p.last_message = None;
        }
        // 2. files
        while p.json_len() > budget && !p.files.is_empty() {
            let keep = p.files.len() / 2;
            p.files.truncate(keep);
        }
        // 3. lastError, then the analyst's question
        if p.json_len() > budget {
            p.evidence.last_error = None;
        }
        if p.json_len() > budget {
            p.question = None;
        }
        // 4. title
        if p.json_len() > budget {
            p.title = head_chars_owned(&p.title, 80);
        }
        // 5. model names last
        if p.json_len() > budget {
            for m in &mut p.models {
                m.name = String::new();
            }
        }
        p
    }

    /// The payload as the JSON value of an event.
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// Protocol 1.93.0 (issue 1375): the payload of the harness's `run.waiting` event of kind [`ANSWER_ACCEPTED_KIND`]: the service accepted an
/// answer. It never carries the answer's text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnswerAcceptedPayload {
    /// [`ANSWER_ACCEPTED_KIND`].
    pub kind: String,
    /// The question the answer is for: the event id of its `needs-input` event.
    pub request_id: String,
    /// The wire word of an [`InstructAction`]: which kind of answer it is.
    pub action: String,
    /// When the service accepted it (RFC 3339 UTC).
    pub accepted_at: String,
}

/// Protocol 1.93.0 (issue 1375): the payload of the `turn.progress` event the worker writes once for each answer it takes from the queue. It
/// says that the session has the answer, not what the session does with it (`input-received` and `input-ignored` say that).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnswerTakenPayload {
    #[serde(default = "default_turn")]
    pub turn: u32,
    pub answer_taken: AnswerTaken,
}

/// The answer a worker took. It never carries the answer's text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnswerTaken {
    /// The question the answer is for, by the id the question is stored under.
    pub request_id: String,
    /// The wire word of an [`InstructAction`]: which kind of answer it is.
    pub action: String,
    /// When the worker took it (RFC 3339 UTC, the worker's clock).
    pub taken_at: String,
}

/// `input-received`: the machine took the answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InputReceivedPayload {
    #[serde(default = "default_turn")]
    pub turn: u32,
    /// [`PROGRESS_INPUT_RECEIVED`].
    pub kind: String,
    #[serde(default)]
    pub text: String,
    pub request_id: String,
    pub action: InstructAction,
    /// `try_model` only: the route id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default = "InstructOrigin::user")]
    pub origin: InstructOrigin,
    /// The length of the user's text in bytes; the text itself is never in an event.
    #[serde(default)]
    pub text_bytes: u64,
    /// Seconds from the question to the answer.
    #[serde(default)]
    pub waited_s: u64,
}

/// `input-ignored`: the machine did not take an answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InputIgnoredPayload {
    #[serde(default = "default_turn")]
    pub turn: u32,
    /// [`PROGRESS_INPUT_IGNORED`].
    pub kind: String,
    #[serde(default)]
    pub text: String,
    pub request_id: String,
    /// An [`InputIgnoreWhy`] wire word.
    pub why: String,
}

/// `input-closed`: the question is closed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InputClosedPayload {
    #[serde(default = "default_turn")]
    pub turn: u32,
    /// [`PROGRESS_INPUT_CLOSED`].
    pub kind: String,
    #[serde(default)]
    pub text: String,
    pub request_id: String,
    /// An [`InputClosedHow`] wire word.
    pub how: String,
    #[serde(default)]
    pub waited_s: u64,
}

/// `new-session`: a fresh Cline session started in the same work tree ("restarted from the work tree").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NewSessionPayload {
    #[serde(default = "default_turn")]
    pub turn: u32,
    /// [`PROGRESS_NEW_SESSION`].
    pub kind: String,
    #[serde(default)]
    pub text: String,
    /// Null for the automatic (harness) session.
    pub request_id: Option<String>,
    /// 2 for the first fresh session.
    pub session: u32,
    /// A [`NewSessionTrigger`] wire word.
    pub trigger: String,
    /// A [`NeedsInputReason`] wire word.
    pub reason: String,
    /// True when the engine process was stopped and started again.
    pub restarted_process: bool,
    pub digest_bytes: u64,
    pub prompt_bytes: u64,
}

// ---- summary.json members -----------------------------------------------------------------

/// One question and what became of it (`DirectSummary.interventions`). Never carries the user's text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectIntervention {
    pub n: u32,
    pub request_id: String,
    pub reason: String,
    /// RFC 3339.
    pub opened_at: String,
    /// RFC 3339.
    pub closed_at: String,
    pub waited_s: u64,
    /// `answered`, `expired`, `cancelled`, `deadline`, `finish` or `superseded`.
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<InstructAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<InstructOrigin>,
    /// `try_model` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_bytes: Option<u64>,
    /// The `n` of the next attempt this answer started, or of the last one for a close.
    pub at_attempt: u32,
}

/// One fresh session (`DirectSummary.freshSessions`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectFreshSession {
    /// 2 for the first fresh session.
    pub n: u32,
    /// `harness`, `user` or `analyzer`.
    pub trigger: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// RFC 3339.
    pub started_at: String,
    pub restarted_process: bool,
    pub digest_bytes: u64,
    pub digest_sha256: String,
    pub at_attempt: u32,
}

// ---- the fold ----------------------------------------------------------------------------------

/// The question the screen shows: the `needs-input` event that is still open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenRequest {
    pub request_id: String,
    /// The `ts` of the `needs-input` event.
    pub opened_ts: String,
    pub payload: NeedsInputPayload,
}

/// Where an accepted answer is (issue 1375). [`fold_input`] is the one place that decides it; every reader shows what it says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AnswerState {
    /// Accepted; no session has taken it yet.
    Waiting,
    /// A session took it from the queue.
    Taken,
    /// Accepted, for a question of a worker that does not report the taking: whether a session took it is not known.
    Answered,
    /// The question closed without it, or the run ended, and no session took it; or the only session that got it did not know its question
    /// (issue 1519).
    NotTaken,
}

impl AnswerState {
    /// Every state, in declaration order.
    pub const ALL: [AnswerState; 4] = [Self::Waiting, Self::Taken, Self::Answered, Self::NotTaken];

    /// The wire word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Taken => "taken",
            Self::Answered => "answered",
            Self::NotTaken => "not-taken",
        }
    }

    /// The state for a wire word.
    pub fn from_wire(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == word)
    }
}

/// The answer to a question, as the event log tells it. Never its text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoldAnswer {
    /// The wire word of an [`InstructAction`].
    pub action: String,
    /// When the service accepted it; when the session took it, for a log without the service's word.
    pub at: String,
    pub state: AnswerState,
    /// Why the session that took it did not use it (`input-ignored`'s `why`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignored: Option<String>,
}

/// A question that has an answer and that nothing has closed yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnsweredRequest {
    pub request_id: String,
    pub payload: NeedsInputPayload,
    pub answer: FoldAnswer,
}

/// A question that is over.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedRequest {
    pub request_id: String,
    pub n: u32,
    pub reason: String,
    /// `answered:<action>`, `expired`, `cancelled`, `deadline`, `finish`, `superseded`, `recovered`, `ended`, `session-lost`
    /// ([`CLOSED_SESSION_LOST`]) or `session-ended` ([`CLOSED_SESSION_ENDED`]).
    pub how: String,
    /// The `ts` of the event that closed it.
    pub ts: String,
    /// Issue 1375, for `session-lost` and `session-ended` while the run is not over: [`THEN_RESTART`] when a session follows that can ask again, [`THEN_END`] when
    /// none does ([`SessionWord`]). `None` for a question that a later session followed while the run delivers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub then: Option<String>,
    /// Issue 1375: the answer it had, when the log holds one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<FoldAnswer>,
}

impl ClosedRequest {
    /// The session used the answer: that is how the question closed.
    pub fn used_its_answer(&self) -> bool {
        self.how == "finish" || self.how.starts_with("answered:")
    }
}

/// What the event log says about the correction path of a run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputFold {
    /// A blocking question or a non-blocking notice that nothing has answered or closed.
    pub open: Option<OpenRequest>,
    /// Issue 1375: the question that has an answer and is not closed: it waits for nobody's answer any more. Never set beside `open`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered: Option<AnsweredRequest>,
    /// The last [`MAX_FOLD_CLOSED`] closed requests, oldest first.
    pub closed: Vec<ClosedRequest>,
    /// 1 plus the `new-session` events (never below the highest `session` a payload names).
    pub sessions: u32,
    /// The last `new-session` payload.
    pub last_session: Option<NewSessionPayload>,
}

impl Default for InputFold {
    fn default() -> Self {
        Self {
            open: None,
            answered: None,
            closed: Vec::new(),
            sessions: 1,
            last_session: None,
        }
    }
}

impl InputFold {
    /// The answer to the question `request_id`, when the fold holds one.
    pub fn answer_to(&self, request_id: &str) -> Option<&FoldAnswer> {
        self.answered
            .iter()
            .find(|a| a.request_id == request_id)
            .map(|a| &a.answer)
            .or_else(|| {
                self.closed
                    .iter()
                    .find(|c| c.request_id == request_id)
                    .and_then(|c| c.answer.as_ref())
            })
    }
}

/// The most closed requests [`InputFold::closed`] keeps.
pub const MAX_FOLD_CLOSED: usize = 8;

/// The `kind` of the payload of the harness's `run.waiting` event that says a session was lost.
pub const SESSION_LOST_KIND: &str = "session-lost";
/// The `kind` of the payload of the harness's `run.waiting` event that says the user's cancel is recorded. The
/// payload is an [`crate::api::v1::CancelRecorded`] with this `kind`. A client that predates the event reads `run.waiting` of the harness
/// only for [`SESSION_LOST_KIND`] and shows nothing for this one.
pub const CANCEL_RECORDED_KIND: &str = "cancel-recorded";
/// The `how` of a request that was open when its session was lost: no engine knows the request any more.
pub const CLOSED_SESSION_LOST: &str = "session-lost";
/// The `how` of a request that was open when the service said that its session ended, or that the run ends, and that the session did not
/// close itself in the log (issue 1375): nobody can answer it any more.
pub const CLOSED_SESSION_ENDED: &str = SESSION_ENDED_KIND;

/// The `kind` of the payload of the harness's `run.waiting` event that tells a session end that is no loss (issue 1368).
pub const SESSION_ENDED_KIND: &str = "session-ended";
/// The `kind` of the payload of the harness's `run.waiting` event that announces the one repair attempt of a run.
pub const SECRET_REPAIR_KIND: &str = "secret-repair";
/// `then` of the service's word on a session: another session follows.
pub const THEN_RESTART: &str = "restart";
/// `then` of the service's word on a session: the run ends.
pub const THEN_END: &str = "end";
/// `reason` of a [`SESSION_ENDED_KIND`] word: the engine ended the run itself.
pub const ENDED_BY_ENGINE: &str = "engine-stop";
/// `reason` of a [`SESSION_ENDED_KIND`] word: the session made the test report, or a part of it that another one goes on with (issue 1339).
pub const ENDED_BY_REPORT: &str = "test-report";

/// What follows the session that the service's newest word is about (issue 1375).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Follows {
    /// A session that goes on with the work.
    Session,
    /// Nothing: the run ends by itself.
    End,
    /// A session that makes only the test report (issue 1339): the engine ended the run, and no turn follows.
    Report,
}

/// The service's newest word on the sessions of a run (issue 1375): the one rule, for the fold and for control-api, by which a run is known to
/// have no session that could take an answer. The words are compared by their session numbers, so the order of two ids changes nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionWord {
    session: u32,
    follows: Option<Follows>,
    /// The newest session that a word or a start names.
    newest: u32,
    /// The run delivers what it has ([`delivers`]). Only the one repair session can still follow: its word, or a later start, takes this back.
    delivering: bool,
    /// The user's cancel is recorded: no further session starts.
    cancelled: bool,
    /// The service said that the run ends and saved no copy of its work, so it delivers nothing.
    pub delivers_nothing: bool,
}

impl SessionWord {
    /// The newest word among `events`.
    pub fn of<'a>(events: impl IntoIterator<Item = &'a Envelope>) -> Self {
        let mut word = Self::default();
        for e in events {
            word.note(e);
        }
        word
    }

    /// What follows session `at`, the one the run is at; `None` when the service has said nothing about it.
    pub fn after(&self, at: u32) -> Option<Follows> {
        if self.delivering {
            return Some(Follows::End);
        }
        let follows = self
            .follows
            .filter(|f| self.session >= at || *f == Follows::Report)?;
        // No session starts once the user's cancel is recorded, a report session no more than any other.
        Some(if self.cancelled {
            Follows::End
        } else {
            follows
        })
    }

    /// [`Self::after`] the newest session the words and the starts name: `None` while that session works.
    pub fn now(&self) -> Option<Follows> {
        self.after(self.newest)
    }

    /// The run delivers what it has, so no session of it is at work.
    pub fn delivering(&self) -> bool {
        self.delivering
    }

    /// Whether a session can start after session `at`: the service has not said that the run ends, and no cancel of the user is recorded.
    pub fn may_follow(&self, at: u32) -> bool {
        !self.cancelled && self.after(at) != Some(Follows::End)
    }

    /// Whether a session can still ask again. Without a word on what follows one may, unless the user's cancel is recorded.
    fn asks_again(&self) -> bool {
        !self.cancelled && !self.delivering && matches!(self.follows, None | Some(Follows::Session))
    }

    fn note(&mut self, e: &Envelope) {
        let Some(v) = inline_value(e) else {
            return;
        };
        if delivers(e) {
            self.delivering = true;
            return;
        }
        let session = v
            .get("session")
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());
        if session_started(e) {
            if let Some(n) = session.filter(|n| *n > self.newest) {
                self.newest = n;
                self.delivering = false;
            }
            // The start of a session takes back that the run ends, and never that only the report follows.
            if session.is_some_and(|n| n > self.session) && self.follows != Some(Follows::Report) {
                self.follows = Some(Follows::Session);
            }
            return;
        }
        let Some(kind) = session_word_kind(e) else {
            return;
        };
        if kind == CANCEL_RECORDED_KIND {
            self.cancelled = true;
            return;
        }
        let session = match session {
            // The word on the repair names the session that follows; what it says is about the one before.
            Some(n) if kind == SECRET_REPAIR_KIND => n.saturating_sub(1),
            Some(n) => n,
            None => self.session,
        };
        if session < self.session {
            return;
        }
        self.newest = self.newest.max(session);
        self.delivering &= kind != SECRET_REPAIR_KIND;
        let str_of = |k: &str| v.get(k).and_then(serde_json::Value::as_str);
        let ends = str_of("then") == Some(THEN_END);
        self.follows = Some(match kind {
            SECRET_REPAIR_KIND => Follows::Session,
            // The session the word names was not started, for the run's older worker.
            OLDER_WORKER_CODE => Follows::End,
            _ if ends => Follows::End,
            SESSION_ENDED_KIND
                if matches!(str_of("reason"), Some(ENDED_BY_ENGINE | ENDED_BY_REPORT)) =>
            {
                Follows::Report
            }
            // A report session is followed by another one or by none, whether it was lost or handed the rest of the report on (issue 1339).
            _ if self.follows == Some(Follows::Report) => Follows::Report,
            _ => Follows::Session,
        });
        self.session = session;
        self.delivers_nothing = ends && str_of("delivers") == Some("nothing");
    }
}

/// The kind of a `run.waiting` event of the harness that says what follows a session.
fn session_word_kind(e: &Envelope) -> Option<&str> {
    if e.event_type != EventType::RunWaiting || e.authority != Authority::Harness {
        return None;
    }
    progress_kind(e).filter(|k| {
        [
            SESSION_LOST_KIND,
            SESSION_ENDED_KIND,
            SECRET_REPAIR_KIND,
            OLDER_WORKER_CODE,
            CANCEL_RECORDED_KIND,
        ]
        .contains(k)
    })
}

/// The agent id the fold reads (the one agent of a direct run).
const FOLD_AGENT: &str = crate::direct::DIRECT_AGENT_ID;

fn inline_value(e: &Envelope) -> Option<&serde_json::Value> {
    match &e.payload {
        Payload::Inline { value } => Some(value),
        Payload::ClaimCheck { .. } => None,
    }
}

fn progress_kind(e: &Envelope) -> Option<&str> {
    inline_value(e)?.get("kind")?.as_str()
}

fn ends_the_run(e: &Envelope) -> bool {
    match e.event_type {
        EventType::RunCompleted | EventType::RunAborted => true,
        EventType::GoalStatus => {
            e.task_id.is_none()
                && inline_value(e)
                    .and_then(|v| v.get("status"))
                    .and_then(|s| serde_json::from_value::<GoalStatus>(s.clone()).ok())
                    .is_some_and(GoalStatus::is_terminal)
        }
        _ => false,
    }
}

/// The service's word that the run delivers what it has (`goal.status` of the harness for the run, `active` and `delivering`; issue 1375).
/// run-session writes it with the delivery plan, which it makes only when no session follows, so it says that the run ends also where no word
/// on a session does: the start of the session after a lost one was refused.
fn delivers(e: &Envelope) -> bool {
    let is = |k: &str, want: &str| {
        let v = inline_value(e).and_then(|v| v.get(k));
        v.and_then(serde_json::Value::as_str) == Some(want)
    };
    e.event_type == EventType::GoalStatus
        && e.authority == Authority::Harness
        && e.task_id.is_none()
        && is("status", "active")
        && is("phase", "delivering")
}

/// The start of a session of the `direct` agent (`turn.started`): every session's worker writes one before anything else.
fn session_started(e: &Envelope) -> bool {
    e.event_type == EventType::TurnStarted
        && e.authority == Authority::Agent
        && e.agent_id.as_deref() == Some(FOLD_AGENT)
}

fn decode<T: serde::de::DeserializeOwned>(e: &Envelope) -> Option<T> {
    serde_json::from_value(inline_value(e)?.clone()).ok()
}

/// The service's word that it accepted an answer (issue 1375).
fn answer_accepted(e: &Envelope) -> bool {
    e.event_type == EventType::RunWaiting
        && e.authority == Authority::Harness
        && progress_kind(e) == Some(ANSWER_ACCEPTED_KIND)
}

/// The direct agent's word that it took an answer from the queue (issue 1375).
fn answer_taken(e: &Envelope) -> bool {
    e.event_type == EventType::TurnProgress
        && e.agent_id.as_deref() == Some(FOLD_AGENT)
        && inline_value(e).is_some_and(|v| v.get(ANSWER_TAKEN_MEMBER).is_some())
}

/// What the log says about the answers of a run, by request id (issue 1375). It is collected before the questions are walked: the service's
/// events and the worker's take their ids from two clocks, so the word of an accepted answer can sort before its question.
#[derive(Default)]
struct Answers {
    /// `(action, time)` of the first word of the service, and of the first word of the worker.
    accepted: BTreeMap<String, (String, String)>,
    taken: BTreeMap<String, (String, String)>,
    /// The questions a session acknowledged with `input-received`.
    received: BTreeSet<String>,
    ignored: BTreeMap<String, String>,
    /// The questions of a worker that reports the taking.
    reports: BTreeSet<String>,
    run_over: bool,
}

impl Answers {
    fn collect(events: &[&Envelope]) -> Self {
        let mut a = Self::default();
        for e in events {
            if ends_the_run(e) {
                a.run_over = true;
            } else if answer_accepted(e) {
                if let Some(p) = decode::<AnswerAcceptedPayload>(e) {
                    a.accepted
                        .entry(p.request_id)
                        .or_insert((p.action, p.accepted_at));
                }
            } else if answer_taken(e) {
                if let Some(AnswerTakenPayload {
                    answer_taken: t, ..
                }) = decode(e)
                {
                    a.taken
                        .entry(t.request_id)
                        .or_insert((t.action, t.taken_at));
                }
            } else {
                match progress_kind(e) {
                    Some(PROGRESS_NEEDS_INPUT) => {
                        if let Some(p) = decode::<NeedsInputPayload>(e)
                            && p.reports_taken == Some(true)
                        {
                            a.reports.insert(p.request_id);
                        }
                    }
                    Some(PROGRESS_INPUT_RECEIVED) => {
                        if let Some(p) = decode::<InputReceivedPayload>(e) {
                            a.received.insert(p.request_id);
                        }
                    }
                    Some(PROGRESS_INPUT_IGNORED) => {
                        if let Some(p) = decode::<InputIgnoredPayload>(e) {
                            // Any other reason comes from the session that asked, so it says more than `unknown-request`.
                            let why = a
                                .ignored
                                .entry(p.request_id)
                                .or_insert_with(|| p.why.clone());
                            if why == InputIgnoreWhy::UnknownRequest.as_str() {
                                *why = p.why;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        a
    }

    /// The answer to `id` and its state. A question no word names has none, as in a log of an earlier service and worker.
    fn of(&self, id: &str) -> Option<FoldAnswer> {
        let taken = self.taken.get(id);
        let (action, at) = self.accepted.get(id).or(taken)?;
        let reports = self.reports.contains(id);
        let received = self.received.contains(id);
        let ignored = self.ignored.get(id).filter(|_| !received);
        // Issue 1519: the only session that got the answer did not ask its question, or had closed it: no session took it, also when a worker of
        // an earlier release wrote first that it did.
        let unknown = ignored.is_some_and(|w| w == InputIgnoreWhy::UnknownRequest.as_str());
        let state = if unknown {
            AnswerState::NotTaken
        } else if taken.is_some() || (reports && (received || ignored.is_some())) {
            AnswerState::Taken
        } else if !reports {
            AnswerState::Answered
        } else if self.run_over {
            AnswerState::NotTaken
        } else {
            AnswerState::Waiting
        };
        Some(FoldAnswer {
            action: action.clone(),
            at: at.clone(),
            state,
            ignored: ignored.cloned(),
        })
    }
}

/// Folds the events of a run into the correction path's state.
///
/// Reads `turn.progress` events of the `direct` agent whose payload kind is `needs-input`, `input-received`, `input-ignored`,
/// `input-closed` or `new-session`, and the events that end the run. The events are put in ULID order first and a repeated `eventId`
/// counts once, so a page boundary or a repeated read does not change the result.
///
/// - `needs-input` opens a request; an open request is closed as `superseded` first. A request id already seen (open or closed) is
///   a duplicate and changes nothing.
/// - `input-received` for the open id closes it as `answered:<action>`, except `finish`: `input-closed how=finish` follows.
/// - `input-closed` for the open id closes it with its `how`.
/// - `input-ignored` changes nothing of the question. With `unknown-request` as the only word of a session its answer is `not-taken`.
/// - `new-session` adds a session.
/// - `run.completed`, `run.aborted` and a terminal `goal.status` of the run close an open request as `ended`.
/// - The service's word that a session was lost (`run.waiting` of the harness, kind [`SESSION_LOST_KIND`], naming the session that
///   asked or a later one) and the start of a later session (`turn.started` of the agent with a greater `session` than the one in
///   progress when the request was opened) close an open request as [`CLOSED_SESSION_LOST`]: the session that asked is gone, and no
///   engine knows the request id any more. A reader of every shard holds the first, a reader of the agent's own events the second.
/// - Issue 1375: the service's word that the session that asked, or a later one, ended (kind [`SESSION_ENDED_KIND`]) and that no session asks
///   again, and its word that the run delivers, close an open request as [`CLOSED_SESSION_ENDED`]. After a hand-over (issue 1368) a request
///   without an answer stays open until the next session starts, whose start then closes it as [`CLOSED_SESSION_ENDED`]: nothing was lost. The session's own
///   close is truer: it takes the place of that one when it is read later.
/// - Issue 1375: the service's word that it accepted an answer (`run.waiting` of the harness, kind [`ANSWER_ACCEPTED_KIND`]) and the worker's
///   that it took one ([`ANSWER_TAKEN_MEMBER`]) give the question its answer: a question with one is not open, it stands in
///   [`InputFold::answered`] until something closes it, and a closed one keeps it. The [`AnswerState`] is decided here and nowhere else.
/// - A question of a lost or ended session says what follows ([`ClosedRequest::then`]) by the service's newest word on the run's sessions
///   ([`SessionWord`]), until the run is over. Once the run delivers, only a question of its last session says that the run ends.
///
/// An event that does not decode is skipped.
pub fn fold_input<'a>(events: impl IntoIterator<Item = &'a Envelope>) -> InputFold {
    let mut evs: Vec<&Envelope> = events
        .into_iter()
        .filter(|e| {
            ends_the_run(e)
                || delivers(e)
                || answer_accepted(e)
                || answer_taken(e)
                || session_word_kind(e).is_some()
                || session_started(e)
                || (e.event_type == EventType::TurnProgress
                    && e.agent_id.as_deref() == Some(FOLD_AGENT)
                    && matches!(
                        progress_kind(e),
                        Some(
                            PROGRESS_NEEDS_INPUT
                                | PROGRESS_INPUT_RECEIVED
                                | PROGRESS_INPUT_IGNORED
                                | PROGRESS_INPUT_CLOSED
                                | PROGRESS_NEW_SESSION
                        )
                    ))
        })
        .collect();
    evs.sort_by(|a, b| a.event_id.cmp(&b.event_id));
    evs.dedup_by(|a, b| a.event_id == b.event_id);

    let answers = Answers::collect(&evs);
    let word = SessionWord::of(evs.iter().copied());
    let mut fold = InputFold::default();
    let mut seen: Vec<String> = Vec::new();
    let mut new_sessions: u32 = 0;
    let mut named_session: u32 = 1;
    // The worker session in progress, as the agent's `turn.started` events name it (1 until one names another), and the one
    // that asked the open request.
    let mut worker_session: u32 = 1;
    let mut asked_by: u32 = 1;
    // Issue 1375: the session that asked handed over to the next one.
    let mut handed_over = false;
    // Issue 1375: the session that asked each question, and the newest session that worked, by its start or by the word on its end.
    let mut askers: BTreeMap<String, u32> = BTreeMap::new();
    let mut last_worked: u32 = 1;
    let mut names_sessions = false;

    fn close(fold: &mut InputFold, how: String, ts: &str) {
        if let Some(open) = fold.open.take() {
            fold.closed.push(ClosedRequest {
                request_id: open.request_id,
                n: open.payload.n,
                reason: open.payload.reason,
                how,
                ts: ts.to_string(),
                then: None,
                answer: None,
            });
            if fold.closed.len() > MAX_FOLD_CLOSED {
                fold.closed.remove(0);
            }
        }
    }

    // The session's own word on how its request closed, read after the service's word that the session ended.
    fn close_again(fold: &mut InputFold, request_id: &str, how: String, ts: &str) {
        let mut closed = fold.closed.iter_mut();
        if let Some(c) =
            closed.find(|c| c.request_id == request_id && c.how == CLOSED_SESSION_ENDED)
        {
            c.how = how;
            c.ts = ts.to_string();
        }
    }

    for e in evs {
        if ends_the_run(e) {
            close(&mut fold, "ended".into(), &e.ts);
            continue;
        }
        if delivers(e) {
            close(&mut fold, CLOSED_SESSION_ENDED.into(), &e.ts);
            continue;
        }
        // The session that asked the open request is gone. The service says which session it lost; a later session says its
        // number at its start. The numbers are compared, so the start of the session that asked, or a word about an earlier
        // session, closes nothing whatever the order of two ids of one millisecond.
        let named = inline_value(e)
            .and_then(|v| v.get("session"))
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0);
        let word_on_it = named.is_none_or(|over| over >= asked_by);
        let over = matches!(
            session_word_kind(e),
            Some(SESSION_LOST_KIND | SESSION_ENDED_KIND)
        );
        // A word on a start that never ran names a session too: one that worked sent a heartbeat or has a time of its end.
        let ran = || {
            inline_value(e)
                .is_some_and(|v| v.get("lastHeartbeatAt").is_some() || v.get("endedAt").is_some())
        };
        if session_started(e) || (over && ran()) {
            last_worked = last_worked.max(named.unwrap_or(1));
        }
        // A worker of an earlier release names no session at its start: the word on the end of its session does.
        names_sessions |= session_started(e) && named.is_some();
        if over
            && word_on_it
            && !names_sessions
            && !handed_over
            && let (Some(open), Some(n)) = (&fold.open, named)
        {
            askers.insert(open.request_id.clone(), n);
        }
        match session_word_kind(e) {
            Some(SESSION_LOST_KIND) if word_on_it => {
                // The session that asked handed over: the lost one is a session after it.
                let how = if handed_over && named.is_some_and(|lost| lost > asked_by) {
                    CLOSED_SESSION_ENDED
                } else {
                    CLOSED_SESSION_LOST
                };
                close(&mut fold, how.into(), &e.ts);
            }
            Some(SESSION_ENDED_KIND) if word_on_it => {
                handed_over = SessionWord::of([e]).now() == Some(Follows::Session);
                // The next session closes it, when one can still start. An answer waits for the session that asked and for no other one.
                let open = fold.open.as_ref();
                let answered = open.is_some_and(|o| answers.of(&o.request_id).is_some());
                if answered || !handed_over || !word.asks_again() {
                    close(&mut fold, CLOSED_SESSION_ENDED.into(), &e.ts);
                }
            }
            _ => {}
        }
        if session_started(e) {
            if let Some(n) = named.filter(|n| *n > worker_session) {
                worker_session = n;
                if n > asked_by {
                    let how = if handed_over {
                        CLOSED_SESSION_ENDED
                    } else {
                        CLOSED_SESSION_LOST
                    };
                    close(&mut fold, how.into(), &e.ts);
                }
            }
            continue;
        }
        match progress_kind(e) {
            Some(PROGRESS_NEEDS_INPUT) => {
                let Some(p) = decode::<NeedsInputPayload>(e) else {
                    continue;
                };
                if p.request_id.is_empty() || seen.contains(&p.request_id) {
                    continue;
                }
                close(&mut fold, "superseded".into(), &e.ts);
                seen.push(p.request_id.clone());
                asked_by = worker_session;
                askers.insert(p.request_id.clone(), asked_by);
                handed_over = false;
                fold.open = Some(OpenRequest {
                    request_id: p.request_id.clone(),
                    opened_ts: e.ts.clone(),
                    payload: p,
                });
            }
            Some(PROGRESS_INPUT_RECEIVED) => {
                let Some(p) = decode::<InputReceivedPayload>(e) else {
                    continue;
                };
                let open_id = fold.open.as_ref().map(|o| o.request_id.as_str());
                if p.action == InstructAction::Finish {
                    continue;
                }
                let how = format!("answered:{}", p.action.as_str());
                if open_id == Some(p.request_id.as_str()) {
                    close(&mut fold, how, &e.ts);
                } else {
                    close_again(&mut fold, &p.request_id, how, &e.ts);
                }
            }
            Some(PROGRESS_INPUT_CLOSED) => {
                let Some(p) = decode::<InputClosedPayload>(e) else {
                    continue;
                };
                let open_id = fold.open.as_ref().map(|o| o.request_id.as_str());
                if open_id == Some(p.request_id.as_str()) {
                    close(&mut fold, p.how, &e.ts);
                } else {
                    close_again(&mut fold, &p.request_id, p.how, &e.ts);
                }
            }
            Some(PROGRESS_NEW_SESSION) => {
                let Some(p) = decode::<NewSessionPayload>(e) else {
                    continue;
                };
                new_sessions += 1;
                named_session = named_session.max(p.session);
                fold.last_session = Some(p);
            }
            _ => {}
        }
    }
    fold.sessions = (1 + new_sessions).max(named_session);
    for c in &mut fold.closed {
        c.answer = answers.of(&c.request_id);
        // A closed question waits for nothing: its answer was used, which a session that took it did, or no session took it.
        let used = c.used_its_answer();
        if let Some(a) = c.answer.as_mut() {
            a.state = match a.state {
                AnswerState::Waiting | AnswerState::NotTaken if used => AnswerState::Taken,
                AnswerState::Waiting => AnswerState::NotTaken,
                known => known,
            };
        }
        if [CLOSED_SESSION_LOST, CLOSED_SESSION_ENDED].contains(&c.how.as_str())
            && !answers.run_over
        {
            // While the run delivers, that it ends is the word of its last session: a question that a later session followed has none, as
            // after the run.
            let followed = askers
                .get(&c.request_id)
                .is_some_and(|asker| last_worked > *asker);
            c.then = if word.asks_again() {
                Some(THEN_RESTART.to_string())
            } else if word.delivering() && followed {
                None
            } else {
                Some(THEN_END.to_string())
            };
        }
    }
    // A notice asks nothing, so nothing answers it.
    if let Some(answer) = fold
        .open
        .as_ref()
        .filter(|o| o.payload.blocking)
        .and_then(|o| answers.of(&o.request_id))
        && let Some(open) = fold.open.take()
    {
        fold.answered = Some(AnsweredRequest {
            request_id: open.request_id,
            payload: open.payload,
            answer,
        });
    }
    fold
}
