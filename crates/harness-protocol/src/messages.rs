//! Protocol 1.38.0: a message from the user to a running Cline.
//!
//! A message is written by control-api (`POST /v1/runs/{runId}/messages`), carries a status the server owns, and reaches the engine
//! through agentd in four steps that agentd takes with worker-api: it reports its session (the epoch), it is told about pending
//! messages in the response to its event posts (hand-out; it changes nothing), it claims a message before it sends it (one conditional
//! write: pending to dispatching) and it seals the run with the one atomic question "anything pending? if not, the run is done". The
//! claim is why a message is delivered at most once or is reported as unknown ([`MessageState::DeliveryUnknown`]); the seal is why a
//! message that arrives at the last moment is delivered or answered with a clear refusal and never vanishes.
//!
//! The types here are the contract of those calls and of the two store items behind them ([`MessageItem`], [`MessageCtlItem`]). The
//! rules that move a message from one state to the next live in the `message-ledger` crate; this module holds only data, the limits
//! and the checks that need no store.

use crate::common::is_ulid;
use crate::direct_input::MAX_INPUT_TEXT_BYTES;
use crate::store::{Key, Keyed, keys};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The harness control an Agent registers when its agentd takes a message at the end of a turn.
pub const MESSAGE_NEXT_CONTROL: &str = "message.next";
/// The harness control an Agent registers when its agentd also takes a message as an interrupt (`/now`).
pub const MESSAGE_NOW_CONTROL: &str = "message.now";
/// Protocol 1.90.0 (issue 1393): the harness control an Agent registers when its agentd takes a message that brings in a branch of the run's
/// own repository ([`SendMessageRequest::fetch_branch`], [`StagedMessageBranch`]). control-api refuses such a message to an Agent that
/// lists none: its worker is older, and a follow-on run started with `--fetch-branch` is the route.
pub const MESSAGE_FETCH_BRANCH_CONTROL: &str = "message.fetch-branch";
/// Protocol 1.90.0 (issue 1354): the harness control an Agent registers when its agentd takes a message that carries a check result
/// ([`CheckResult`]) as one: it sends no prompt for a passed result and posts [`MessageOutcome::CheckTaken`]. control-api refuses a message
/// with a check to an Agent without it (409 [`codes::NO_CHECK_CONTROL`]): an older agentd would send a passed result's text as a prompt.
pub const MESSAGE_CHECK_CONTROL: &str = "message.check";

/// A message holds at most this many bytes, as an answer does.
pub const MAX_MESSAGE_TEXT_BYTES: usize = MAX_INPUT_TEXT_BYTES;
/// A run holds at most this many pending, held and dispatching messages together. A seal answer lists their notices, which carry no text,
/// so the bound costs no response size. A claim carries text and keeps [`MAX_CLAIM_BATCH`].
pub const MAX_OUTSTANDING_MESSAGES: u32 = 20;
/// A run accepts at most this many bytes of message text in total, superseded messages included, counted as JSON writes them (a quotation mark
/// is two bytes): sixteen messages of the largest size. It keeps the list of the run inside one Lambda answer. A guard against a run that is
/// fed without end, not a limit on a message.
pub const MAX_RUN_MESSAGE_BYTES: u64 = 4 * 1024 * 1024;
/// A run accepts at most this many messages.
pub const MAX_RUN_MESSAGES: u32 = 100;
/// A run accepts at most this many admissions in one clock minute.
pub const MAX_RUN_ADMISSIONS_PER_MINUTE: u32 = 10;
/// An owner is admitted at most this many times in one clock minute across all runs.
pub const MAX_OWNER_ADMISSIONS_PER_MINUTE: u32 = 30;
/// One claim call takes at most this many messages. agentd sends each claimed message as a prompt of its own, in the order the server
/// gave (`now` first), so several messages are several turns and never one prompt.
pub const MAX_CLAIM_BATCH: u8 = 3;
/// The detail of a failed message is cut to this many characters.
pub const MAX_DETAIL_CHARS: usize = 200;
/// A message keeps at most this many history steps (a message passes through at most six states).
pub const MAX_HISTORY_STEPS: usize = 16;
/// A control item remembers this many replaced agentd incarnations (the oldest are forgotten).
pub const MAX_RETIRED_GENERATIONS: usize = 32;
/// An agentd incarnation the server has not seen replaces the current one unless its ULID is older than the current one's by more than
/// this many milliseconds: that is the delayed first report of an incarnation that was replaced already. It tolerates a replacement
/// microVM whose clock runs a little behind.
pub const GENERATION_CLOCK_SKEW_MS: u64 = 60_000;
/// A rate counter item lives this long past its minute (DynamoDB `ttl`, housekeeping only).
pub const OWNER_RATE_TTL_S: u64 = 300;

/// When a message is delivered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum MessageMode {
    /// At the end of the current turn, as its own user turn (the default).
    #[default]
    Next,
    /// Now: agentd cancels the current turn, waits for it to settle and prompts on the same session.
    Now,
}

impl MessageMode {
    pub fn word(&self) -> &'static str {
        match self {
            MessageMode::Next => "next",
            MessageMode::Now => "now",
        }
    }
}

/// The status of a message, as the server holds it. HTTP 202 on the send means `pending` and nothing more: Cline has not
/// read the message yet. `delivered` means agentd sent the prompt to the engine, not that the engine acted on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum MessageState {
    /// Durably accepted and eligible: it will be claimed at the end of the turn (`next`) or now (`now`).
    Pending,
    /// Pending when the session changed: it waits for the user to confirm it again and never makes the run wait.
    Held,
    /// agentd won the claim and is submitting it.
    Dispatching,
    /// agentd reported sending the prompt; `deliveredTurn` names the turn.
    Delivered,
    /// The user withdrew it before it was claimed.
    Withdrawn,
    /// The run could not take it; `reason` says why.
    Rejected,
    /// A confirmed copy replaced it (the only way into this state).
    Superseded,
    /// agentd could not submit it (it was never sent); `detail` says why.
    Failed,
    /// It was claimed, then the worker was lost before the outcome was known: it may have reached Cline. It is never sent again by itself.
    DeliveryUnknown,
}

impl MessageState {
    pub fn word(&self) -> &'static str {
        match self {
            MessageState::Pending => "pending",
            MessageState::Held => "held",
            MessageState::Dispatching => "dispatching",
            MessageState::Delivered => "delivered",
            MessageState::Withdrawn => "withdrawn",
            MessageState::Rejected => "rejected",
            MessageState::Superseded => "superseded",
            MessageState::Failed => "failed",
            MessageState::DeliveryUnknown => "delivery-unknown",
        }
    }

    /// Counts toward the cap of outstanding messages and can still change by itself.
    pub fn is_open(&self) -> bool {
        matches!(
            self,
            MessageState::Pending | MessageState::Held | MessageState::Dispatching
        )
    }

    /// No transition by the harness follows (a `held` or `delivery-unknown` message can still be replaced by the user's confirmed copy,
    /// but that is a new message).
    pub fn is_settled(&self) -> bool {
        !self.is_open()
    }

    /// Only a message nobody has claimed can be withdrawn.
    pub fn can_withdraw(&self) -> bool {
        matches!(self, MessageState::Pending | MessageState::Held)
    }
}

