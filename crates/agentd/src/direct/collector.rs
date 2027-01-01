//! The collector of the direct driver. It implements [`AcpHandler`]: it records what the engine
//! does and decides nothing. Message chunks become the final message; a tool call becomes a `tool.summary` event and a tool
//! call update becomes `turn.progress`; the latest message goes out as a progress line at its first chunk, then at most once per 5 s,
//! and once more when the message ends (a tool call starts, the prompt is answered, the next prompt begins) if text came after the
//! last line; a tail cut to 2,000 characters starts at a line or word start;
//! a permission request, which `--auto-approve true` makes rare, is allowed and recorded.

use crate::acp::{AcpError, AcpHandler, read_session_usage, read_usage};
use crate::direct::classify::clean_message;
use crate::direct::engine_stop::{AttemptFacts, LOOP_GUARD_CALLS};
use crate::direct::hooks::{Event, Hooks, LadderEvent};
use crate::direct::recorder::{
    Anomaly, MESSAGES_KEPT, Recorder, RecorderCounters, STOP_DIGEST_MAX_BYTES, StopContext,
    StopDigest, StopExtras, ToolNote,
};
use crate::events::EventRecorder;
use crate::logging::LogSink;
use crate::secrets::SecretSet;
use crate::turn::prompt_usage;
use harness_protocol::common::Usage;
use harness_protocol::direct::{
    DIRECT_TURN, DirectSwitch, NEEDS_INPUT_PAYLOAD_BUDGET, NeedsInputEvidence, NeedsInputPayload,
    NeedsInputReason, PROGRESS_NEEDS_INPUT, tail_chars,
};
use harness_protocol::envelope::EventType;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// The progress line of the latest message goes out at most this often.
pub const MESSAGE_PROGRESS_EVERY: Duration = Duration::from_secs(5);
/// The least time a call must have blocked for the engine's guard on its identical repeats to count as a wait that was sent again.
pub const MIN_WAIT_BLOCK: Duration = Duration::from_secs(5);
/// The most a call must have blocked to count as a wait, however long the session's bound is. The waits that sessions send are shorter
/// than half of a long bound: a rules file of an earlier lifecycle pack names 100 s, models were seen to write 110 s and 115 s, and the default
/// bound is 240 s. Fork patch 0016 holds the same number in the engine's own guard (`MAX_WAIT_THRESHOLD_MS`).
pub const MAX_WAIT_THRESHOLD: Duration = Duration::from_secs(50);
/// How many guard stops on a wait one session of a run is forgiven (the collector lives for one session).
pub const MAX_WAIT_STOPS_FORGIVEN: u32 = 3;
/// The hint word of an engine stop that was forgiven as a wait.
pub const WAIT_STOP_HINT: &str = "wait-repeated";
/// The progress line carries the last this-many characters of the message, cut where a line or a word starts.
pub const MESSAGE_PROGRESS_CHARS: usize = 2_000;
/// A tail cut inside a word looks for a line or a word start in this fraction of its first characters (a fourth: 500 of 2,000).
pub const TAIL_START_WINDOW: usize = 4;
/// Issue 1183: the most characters of the start of a text the run hides (a session value or one of its encoded forms,
/// [`SecretSet::open_start`]) that a progress line shows at its end. A longer such ending holds the line back until the next piece of
/// the message shows whether the value goes on; an ending this short goes out at once, as ordinary words end in such letters.
pub const PROGRESS_SHOWN_START_CHARS: usize = 3;
/// Issue 1183: the longest a held progress line waits for the next piece. At this limit (a timer, and the next chunk, check it) the line
/// goes out without the ending it was held for, as it does when the message ends (a tool call, the prompt's answer, a new prompt) and
/// when the collector ends; the ending is never shown unless a later piece shows it was no value.
pub const PROGRESS_HOLD_LIMIT: Duration = Duration::from_secs(10);
/// The tool call ids the attempt facts remember as resolved, to count a repeated terminal update once.
const RESOLVED_REMEMBERED: usize = 64;

#[derive(Debug)]
pub struct DirectCollector {
    rec: Arc<EventRecorder>,
    /// The message being written (the text since the last tool call).
    current: String,
    /// The last message before it that had text.
    previous: String,
    tool_calls: u64,
    /// What the attempt in progress did (reset by [`Self::begin_prompt`]).
    facts: AttemptFacts,
    /// Issue 1512: the model wrote text or thoughts in the attempt in progress ([`Self::model_wrote`]).
    wrote: bool,
    /// Kind and title (as the engine sent them) of the latest tool call of the attempt.
    last_call: Option<(String, String)>,
    /// The latest tool calls whose end was already counted.
    resolved: VecDeque<String>,
    usage: Option<Usage>,
    last_progress: Option<Instant>,
    /// The message being written has text that no progress line carried yet: the boundary of the message writes it.
    unwritten: bool,
    /// Exact secret values that must not appear in the message or an event: the run's set, read at every redaction, so a secret the
    /// credential store adds after a refresh is replaced like the invocation's own.
    secrets: SecretSet,
    /// The bounded record of the tool calls and messages, redacted at write time.
    recorder: Recorder,
    /// `session/prompt`s begun (the attempts of the run so far).
    prompts_sent: u32,
    /// Issue 1163: the module whose vote started the stage in progress, for the stage's first `session/prompt` only
    /// ([`Self::set_prompt_origin`]).
    prompt_origin: Option<&'static str>,
    /// The engine session of the run (1; 2 after a fresh session).
    session: u32,
    /// When the collector was made, which is when the run started its engine: the age of the run on a notice.
    started: Instant,
    /// The modules of the seam (`crate::direct::hooks`); empty for a run with none.
    hooks: Hooks,
    /// Notified when a tool call ended ([`Self::with_tree_wake`]).
    tree_wake: Option<Arc<tokio::sync::Notify>>,
    /// The engine's profile name, for the words of a notice that name it.
    engine: String,
    /// The least time each call of a run of identical calls must have blocked for the engine's guard on it to count as a wait
    /// that was sent again ([`Self::with_wait_bound`]); `None` forgives nothing.
    wait_threshold: Option<Duration>,
    /// When the calls that are still open started, each with the number of the run of identical calls it belongs to (the newest few).
    open_calls: VecDeque<(String, u64, Instant)>,
    /// The number of the run of identical calls in progress: it moves when a call differs from the one before it and at every prompt.
    tail_no: u64,
    /// The id of the newest call of the run of identical calls in progress.
    tail_newest: Option<String>,
    /// How long the newest call of that run blocked, once it ended. It joins [`Self::tail_shortest`] when a later identical call starts.
    tail_newest_blocked: Option<Duration>,
    /// The shortest time a finished call of that run blocked, its newest call left out.
    tail_shortest: Option<Duration>,
    /// Guard stops on a wait that did not spend the automatic resume, in this session of the run.
    wait_stops_forgiven: u32,
    /// This engine session was already told that a command was cut at another number than the run's limit.
    limit_miss_told: bool,
    /// The watch of the session's storage ([`Self::with_storage_watch`]); `None` for a run that has none.
    storage: Option<crate::direct::storage_watch::StorageWatch>,
    /// Issue 1183: the progress line that waits because its end could start a hidden text; `None` while none waits.
    held: Option<HeldLine>,
    /// Issue 1233: the run's deadline, set by the driver at the start of its stage loop ([`Self::set_deadline`]); `None` before.
    deadline: Option<Instant>,
    /// Issue 1289: the run's log, for the lines of what the collector says ([`Self::with_log`]); `None` writes none.
    log: Option<Arc<dyn LogSink>>,
    /// Issue 1301: the file that keeps the run's request (`task.md` of the context directory, [`Self::with_kept_task`]); `None` for a run
    /// that has none, whose prompts never carry the note after a compaction.
    kept_task: Option<std::path::PathBuf>,
    /// Issue 1441: the kept test command file the note after a compaction names ([`Self::with_kept_test_command`]); `None` for a run that
    /// has none or whose stage switched the line off.
    kept_test_command: Option<std::path::PathBuf>,
    /// Issue 1511: what the next prompt carries after its text on the wire ([`Self::note_next_prompt`]).
    next_note: Option<String>,
    /// Issue 1301: an answer of this session reported a compaction and no prompt that carried the note has been answered since.
    compacted: bool,
    /// Issue 1531: the engine says that the turn failed ([`crate::engine::faults::turn_failed`]); what it wrote since is the error's text.
    turn_error: Option<String>,
    /// The tokens the answers of failed turns reported, in the whole run.
    failed_usage: Option<Usage>,
}

