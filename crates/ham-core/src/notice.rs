//! The harness notices of a run: one plain line for each thing agentd tells the event stream besides the conversation.
//!
//! agentd writes them as `turn.progress` events whose payload `kind` is `provider-retry`, `provider-switch`, `engine-stop`, `notify`,
//! `provider-wait` or `provider-outage`, as `permission.requested` events, and, for the
//! correction path, as `needs-input`, `input-received`, `input-ignored`, `input-closed` and `new-session`. [`notice_of`] reads
//! one event and returns its [`Notice`]; the run view lists the run notices and the chat view shows all of them. A line says what
//! happened to the run and never judges the work. Every line is one line, terminal safe ([`display_line`]), redacted and at most
//! [`NOTICE_MAX_CHARS`] characters; the review round's `delivered` notice, its goal-check line, at most [`REVIEW_DELIVERED_MAX_CHARS`].
//!
//! These events carry agent authority (agentd posts them from inside the microVM), so their text is as trusted as the "Cline needs
//! you" card built from the same stream; the numbers and words here come from fixed formats, and only an error's `detail` is free text.

use crate::input::InputRequest;
use crate::redact::redact_tokens;
use crate::render::model_name;
use crate::sanitize::display_line;
use harness_protocol::direct::{NeedsInputPayload, PROGRESS_INPUT_CLOSED, PROGRESS_INPUT_IGNORED};
use harness_protocol::envelope::{Envelope, EventType, Payload};
use serde_json::Value;

/// The longest notice line, in characters.
pub const NOTICE_MAX_CHARS: usize = 160;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NoticeKind {
    ProviderRetry,
    ProviderSwitch,
    EngineStop,
    Notify,
    ProviderWait,
    ProviderOutage,
    Permission,
    NeedsInput,
    InputReceived,
    InputIgnored,
    InputClosed,
    NewSession,
    /// The run is blocked or ended early (written by the chat view from the harness's own events).
    RunStatus,
    /// A line of the goal loop (`kind: goal-loop`): the loop is on, a continue was sent, Cline called its goal-complete tool.
    GoalLoop,
    /// The goal loop's round counter: one line that counts, so a new round event replaces the earlier one.
    GoalRound,
    /// A quiet note of the goal loop (off, fallback, rearm): drawn dim.
    GoalQuiet,
    /// The brake: the harness ended the run by one of its stopping rules.
    GoalBrake,
    /// The engine's own `BLOCKED:` line, shown apart from the brake line that quotes it.
    GoalBlocked,
    /// A `turn.progress` kind this client has no name for.
    Other,
}

impl NoticeKind {
    /// The kinds the run view lists in `RunView::notices`: what happens to the provider and the engine. The question and answer kinds
    /// have their card (`RunView::input`).
    pub fn is_run_notice(self) -> bool {
        matches!(
            self,
            Self::ProviderRetry
                | Self::ProviderSwitch
                | Self::EngineStop
                | Self::Notify
                | Self::ProviderWait
                | Self::ProviderOutage
                | Self::Permission
        )
    }
}

/// One notice line, with the event it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub event_id: String,
    pub ts: String,
    pub kind: NoticeKind,
    pub text: String,
}

fn clean(text: &str) -> String {
    redact_tokens(&display_line(text))
}

/// `text` cut to `max` characters with an ellipsis in place of the rest.
pub(crate) fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
}

fn string<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str()
}

fn number(v: &Value, key: &str) -> Option<u64> {
    v.get(key)?.as_u64()
}

/// How a failure class reads in a sentence; a class this client does not know is shown as agentd wrote it.
fn class_words(class: &str) -> String {
    match class {
        "transient" => "temporary".into(),
        "permanent" => "permanent".into(),
        "unavailable" => "route unavailable".into(),
        "content_filter" => "content filter".into(),
        other => clean(other),
    }
}

/// `detail` after a headline, cut so the whole line fits [`NOTICE_MAX_CHARS`]. Nothing when there is no detail.
fn with_detail(headline: String, detail: Option<&str>) -> String {
    let detail = detail.map(clean).filter(|d| !d.trim().is_empty());
    match detail {
        None => headline,
        Some(d) => {
            let room = NOTICE_MAX_CHARS.saturating_sub(headline.chars().count() + 2);
            if room < 8 {
                return headline;
            }
            format!("{headline}. {}", cut(&d, room))
        }
    }
}

fn retry(v: &Value) -> String {
    let class = class_words(string(v, "class").unwrap_or("failure"));
    let wait = number(v, "backoffS");
    let tries = match (number(v, "attempt"), number(v, "of"), wait) {
        (Some(a), Some(o), Some(w)) => format!("try {a} of {o} in {w} s"),
        (Some(a), Some(o), None) => format!("try {a} of {o} follows"),
        (_, _, Some(w)) => format!("another try in {w} s"),
        _ => "another try follows".into(),
    };
    with_detail(
        format!("Provider error ({class}): {tries}"),
        string(v, "detail"),
    )
}