/// Why a message was rejected. Every reason but `engine-busy` and `continuation-limit` is the server's alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RejectReason {
    /// The run was sealed: it ended or was ending when the message was about to be sent.
    RunSealed,
    /// The user stopped the run; a Cancel wins over a message.
    RunCancelled,
    /// agentd could not take the message into its queue.
    EngineBusy,
    /// The run's Agent registered no message control (a run on an older image).
    NoMessageControl,
    /// The allowance of message-driven turns after "done" is used up.
    ContinuationLimit,
    /// A limit (the cap on messages or bytes of one run).
    Limit,
}

impl RejectReason {
    pub fn word(&self) -> &'static str {
        match self {
            RejectReason::RunSealed => "run-sealed",
            RejectReason::RunCancelled => "run-cancelled",
            RejectReason::EngineBusy => "engine-busy",
            RejectReason::NoMessageControl => "no-message-control",
            RejectReason::ContinuationLimit => "continuation-limit",
            RejectReason::Limit => "limit",
        }
    }

    /// The reasons agentd may post in [`MessageOutcome::Rejected`].
    pub fn agent_may_set(&self) -> bool {
        matches!(
            self,
            RejectReason::EngineBusy | RejectReason::ContinuationLimit
        )
    }
}

/// Whether new messages are admitted. It closes once, in the seal (or at finalize or cancel), and never opens again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Admission {
    #[default]
    Open,
    Closed,
}

/// One step of a message's history: the state it entered and when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageStep {
    pub state: MessageState,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<RejectReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u32>,
}

// ---- the client routes ----------------------------------------------------------------------------------------------------

/// The held (or delivery-unknown) message a new message confirms, and the session the user saw. The server refuses when
/// the message is no longer held (or unknown) or the session is no longer the current one, and then sends nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfirmHeld {
    pub message_id: String,
    /// The current session (the epoch) the user was shown.
    pub epoch: String,
}

/// `POST /v1/runs/{runId}/messages` (owner only; protocol 1.38.0). The client mints the message id (a ULID): it is the idempotency key,
/// so a retry with the same id and the same payload returns the stored message and uses no slot, and the same id with another payload is
/// 409 `idempotency-conflict`. A confirmation (`confirms`) must repeat the text and mode of the message it replaces.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendMessageRequest {
    pub message_id: String,
    pub text: String,
    #[serde(default)]
    pub mode: MessageMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirms: Option<ConfirmHeld>,
    /// Protocol 1.86.0 (issue 1281): the catalog id of a model the run's next turn runs on (`ham say <runId> --model <id|alias>`). It must be
    /// one of the run's routes and, when the run has an approved list ([`crate::model_choice`]), a model on it: control-api refuses another
    /// with 422 and one sentence that names the model and the list, and stores nothing. Absent (the default) is left out, so a message without
    /// it is byte for byte one of 1.85.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Protocol 1.90.0 (issue 1393): a branch of the run's own repository that the session gets as `origin/<branch>` before this message's
    /// text (`ham say <runId> '<text>' --fetch-branch <branch>`), held to the start's check of one `--fetch-branch` (`direct::check_fetch_branches`). One branch
    /// per message, and the message needs its text as every message does. control-api has the repo-gateway stage it and stores the message
    /// with the staged branch; a run that is no `cc:` run, an Agent without [`MESSAGE_FETCH_BRANCH_CONTROL`] and a branch the repository does
    /// not hold are refused, and nothing is stored. Absent (the default) is left out, so a message without it is byte for byte one of 1.89.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_branch: Option<String>,
    /// Protocol 1.90.0 (issue 1354): the result of a check round the run's owner ran on a head of the run (`ham say <runId> <text>
    /// --check-result <file>`). The text stays required: it is the prompt of a failed result. [`validate_send`] checks it; control-api refuses
    /// a member the type does not name, and a run whose agentd does not take check results ([`MESSAGE_CHECK_CONTROL`]). Absent (the default)
    /// is left out, so a message without it is byte for byte one of 1.89.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<CheckResult>,
}

/// Protocol 1.90.0 (issue 1393): the branch the repo-gateway staged for a message ([`SendMessageRequest::fetch_branch`]): the bundle
/// `runs/<run>/input/fetch/m-<messageId>.bundle` names it at `refs/hamh/fetch/m-<messageId>` ([`message_fetch_ref`]). The stored message
/// ([`MessageItem::fetch_branch`]), the claim ([`ClaimedMessage::fetch_branch`]) and the answer of the send
/// ([`SendMessageResponse::fetch_branch`]) carry it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StagedMessageBranch {
    /// The branch as the session sees it under `refs/remotes/origin/` (the name without `refs/heads/`).
    pub branch: String,
    /// The full ref that was fetched (`refs/heads/<branch>`).
    #[serde(rename = "ref")]
    pub git_ref: String,
    /// The commit of that ref when it was staged.
    pub sha: String,
    /// `runs/<run>/input/fetch/m-<messageId>.bundle`.
    pub key: String,
    pub size_bytes: u64,
    pub sha256: String,
}

/// Protocol 1.90.0 (issue 1393): the ref a message's branch bundle names its branch at: `refs/hamh/fetch/m-<messageId>`.
pub fn message_fetch_ref(message_id: &str) -> String {
    format!("refs/hamh/fetch/m-{message_id}")
}

/// Protocol 1.90.0 (issue 1393): where the stage of a message's branch stands. control-api stores a message that
/// brings in a branch with its stage `pending` and answers at once; the repo-gateway stages it off the request path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FetchStageState {
    /// The repo-gateway was asked to stage the branch and has not written the object at the key yet (as far as the store knows).
    Pending,
    /// The bundle is at the key.
    Ready,
    /// The stage failed; `detail` says why. The message's text is still delivered, with one sentence that names the error.
    Failed,
}