/// Issue 1183: a progress line held back ([`PROGRESS_SHOWN_START_CHARS`], [`PROGRESS_HOLD_LIMIT`]). `slot` holds the line without the
/// ending it waits for; whoever takes it out (the timer task at the limit, or the collector) records it, under the slot's lock, so the
/// line goes out once and before any later line.
struct HeldLine {
    since: Instant,
    slot: Arc<std::sync::Mutex<Option<String>>>,
    timer: Option<tokio::task::JoinHandle<()>>,
}

impl std::fmt::Debug for HeldLine {
    /// The time only; the held text is never printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeldLine")
            .field("since", &self.since)
            .finish()
    }
}

/// The payload of the progress line of the message: its tail cut where a line or a word starts. Every
/// message progress line goes out through here: the one written at once, the whole line after a hold, and a held line released.
fn message_line(text: &str) -> Value {
    json!({
        "turn": DIRECT_TURN,
        "kind": "message",
        "text": tail_from_word(text, MESSAGE_PROGRESS_CHARS),
    })
}

/// Records what `slot` still holds, under its lock.
fn release_slot(rec: &EventRecorder, slot: &std::sync::Mutex<Option<String>>) {
    let mut slot = slot.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(text) = slot.take() {
        rec.record(EventType::TurnProgress, message_line(&text));
    }
}

impl DirectCollector {
    pub fn new(rec: Arc<EventRecorder>) -> Self {
        Self {
            rec,
            current: String::new(),
            previous: String::new(),
            tool_calls: 0,
            facts: AttemptFacts::default(),
            wrote: false,
            last_call: None,
            resolved: VecDeque::new(),
            usage: None,
            last_progress: None,
            unwritten: false,
            secrets: SecretSet::default(),
            recorder: Recorder::default(),
            prompts_sent: 0,
            prompt_origin: None,
            session: 1,
            started: Instant::now(),
            hooks: Hooks::none(),
            tree_wake: None,
            engine: String::new(),
            wait_threshold: None,
            open_calls: VecDeque::new(),
            tail_no: 0,
            tail_newest: None,
            tail_newest_blocked: None,
            tail_shortest: None,
            wait_stops_forgiven: 0,
            limit_miss_told: false,
            storage: None,
            held: None,
            deadline: None,
            log: None,
            kept_task: None,
            kept_test_command: None,
            next_note: None,
            compacted: false,
            turn_error: None,
            failed_usage: None,
        }
    }

    /// Issue 1301: the file that keeps the run's request. After an answer that reports a compaction, the next prompt of the session
    /// carries [`crate::direct::kept_request::after_compaction_note`] on the wire ([`Self::compaction_note`]).
    pub fn with_kept_task(mut self, task: Option<std::path::PathBuf>) -> Self {
        self.kept_task = task;
        self
    }

    /// Issue 1441: the kept test command file. After an answer that reports a compaction, the note of the next prompt ends with
    /// [`crate::direct::kept_test_command::after_compaction_sentence`]. The run gives `Some` only when the file was kept and the stage's
    /// line is on.
    pub fn with_kept_test_command(mut self, path: Option<std::path::PathBuf>) -> Self {
        self.kept_test_command = path;
        self
    }

    /// Issue 1301: the kept file, when the collector has none yet (the driver gives it the file of the stage loop's context directory).
    pub fn keep_task_if_unset(&mut self, task: std::path::PathBuf) {
        if self.kept_task.is_none() {
            self.kept_task = Some(task);
        }
    }

    /// Issue 1511: `note` (the memory guard's sentences) goes to the engine behind the next prompt, on the wire only: the modules see the prompt
    /// as asked, so the message module knows the one that carries a user's message. One prompt carries it, whatever becomes of that prompt.
    pub fn note_next_prompt(&mut self, note: Option<String>) {
        // A note that no prompt took yet goes out with the next one, before `note`.
        self.next_note = match (self.next_note.take(), note) {
            (Some(waits), Some(note)) => Some(format!("{waits} {note}")),
            (waits, note) => waits.or(note),
        };
    }

    /// The note of [`Self::note_next_prompt`], taken for the prompt that goes out now.
    pub fn take_next_note(&mut self) -> Option<String> {
        self.next_note.take()
    }

    /// Issue 1301: an answer reported a compaction of the conversation.
    pub fn note_compaction(&mut self) {
        self.compacted = true;
    }