fn switch(v: &Value) -> String {
    let n = number(v, "n").unwrap_or(1);
    let from = clean(string(v, "from").unwrap_or("?"));
    let to = clean(string(v, "to").unwrap_or("?"));
    let to_name = model_name(&to);
    // Two routes of one model have the same name: show the ids then.
    let (a, b) = {
        let (na, nb) = (model_name(&from), model_name(&to));
        if na == nb { (from, to) } else { (na, nb) }
    };
    let kind = string(v, "switchKind").unwrap_or("");
    let cause = match string(v, "class") {
        Some("transient") => ", after a temporary failure".to_string(),
        Some("permanent") => ", after a permanent failure".to_string(),
        Some("unavailable") => ", because the route was unavailable".to_string(),
        // Issue 1151: the worker moved the run to another model of the same vendor after the provider's content filter blocked a response.
        Some("content_filter") => {
            ", because the model provider's content filter blocked a response".to_string()
        }
        // Issues 1281 and 1538: the user asked for the model, with `ham say --model` or as the answer to a question; no failure caused it.
        Some("requested" | "user") => ", as you asked".to_string(),
        // Issue 1384: agentd restarted a dead engine, and the restarted engine loaded the saved conversation on this route; no failure caused it.
        Some("session_loaded") => {
            ", because the restarted engine loaded the saved conversation on it".to_string()
        }
        Some(other) => format!(", after a failure ({})", class_words(other)),
        None => String::new(),
    };
    match kind {
        "route" => format!("Switched route (switch {n}): {a} to {b}{cause}."),
        "model" => format!("Switched to another model (switch {n}): {a} to {b}{cause}."),
        "return" => format!("Back on the model you chose (switch {n}): {a} to {b}."),
        // Issue 1198: the same model once more at `high` after a content filter at `xhigh` or `max`.
        "effort" => format!(
            "Lowered the reasoning effort to high (switch {n}): {to_name} tries again{cause}."
        ),
        _ => format!("Switched (switch {n}): {a} to {b}{cause}."),
    }
}

fn engine_stop(v: &Value) -> String {
    let hint = string(v, "hint").unwrap_or("");
    let words = match hint {
        "loop-guard" => "repeated the same tool call".to_string(),
        // The guard ended a prompt on a wait for a command that ran long; the stop spends no automatic try.
        "wait-repeated" => "repeated a wait on a command that ran long; not counted".to_string(),
        "mistake-limit" => "too many failed turns".to_string(),
        "unexplained" => "no cause found".to_string(),
        "" => "no reason given".to_string(),
        other => clean(other),
    };
    let next = match (number(v, "attempt"), number(v, "of"), number(v, "backoffS")) {
        (Some(a), Some(o), Some(w)) => format!("try {a} of {o} follows in {w} s"),
        (_, _, Some(w)) => format!("another try follows in {w} s"),
        _ => "another try follows".to_string(),
    };
    format!("The engine stopped its own prompt ({words}): {next}.")
}

/// The most notices about copies the run view keeps ([`is_copy_notice`]): the newest ones since the newest stored copy.
pub const MAX_COPY_NOTICES: usize = 32;

/// Issue 885: the reason of the worker's notice that a `/now` message could not interrupt and goes out after the turn
/// (`agentd::direct::messages`: "could not interrupt; delivered after this turn").
pub const MESSAGE_NOT_INTERRUPTED: &str = "message-not-interrupted";
/// Issue 885: the reason of the worker's notice that the engine took a message behind its round and did not read it
/// (`agentd::direct::messages`: "not read; the run ended before this message was reached").
pub const MESSAGE_NOT_READ: &str = "message-not-read";
/// Issue 1233: the reason of the worker's notice that the run ended before a message of the user went out, with the state and the reason
/// the control plane stored (`agentd::direct::messages`: "not delivered: the run ended before this message went out (rejected,
/// run-sealed)"). Issue 1515: also that a session gave a message up, which waits for the next one (state `pending`).
pub const MESSAGE_NOT_DELIVERED: &str = "message-not-delivered";
/// The most notices about the user's messages the run view keeps ([`message_reason`]): the newest ones.
pub const MAX_MESSAGE_NOTICES: usize = 32;

/// Issue 885: one thing the run said about a message of the user, in the worker's own sentence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageNotice {
    pub event_id: String,
    pub ts: String,
    /// [`MESSAGE_NOT_INTERRUPTED`], [`MESSAGE_NOT_READ`] or [`MESSAGE_NOT_DELIVERED`].
    pub reason: &'static str,
    /// The id of the message the notice is about, terminal safe; empty when the event names none.
    pub message_id: String,
    pub text: String,
    /// Issue 1233, [`MESSAGE_NOT_DELIVERED`]: the state and the reason the control plane stored for the message (`state`,
    /// `messageReason` of the event), each a plain word; `None` for the other notices and when the event names none.
    pub state: Option<String>,
    pub message_reason: Option<String>,
    /// Issue 1325: a [`MESSAGE_NOT_READ`] notice whose event says `read: unknown`: nothing counted whether the engine reached the message,
    /// so it may have been read.
    pub read_unknown: bool,
}

/// Issue 1233: a plain word of an event (a message state or a reason: lower-case letters and `-`, at most 32 characters).
pub fn plain_word_of(e: &Envelope, key: &str) -> Option<String> {
    match &e.payload {
        Payload::Inline { value } => string(value, key)
            .filter(|w| {
                (1..=32).contains(&w.len()) && w.chars().all(|c| c.is_ascii_lowercase() || c == '-')
            })
            .map(str::to_string),
        _ => None,
    }
}

/// Issue 885: the reason of `e` when it is the worker's word about a message of the user: a `turn.progress` event of kind `notify`
/// with the reason [`MESSAGE_NOT_INTERRUPTED`], [`MESSAGE_NOT_READ`] or [`MESSAGE_NOT_DELIVERED`] (issue 1233). The run view keeps these apart (`RunView::message_notices`)
/// for `ham watch`, which has no conversation to show them in.
pub fn message_reason(e: &Envelope) -> Option<&'static str> {
    if e.event_type != EventType::TurnProgress {
        return None;
    }
    let Payload::Inline { value } = &e.payload else {
        return None;
    };
    if string(value, "kind") != Some("notify") {
        return None;
    }
    match string(value, "reason") {
        Some(MESSAGE_NOT_INTERRUPTED) => Some(MESSAGE_NOT_INTERRUPTED),
        Some(MESSAGE_NOT_READ) => Some(MESSAGE_NOT_READ),
        Some(MESSAGE_NOT_DELIVERED) => Some(MESSAGE_NOT_DELIVERED),
        _ => None,
    }
}