/// Protocol 1.90.0 (issue 1393): the stage of the branch a message brings in ([`SendMessageRequest::fetch_branch`]),
/// as control-api stores it with the message: the branch, the key the repo-gateway writes (`runs/<run>/input/fetch/m-<messageId>.bundle`)
/// and the state. The repo-gateway writes at that key a git bundle (ready) or a text that starts [`MESSAGE_STAGE_FAILED_HEAD`]
/// ([`stage_failure_text`]); agentd reads the object when it takes the message ([`stage_object_of`]). The stored message
/// ([`MessageItem::fetch_stage`]), the claim ([`ClaimedMessage::fetch_stage`]), the owner's view ([`MessageView::fetch_stage`]) and the
/// send's answer ([`SendMessageResponse::fetch_stage`]) carry it, each leaving it out for a message without a branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageFetchStage {
    /// The branch as the user wrote it.
    pub branch: String,
    /// `runs/<run>/input/fetch/m-<messageId>.bundle`.
    pub key: String,
    pub state: FetchStageState,
    /// Why the stage failed (one sentence); left out otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Protocol 1.90.0 (issue 1393): the first line of the text the repo-gateway writes at a message's bundle key when the stage failed; the
/// second line names the error. A git bundle never starts with it (a bundle starts `# v2 git bundle` or `# v3 git bundle`).
pub const MESSAGE_STAGE_FAILED_HEAD: &str = "# hamh fetch-branch failed";

/// The text the repo-gateway writes at a message's bundle key for a stage that failed: [`MESSAGE_STAGE_FAILED_HEAD`], then the reason on
/// one line.
pub fn stage_failure_text(reason: &str) -> String {
    let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("{MESSAGE_STAGE_FAILED_HEAD}\n{reason}\n")
}

/// What the object at a message's bundle key says: `Ok` for a bundle, `Err` with the reason for the repo-gateway's failure text.
pub fn stage_object_of(bytes: &[u8]) -> Result<(), String> {
    let Some(rest) = bytes.strip_prefix(MESSAGE_STAGE_FAILED_HEAD.as_bytes()) else {
        return Ok(());
    };
    let reason = String::from_utf8_lossy(rest)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    Err(if reason.is_empty() {
        "the repo-gateway gave no reason".to_string()
    } else {
        reason
    })
}

/// Protocol 1.90.0 (issue 1354): the outcome of a check round.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CheckOutcome {
    Passed,
    Failed,
}

impl CheckOutcome {
    pub fn word(&self) -> &'static str {
        match self {
            CheckOutcome::Passed => "passed",
            CheckOutcome::Failed => "failed",
        }
    }
}

/// Protocol 1.90.0 (issue 1354): the result of one check round on one head of a run, as its owner sends it in a message. The product runs
/// no round: the owner (a coordinator outside the session) runs it on the head the run named and sends the result back. A reader ignores
/// members it does not know; control-api refuses them on a send.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckResult {
    /// The round's own id, opaque: compared byte for byte, never parsed.
    pub round_id: String,
    /// The exact head the round checked: 40 lowercase hex characters.
    pub head_sha: String,
    pub outcome: CheckOutcome,
    /// The ids of the tests that failed, as the round names them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failing_tests: Vec<String>,
    /// The changed lines no test covered: a repository-relative path, then `:N` or `:A-B`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uncovered_lines: Vec<String>,
    /// References to the round's private logs, for the owner. They never reach a prompt or an event.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log_refs: Vec<String>,
}

impl CheckResult {
    /// The JSON of the result in the order the type fixes, the form the payload digest and the size bound read.
    pub fn canonical_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// The members [`CheckResult`] names, in its wire form: control-api refuses a `check` object with any other.
pub const CHECK_RESULT_MEMBERS: [&str; 6] = [
    "roundId",
    "headSha",
    "outcome",
    "failingTests",
    "uncoveredLines",
    "logRefs",
];

/// The members of a `check` object in a raw body that [`CheckResult`] does not name, sorted: what control-api refuses (the outer
/// `deny_unknown_fields` does not reach into the nested type).
pub fn unknown_check_members(body: &serde_json::Value) -> Vec<String> {
    let mut out: Vec<String> = body
        .get("check")
        .and_then(serde_json::Value::as_object)
        .map(|o| {
            o.keys()
                .filter(|k| !CHECK_RESULT_MEMBERS.contains(&k.as_str()))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

impl SendMessageRequest {
    /// SHA-256 (hex) over what a retry must repeat: the mode, the confirmed message and session, and the text, each field prefixed with its
    /// length, and (protocol 1.86.0) the model a message asks for, after the text, only when it asks for one, and (protocol 1.90.0) the
    /// branch it brings in, after the model, only when it names one. The id is the key, not payload; a message without a model and without a
    /// branch digests as it did before the members existed. Protocol 1.90.0 (issue 1354): with a check result the text is length-prefixed
    /// too, the model follows as before when there is one, and then the field `\ncheck:<len>:<json>`, the JSON in the order the type fixes
    /// ([`CheckResult::canonical_json`]); with a branch as well, the check field follows the branch. A message without one digests as it did
    /// in 1.89.0.
    pub fn payload_sha256(&self) -> String {
        let (cid, cep) = self
            .confirms
            .as_ref()
            .map_or(("", ""), |c| (c.message_id.as_str(), c.epoch.as_str()));
        // Length-prefixed fields: an epoch is an engine's session id and may hold a line break, so a separator alone could not tell
        // where a field ends.
        let mode = self.mode.word();
        let head = format!(
            "{}:{mode}\n{}:{cid}\n{}:{cep}\n",
            mode.len(),
            cid.len(),
            cep.len()
        );
        // The text is the last field and carries no length; with a model the text is length-prefixed too, so no text can end like a model.
        let mut canonical = match (&self.model, &self.check) {
            (None, None) => format!("{head}{}", self.text),
            (Some(m), None) => format!("{head}{}:{}\n{}:{m}", self.text.len(), self.text, m.len()),
            (model, Some(c)) => {
                let json = c.canonical_json();
                let model = model
                    .as_ref()
                    .map(|m| format!("\n{}:{m}", m.len()))
                    .unwrap_or_default();
                format!(
                    "{head}{}:{}{model}\ncheck:{}:{json}",
                    self.text.len(),
                    self.text,
                    json.len()
                )
            }
        };
        // Issue 1393: the branch after the model, behind a word of its own, with both the text and the model length-prefixed before it, so
        // no text and no model can end like a branch.
        if let Some(b) = &self.fetch_branch {
            let model = self.model.as_deref().unwrap_or("");
            canonical = format!(
                "{head}{}:{}\n{}:{model}\nfetch-branch\n{}:{b}",
                self.text.len(),
                self.text,
                model.len(),
                b.len()
            );
            // Issue 1354 beside issue 1393: a message with a branch and a check result has the check field after the branch.
            if let Some(c) = &self.check {
                let json = c.canonical_json();
                canonical.push_str(&format!("\ncheck:{}:{json}", json.len()));
            }
        }
        Sha256::digest(canonical.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

/// What is wrong with a [`SendMessageRequest`] before anything is read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MessageInputError {
    #[error("messageId must be a ULID the client made for this message")]
    BadId,
    #[error("the message is blank; write something for Cline")]
    BlankText,
    #[error("the message is {bytes} bytes; the limit is {MAX_MESSAGE_TEXT_BYTES} bytes (256 KiB)")]
    TextTooLong { bytes: usize },
    #[error("confirms must name another message (a ULID) and the session the user was shown")]
    BadConfirm,
    #[error("model must be a model id of 1 to 128 letters, digits and . - _ / :")]
    BadModel,
    /// Issue 1393: the start's refusal of the branch (`direct::check_fetch_branches` of the one branch), in its words.
    #[error("{0}")]
    BadFetchBranch(String),
    /// Protocol 1.90.0 (issue 1354): the checks of [`CheckResult`].
    #[error("check.roundId must be a round id that is not blank and holds no control character")]
    BadCheckRound,
    #[error("check.headSha must be the full commit the round checked, 40 lowercase hex characters")]
    BadCheckHead,
    #[error(
        "each failing test of the check must be a test id that is not blank and holds no control character"
    )]
    BadCheckTest,
    #[error(
        "each log reference of the check must be a reference that is not blank and holds no control character"
    )]
    BadCheckLog,
    #[error(
        "each uncovered line of the check must be a path inside the repository (no leading slash, no parent folder) followed by :N or :A-B with 1 <= A <= B"
    )]
    BadCheckLine,
    #[error(
        "the message and its check result are {bytes} bytes; the limit is {MAX_MESSAGE_TEXT_BYTES} bytes (256 KiB)"
    )]
    CheckTooLong { bytes: usize },
}