    /// Issue 1301: what the next prompt carries after its text on the wire: the note that names the kept file, while an answer of this
    /// session reported a compaction that no answered prompt has carried the note for. It stays until such a prompt is answered
    /// ([`Self::prompt_answered`]), so a prompt that fails and is sent again carries it too. Issue 1441: with a kept test command file the
    /// note ends with the sentence that names it.
    pub fn compaction_note(&self) -> Option<String> {
        if !self.compacted {
            return None;
        }
        let parts: Vec<String> = [
            self.kept_task
                .as_deref()
                .map(crate::direct::kept_request::after_compaction_note),
            self.kept_test_command
                .as_deref()
                .map(crate::direct::kept_test_command::after_compaction_sentence),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    /// Issue 1301: a prompt was answered; one that carried the note has done its work.
    pub fn prompt_answered(&mut self, carried_note: bool) {
        if carried_note {
            self.compacted = false;
        }
    }

    /// Issue 1289: the run's log. The notices about a compaction of the conversation ([`crate::direct::compaction::say`]) write their
    /// line there.
    pub fn with_log(mut self, log: Arc<dyn LogSink>) -> Self {
        self.log = Some(log);
        self
    }

    /// One line in the run's log ([`Self::with_log`]); nothing without one.
    pub fn log_line(&self, line: &str) {
        if let Some(log) = &self.log {
            log.line(line);
        }
    }

    /// Issue 1289: how the sentences of a notice name the engine of the run (`engine::direct::engine_label` of [`Self::with_engine`]).
    pub fn engine_label(&self) -> &'static str {
        crate::engine::direct::engine_label(&self.engine)
    }

    /// Issue 1233: the run's deadline, for the modules asked before a resume of the retry ladder ([`Self::time_left`]).
    pub fn set_deadline(&mut self, deadline: Instant) {
        self.deadline = Some(deadline);
    }

    /// Issue 1233: what is left of the run's deadline ([`Self::set_deadline`]); `or` when the driver set none (a ladder called alone).
    pub fn time_left(&self, or: Duration) -> Duration {
        self.deadline
            .map_or(or, |d| d.saturating_duration_since(Instant::now()))
    }

    /// The watch of the session's storage. A final tool result that names no space left on device wakes it, and the watch makes
    /// a test write of its own; the collector only sets that flag and never waits for the storage. The words of a result bring no
    /// notice by themselves.
    pub fn with_storage_watch(mut self, watch: crate::direct::storage_watch::StorageWatch) -> Self {
        self.storage = Some(watch);
        self
    }

    /// Hands a tool result that named no space left on to the watch of the storage, once.
    /// Issue 967: the watch is told whether the call failed.
    fn storage_named(&mut self) {
        let failed = self.recorder.space_named_failed();
        if self.recorder.take_space_named()
            && let Some(watch) = &self.storage
        {
            watch.wake_after_tool_result(failed);
        }
    }

    /// The bound of one wait on a background job that the launch carries, in seconds (`engine::direct::guard_wait_bound`). A session
    /// that waits for a long job sends the same bounded wait again while the job runs, and the first engine's guard ends a prompt at the
    /// fifth identical call. Such a stop is no loop: when every finished call of the identical run but its newest blocked for at least the
    /// threshold, the stop does not spend the run's automatic resume ([`Self::forgive_wait_stop`]). The threshold is the larger of
    /// [`MIN_WAIT_BLOCK`] and the smaller of half of this bound and [`MAX_WAIT_THRESHOLD`]. `None` forgives nothing.
    pub fn with_wait_bound(mut self, seconds: Option<u32>) -> Self {
        self.wait_threshold = seconds.map(|s| {
            Duration::from_millis(u64::from(s) * 500)
                .min(MAX_WAIT_THRESHOLD)
                .max(MIN_WAIT_BLOCK)
        });
        self
    }

    /// Whether the attempt ended in the engine's guard on a wait that was sent again: [`LOOP_GUARD_CALLS`] or more identical calls at
    /// its end, of which every one that finished, the newest call left out, blocked for at least the threshold of
    /// [`Self::with_wait_bound`]. The newest call is the one the guard refused: the first engine answers it at once as a completed call
    /// whose command was aborted (live proof of release 5.22), or leaves it open, so it says nothing about a wait. It looks at how long
    /// the calls blocked, never at their text.
    pub fn guard_stop_on_wait(&self) -> bool {
        self.facts.identical_tail >= LOOP_GUARD_CALLS
            && matches!((self.wait_threshold, self.tail_shortest), (Some(least), Some(shortest)) if shortest >= least)
    }

    /// Says once per stop whether the engine's stop is forgiven as a wait that was sent again ([`Self::guard_stop_on_wait`]): at most
    /// [`MAX_WAIT_STOPS_FORGIVEN`] times in this session of the run, so a model that only waits still ends. The count is not stored: a
    /// run that goes on in a later session starts it again.
    pub fn forgive_wait_stop(&mut self) -> bool {
        if self.guard_stop_on_wait() && self.wait_stops_forgiven < MAX_WAIT_STOPS_FORGIVEN {
            self.wait_stops_forgiven += 1;
            true
        } else {
            false
        }
    }

    /// The engine of the run (the profile name): the recorder reads the engine's tool titles and checks its tools by that engine's table.
    pub fn with_engine(mut self, engine: &str) -> Self {
        self.recorder.set_engine(engine);
        self.engine = engine.to_string();
        self
    }

    /// The run's command time limit in milliseconds, for an engine whose cut names the limit that applied: a shell call that named no
    /// limit and was cut at another number is told to the run once per engine session. `None` (the first engine, the fake engine) says nothing.
    pub fn with_command_limit(mut self, limit_ms: Option<u64>) -> Self {
        self.recorder.set_command_limit(limit_ms);
        self
    }

    /// The modules that watch this run. The collector raises their ladder events from the functions that already record them.
    pub fn with_hooks(mut self, hooks: Hooks) -> Self {
        self.hooks = hooks;
        self
    }

    /// `wake` is notified when a tool call ended (completed or failed), which is when the work tree may have changed: the copy task
    /// of the run then looks at the tree without waiting for its timer.
    pub fn with_tree_wake(mut self, wake: Arc<tokio::sync::Notify>) -> Self {
        self.tree_wake = Some(wake);
        self
    }

    /// The modules of the run (cheap to clone; an empty set when none is registered).
    pub fn hooks(&self) -> &Hooks {
        &self.hooks
    }

    /// Issue 1163: the module whose `Prompt` vote starts the next stage (`None`: the driver's own prompt, an answer, the review round).
    /// The stage's first `session/prompt` carries it as [`crate::direct::hooks::PromptSent::origin`]; a resume or a nudge of the same
    /// stage does not.
    pub fn set_prompt_origin(&mut self, origin: Option<&'static str>) {
        self.prompt_origin = origin;
    }

    /// The origin of the prompt about to be written, taken once ([`Self::set_prompt_origin`]).
    pub fn take_prompt_origin(&mut self) -> Option<&'static str> {
        self.prompt_origin.take()
    }

    /// `session/prompt`s begun so far: the number of the prompt in flight, counted across sessions.
    pub fn prompts_begun(&self) -> u32 {
        self.prompts_sent
    }