/// The message id of a notice about a message ([`message_reason`]), cleaned; empty when it has none.
pub fn message_id_of(e: &Envelope) -> String {
    match &e.payload {
        Payload::Inline { value } => string(value, "messageId")
            .map(|id| cut(&clean(id), 64))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// Whether `e` is the worker's word about a copy of the run's work: a `turn.progress` event of kind `notify` with the reason
/// `copy_not_saved` (a copy that is late, one that could not be saved, the copy of a stop or of the end that failed, a session that
/// saves none). The run view keeps the ones since the newest stored copy apart (`RunView::copy_notices`) for a surface that has no
/// conversation to show them in.
pub fn is_copy_notice(e: &Envelope) -> bool {
    e.event_type == EventType::TurnProgress
        && matches!(
            &e.payload,
            Payload::Inline { value }
                if string(value, "kind") == Some("notify") && string(value, "reason") == Some("copy_not_saved")
        )
}

/// The reason of the worker's notice that a disk of its session is running low: the workspace folder at 90 percent of its
/// stop mark, or the root volume below its low mark. The sentence is the worker's (`agentd::direct::disk`, `DiskWatch::crossings`).
pub const DISK_LOW: &str = "disk_low";
/// The reason of the worker's note about a large workspace folder at the start of a session:
/// one event for each of its two rows.
pub const DISK_NOTE: &str = "disk_note";
/// Issue 967: the reason of the worker's notice that a failed command named no space left on device while the worker's own test write
/// after it worked (`agentd::direct::storage_watch`, `NAMED_REASON`): a refusal that began and ended inside the command.
pub const NO_SPACE_NAMED: &str = "no_space_named";
/// Issue 135: the reason of the worker's notice that its ladder stopped with no route left after the Region rule had left routes out
/// (`agentd::direct::retry::REGION_BOUND_REASON`; a test holds the word to the worker's source).
pub const REGION_BOUND: &str = "region_bound";
/// What a [`REGION_BOUND`] notice reads when the event carries no sentence.
pub const REGION_BOUND_FALLBACK: &str =
    "No route that keeps the session in its Region was left, so the run stopped.";
/// What a [`NO_SPACE_NAMED`] notice reads when the event carries no sentence.
pub const NO_SPACE_NAMED_FALLBACK: &str =
    "A command failed with no space left on device; a file it wrote can be empty.";
/// What a [`DISK_LOW`] notice reads when the event carries no sentence.
pub const DISK_LOW_FALLBACK: &str = "The run said its disk is running low.";
/// What a [`DISK_NOTE`] notice reads when the event carries no sentence.
pub const DISK_NOTE_FALLBACK: &str = "The run said its workspace folder is large.";
/// Issue 1289: the reason of the worker's notice that the engine compacted the conversation during the prompt just answered
/// (`agentd::direct::compaction`, `NOTE_REASON`): one event per compaction, with the engine's estimate of the tokens before and after.
pub const COMPACTION: &str = "compaction";
/// What a [`COMPACTION`] notice reads when the event carries no sentence.
pub const COMPACTION_FALLBACK: &str = "The run said the conversation was compacted.";
/// Issue 603: the reason of the worker's notice that the user's engine file switched the harness tools off for the run
/// (`agentd::direct::tools`, `TOOLS_OFF_REASON`): one event at the start of the run.
pub const TOOLS_OFF: &str = "tools_off";
/// What a [`TOOLS_OFF`] notice reads when the event carries no sentence.
pub const TOOLS_OFF_FALLBACK: &str = "Harness tools off: you switched them off for this run.";
/// Issue 277: the reason word of the worker's notice that it restarted a dead engine and the engine loaded its saved conversation.
pub const SESSION_LOADED: &str = "session_loaded";
/// What a [`SESSION_LOADED`] notice reads when the event carries no sentence.
pub const SESSION_LOADED_FALLBACK: &str =
    "The engine was started again and loaded its saved conversation.";
/// The most notices about the session's disks the run view keeps ([`disk_reason`]): the newest ones.
pub const MAX_DISK_NOTICES: usize = 32;

/// One thing the run said about the disks of its session, in the worker's own sentence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskNotice {
    pub event_id: String,
    pub ts: String,
    /// [`DISK_LOW`], [`DISK_NOTE`] or [`NO_SPACE_NAMED`].
    pub reason: &'static str,
    pub text: String,
}

/// Issue 1439: the most notes on why the goal loop went on that the run view keeps apart (`RunView::goal_go_on`), the newest.
pub const MAX_GO_ON_NOTES: usize = 32;

/// Issue 876: the most stops of the engine's own guards that the run view keeps apart ([`EngineStopNotice`]), the newest.
pub const MAX_ENGINE_STOPS: usize = 32;

/// Issue 876: one stop of the engine's own guards (`turn.progress` of kind `engine-stop`): its repeat guard against the same tool call,
/// its mistake limit, or a stop with no cause found, in the client's sentence ([`notice_of`]). The run screen shows these in the
/// conversation; `ham watch` printed no word of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineStopNotice {
    pub event_id: String,
    pub ts: String,
    /// The worker's word for the guard (`loop-guard`, `wait-repeated`, `mistake-limit`, `unexplained`), cleaned; empty when it named none.
    pub hint: String,
    pub text: String,
}

/// Issue 876: the hint of `e` when it is a stop of the engine's own guards: a `turn.progress` event of kind `engine-stop`.
pub fn engine_stop_hint(e: &Envelope) -> Option<String> {
    if e.event_type != EventType::TurnProgress {
        return None;
    }
    let Payload::Inline { value } = &e.payload else {
        return None;
    };
    (string(value, "kind") == Some("engine-stop"))
        .then(|| string(value, "hint").map(clean).unwrap_or_default())
}