/// A word of a check result: not blank and no control character.
fn check_word_ok(s: &str) -> bool {
    !s.trim().is_empty() && !s.chars().any(char::is_control)
}

/// An uncovered line of a check result: `path:N` or `path:A-B`, the path repository-relative (no leading `/`, no `..` part, not empty) and
/// with no control character, 1 <= N, 1 <= A <= B.
pub fn uncovered_line_ok(s: &str) -> bool {
    let Some((path, lines)) = s.rsplit_once(':') else {
        return false;
    };
    let number = |t: &str| {
        (!t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()))
            .then(|| t.parse::<u64>().ok())
            .flatten()
            .filter(|n| *n >= 1)
    };
    let range_ok = match lines.split_once('-') {
        Some((a, b)) => matches!((number(a), number(b)), (Some(a), Some(b)) if a <= b),
        None => number(lines).is_some(),
    };
    range_ok
        && !path.is_empty()
        && !path.starts_with('/')
        && !path.chars().any(char::is_control)
        && path.split('/').all(|p| p != "..")
}

/// Protocol 1.90.0 (issue 1354): the checks of a message's check result: the round, the head, each failing test, each log reference and each
/// uncovered line, and the bytes of the text with the result's JSON within [`MAX_MESSAGE_TEXT_BYTES`]. The one check of `ham` and
/// control-api ([`validate_send`] calls it).
pub fn validate_check(text: &str, c: &CheckResult) -> Result<(), MessageInputError> {
    if !check_word_ok(&c.round_id) {
        return Err(MessageInputError::BadCheckRound);
    }
    if !crate::direct::required_base_sha_ok(&c.head_sha) {
        return Err(MessageInputError::BadCheckHead);
    }
    if !c.failing_tests.iter().all(|t| check_word_ok(t)) {
        return Err(MessageInputError::BadCheckTest);
    }
    if !c.log_refs.iter().all(|t| check_word_ok(t)) {
        return Err(MessageInputError::BadCheckLog);
    }
    if !c.uncovered_lines.iter().all(|l| uncovered_line_ok(l)) {
        return Err(MessageInputError::BadCheckLine);
    }
    let bytes = text.len() + c.canonical_json().len();
    if bytes > MAX_MESSAGE_TEXT_BYTES {
        return Err(MessageInputError::CheckTooLong { bytes });
    }
    Ok(())
}

/// The checks of a send that need no store: the id, the text and the confirmation's shape.
pub fn validate_send(req: &SendMessageRequest) -> Result<(), MessageInputError> {
    if !is_ulid(&req.message_id) {
        return Err(MessageInputError::BadId);
    }
    if req.text.trim().is_empty() {
        return Err(MessageInputError::BlankText);
    }
    if req.text.len() > MAX_MESSAGE_TEXT_BYTES {
        return Err(MessageInputError::TextTooLong {
            bytes: req.text.len(),
        });
    }
    if let Some(c) = &req.confirms
        && (!is_ulid(&c.message_id) || c.message_id == req.message_id || c.epoch.trim().is_empty())
    {
        return Err(MessageInputError::BadConfirm);
    }
    if req
        .model
        .as_deref()
        .is_some_and(|m| !crate::model_choice::is_model_id(m))
    {
        return Err(MessageInputError::BadModel);
    }
    // Issue 1393: the branch passes the start's check of a `--fetch-branch` (`direct::check_fetch_branches`): a branch name, and not `HEAD`
    // or a branch inside it, since the clone holds `refs/remotes/origin/HEAD`.
    if let Some(b) = &req.fetch_branch
        && let Err(e) = crate::direct::check_fetch_branches(std::slice::from_ref(b))
    {
        return Err(MessageInputError::BadFetchBranch(e.to_string()));
    }
    if let Some(c) = &req.check {
        validate_check(&req.text, c)?;
    }
    Ok(())
}

/// A message as the owner sees it: everything the client needs to draw the pending row, nothing only the server needs (not the payload
/// digest, the claiming worker or the item version). The sender is named only when it is not the run's owner (`actingPrincipalArn`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageView {
    pub message_id: String,
    /// The order the server admitted it in (1 is the first message of the run).
    pub seq: u32,
    pub mode: MessageMode,
    pub state: MessageState,
    pub text: String,
    /// The session (the engine's session id) the message was written against; absent before the first session started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
    /// The number of that session within the run (1, 2, 3 ...): "written to session 2, now session 3".
    pub epoch_no: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<RejectReason>,
    /// Why a message failed. On a `delivered` message (protocol 1.87.0, issue 1325, [`MessageOutcome::NotRead`]) the run's sentence that
    /// the engine never reached it: it was never read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The turn that carried it, once delivered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_turn: Option<u32>,
    /// The id of the held message this one confirms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirms: Option<String>,
    /// The id of the confirmed copy that replaced this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    pub accepted_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<MessageStep>,
    /// Protocol 1.90.0 (issue 1393): the stage of the branch the message brings in ([`MessageFetchStage`]); left out for a message without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_stage: Option<MessageFetchStage>,
    /// Protocol 1.90.0 (issue 1396): who sent the message when it is not the run's owner: a controller role the stage names in
    /// `CONTROLLER_PRINCIPALS`, as the caller's principal ARN (`MessageItem.principalArn`). Absent for a message the run's owner sent and from a
    /// service that predates the member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acting_principal_arn: Option<String>,
    /// Protocol 1.90.0 (issue 1354): the check result the message carries ([`SendMessageRequest::check`]). Absent for every other message,
    /// so its view is byte for byte one of 1.89.0. A delivered message with it and no `deliveredTurn` was taken as the result of its round
    /// and sent to no engine ([`MessageOutcome::CheckTaken`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<CheckResult>,
}