    /// Secret values (the session credentials, the nonce, the package token) that are replaced by `<redacted>` in the final
    /// message and in every event text: a set of the collector's own holding these values and no other.
    pub fn with_secrets(self, secrets: Vec<String>) -> Self {
        self.with_secret_set(SecretSet::new(secrets))
    }

    /// The run's shared secret set: what it holds at the moment of each redaction is replaced, so a secret key, session token or nonce
    /// that a credential refresh mints during the run (`CredStore::watch_secrets` adds it) is redacted like the invocation's own.
    pub fn with_secret_set(mut self, secrets: SecretSet) -> Self {
        self.recorder.set_secret_set(secrets.clone());
        self.secrets = secrets;
        self
    }

    fn clean(&self, text: &str) -> String {
        self.secrets.redact(&clean_message(text))
    }

    /// Issue 1182: a field the engine sent, as it goes into an event: a string through [`Self::clean`], any other value with every
    /// string in it through the run's set ([`SecretSet::redact_json`]), and a field the engine left out as `null`. Every field the
    /// collector copies from the engine into an event (a tool call's `toolCallId`, `title`, `kind` and `status`, a call update's
    /// `toolCallId` and `status`, a permission request's `toolCallId` and `title`) passes here.
    fn engine_field(&self, field: Option<&Value>) -> Value {
        match field {
            Some(Value::String(s)) => Value::String(self.clean(s)),
            Some(other) => self.secrets.redact_json(other),
            None => Value::Null,
        }
    }

    /// The engine's final message: the text after its last tool call, else the last words before it; control characters removed.
    pub fn final_message(&self) -> String {
        if self.current.trim().is_empty() {
            self.clean(&self.previous)
        } else {
            self.clean(&self.current)
        }
    }

    /// Issue 1489: whether the final message is text the engine wrote after its last tool call: the cleaned message being written is not
    /// blank. A suffix of blanks or control characters is not closing text, and the words before the last tool call never count.
    pub fn final_is_closing(&self) -> bool {
        !self.clean(&self.current).trim().is_empty()
    }

    /// A provider failure ended a try and another follows after `backoff_s` seconds (`turn.progress`, kind `provider-retry`): the
    /// TUI shows it as a line, the run's event log keeps it.
    pub fn record_provider_retry(
        &self,
        attempt: u32,
        of: u32,
        class: &str,
        backoff_s: u64,
        detail: &str,
    ) {
        self.rec.record(
            EventType::TurnProgress,
            json!({
                "turn": DIRECT_TURN,
                "kind": "provider-retry",
                "attempt": attempt,
                "of": of,
                "class": class,
                "backoffS": backoff_s,
                "detail": self.clean(detail),
            }),
        );
        if !self.hooks.is_empty() {
            self.hooks.event(&Event::Ladder(LadderEvent::ProviderRetry {
                attempt,
                of,
                class,
                backoff_s,
                detail: &self.clean(detail),
            }));
        }
    }

    /// The engine was switched to another route or model (`turn.progress`, kind `provider-switch`): the TUI shows it as a line, the
    /// run's event log keeps it.
    pub fn record_provider_switch(&self, switch: &DirectSwitch) {
        self.rec.note_switch(&switch.to);
        self.rec.record(
            EventType::TurnProgress,
            json!({
                "turn": DIRECT_TURN,
                "kind": "provider-switch",
                "n": switch.n,
                "from": switch.from,
                "to": switch.to,
                "switchKind": switch.kind,
                "class": switch.class,
                "detail": switch.detail.as_deref().map(|d| self.clean(d)),
            }),
        );
        if !self.hooks.is_empty() {
            self.hooks
                .event(&Event::Ladder(LadderEvent::Switch(switch)));
        }
    }

    /// Every model route has been down for `waited_s` seconds and the run goes on waiting and probing until its deadline: raised once per
    /// stretch, after [`crate::direct::failover::OUTAGE_NOTICE_AFTER_S`]. The collector does not read the work tree, so the notice
    /// carries no file counts.
    pub fn record_outage_notice(&self, waited_s: u64) -> String {
        let minutes = waited_s / 60;
        let id = self
            .rec
            .record_urgent_minted(EventType::TurnProgress, |id| {
                bounded_value(self.outage_notice(id, minutes))
            });
        if !self.hooks.is_empty() {
            self.hooks
                .event(&Event::Ladder(LadderEvent::OutageNotice { waited_s }));
        }
        id
    }

    /// The payload of the outage notice whose event id is `id`.
    fn outage_notice(&self, id: &str, minutes: u64) -> NeedsInputPayload {
        NeedsInputPayload {
            turn: DIRECT_TURN,
            kind: PROGRESS_NEEDS_INPUT.into(),
            text: format!(
                "Every model route has been down for {minutes} minutes. The run keeps trying until its time limit (c c stops it)."
            ),
            request_id: id.to_string(),
            n: 0,
            reason: NeedsInputReason::ProviderOutage.as_str().into(),
            title: "Every model route is down".into(),
            stop_outcome: None,
            evidence: NeedsInputEvidence {
                attempts: self.prompts_sent,
                tool_calls: self.tool_calls,
                files_changed: 0,
                identical_calls: None,
                failed_turns: None,
                last_error: None,
                run_s: self.started.elapsed().as_secs(),
                sessions: self.session,
            },
            last_message: None,
            files: Vec::new(),
            files_total: 0,
            blocking: false,
            options: Vec::new(),
            models: Vec::new(),
            question: None,
            recommended: None,
            can_continue: false,
            wait_s: 0,
            expires_at: None,
            reports_taken: None,
        }
    }

    /// A prompt succeeded again after the outage notice `request_id`: closes it `input-closed how=recovered`. The
    /// notice takes no answer, so nothing else closes it but this or the end of the run.
    pub fn record_outage_recovered(&self, request_id: &str, waited_s: u64) {
        self.rec.record(
            EventType::TurnProgress,
            crate::direct::waiting::closed_event(request_id, "recovered", waited_s),
        );
        if !self.hooks.is_empty() {
            self.hooks
                .event(&Event::Ladder(LadderEvent::OutageRecovered { waited_s }));
        }
    }

    /// A fact the run says while it goes on (`turn.progress`, kind `notify`), in the worker's own sentence: the event of
    /// [`Self::record_notify`] without its ladder event, as the notice about a late copy is sent. No module hears of it, so none can
    /// turn it into a prompt.
    pub fn record_note(&self, reason: &str, detail: &str) {
        self.rec.record(
            EventType::TurnProgress,
            json!({
                "turn": DIRECT_TURN,
                "kind": "notify",
                "reason": reason,
                "outageMinutes": null,
                "detail": self.clean(detail),
            }),
        );
    }