/// The reason of `e` when it is the worker's word about the disks of its session: a `turn.progress` event of kind `notify`
/// with the reason [`DISK_LOW`], [`DISK_NOTE`] or [`NO_SPACE_NAMED`]. The run view keeps these apart (`RunView::disk_notices`) for a surface that has
/// no conversation to show them in: `ham watch` printed none of them, so a run on a nearly full workspace folder said so only on
/// the run screen.
pub fn disk_reason(e: &Envelope) -> Option<&'static str> {
    if e.event_type != EventType::TurnProgress {
        return None;
    }
    let Payload::Inline { value } = &e.payload else {
        return None;
    };
    if string(value, "kind") != Some("notify") {
        return None;
    }
    match string(value, "reason") {
        Some(DISK_LOW) => Some(DISK_LOW),
        Some(DISK_NOTE) => Some(DISK_NOTE),
        Some(NO_SPACE_NAMED) => Some(NO_SPACE_NAMED),
        _ => None,
    }
}

/// The reason of the worker's notices about the memory of its session machine: a
/// command of the engine that the memory guard ended, a crossing at which it ended nothing, and a guard that is off for the session.
pub const MEMORY_GUARD: &str = "memory_guard";
/// What a [`MEMORY_GUARD`] notice reads when the event carries no sentence.
pub const MEMORY_GUARD_FALLBACK: &str =
    "The run said that its session machine was running out of memory.";
/// The most entries of notices about the session machine's memory the run view keeps ([`is_memory_notice`]): the newest ones; the view
/// counts the notices the dropped entries stood for (`RunView::memory_notices_dropped`, issue 1369).
pub const MAX_MEMORY_NOTICES: usize = 32;

/// One notice of the memory guard as the run view keeps it: the worker's sentences, each a line of its own. Issue 1369: a
/// notice at which nothing was ended folds into the one before it when that one has the same fold key ([`memory_fold_key`]: the
/// holder and the conclusion of the look, or the words of an older worker): memory that hovers just under the floor gives one entry with a count, its first and last time
/// and the lowest MiB left, never one entry per crossing. An end is never folded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryNotice {
    /// The event of the first notice of the entry.
    pub event_id: String,
    /// The time of the first notice of the entry.
    pub ts: String,
    /// The sentences of the first notice in the worker's order, each terminal safe and at most [`NOTICE_MAX_CHARS`] characters.
    pub lines: Vec<String>,
    /// How many notices the entry stands for: 1, or more for notices folded into it.
    pub count: u32,
    /// The time of the newest notice of the entry (its first one's when it stands for one).
    pub last_ts: String,
    /// The lowest `memoryGuard.leftMib` of the notices of the entry; `None` when none carried it.
    pub lowest_mib: Option<u64>,
    /// What folds a later notice into this entry ([`memory_fold_key`]); `None` for an entry that folds nothing (an end, a guard that is
    /// off, a notice of an older worker).
    pub fold_key: Option<String>,
}

/// Issue 1369: the `memoryGuard.leftMib` of a memory-guard payload.
pub fn memory_left_mib(e: &Envelope) -> Option<u64> {
    let Payload::Inline { value } = &e.payload else {
        return None;
    };
    value.get("memoryGuard")?.get("leftMib")?.as_u64()
}

/// Issue 1369: what makes two notices of the memory guard one entry of the run view: a notice at which nothing was ended
/// (`memoryGuard.what` is `not_ended`). A worker that names the holder of the look (`memoryGuard.holder`, issue 1356) writes the
/// figures of the machine, the engine and the worker into the three sentences after the first, and they change at every read; the
/// conclusion follows them, and for a holder of shared memory the sentences of the memory-backed folders, with their MiB, come
/// between the conclusion and the last (`agentd::direct::memory_words::not_ended_seen_lines`). So its notices fold by the holder and
/// the conclusion by its position, the fifth sentence ([`MEMORY_CONCLUSION_AT`]), the same for every holder and holding no figure; a
/// notice of that worker with fewer sentences than the conclusion and the last need folds by the sentence before the last. An older
/// worker's notice (no holder) folds by its sentences after the first, which alone carries the MiB left. `None` for any other notice:
/// an end and a guard that is off are never folded. Reads only members the worker already sends; no wire type changes.
pub fn memory_fold_key(e: &Envelope, lines: &[String]) -> Option<String> {
    let Payload::Inline { value } = &e.payload else {
        return None;
    };
    let member = value.get("memoryGuard")?;
    if member.get("what")?.as_str()? != "not_ended" || lines.len() < 2 {
        return None;
    }
    match member.get("holder").and_then(Value::as_str) {
        Some(holder) if lines.len() > MEMORY_CONCLUSION_AT + 1 => {
            Some(format!("{holder}\n{}", lines[MEMORY_CONCLUSION_AT]))
        }
        Some(holder) if lines.len() >= 3 => Some(format!("{holder}\n{}", lines[lines.len() - 2])),
        _ => Some(lines[1..].join("\n")),
    }
}

/// Issue 1369: where the conclusion of a not-ended notice that names its holder stands among its sentences (0-based): after the first
/// sentence and the three sentences of figures, before the folder sentences of a shared-memory holder and the pull line.
pub const MEMORY_CONCLUSION_AT: usize = 4;

/// The sentences of a memory-guard payload one by one (its `memoryGuard.lines`), each cleaned and cut like every notice line.
/// Empty when the payload carries none.
fn memory_lines_of(v: &Value) -> Vec<String> {
    v.get("memoryGuard")
        .and_then(|m| m.get("lines"))
        .and_then(Value::as_array)
        .map(|lines| {
            lines
                .iter()
                .filter_map(Value::as_str)
                .map(clean)
                .filter(|l| !l.trim().is_empty())
                .map(|l| cut(&l, NOTICE_MAX_CHARS))
                .collect()
        })
        .unwrap_or_default()
}