/// Whether a send stored a new message or found the one a retry repeats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SendOutcome {
    /// HTTP 202: durably accepted as `pending`.
    Accepted,
    /// HTTP 200: the id was seen before with the same payload; `message` is its current state.
    AlreadyAccepted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SendMessageResponse {
    pub outcome: SendOutcome,
    pub message: MessageView,
    /// Protocol 1.90.0 (issue 1393): the branch the repo-gateway staged for the message (`fetchBranch` of the send). Left out for a message
    /// that brings in none, so the answer of such a send is byte for byte one of 1.89.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_branch: Option<StagedMessageBranch>,
    /// Protocol 1.90.0 (issue 1393): the stage of the branch the message brings in, pending until the repo-gateway has
    /// staged it off the request path ([`MessageFetchStage`]). Left out for a message that brings in none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_stage: Option<MessageFetchStage>,
}

/// One message: `GET /v1/runs/{runId}/messages/{messageId}` and the answer of a withdrawal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageResponse {
    pub message: MessageView,
}

/// `GET /v1/runs/{runId}/messages`: every message of the run in the order admitted (at most [`MAX_RUN_MESSAGES`]), with what the client
/// needs to confirm a held one: the current session and whether the run still takes messages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessagesPage {
    pub run_id: String,
    pub messages: Vec<MessageView>,
    pub admission: Admission,
    /// The current session (the epoch); absent before the first session started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
    pub epoch_no: u32,
    /// How many messages the run has admitted so far.
    pub watermark: u32,
}

// ---- agentd's side --------------------------------------------------------------------------------------------------------

/// A pending message as agentd is told about it: no text (the claim returns that). It is handed out in every events response while the
/// message is pending in the current session; the hand-out changes nothing, so it can repeat, and agentd treats a repeat as the same message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageNotice {
    pub message_id: String,
    pub seq: u32,
    pub mode: MessageMode,
    /// The session it is pending in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
    pub bytes: u32,
    pub accepted_at: String,
}

/// `POST /internal/message-session`: agentd tells the server which incarnation of agentd (`generation`, a ULID made at its start) holds
/// which session (`epoch`, the engine's session id). An incarnation the server has not seen replaces the current one, unless its ULID is
/// older than the current one's by more than [`GENERATION_CLOCK_SKEW_MS`]; one the server has replaced is refused for good. The server
/// commits it before any later claim: a message pending in an older session becomes `held`, a message the replaced incarnation was
/// dispatching becomes `delivery-unknown`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionReport {
    pub run_id: String,
    pub agent_id: String,
    pub generation: String,
    pub epoch: String,
    /// The ordinal of this session within the incarnation: 1 for its first session, then 2, 3 ... A report whose number is lower than the
    /// last one of the incarnation is the late retry of an older report and changes nothing; the same number with another `epoch` is refused.
    pub number: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionAck {
    /// The number of the session within the run.
    pub epoch_no: u32,
    /// Messages this report moved from `pending` to `held`.
    pub held: u32,
    /// Messages this report moved from `dispatching` to `delivery-unknown`.
    pub delivery_unknown: u32,
    pub admission: Admission,
}

/// `POST /internal/message-claim`: "give me the next pending message of this session". With `messageId` it claims that message (a `now`
/// message agentd was told about); without it, the oldest `now` message, else the oldest `next` message, in server order. `limit` (1 to
/// [`MAX_CLAIM_BATCH`], default 1) takes several at once. A claim is one conditional write per message, fenced by `generation` and `epoch`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClaimRequest {
    pub run_id: String,
    pub agent_id: String,
    pub generation: String,
    pub epoch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u8>,
}

/// A message agentd claimed: its text, which agentd sends exactly once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClaimedMessage {
    pub message_id: String,
    pub seq: u32,
    pub mode: MessageMode,
    pub epoch_no: u32,
    /// Which claim of the message this is: 1 for the first, one more each time a claim was given back (`released`) and taken again. The
    /// outcome names it, so a late retry of an earlier attempt's outcome cannot settle a later attempt. A redelivery repeats the number.
    pub attempt: u32,
    pub text: String,
    pub accepted_at: String,
    /// Protocol 1.90.0 (issue 1393): the branch the repo-gateway staged for the message; agentd fetches it into the session's clone as
    /// `origin/<branch>` before it sends the text. Left out for a message that brings in none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_branch: Option<StagedMessageBranch>,
    /// Protocol 1.90.0 (issue 1393): the stage of the message's branch; agentd reads the object at its key
    /// ([`stage_object_of`]) and fetches a bundle into the clone, or says the failure in one sentence before the text. Left out for a message
    /// that brings in none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_stage: Option<MessageFetchStage>,
    /// Protocol 1.90.0 (issue 1354): the check result the message carries; absent for every other message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<CheckResult>,
}

/// Why the server would not hand out a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ClaimRefusal {
    /// A run-level Cancel is queued: it wins, and the pending messages end `rejected` with `run-cancelled`.
    CancelQueued,
    /// The seal closed admission: nothing is pending and nothing will be.
    AdmissionClosed,
}

/// The answer to a claim. The fencing errors (a stale generation or session) are HTTP 409 with their own codes, not an outcome: they mean
/// this agentd must stop acting on messages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum ClaimResponse {
    /// The messages are `dispatching` now and belong to this generation, interrupts first, then oldest first.
    ///
    /// `redelivered` is true when these are messages this generation claimed earlier and has posted no outcome for: the retry of a claim whose
    /// answer was lost. agentd that already sent one of them must not send it again; it posts the outcome it has.
    #[serde(rename_all = "camelCase")]
    Claimed {
        // at most MAX_CLAIM_BATCH (3): the bound is in the schema too
        #[schemars(length(max = 3))]
        messages: Vec<ClaimedMessage>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        redelivered: bool,
    },
    /// Nothing is eligible in this session.
    #[serde(rename_all = "camelCase")]
    Nothing { admission: Admission },
    /// The message named is not pending any more (withdrawn, claimed, rejected ...): `state` says what it is.
    #[serde(rename_all = "camelCase")]
    NotPending { state: MessageState },
    #[serde(rename_all = "camelCase")]
    Refused { reason: ClaimRefusal },
}