    /// Something the user or the harness must know about while the run goes on or ends (`turn.progress`, kind `notify`): `reason` is
    /// `outage` (every route has been down for `outage_minutes`; the run keeps waiting) or `history_unusable` (the provider refuses the
    /// replayed conversation). The hook of the recovery ladder's "needs your input".
    pub fn record_notify(&self, reason: &str, outage_minutes: Option<u64>, detail: &str) {
        self.rec.record(
            EventType::TurnProgress,
            json!({
                "turn": DIRECT_TURN,
                "kind": "notify",
                "reason": reason,
                "outageMinutes": outage_minutes,
                "detail": self.clean(detail),
            }),
        );
        if !self.hooks.is_empty() {
            self.hooks.event(&Event::Ladder(LadderEvent::Notify {
                reason,
                detail: &self.clean(detail),
            }));
        }
    }

    /// Every route has failed and agentd waits `wait_s` seconds before it probes them (`turn.progress`, kind `provider-wait`).
    pub fn record_provider_wait(&self, pass: u32, wait_s: u64, detail: &str) {
        self.rec.record(
            EventType::TurnProgress,
            json!({
                "turn": DIRECT_TURN,
                "kind": "provider-wait",
                "pass": pass,
                "waitS": wait_s,
                "detail": self.clean(detail),
            }),
        );
        if !self.hooks.is_empty() {
            self.hooks.event(&Event::Ladder(LadderEvent::Wait {
                pass,
                wait_s,
                detail: &self.clean(detail),
            }));
        }
    }

    /// The run has waited with every route down for the signed ladder's alarm time (`turn.progress`, kind `provider-outage`); sent once
    /// per stretch.
    pub fn record_provider_outage(&self, waited_s: u64) {
        self.rec.record(
            EventType::TurnProgress,
            json!({
                "turn": DIRECT_TURN,
                "kind": "provider-outage",
                "waitedS": waited_s,
                "outageMinutes": waited_s / 60,
            }),
        );
        if !self.hooks.is_empty() {
            self.hooks
                .event(&Event::Ladder(LadderEvent::Outage { waited_s }));
        }
    }

    /// A new prompt starts (a resume, a nudge): the final message belongs to the last prompt, so what the earlier prompts said is
    /// dropped, and the facts of the attempt start over.
    pub fn begin_prompt(&mut self) {
        // A prompt that ended without its answer (a watchdog, a cancel) did not write its last words yet, and a line still held goes
        // out without the ending it waited for.
        self.message_ended();
        self.recorder.begin_prompt();
        self.rec.note_prompt();
        self.prompts_sent = self.prompts_sent.saturating_add(1);
        self.current.clear();
        self.previous.clear();
        self.facts = AttemptFacts::default();
        self.wrote = false;
        self.turn_error = None;
        self.last_call = None;
        self.resolved.clear();
        self.restart_tail();
    }

    /// A new run of identical calls starts: nothing is known about how long its calls blocked.
    fn restart_tail(&mut self) {
        self.tail_no += 1;
        self.tail_newest = None;
        self.tail_newest_blocked = None;
        self.tail_shortest = None;
    }

    /// A call of the run of identical calls in progress, not its newest, blocked for `blocked`.
    fn earlier_call_blocked(&mut self, blocked: Duration) {
        self.tail_shortest = Some(self.tail_shortest.map_or(blocked, |d| d.min(blocked)));
    }

    /// What the attempt in progress (or the one just ended) did: tool calls started, completed, and the failed and identical tails.
    /// The engine's own stops are told apart by these (`crate::direct::engine_stop`); nothing here decides.
    pub fn attempt_facts(&self) -> AttemptFacts {
        self.facts
    }

    /// Issue 1512: whether the model wrote text or thoughts that are not blank in the attempt in progress (or the one just ended). What that
    /// means is decided in one place, [`crate::direct::retry::model_answered`].
    pub fn model_wrote(&self) -> bool {
        self.wrote
    }

    /// Issue 1531: the engine's answer to a prompt, or the error of a turn that failed although the engine answered it like a finished one. The
    /// tokens of such an answer are kept ([`Self::with_failed_usage`]). An error answer without words gets those the engine wrote before it.
    pub(crate) fn judged(&mut self, reply: Result<Value, AcpError>) -> Result<Value, AcpError> {
        let Some(text) = &self.turn_error else {
            return reply;
        };
        match &reply {
            Ok(p) => {
                let used = read_usage(p);
                self.failed_usage = prompt_usage(self.failed_usage, used, self.failed_usage);
                if let Some(u) = used {
                    self.rec.note_answered(u);
                    self.rec.note_failed_turn(u);
                }
            }
            Err(AcpError::Rpc { code: -32603, .. }) if !text.trim().is_empty() => {}
            Err(_) => return reply,
        }
        Err(crate::engine::faults::turn_error(text))
    }

    /// `usage`, what the answered prompts used, with the tokens of the failed turns.
    pub(crate) fn with_failed_usage(&self, usage: Option<Usage>) -> Option<Usage> {
        prompt_usage(usage, self.failed_usage, usage)
    }