/// The lines of `e` when it is a notice of the memory guard ([`is_memory_notice`]): the worker's sentences one by one,
/// so that no sentence is cut, or the one line of the notice when the event carries no sentences of its own. The first line is
/// the text of the event's [`Notice`].
pub fn memory_lines(e: &Envelope) -> Option<Vec<String>> {
    if !is_memory_notice(e) {
        return None;
    }
    let Payload::Inline { value } = &e.payload else {
        return None;
    };
    let lines = memory_lines_of(value);
    if lines.is_empty() {
        Some(vec![notice_of(e)?.text])
    } else {
        Some(lines)
    }
}

/// Whether `e` is the worker's word about the memory of its session machine: a `turn.progress` event of kind `notify` with
/// the reason [`MEMORY_GUARD`]. The run view keeps these apart (`RunView::memory_notices`) for a surface that has no conversation to
/// show them in.
pub fn is_memory_notice(e: &Envelope) -> bool {
    e.event_type == EventType::TurnProgress
        && matches!(
            &e.payload,
            Payload::Inline { value }
                if string(value, "kind") == Some("notify") && string(value, "reason") == Some(MEMORY_GUARD)
        )
}

/// The worker says a request to end in one of these two notices; the client knows the first one among the copy notices by these words
/// ([`is_end_request`]) and the second one by its reason ([`is_stop_work_saved`]). A test holds the words to the worker's source.
pub const END_REQUEST_WORDS: &str = "The session was asked to end";

/// Whether the text of a notice about a copy ([`is_copy_notice`]) is the worker's word that its session was asked to end and that the copy
/// of that request could not be saved. The notice of a request whose work is kept is no copy notice ([`is_stop_work_saved`]).
pub fn is_end_request(text: &str) -> bool {
    text.starts_with(END_REQUEST_WORDS)
}

/// Issue 864, point N3: the reason word of the worker's notice that its session was asked to end and that the work as it was then is kept:
/// the copy of the request was stored, or the work had not changed since the session's last copy or its start
/// (`agentd::direct::STOP_WORK_SAVED_REASON`; a test holds the word to the worker's source). In the worker the same name,
/// `agentd::direct::STOP_WORK_SAVED`, is the sentence. It carries the time of the request (`askedAt`) and comes after the event of the
/// copy it stored.
pub const STOP_WORK_SAVED: &str = "stop_work_saved";
/// What a [`STOP_WORK_SAVED`] notice reads when the event carries no sentence.
pub const STOP_WORK_SAVED_FALLBACK: &str =
    "The session was asked to end, and the work as it was then is kept.";

/// Issue 864, point N3: whether `e` is the worker's notice [`STOP_WORK_SAVED`]: a `turn.progress` event of kind `notify` with that reason.
/// It is no notice about trouble with a copy, so the view keeps it out of `RunView::copy_notices`.
pub fn is_stop_work_saved(e: &Envelope) -> bool {
    e.event_type == EventType::TurnProgress
        && matches!(
            &e.payload,
            Payload::Inline { value }
                if string(value, "kind") == Some("notify") && string(value, "reason") == Some(STOP_WORK_SAVED)
        )
}

fn notify(v: &Value) -> String {
    match string(v, "reason").unwrap_or("") {
        "outage" => match number(v, "outageMinutes") {
            Some(m) => {
                format!("Every model route has been down for {m} min; the run keeps waiting.")
            }
            None => "Every model route is down; the run keeps waiting.".to_string(),
        },
        "history_unusable" => {
            "The provider rejects the saved conversation; a fresh session starts it over."
                .to_string()
        }
        // The service's own sentence, once per streak of copies that could not be saved.
        "copy_not_saved" => match string(v, "detail").map(clean).filter(|d| !d.is_empty()) {
            Some(detail) => detail,
            None => "A copy of the work could not be saved.".to_string(),
        },
        // Issue 864, point N3: the worker's own sentence about a request to end whose work is kept; the reason word is not printed.
        STOP_WORK_SAVED => own_detail(v, STOP_WORK_SAVED_FALLBACK),
        // The worker's own sentence about the command time limit of a run on the second engine (not placed, not confirmed, not
        // applied to a command). The run goes on in each case.
        "command_limit" => match string(v, "detail")
            .map(clean)
            .filter(|d| !d.trim().is_empty())
        {
            Some(detail) => detail,
            None => "The run's command time limit is not confirmed for this session.".to_string(),
        },
        // The session's storage refused a write while its files left room. The line is built from the event's `storage`
        // member (`crate::storage_notice`, which also gives the lines that follow it); an event without the member shows the
        // worker's own sentence.
        crate::storage_notice::REASON => crate::storage_notice::first_line_of(v)
            .unwrap_or_else(|| own_detail(v, "The session's storage refused a write.")),
        // The stop on an engine error that names a disk carries the worker's whole sentence; the reason word is a wire
        // word and says "full" also when the storage only refused writes, so it is not printed. Issue 938: the worker sends the stop's
        // own word `disk_stop`; an older worker sends `disk_full`, which the stop's question keeps.
        harness_protocol::planned::DISK_STOP_NOTICE_REASON
        | harness_protocol::planned::DISK_FULL_REASON => {
            own_detail(v, "The run stopped on a disk error.")
        }
        // The worker's own sentence about a disk of its session that is running low. The sentence names the disk and its
        // numbers, so the reason word is not printed in front of it.
        DISK_LOW => own_detail(v, DISK_LOW_FALLBACK),
        // A row of the worker's note about a large workspace folder, as the worker wrote it.
        DISK_NOTE => own_detail(v, DISK_NOTE_FALLBACK),
        // Issue 1289: the worker's own sentence about a compaction of the conversation; it names the engine and the counts.
        COMPACTION => own_detail(v, COMPACTION_FALLBACK),
        // Issue 603: the worker's own sentence that the engine file switched the harness tools off for this run.
        TOOLS_OFF => own_detail(v, TOOLS_OFF_FALLBACK),
        // Issue 277: the worker's own sentence about a dead engine it started again and that loaded its saved conversation.
        SESSION_LOADED => own_detail(v, SESSION_LOADED_FALLBACK),
        // Issue 967: the worker's own sentence about a failed command that named no space left while its test write after it worked.
        NO_SPACE_NAMED => own_detail(v, NO_SPACE_NAMED_FALLBACK),
        // Issue 135: the worker's own sentence about a stop with no route left that keeps a Region-bound session in its Region; it names
        // the routes the Region rule left out, so the reason word is not printed in front of it.
        REGION_BOUND => own_detail(v, REGION_BOUND_FALLBACK),
        // The worker's own words about the memory of its session machine: the first of its sentences (the others follow as
        // lines of their own, `memory_lines`), or its whole paragraph, cut, from a worker that sends no sentences one by one. The
        // sentence says what was ended and why, so the reason word is not printed in front of it.
        MEMORY_GUARD => memory_lines_of(v)
            .into_iter()
            .next()
            .unwrap_or_else(|| own_detail(v, MEMORY_GUARD_FALLBACK)),
        // Issue 885: the worker's own sentence about a message of the user; the reason word is a wire word and is not printed.
        MESSAGE_NOT_INTERRUPTED => own_detail(v, "could not interrupt; delivered after this turn"),
        MESSAGE_NOT_READ => {
            own_detail(v, "not read; the run ended before this message was reached")
        }
        // Issue 1233: the worker's own sentence, with the state and the reason the control plane stored.
        MESSAGE_NOT_DELIVERED => own_detail(
            v,
            "not delivered: the run ended before this message went out",
        ),
        other => with_detail(
            format!("Notice from the run ({})", clean(other)),
            string(v, "detail"),
        ),
    }
}