/// How a seal asks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SealMode {
    /// "Anything pending? if not, the run is done": pending messages come back; none closes admission.
    #[default]
    Normal,
    /// The allowance of message-driven turns is used up: pending and held messages end `rejected` with `continuation-limit`
    /// and admission closes.
    LimitReached,
    /// The run is ending whatever is pending (shutdown, finalize): pending and held messages end `rejected` with `run-sealed`, a
    /// dispatching one becomes `delivery-unknown`, admission closes, nothing comes back.
    Terminal,
}

/// `POST /internal/message-seal`: agentd's last question before it declares the run done, and its closing call at shutdown. The server
/// answers with one conditional write.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SealRequest {
    pub run_id: String,
    pub agent_id: String,
    pub generation: String,
    pub epoch: String,
    #[serde(default)]
    pub mode: SealMode,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum SealResponse {
    /// Eligible messages exist in this session, in server order: agentd claims and sends them, then asks again. Admission stays open.
    #[serde(rename_all = "camelCase")]
    Pending {
        // at most MAX_OUTSTANDING_MESSAGES (20) can be pending: the bound is in the schema too
        #[schemars(length(max = 20))]
        messages: Vec<MessageNotice>,
    },
    /// Admission is closed. After this a send is 409 `run-sealed` and stores nothing. `watermark` is how many messages the run admitted.
    #[serde(rename_all = "camelCase")]
    Sealed {
        watermark: u32,
        /// Pending and held messages this seal rejected.
        rejected: u32,
        /// Dispatching messages this seal turned into `delivery-unknown`.
        delivery_unknown: u32,
    },
}

/// What agentd tells the server about a message it claimed (or, for `rejected`, one it will not take).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MessageOutcome {
    /// The prompt was sent to the engine in `turn`: `dispatching` becomes `delivered`.
    #[serde(rename_all = "camelCase")]
    Submitted { turn: u32 },
    /// The message was not sent and cannot be: `dispatching` becomes `failed`. `detail` is cut to [`MAX_DETAIL_CHARS`].
    #[serde(rename_all = "camelCase")]
    Failed { detail: String },
    /// The claim is given back (an interrupt that could not cancel the turn): `dispatching` becomes `pending` again, in mode `next`.
    Released,
    /// agentd will not take it: `pending` or `dispatching` becomes `rejected`. Only the reasons [`RejectReason::agent_may_set`] names.
    #[serde(rename_all = "camelCase")]
    Rejected { reason: RejectReason },
    /// Protocol 1.87.0 (issue 1325): the prompt went out, and the engine never reached the message: it took the message behind its own
    /// round and the run ended before a count of the engine's runs showed it read. The message stays `delivered` in its turn (the prompt
    /// did go out) and `detail` (cut to [`MAX_DETAIL_CHARS`]) holds the run's sentence, the mark a reader shows as never sent. Only the
    /// incarnation that holds the claim, with the claim's attempt. A later session is told the message as one whose delivery is not
    /// confirmed. A worker-api built before 1.87.0 refuses the word (400) and the record stays as it was; a blank `detail` (empty or
    /// only white space) is refused with `bad-input` (400).
    #[serde(rename_all = "camelCase")]
    NotRead { detail: String },
    /// Protocol 1.90.0 (issue 1354): agentd took a message that carries a check result and sent no prompt (a passed result, or one for
    /// another head than the run holds for): `dispatching` becomes `delivered`, with no `deliveredTurn` and no `detail`. Only the incarnation
    /// that holds the claim may post it, with the claim's attempt. A worker-api built before 1.90.0 refuses the word (400).
    CheckTaken,
    /// Protocol 1.90.0 (issue 1393): what became of the branch a message brings in ([`MessageFetchStage`]), told by the incarnation that holds the
    /// claim, with the claim's attempt, while it delivers the message: `ready` when it placed the bundle in the session's clone, `failed` with the
    /// reason (`detail`, cut to [`MAX_DETAIL_CHARS`]) when it read the repo-gateway's failure text. The stored stage
    /// of that message moves from `pending` to that state, and the owner's view and the answer of `ham say` show it. `pending` is no result and
    /// is refused with `bad-input` (400); a message that has no stage is refused as a bad transition (409); a stage that has a result already is
    /// answered without a write, the first result being the one kept. A worker-api built before 1.90.0 refuses the word (400) and the stage
    /// stays as it was.
    #[serde(rename_all = "camelCase")]
    FetchStaged {
        state: FetchStageState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
}

/// `POST /internal/message-outcome`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutcomeRequest {
    pub run_id: String,
    pub agent_id: String,
    pub generation: String,
    /// The session agentd is in now. It is informative: an outcome is fenced by the incarnation and the attempt, because a session may
    /// change between a claim and its outcome.
    pub epoch: String,
    pub message_id: String,
    /// The `attempt` of the claim this answers ([`ClaimedMessage::attempt`]); for `rejected` of a message agentd never claimed, 0.
    pub attempt: u32,
    pub outcome: MessageOutcome,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeResponse {
    pub message_id: String,
    pub state: MessageState,
}

/// The most bytes of message text one answer of `POST /internal/message-history` carries: the bound of what one session hands the next
/// ([`crate::direct::MAX_SLICE_BRIEF_BYTES`]). The newest message is always in the answer, also when it alone is longer.
pub const MAX_HISTORY_TEXT_BYTES: usize = crate::direct::MAX_SLICE_BRIEF_BYTES;

/// `POST /internal/message-history`: at the start of a session agentd asks for the messages of the run that
/// were delivered to an engine in the sessions before it, so the first prompt of the new session can carry them as the user's own words.
/// The route only reads. The run and the agent are the caller's own (the IAM session of the worker); a body that names another run or
/// agent is refused. It carries no generation and no session: the question is asked before an engine session exists, and it moves no
/// message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryRequest {
    pub run_id: String,
    pub agent_id: String,
}

/// A message of the user that was delivered to an engine: the text as control-api stored it when the user sent it. A reader ignores
/// members it does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeliveredMessage {
    pub message_id: String,
    /// The order the server admitted it in ([`MessageView::seq`]).
    pub seq: u32,
    /// The turn that carried it, as the worker reported it ([`MessageOutcome::Submitted`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_turn: Option<u32>,
    pub text: String,
}

/// A message of the user that the ledger holds as one whose delivery is not confirmed: it was handed to an earlier session of the run
/// with no report of its delivery, because a worker claimed it and no outcome arrived (`dispatching`) or the session after it has
/// reported itself since (`delivery-unknown`); or (protocol 1.87.0, issue 1325) it is `delivered` and the run marked it not read
/// ([`MessageOutcome::NotRead`]). The engine of that session may have received it. The text is the one control-api stored when the user
/// sent the message. A reader ignores members it does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UnconfirmedMessage {
    pub message_id: String,
    /// The order the server admitted it in ([`MessageView::seq`]).
    pub seq: u32,
    pub text: String,
}