    /// The text of `update`, an update of kind `word`, when the model wrote it. A message of a failed turn is the error's text (issue 1531): it
    /// is kept for [`Self::judged`] and is no message of the engine.
    fn model_text<'a>(&mut self, word: &str, update: &'a Value) -> Option<&'a str> {
        if let Some(failed) = crate::engine::faults::turn_failed(update) {
            self.turn_error = failed.then(String::new);
        }
        let text = update.pointer("/content/text").and_then(Value::as_str)?;
        match &mut self.turn_error {
            Some(error) if word == "agent_message_chunk" => {
                error.push_str(text);
                None
            }
            _ => Some(text),
        }
    }

    /// A tool call ended: count it once, whatever the engine repeats.
    fn resolve(&mut self, id: &str, status: &str) {
        if status != "completed" && status != "failed" {
            return;
        }
        if self.resolved.iter().any(|r| r == id) {
            return;
        }
        if self.resolved.len() >= RESOLVED_REMEMBERED {
            self.resolved.pop_front();
        }
        self.resolved.push_back(id.to_string());
        // How long the call blocked, kept for the run of identical calls it belongs to. The newest call of the run is kept apart:
        // when the engine's guard ends the prompt, that call is the one it refused.
        if let Some(at) = self.open_calls.iter().position(|(open, _, _)| open == id)
            && let Some((_, tail, started)) = self.open_calls.remove(at)
            && tail == self.tail_no
        {
            let blocked = started.elapsed();
            if self.tail_newest.as_deref() == Some(id) {
                self.tail_newest_blocked = Some(blocked);
            } else {
                self.earlier_call_blocked(blocked);
            }
        }
        // The tool call may have changed the work tree; the copy task looks.
        if let Some(wake) = &self.tree_wake {
            wake.notify_one();
        }
        if status == "completed" {
            self.facts.completed += 1;
            self.facts.failed_tail = 0;
        } else {
            self.facts.failed_tail = self.facts.failed_tail.saturating_add(1);
        }
    }

    /// A tool call started: count it, and extend or restart the run of identical calls (kind and title as sent, before any secret is
    /// hidden: two commands that print the same secret are two commands).
    fn start_call(&mut self, update: &Value) {
        self.facts.tool_calls += 1;
        let key = (
            update
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            update
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        );
        if self.last_call.as_ref() == Some(&key) {
            self.facts.identical_tail = self.facts.identical_tail.saturating_add(1);
            // The call before this one is no longer the newest of the run: its time is judged with the others'.
            if let Some(blocked) = self.tail_newest_blocked.take() {
                self.earlier_call_blocked(blocked);
            }
        } else {
            self.facts.identical_tail = 1;
            self.last_call = Some(key);
            self.restart_tail();
        }
        let id = update.get("toolCallId").and_then(Value::as_str);
        self.tail_newest = id.map(str::to_string);
        if let Some(id) = id {
            if self.open_calls.len() >= RESOLVED_REMEMBERED {
                self.open_calls.pop_front();
            }
            self.open_calls
                .push_back((id.to_string(), self.tail_no, Instant::now()));
        }
    }

    /// The engine stopped the run itself and one more try follows (`turn.progress`, kind `engine-stop`): what the attempt looked like,
    /// the model that stays, and how long agentd waits.
    pub fn record_engine_stop(
        &self,
        hint: &str,
        attempt: u32,
        of: u32,
        backoff_s: u64,
        detail: &str,
    ) {
        self.rec.record(
            EventType::TurnProgress,
            json!({
                "turn": DIRECT_TURN,
                "kind": "engine-stop",
                "hint": hint,
                "attempt": attempt,
                "of": of,
                "backoffS": backoff_s,
                "detail": self.clean(detail),
            }),
        );
        if !self.hooks.is_empty() {
            self.hooks.event(&Event::Ladder(LadderEvent::EngineStop {
                hint,
                attempt,
                of,
                backoff_s,
                detail: &self.clean(detail),
            }));
        }
    }

    /// The engine's guard ended a prompt on a wait that was sent again and the stop is not counted:
    /// the prompt is resumed after `backoff_s`.
    pub fn record_wait_stop(&self, backoff_s: u64, detail: &str) {
        self.rec.record(
            EventType::TurnProgress,
            json!({
                "turn": DIRECT_TURN,
                "kind": "engine-stop",
                "hint": WAIT_STOP_HINT,
                "backoffS": backoff_s,
                "detail": self.clean(detail),
            }),
        );
        if !self.hooks.is_empty() {
            self.hooks.event(&Event::Ladder(LadderEvent::EngineStop {
                hint: WAIT_STOP_HINT,
                attempt: 0,
                of: 0,
                backoff_s,
                detail: &self.clean(detail),
            }));
        }
    }

    /// The retry loop drops the answer of the try it just made and sends another: the modules are told, so that one which matches
    /// engine runs to answered prompts takes that prompt's window back. Nothing is recorded in the run's events.
    pub fn record_answer_dropped(&self) {
        if !self.hooks.is_empty() {
            self.hooks.event(&Event::Ladder(LadderEvent::AnswerDropped));
        }
    }

    /// The last 30 tool calls as title and status, oldest first. The status is the recorder's reading of the result, so a command that
    /// exited non-zero or hit the 30 s shell cut is `failed` or `timed_out`, not `completed`.
    pub fn tool_notes(&self) -> Vec<ToolNote> {
        self.recorder.tool_notes()
    }

    /// The last 3 messages of the engine, oldest first, redacted; the message being written counts as the newest.
    pub fn last_messages(&self) -> Vec<String> {
        let mut messages = self.recorder.last_messages();
        let current = self.recorder.message_text(&self.current);
        if !current.is_empty() && messages.last() != Some(&current) {
            messages.push(current);
        }
        let skip = messages.len().saturating_sub(MESSAGES_KEPT);
        messages.split_off(skip)
    }

    /// The tail of the last failed test-like call, when its output was kept.
    pub fn failed_test_tail(&self) -> Option<String> {
        self.recorder.failed_test_tail()
    }

    /// Issue 277: the end of the engine's error output `raw` as the stop digest keeps it, redacted ([`Recorder::stderr_text`]).
    pub fn stderr_text(&self, raw: &str) -> Option<String> {
        self.recorder.stderr_text(raw)
    }

    /// The error text of the newest failed call, on one line, at most 200 characters.
    pub fn last_error(&self) -> Option<String> {
        self.recorder.last_error()
    }

    /// The anomaly lines the harness computed about the tool inputs still in the ring.
    pub fn anomalies(&self) -> Vec<Anomaly> {
        self.recorder.anomalies()
    }

    /// The run-wide counters the recorder adds to [`Self::attempt_facts`].
    pub fn recorder_counters(&self) -> RecorderCounters {
        self.recorder.counters()
    }

    /// The digest of stop number `n` (at most `STOP_DIGEST_MAX_BYTES`, 256 KiB); the driver writes it to S3 at every stop. `ctx.final_message` defaults to the
    /// message being written.
    pub fn stop_digest(&self, n: u32, ctx: StopContext) -> StopDigest {
        self.stop_digest_with(n, ctx, &StopExtras::default())
    }

    /// [`Self::stop_digest`] with the provider error and the engine's error log of the stop, fitted inside the limit with the
    /// rest.
    pub fn stop_digest_with(
        &self,
        n: u32,
        mut ctx: StopContext,
        extras: &StopExtras,
    ) -> StopDigest {
        if ctx.final_message.is_none() {
            ctx.final_message = Some(self.final_message());
        }
        self.recorder
            .stop_digest_fitted(n, &self.facts, &ctx, extras, STOP_DIGEST_MAX_BYTES)
    }

    /// A question for the user (`turn.progress`, kind `needs-input`) whose event id IS the request id, flushed at once.
    pub fn record_needs_input(&self, id: &str, payload: Value) {
        self.rec
            .record_urgent_with_id(EventType::TurnProgress, id, payload);
    }

    /// [`record_needs_input`](Self::record_needs_input) for a question whose id is made at the append: the id goes to `build`, which
    /// makes the payload, and no event of this run can sort between the id and the question. Returns the id (the request id).
    pub fn record_needs_input_minted(&self, build: impl FnOnce(&str) -> Value) -> String {
        self.rec
            .record_urgent_minted(EventType::TurnProgress, build)
    }

    /// The engine session the run is in (1 for the first, 2 after a fresh session); the outage notice and the card count it.
    pub fn set_session(&mut self, session: u32) {
        self.session = session.max(1);
        // Issue 1301: a new session starts from a prompt that names the kept request itself.
        self.compacted = false;
        // A new engine session is told again when its limit is not applied.
        self.limit_miss_told = false;
    }

    pub fn tool_calls(&self) -> u64 {
        self.tool_calls
    }

    /// The latest usage the engine streamed; `None` when it reported none.
    pub fn usage(&self) -> Option<Usage> {
        self.usage
    }

    /// Issue 1335: the driver's tally of the answered prompts changed; the heartbeats' figure of the open turn takes it.
    pub(crate) fn note_tally(&self, tally: Option<Usage>) {
        self.rec.note_tally(self.with_failed_usage(tally));
    }

    /// The engine is on `model` from now on ([`EventRecorder::note_model`]).
    pub(crate) fn note_model(&self, model: &str) {
        self.rec.note_model(model);
    }

    /// The engine is asked to switch its model ([`EventRecorder::note_switch_asked`]).
    pub(crate) fn note_switch_asked(&self) {
        self.rec.note_switch_asked();
    }

    /// A prompt was answered with `usage` ([`EventRecorder::note_answered`]).
    pub(crate) fn note_answered(&self, usage: Usage) {
        self.rec.note_answered(usage);
    }

    /// The engine answered a prompt with an error: the run of that prompt is over ([`EventRecorder::note_run_over`]).
    pub(crate) fn note_failed(&self, error: &AcpError) {
        if matches!(error, AcpError::Rpc { .. }) {
            self.rec.note_run_over();
        }
    }

    /// Issue 1335: engine session `session` is about to begin (`fresh::start`, before [`set_session`](Self::set_session) gives it its
    /// number): the heartbeats' figure seals what it holds as the base of the new session's figures. A new session runs on `model`.
    pub(crate) fn note_session_start(&self, session: u32, model: &str) {
        self.rec.note_session_start(session);
        self.rec.note_model(model);
    }

    /// Issue 1335: the restarted engine loaded the saved session, which keeps the collector's number: the heartbeats' figure keeps the
    /// base the start sealed and adds the loaded session's figures to it.
    pub(crate) fn note_session_loaded(&self) {
        self.rec.note_session_loaded(self.session);
    }

    fn progress_if_due(&mut self) {
        // Issue 1183: a line waits for this piece. A hold the timer already ended at the limit lets the piece go on to the spacing below.
        if self.held.is_some() && self.progress_held() {
            return;
        }
        let due = self
            .last_progress
            .is_none_or(|t| t.elapsed() >= MESSAGE_PROGRESS_EVERY);
        if due {
            self.write_progress();
        } else {
            self.unwritten = true;
        }
    }

    /// The message ends: its prompt was answered, a tool call starts or the next prompt begins. Text that came after the
    /// last progress line goes out once more, so the last line of the message reaches its last words and not only its first chunk. A message whose
    /// text was all written, and one with no text, write nothing. A line held for the start of a hidden text (issue 1183) goes out
    /// without the ending it waited for; it already carries the newest text, and a line this write would hold goes out the same way.
    pub fn message_ended(&mut self) {
        if self.held.is_some() {
            self.release_held();
        } else if self.unwritten && !self.current.trim().is_empty() {
            self.write_progress();
            self.release_held();
        }
        self.unwritten = false;
    }

    /// Writes the latest message as a progress line, or holds it when its end could start a hidden text (issue 1183).
    fn write_progress(&mut self) {
        self.last_progress = Some(Instant::now());
        self.unwritten = false;
        let text = self.clean(&self.current);
        match self.open_start(&text) {
            Some(cut) => self.hold(text[..cut].to_string()),
            None => self
                .rec
                .record(EventType::TurnProgress, message_line(&text)),
        }
    }

    /// Issue 1183: where `text` (redacted) must be cut so that its end shows at most [`PROGRESS_SHOWN_START_CHARS`] of the start of a
    /// text the run hides; `None` when nothing needs to wait.
    fn open_start(&self, text: &str) -> Option<usize> {
        self.secrets
            .open_start(text)
            .filter(|&(_, shown)| shown > PROGRESS_SHOWN_START_CHARS)
            .map(|(at, _)| at)
    }

    /// Issue 1183: the line waits from now on, showing `shown` when the limit ends; a timer task records it then unless the collector
    /// did before. Without a runtime (a plain test) no timer runs, and the next chunk, the message's end or the collector's end release it.
    fn hold(&mut self, shown: String) {
        let since = Instant::now();
        let slot = Arc::new(std::sync::Mutex::new(Some(shown)));
        let timer = tokio::runtime::Handle::try_current().ok().map(|rt| {
            let (rec, slot) = (self.rec.clone(), slot.clone());
            rt.spawn(async move {
                tokio::time::sleep_until(since + PROGRESS_HOLD_LIMIT).await;
                release_slot(&rec, &slot);
            })
        });
        self.held = Some(HeldLine { since, slot, timer });
    }

    /// Issue 1183: a chunk arrived while a line waits. The whole line goes out at once when its end no longer starts a hidden text (it
    /// was no value, or the value is now whole and hidden); at the limit the line goes out without the ending; else it waits on with
    /// the newer text. Returns `false` when the timer had already released the line at the limit: the hold is over, that release is
    /// the newest progress line, and the chunk takes the 5 s spacing from it like any other (so the message's end still writes it).
    fn progress_held(&mut self) -> bool {
        let Some((since, slot)) = self.held.as_ref().map(|h| (h.since, h.slot.clone())) else {
            return false;
        };
        let text = self.clean(&self.current);
        let open = self.open_start(&text);
        let mut shown = slot.lock().unwrap_or_else(|p| p.into_inner());
        if shown.is_none() {
            drop(shown);
            self.last_progress = Some(since + PROGRESS_HOLD_LIMIT);
            self.held = None;
            return false;
        }
        match open {
            None => {
                drop(shown);
                if let Some(held) = self.held.take() {
                    self.end_hold(held, Some(&text));
                }
            }
            Some(cut) => {
                *shown = Some(text[..cut].to_string());
                drop(shown);
                if since.elapsed() >= PROGRESS_HOLD_LIMIT {
                    self.release_held();
                }
            }
        }
        true
    }

    /// Issue 1183: a held line goes out now without the ending it waited for (the message's end, the limit).
    fn release_held(&mut self) {
        if let Some(held) = self.held.take() {
            self.end_hold(held, None);
        }
    }

    /// Ends `held`: its timer stops, and `whole` (the line to show in place of the held one) or else what the slot holds is recorded,
    /// under the slot's lock.
    fn end_hold(&mut self, held: HeldLine, whole: Option<&str>) {
        if let Some(timer) = &held.timer {
            timer.abort();
        }
        let mut slot = held.slot.lock().unwrap_or_else(|p| p.into_inner());
        let shown = slot.take();
        match (whole, shown) {
            (Some(text), _) => self.rec.record(EventType::TurnProgress, message_line(text)),
            (None, Some(text)) => self
                .rec
                .record(EventType::TurnProgress, message_line(&text)),
            (None, None) => {}
        }
        self.last_progress = Some(Instant::now());
    }
}