/// The worker's own sentence of a `notify` event (its `detail`), else `fallback`.
fn own_detail(v: &Value, fallback: &str) -> String {
    string(v, "detail")
        .map(clean)
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

fn provider_wait(v: &Value) -> String {
    let pass = number(v, "pass").map_or_else(String::new, |p| format!(" (pass {p})"));
    match number(v, "waitS") {
        Some(w) => format!("All model routes failed{pass}; waiting {w} s before the next try."),
        None => format!("All model routes failed{pass}; waiting before the next try."),
    }
}

fn provider_outage(v: &Value) -> String {
    let minutes = number(v, "outageMinutes").or_else(|| number(v, "waitedS").map(|s| s / 60));
    match minutes {
        Some(m) => format!(
            "Every model route has been down for {m} min; the run keeps trying until its time limit."
        ),
        None => "Every model route is down; the run keeps trying until its time limit.".to_string(),
    }
}

fn permission(v: &Value) -> String {
    let title = string(v, "title")
        .map(|t| cut(&clean(t), 80))
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| "a tool call".to_string());
    let allowed = v.get("allowed").and_then(Value::as_bool).unwrap_or(false);
    let auto = v.get("auto").and_then(Value::as_bool).unwrap_or(false);
    let verdict = match (allowed, auto) {
        (true, true) => "allowed automatically",
        (true, false) => "allowed",
        (false, _) => "refused",
    };
    format!("Permission for {title} was {verdict}.")
}

/// The notice of a question. Its words name the engine of the run, as the question's card does.
fn needs_input(v: &Value, engine: &crate::engines::Engine) -> String {
    match serde_json::from_value::<NeedsInputPayload>(v.clone()) {
        Ok(p) => {
            let r = InputRequest::of_for(&p, None, Some(engine.id));
            if r.blocking {
                format!("The run needs you: {}", r.title)
            } else {
                r.title
            }
        }
        Err(_) => match string(v, "title") {
            Some(t) if !t.trim().is_empty() => format!("The run needs you: {}", clean(t)),
            _ => "The run needs you.".to_string(),
        },
    }
}

/// The event's own `text` when it has one (agentd writes the words of the question and answer events), else `fallback`.
fn own_text(v: &Value, fallback: &str) -> String {
    match string(v, "text") {
        Some(t) if !t.trim().is_empty() => t.to_string(),
        _ => fallback.to_string(),
    }
}

/// Where a brake quotes the engine's last line.
const BRAKE_QUOTE: &str = "Its words:";

/// How the status of the last round reads in the counter's sentence.
fn round_status(status: &str) -> String {
    match status {
        "completed" | "aborted" | "failed" => status.to_string(),
        "unknown" => "has an unknown status".to_string(),
        other => clean(other),
    }
}

/// The line of a goal prompt the loop sent (`phase: kick`). The plugin loop's one continue carries no `asked` and reads `Goal loop: continue
/// sent.`. The loop the harness drives (issue 1163) carries `asked` (`once`: the verification question; `again`: a continue prompt) and,
/// after a round a message of the user began, `afterMessage`; its line is built from those fields and the run's engine, never from the
/// event's text. A word this client has no name for, or a member that is no message number, leaves that part out.
fn kick_line(v: &Value, engine: &crate::engines::Engine) -> String {
    let Some(asked) = string(v, "asked") else {
        return "Goal loop: continue sent.".to_string();
    };
    let how = match asked {
        "once" => " once",
        "again" => " again",
        _ => "",
    };
    let after = number(v, "afterMessage")
        .filter(|n| *n > 0)
        .map_or(String::new(), |n| format!(", after your message {n}"));
    format!(
        "{}{after}.",
        engine.say(&format!(
            "Goal loop: {{engine}} is asked{how} whether the goal is met"
        ))
    )
}