/// The answer of `POST /internal/message-history`: the messages of the run in state `delivered` that the run did not mark not read
/// (`messages`), and the ones whose delivery is not confirmed (`unconfirmed`): those handed to an earlier session with no report of
/// their delivery and (protocol 1.87.0, issue 1325) the `delivered` ones the run marked not read ([`MessageOutcome::NotRead`]); each
/// part in the order the messages were admitted, both together within [`MAX_HISTORY_TEXT_BYTES`]. A message that is pending or held,
/// or that ended any other way, is in neither: a pending one is still to be delivered, and the worker sends it as a prompt of its own.
/// A reader ignores members it does not know.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HistoryResponse {
    pub messages: Vec<DeliveredMessage>,
    /// Older messages of either kind that are not in the answer: cut to keep it within its bound, the oldest first.
    #[serde(default)]
    pub cut: u32,
    /// The messages of the run in state `dispatching` or `delivery-unknown`, and (protocol 1.87.0, issue 1325) the `delivered` ones the
    /// run marked not read ([`MessageOutcome::NotRead`]). The member is left out when there is none, and a reader that does not know it
    /// reads the answer it always read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unconfirmed: Vec<UnconfirmedMessage>,
}

/// The answer for the delivered messages `all` (oldest first) within `max_bytes` of text: whole messages, the oldest cut first and
/// counted. The newest message always stays, also when it alone is longer than the bound.
pub fn bound_history(all: Vec<DeliveredMessage>, max_bytes: usize) -> HistoryResponse {
    bound_history_with(all, Vec::new(), max_bytes)
}

/// The answer for the delivered messages and the unconfirmed ones (each oldest first) within `max_bytes` of text for both kinds
/// together: whole messages, and the oldest of either kind, by the order they were admitted in, are cut first and counted. The newest
/// message always stays, also when it alone is longer than the bound.
pub fn bound_history_with(
    delivered: Vec<DeliveredMessage>,
    unconfirmed: Vec<UnconfirmedMessage>,
    max_bytes: usize,
) -> HistoryResponse {
    // (the order admitted in, whether it is unconfirmed, its place in its list, its bytes) of every message, newest first
    let mut order: Vec<(u32, bool, usize, usize)> =
        Vec::with_capacity(delivered.len() + unconfirmed.len());
    order.extend(
        delivered
            .iter()
            .enumerate()
            .map(|(i, m)| (m.seq, false, i, m.text.len())),
    );
    order.extend(
        unconfirmed
            .iter()
            .enumerate()
            .map(|(i, m)| (m.seq, true, i, m.text.len())),
    );
    // Newest first. The sort is stable, so messages with the same order number stay newest first by their place in their list.
    order.reverse();
    order.sort_by_key(|m| std::cmp::Reverse(m.0));
    let mut keep_delivered = vec![false; delivered.len()];
    let mut keep_unconfirmed = vec![false; unconfirmed.len()];
    let mut bytes = 0usize;
    let mut kept = 0usize;
    for (_, is_unconfirmed, i, len) in &order {
        let next = bytes.saturating_add(*len);
        if kept > 0 && next > max_bytes {
            break;
        }
        bytes = next;
        kept += 1;
        if *is_unconfirmed {
            keep_unconfirmed[*i] = true;
        } else {
            keep_delivered[*i] = true;
        }
    }
    let cut = order.len() - kept;
    HistoryResponse {
        messages: delivered
            .into_iter()
            .zip(keep_delivered)
            .filter_map(|(m, keep)| keep.then_some(m))
            .collect(),
        cut: u32::try_from(cut).unwrap_or(u32::MAX),
        unconfirmed: unconfirmed
            .into_iter()
            .zip(keep_unconfirmed)
            .filter_map(|(m, keep)| keep.then_some(m))
            .collect(),
    }
}

/// The error codes of the message routes (the `code` of an [`crate::api::ApiError`]).
pub mod codes {
    /// The run's Agent registered no `message.next` (or no `message.now` for a `now` message): a run on an older image.
    pub const NO_MESSAGE_CONTROL: &str = "no-message-control";
    /// Protocol 1.90.0 (issue 1354): the message carries a check result and the run's Agent registered no `message.check`: a run on an
    /// older image, whose agentd would send the result's text as a prompt.
    pub const NO_CHECK_CONTROL: &str = "no-check-control";
    /// The run was sealed: it ended or is ending.
    pub const RUN_SEALED: &str = "run-sealed";
    /// A needs-input question is open: the text is its answer (`POST /v1/runs/{runId}/input`), not a message.
    pub const QUESTION_OPEN: &str = "question-open";
    /// The id was used with another payload.
    pub const IDEMPOTENCY_CONFLICT: &str = "idempotency-conflict";
    /// The most messages that may wait are outstanding already.
    pub const TOO_MANY_PENDING: &str = "too-many-pending";
    /// The run reached its cap on messages or bytes.
    pub const RUN_LIMIT: &str = "run-limit";
    /// The run or the owner reached its admissions per minute.
    pub const RATE_LIMITED: &str = "rate-limited";
    /// The message named by a confirmation is not held (or unknown).
    pub const NOT_HELD: &str = "not-held";
    /// The session the user was shown is not the current one.
    pub const EPOCH_CHANGED: &str = "epoch-changed";
    /// A confirmation repeats the text and mode of the message it replaces.
    pub const CONFIRM_MISMATCH: &str = "confirm-mismatch";
    /// A claimed message cannot be withdrawn.
    pub const ALREADY_DISPATCHING: &str = "already-dispatching";
    /// The message is in a state that cannot be withdrawn.
    pub const NOT_WITHDRAWABLE: &str = "not-withdrawable";
    /// This agentd generation was replaced by a newer one.
    pub const STALE_GENERATION: &str = "stale-generation";
    /// The session named is not the current one.
    pub const STALE_EPOCH: &str = "stale-epoch";
    /// agentd has not reported a session yet.
    pub const NO_SESSION: &str = "no-session";
    /// The transition asked for is not one the message can make.
    pub const BAD_TRANSITION: &str = "bad-transition";
    /// The outcome answers an earlier claim attempt than the current one.
    pub const STALE_ATTEMPT: &str = "stale-attempt";
}

// ---- the store items ------------------------------------------------------------------------------------------------------