impl Drop for DirectCollector {
    /// Issue 1183: a line still held goes out without the ending it waited for.
    fn drop(&mut self) {
        if let Some(held) = self.held.take() {
            if let Some(timer) = &held.timer {
                timer.abort();
            }
            release_slot(&self.rec, &held.slot);
        }
    }
}

/// The last `n` characters of `text`, cut where a line or a word starts: a cut inside a word moves on to the first line
/// start in the first [`TAIL_START_WINDOW`]th of the tail, else to the first word start there. A tail with neither keeps the plain cut.
fn tail_from_word(text: &str, n: usize) -> &str {
    let tail = tail_chars(text, n);
    let cut = text.len() - tail.len();
    if cut == 0 || text[..cut].ends_with(char::is_whitespace) {
        return tail;
    }
    let window = tail
        .char_indices()
        .nth(n / TAIL_START_WINDOW)
        .map_or(tail.len(), |(i, _)| i);
    let head = &tail[..window];
    let start = match head.find('\n') {
        // A line keeps its indentation.
        Some(i) if i + 1 < tail.len() => return &tail[i + 1..],
        _ => match head.find(char::is_whitespace) {
            Some(i) => i,
            None => return tail,
        },
    };
    let word = tail[start..].trim_start();
    if word.is_empty() { tail } else { word }
}