/// A line of the goal loop. Every sentence is built from fixed words and the
/// event's own fields; none of them says that the work was checked, only what the loop did.
fn goal_loop(v: &Value, engine: &crate::engines::Engine) -> (NoticeKind, String) {
    let phase = string(v, "phase").unwrap_or("");
    match phase {
        "on" => (
            NoticeKind::GoalLoop,
            own_text(
                v,
                "Goal loop on: the engine checks the goal after each round.",
            ),
        ),
        "round" => match number(v, "rounds") {
            Some(n) => {
                let noun = if n == 1 { "round" } else { "rounds" };
                let last = round_status(string(v, "status").unwrap_or("unknown"));
                (
                    NoticeKind::GoalRound,
                    format!("Goal loop: {n} {noun} ended, the last one {last}."),
                )
            }
            None => (
                NoticeKind::GoalRound,
                own_text(v, "Goal loop: a round ended."),
            ),
        },
        "kick" => (NoticeKind::GoalLoop, kick_line(v, engine)),
        "done" => {
            let base = engine.say("Goal loop: {engine} called the goal-complete tool.");
            let text = match string(v, "summary")
                .map(clean)
                .filter(|s| !s.trim().is_empty())
            {
                Some(summary) => format!("{base} {} {summary}", engine.say("{engine}'s summary:")),
                None => base,
            };
            (NoticeKind::GoalLoop, text)
        }
        "brake" => {
            let text = match string(v, "text").filter(|t| !t.trim().is_empty()) {
                // The engine's quoted line is shown apart (`goal_blocked_line`).
                Some(t) => t.split(BRAKE_QUOTE).next().unwrap_or(t).trim().to_string(),
                None => match string(v, "rule") {
                    Some(rule) => format!("The harness ended the run: rule {}.", clean(rule)),
                    None => "The harness ended the run.".to_string(),
                },
            };
            (NoticeKind::GoalBrake, text)
        }
        "off" => (
            NoticeKind::GoalQuiet,
            own_text(v, "Goal loop off: the run goes on as a plain run."),
        ),
        "fallback" => (
            NoticeKind::GoalQuiet,
            own_text(
                v,
                "Goal loop: the round log is missing; the loop is watched without it.",
            ),
        ),
        "rearm" => (
            NoticeKind::GoalQuiet,
            own_text(v, "Goal loop: the goal is set again for the new session."),
        ),
        other => (
            NoticeKind::GoalLoop,
            match string(v, "text").filter(|t| !t.trim().is_empty()) {
                Some(t) => t.to_string(),
                None if other.is_empty() => "Goal loop.".to_string(),
                None => format!("Goal loop: {}.", clean(other)),
            },
        ),
    }
}

/// The first 12 characters of a head, as the check lines name it; the whole value when it is shorter.
fn sha12(sha: &str) -> String {
    sha.chars().take(12).collect()
}

/// Whole minutes of a wait in seconds, at least 1 for a wait of less than a minute.
fn wait_minutes(v: &Value) -> u64 {
    number(v, "waitS").map_or(0, |s| s.div_ceil(60).max(1))
}

/// Issue 1354: the hold at the run's last seal (`kind: check-wait`): how long it waits, for which head, in which copy, and what the owner does.
fn check_wait(v: &Value, run: &str) -> String {
    format!(
        "Waiting up to {} min for a check result on head {} (copy {}): ham pull {run} --snapshot, then ham say {run} \"<text>\" --check-result <file>",
        wait_minutes(v),
        sha12(string(v, "headSha").unwrap_or("")),
        number(v, "copy").unwrap_or(0),
    )
}

/// Issue 1354: what the run did with a check result (`kind: check-result`), by its `taken` word; a word this client does not know names the
/// result alone.
fn check_result(v: &Value) -> String {
    let taken = string(v, "taken").unwrap_or("");
    if taken == "no-result" {
        return format!(
            "No check result arrived within {} min; the run delivers without one",
            wait_minutes(v)
        );
    }
    let head = sha12(string(v, "headSha").unwrap_or(""));
    let lead = format!(
        "Check result of round {} on {head}: {}",
        clean(string(v, "roundId").unwrap_or("")),
        clean(string(v, "outcome").unwrap_or(""))
    );
    match taken {
        "released" => format!("{lead}; delivery goes ahead"),
        "returned-to-work" => format!("{lead}; back to work"),
        // A pass while no hold is open (`hold` 0: a run without `--check-wait`, or before its first hold) waits on no head.
        "stale" if number(v, "hold") == Some(0) => {
            format!("{lead}; the run holds for no check; nothing changes")
        }
        "stale" => format!("{lead}, for head {head}, not the head the run waits on"),
        "feedback" => format!("{lead}, sent to the engine as feedback"),
        _ => lead,
    }
}

/// Issue 1354: the line of the delivered record's check (`DirectSummary.check`): the result for the delivered head, or that none came. It says
/// what the owner's round reported, never that the harness checked anything.
pub fn check_summary_line(c: &harness_protocol::direct::DirectCheck) -> String {
    use harness_protocol::direct::DirectCheckState;
    let head = sha12(&c.head_sha);
    let round = c.round_id.as_deref().map(clean).unwrap_or_default();
    match c.state {
        DirectCheckState::Passed => format!("Check result: passed on {head} (round {round})"),
        DirectCheckState::Failed => format!("Check result: failed on {head} (round {round})"),
        DirectCheckState::None => format!("Check result: none for {head}"),
    }
}