/// `RUN#<runId>` / `MSG#<messageId>`: the full record of one message. control-api creates it; worker-api and the ledger change its state
/// under a condition on the state it read. The members avoid `ownerPrincipalArn` and `createdAt` together, so the message stays out of the
/// sparse GSI1 that lists runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageItem {
    pub run_id: String,
    pub message_id: String,
    pub seq: u32,
    /// The exact principal ARN of the caller who sent it (the run's owner, or a controller role the stage names in `CONTROLLER_PRINCIPALS`;
    /// issue 1396), kept on every message for audit.
    pub principal_arn: String,
    pub text: String,
    pub mode: MessageMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
    pub epoch_no: u32,
    pub state: MessageState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<RejectReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_turn: Option<u32>,
    /// The message this one confirms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirms: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    /// The generation of agentd that holds the claim, while `dispatching`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_by: Option<String>,
    /// How many times the message has been claimed (0 before the first claim).
    #[serde(default)]
    pub attempt: u32,
    pub payload_sha256: String,
    pub accepted_at: String,
    pub updated_at: String,
    pub history: Vec<MessageStep>,
    pub version: u64,
    /// Protocol 1.90.0 (issue 1393): the branch the repo-gateway staged for the message before it was admitted. Left out for a message that
    /// brings in none, so an item written before the member existed reads and writes back unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_branch: Option<StagedMessageBranch>,
    /// Protocol 1.90.0 (issue 1393): the stage of the branch the message brings in, stored pending in the
    /// admission and staged off the request path. Left out for a message that brings in none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_stage: Option<MessageFetchStage>,
    /// Protocol 1.90.0 (issue 1354): the check result the message carries ([`SendMessageRequest::check`]); absent for every other message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<CheckResult>,
}

impl MessageItem {
    /// The owner's view of the message.
    pub fn view(&self) -> MessageView {
        MessageView {
            message_id: self.message_id.clone(),
            seq: self.seq,
            mode: self.mode,
            state: self.state,
            text: self.text.clone(),
            epoch: self.epoch.clone(),
            epoch_no: self.epoch_no,
            reason: self.reason,
            detail: self.detail.clone(),
            delivered_turn: self.delivered_turn,
            confirms: self.confirms.clone(),
            superseded_by: self.superseded_by.clone(),
            accepted_at: self.accepted_at.clone(),
            updated_at: self.updated_at.clone(),
            history: self.history.clone(),
            fetch_stage: self.fetch_stage.clone(),
            // Issue 1396: the sender; the control plane leaves it out of an answer when the sender is the run's owner.
            acting_principal_arn: Some(self.principal_arn.clone()),
            check: self.check.clone(),
        }
    }
}

/// One open message in [`MessageCtlItem::open`]: what the hand-out, the seal and the cap need without reading the message items.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpenMessage {
    pub message_id: String,
    pub seq: u32,
    pub mode: MessageMode,
    pub state: MessageState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
    pub bytes: u32,
    pub accepted_at: String,
}

impl OpenMessage {
    pub fn notice(&self) -> MessageNotice {
        MessageNotice {
            message_id: self.message_id.clone(),
            seq: self.seq,
            mode: self.mode,
            epoch: self.epoch.clone(),
            bytes: self.bytes,
            accepted_at: self.accepted_at.clone(),
        }
    }
}

/// `RUN#<runId>` / `MSGCTL`: the one item every message transition of a run goes through. Each change reads it and writes it back under a
/// condition on `version`, so the admission of a message, a claim, a withdrawal, a session report and the seal are linearized: a late
/// message and the seal cannot both win. It is a sibling of the Run item (not a member of it) because the Run item is replaced whole by
/// its writers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageCtlItem {
    pub run_id: String,
    pub version: u64,
    pub admission: Admission,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_reason: Option<RejectReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
    /// The incarnation of agentd that may claim (a ULID); absent until the first session report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    /// The current session (the engine's session id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
    pub epoch_no: u32,
    /// The number of the current session within the current incarnation ([`SessionReport::number`]).
    #[serde(default)]
    pub session_number: u32,
    /// The incarnations of agentd this run has replaced, oldest first (at most [`MAX_RETIRED_GENERATIONS`]). A report or call from one is
    /// refused with `stale-generation`; an incarnation the server has not seen replaces the current one, unless its ULID is older than the
    /// current one's by more than [`GENERATION_CLOCK_SKEW_MS`]. Within that margin the order of the ULIDs does not decide, so a
    /// replacement VM whose clock is a little behind the old one's is still the new agentd.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retired: Vec<String>,
    /// Messages admitted so far; the last one's `seq`.
    pub seq: u32,
    /// Bytes of message text admitted so far, superseded messages included.
    pub bytes_total: u64,
    /// The clock minute (Unix minutes) `rate_count` counts.
    pub rate_minute: u64,
    pub rate_count: u32,
    /// The messages that are `pending`, `held` or `dispatching`, in `seq` order.
    pub open: Vec<OpenMessage>,
}

impl MessageCtlItem {
    /// A run that has had no message and no session.
    pub fn new(run_id: &str) -> Self {
        Self {
            run_id: run_id.to_string(),
            version: 0,
            admission: Admission::Open,
            closed_reason: None,
            closed_at: None,
            generation: None,
            epoch: None,
            epoch_no: 0,
            session_number: 0,
            retired: Vec::new(),
            seq: 0,
            bytes_total: 0,
            rate_minute: 0,
            rate_count: 0,
            open: Vec::new(),
        }
    }

    /// How many messages count toward [`MAX_OUTSTANDING_MESSAGES`].
    pub fn outstanding(&self) -> u32 {
        u32::try_from(self.open.iter().filter(|m| m.state.is_open()).count()).unwrap_or(u32::MAX)
    }

    /// The pending messages, in server order.
    pub fn pending(&self) -> impl Iterator<Item = &OpenMessage> {
        self.open
            .iter()
            .filter(|m| m.state == MessageState::Pending)
    }

    pub fn find(&self, message_id: &str) -> Option<&OpenMessage> {
        self.open.iter().find(|m| m.message_id == message_id)
    }
}

/// `MSGRATE#<principalArn>` / `<unix minute, 12 digits>`: how many messages an owner was admitted in one clock minute across runs. DynamoDB
/// removes it after `ttl`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OwnerRateItem {
    pub principal_arn: String,
    pub minute: u64,
    pub count: u32,
    pub ttl: u64,
}

impl Keyed for MessageItem {
    fn key(&self) -> Key {
        Key {
            pk: keys::run_pk(&self.run_id),
            sk: keys::message_sk(&self.message_id),
        }
    }
}

impl Keyed for MessageCtlItem {
    fn key(&self) -> Key {
        Key {
            pk: keys::run_pk(&self.run_id),
            sk: keys::MESSAGE_CTL.to_string(),
        }
    }
}

impl Keyed for OwnerRateItem {
    fn key(&self) -> Key {
        Key {
            pk: keys::owner_rate_pk(&self.principal_arn),
            sk: keys::owner_rate_sk(self.minute),
        }
    }
}