/// The payload cut to the inline event limit (`NEEDS_INPUT_PAYLOAD_BUDGET`) as a JSON value.
fn bounded_value(payload: NeedsInputPayload) -> Value {
    payload.bounded(NEEDS_INPUT_PAYLOAD_BUDGET).to_value()
}

/// The JSON-RPC result that allows a permission request: the first `allow_once` or `allow_always` option, else cancelled.
pub fn allow_once(params: &Value) -> Value {
    let pick = ["allow_once", "allow_always"].iter().find_map(|kind| {
        params
            .get("options")
            .and_then(Value::as_array)?
            .iter()
            .find(|o| o.get("kind").and_then(Value::as_str) == Some(kind))
            .and_then(|o| o.get("optionId").cloned())
    });
    match pick {
        Some(id) => json!({ "outcome": { "outcome": "selected", "optionId": id } }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

impl AcpHandler for DirectCollector {
    fn on_notification(&mut self, method: &str, params: &Value) {
        if method != "session/update" {
            return;
        }
        let update = params.get("update").unwrap_or(&Value::Null);
        let word = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let text = self.model_text(word, update);
        if matches!(word, "agent_message_chunk" | "agent_thought_chunk") {
            self.wrote |= text.is_some_and(|t| !t.trim().is_empty());
        }
        match word {
            "agent_message_chunk" => {
                if let Some(t) = text {
                    self.current.push_str(t);
                    self.progress_if_due();
                }
            }
            "tool_call" => {
                // The message before the call ends here: what the 5 s spacing held back goes out before the call's summary, and a line
                // held for a value's start goes out without that ending (issue 1183).
                self.message_ended();
                self.tool_calls += 1;
                self.start_call(update);
                if !self.current.trim().is_empty() {
                    self.recorder.on_message(&self.current);
                }
                self.recorder.on_tool_call(update);
                self.storage_named();
                if let (Some(id), Some(status)) = (
                    update.get("toolCallId").and_then(Value::as_str),
                    update.get("status").and_then(Value::as_str),
                ) {
                    let (id, status) = (id.to_string(), status.to_string());
                    self.resolve(&id, &status);
                }
                if self.current.trim().is_empty() {
                    self.current.clear();
                } else {
                    self.previous = std::mem::take(&mut self.current);
                }
                let title = update
                    .get("title")
                    .and_then(Value::as_str)
                    .map(|t| self.clean(t));
                self.rec.record(
                    EventType::ToolSummary,
                    json!({
                        "toolCallId": self.engine_field(update.get("toolCallId")),
                        "title": title,
                        "kind": self.engine_field(update.get("kind")),
                        "status": self.engine_field(update.get("status")),
                    }),
                );
            }
            "tool_call_update" => {
                self.recorder.on_tool_call_update(update);
                self.storage_named();
                if let Some(miss) = self.recorder.take_limit_miss()
                    && !self.limit_miss_told
                {
                    self.limit_miss_told = true;
                    self.record_notify(
                        crate::engine::direct::LIMIT_REASON,
                        None,
                        &crate::engine::direct_words::limit_not_applied(
                            &self.engine,
                            miss.cut_ms / 1000,
                            miss.limit_ms / 1000,
                        ),
                    );
                }
                if let (Some(id), Some(status)) = (
                    update.get("toolCallId").and_then(Value::as_str),
                    update.get("status").and_then(Value::as_str),
                ) {
                    let (id, status) = (id.to_string(), status.to_string());
                    self.resolve(&id, &status);
                }
                self.rec.record(
                    EventType::TurnProgress,
                    json!({
                        "toolCallId": self.engine_field(update.get("toolCallId")),
                        "status": self.engine_field(update.get("status")),
                    }),
                );
            }
            _ => {}
        }
        if let Some(u) = read_usage(update) {
            self.usage = Some(u);
            // Issue 1335: the heartbeats' figure of the open turn.
            self.rec.note_streamed(u);
        }
        // Issue 1335: the engine's session figure goes to the heartbeats' figure and the sums by model only, under the number of the session the collector is in
        // (the client dropped every update of another session id already); never to `usage`, so the turn's usage stays the answers'.
        if let Some(u) = read_session_usage(update) {
            self.rec.note_session_usage(self.session, u);
        }
    }

    fn on_request(&mut self, method: &str, params: &Value) -> Result<Value, (i64, String)> {
        if method != "session/request_permission" {
            return Err((-32601, format!("method {method} is not offered by agentd")));
        }
        // The VM is the boundary: with `--auto-approve true` none is expected, and one that arrives is allowed.
        self.rec.record(
            EventType::PermissionRequested,
            json!({
                "toolCallId": self.clean(params.pointer("/toolCall/toolCallId").and_then(Value::as_str).unwrap_or_default()),
                "allowed": true,
                "auto": true,
                "title": params
                    .pointer("/toolCall/title")
                    .and_then(Value::as_str)
                    .map(|t| self.clean(t)),
            }),
        );
        Ok(allow_once(params))
    }
}