/// `1 search`, `3 searches`: the noun after a count.
fn counted(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// A line of the research module: at startup, `phase: "off"` says the user
/// switched research off for the run; at the end the event carries the counts of the run's calls. The counts line is built from the numbers
/// alone, with fixed words, and never says anything about the work.
fn research(v: &Value) -> String {
    if string(v, "phase") == Some("off") {
        return own_text(v, "Research off: you switched it off for this run.");
    }
    let Some(searches) = number(v, "searches") else {
        return "Research.".to_string();
    };
    let n = |key: &str| number(v, key).unwrap_or(0);
    format!(
        "Research: {}, {}, {}, {} stored, {}.",
        counted(searches, "search", "searches"),
        counted(n("fetches"), "page fetch", "page fetches"),
        counted(n("repos"), "repository download", "repository downloads"),
        counted(n("placed"), "item", "items"),
        counted(n("errors"), "error", "errors"),
    )
}

fn progress_notice(v: &Value, engine: &crate::engines::Engine) -> Option<(NoticeKind, String)> {
    let kind = string(v, "kind")?;
    Some(match kind {
        "" | "message" => return None,
        "provider-retry" => (NoticeKind::ProviderRetry, retry(v)),
        "provider-switch" => (NoticeKind::ProviderSwitch, switch(v)),
        "engine-stop" => (NoticeKind::EngineStop, engine_stop(v)),
        "notify" => (NoticeKind::Notify, notify(v)),
        "provider-wait" => (NoticeKind::ProviderWait, provider_wait(v)),
        "provider-outage" => (NoticeKind::ProviderOutage, provider_outage(v)),
        "goal-loop" => goal_loop(v, engine),
        "research" => (NoticeKind::Notify, research(v)),
        "review-round" => (NoticeKind::Notify, own_text(v, "Review round.")),
        "skills" => (NoticeKind::Notify, crate::skills_card::notice_line(v)),
        "engine-config" => (
            NoticeKind::Notify,
            crate::engine_config_card::notice_line(v),
        ),
        harness_protocol::direct::PROGRESS_REPORT => {
            (NoticeKind::Notify, crate::report_progress::notice_line(v))
        }
        "needs-input" => (NoticeKind::NeedsInput, needs_input(v, engine)),
        "input-received" => (
            NoticeKind::InputReceived,
            own_text(v, "Your message reached the engine."),
        ),
        PROGRESS_INPUT_IGNORED => (
            NoticeKind::InputIgnored,
            match string(v, "text") {
                Some(t) if !t.trim().is_empty() => t.to_string(),
                _ => format!(
                    "The engine did not take the answer: {}.",
                    crate::input::ignored_phrase(string(v, "why").unwrap_or(""))
                ),
            },
        ),
        PROGRESS_INPUT_CLOSED => (NoticeKind::InputClosed, own_text(v, "The question closed.")),
        "new-session" => (
            NoticeKind::NewSession,
            own_text(v, "Restarted from the work tree."),
        ),
        harness_protocol::direct::PROGRESS_CHECK_WAIT => {
            (NoticeKind::Notify, check_wait(v, "<runId>"))
        }
        harness_protocol::direct::PROGRESS_CHECK_RESULT => (NoticeKind::Notify, check_result(v)),
        other => (
            NoticeKind::Other,
            format!("Event {}", cut(&clean(other), 60)),
        ),
    })
}

/// The engine's `BLOCKED:` line that a `blocked-twice` brake quotes after `Its words:`, shown on a line of its own. `None` for any other
/// event, for a brake that quotes nothing and for a quoted line that does not begin `BLOCKED:`.
pub fn goal_blocked_line(e: &Envelope) -> Option<String> {
    let Payload::Inline { value } = &e.payload else {
        return None;
    };
    if e.event_type != EventType::TurnProgress
        || string(value, "kind") != Some("goal-loop")
        || string(value, "phase") != Some("brake")
        || string(value, "rule") != Some("blocked-twice")
    {
        return None;
    }
    let text = string(value, "text")?;
    let (_, quoted) = text.split_once(BRAKE_QUOTE)?;
    let line = quoted
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | '\u{201c}' | '\u{201d}'))
        .trim();
    let line = clean(line);
    line.starts_with("BLOCKED:")
        .then(|| cut(&line, NOTICE_MAX_CHARS))
}

/// The notice an event carries, or `None` for an event that is not one (a message tail, a tool update, a status event). The words that name an
/// engine name the default engine; a run on another engine goes through [`notice_of_for`].
pub fn notice_of(e: &Envelope) -> Option<Notice> {
    notice_of_for(e, crate::engines::default_engine())
}

/// [`notice_of`] for a run on `engine`.
pub fn notice_of_for(e: &Envelope, engine: &crate::engines::Engine) -> Option<Notice> {
    let Payload::Inline { value } = &e.payload else {
        return None;
    };
    let (kind, text) = match e.event_type {
        EventType::PermissionRequested => (NoticeKind::Permission, permission(value)),
        // Issue 1354: the hold's line names the run, which only the envelope holds.
        EventType::TurnProgress
            if string(value, "kind") == Some(harness_protocol::direct::PROGRESS_CHECK_WAIT) =>
        {
            (NoticeKind::Notify, check_wait(value, &clean(&e.run_id)))
        }
        EventType::TurnProgress => progress_notice(value, engine)?,
        _ => return None,
    };
    Some(Notice {
        event_id: e.event_id.clone(),
        ts: e.ts.clone(),
        kind,
        text: cut(&clean(&text), notice_bound(e.event_type, value)),
    })
}

/// Issue 1321: the longest text of the review round's `delivered` notice: two notice lines. It holds the round's goal-check line whole
/// (`DirectReview::goal_checks_sentence`, 230 characters, which names no count) on the run screen, which wraps the block.
pub const REVIEW_DELIVERED_MAX_CHARS: usize = 2 * NOTICE_MAX_CHARS;

/// The bound of a notice's text: [`NOTICE_MAX_CHARS`], and [`REVIEW_DELIVERED_MAX_CHARS`] for the review round's `delivered` notice and
/// (issue 1354) for the hold's line, which names the run twice and the two commands to type.
fn notice_bound(t: EventType, v: &Value) -> usize {
    if t == EventType::TurnProgress
        && (string(v, "kind") == Some(harness_protocol::direct::PROGRESS_CHECK_WAIT)
            || (string(v, "kind") == Some("review-round")
                && string(v, "phase") == Some("delivered")))
    {
        REVIEW_DELIVERED_MAX_CHARS
    } else {
        NOTICE_MAX_CHARS
    }
}
