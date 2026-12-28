//! Module `messages`: the user's messages to a running engine.
//!
//! agentd holds the queue and sends exactly ONE `session/prompt` at a time. The pinned engine has an internal queue of its own and it is
//! not used: a second prompt while one is open is queued silently, answered at once with `end_turn` and usage 0, and a `session/cancel`
//! after that does nothing. So a message waits here until the prompt in flight has ended, and then goes out as the next prompt (issue
//! 1233: also when that prompt is the retry ladder's resume, which then carries it), one message per turn, in the order the control
//! plane gave (`now` first).
//!
//! What the module does, by hook (the table is in `AGENTS.md`):
//!
//! - `on_controls` / [`MessagesHook::offer`]: the hand-out names messages (never their text). They enter the [`Queue`]; a repeated
//!   hand-out is processed once. A `Cancel` in the batch wins: none of its messages is taken.
//! - `on_turn_end`: the next message is **claimed** with the control plane (one conditional step, fenced by the worker generation and
//!   the session) and only then returned as `TurnVote::Prompt(text)`. A claim that loses (withdrawn, held, cancelled) costs nothing.
//!   The module is registered last, so a pending message beats another module's continuation, and a `Stop` of an earlier module is
//!   final before anything is claimed. A message pending when the engine ends its turn becomes the next prompt instead of the run being
//!   declared done.
//! - `on_seal`: the one atomic "anything pending? if not, the run is done". Pending messages come back as the next prompt; none means
//!   admission is closed and nothing more is accepted (the control plane answers 409 run-sealed).
//! - `on_event`: `SessionStarted` is the epoch (a model change is not a new session); `PromptSent` with the claimed text is the
//!   acknowledgement (`delivered (turn k)`); `PromptReplied` feeds the tripwire and the allowance; `EngineStopped` reaps tool processes.
//!   A delivered message also joins the record of the run: the first prompt of a session that follows, in this
//!   machine or in a new one, carries what the user said, labelled as delivered in an earlier session.
//! - `/now`: [`MessagesHook::offer`] of a `now` message while a prompt is open claims it, then `DriverCtl::interrupt()` (one
//!   `session/cancel`; the prompt's own answer is awaited by the client, 0.19 to 0.48 s measured), then at the stage's end the module
//!   reaps the engine's tool processes (a cancel leaves orphans) and votes the message as the new prompt. If the engine does not answer
//!   within the 10 s grace (or processes of the engine survive the kill), the message is demoted to `next` and keeps its claim; the user
//!   is told "could not interrupt; delivered after this turn" (`turn.progress`, kind `notify`), the engine and every process of its
//!   family are killed, the driver's own ladder starts a fresh session, and the message goes out first there, once, with no
//!   confirmation. The interrupt counter and the rule that an interrupt stop opens no question are unchanged. Issue 1493: a `now`
//!   message that still waits when a prompt opens (it came between two prompts, or before the run's first) interrupts that prompt: the
//!   job [`Event::PromptSent`] posts looks under the gate of the interrupt flow once the prompt is written. A `now` message that came
//!   between two prompts, in a retry wait or while a session is set up thus interrupts the next prompt. Only a `now` message that finds
//!   no prompt to interrupt at all goes out at the next turn end, and the user reads the same notice, once: the engine works
//!   through the goal plugin's follow-up rounds, or no further prompt opens before that turn end.
//! - The user's cancel stays final and separate from the interrupt: a vote that comes back after it is dropped by the driver; this
//!   module claims nothing once it is up and closes the run for the cancel.
//! - `on_shutdown` / `on_finalize`: every ending. A claimed message that never went out ends failed (not sent), admission closes
//!   with a terminal seal (pending and held messages end rejected), and the engine's leftover processes are reaped before the end
//!   commit and the bundle. Issue 1507: a session that hands the run over asks no seal; what waits goes to the next session, a
//!   claimed message that never went out included. The first prompt of that session carries what waits ([`DirectHook::on_first_prompt`]).
//! - Tripwire: a reply of `end_turn` with usage 0, no update since the prompt and an answer within moments is the engine's queue, never
//!   a done report. The engine is replaced (processes reaped, a fresh session follows) and no `/now` relies on its cancel. When
//!   the reap cannot vouch that the engine's processes are gone the run stops instead of sending a prompt beside them. One answer of
//!   that shape is expected and trips nothing: the answer to a message this module voted while another module said the engine
//!   works by itself (`TurnEnd.engine_working`: the goal plugin's follow-up rounds). The engine takes that message behind the round it
//!   is working on, and the engine is kept. The module remembers such a message until the engine has read it, which it judges by
//!   identity (issue 1410 and its reviews): the prompt carries the message's mark after its text (`[harness message <id>]`, a text block
//!   of its own, on the wire only), the observer copies the ids of the marks in a run's input to that run's start and end lines
//!   (`engine/plugins/harness-rounds/index.js`), and the message is read exactly when an end line names it with the status `completed`
//!   and a model call. No count of start or end lines decides anything. When no module says the engine works any more and no such
//!   end line names the message, the engine cannot be shown to have read it: it goes out once more, as an ordinary prompt to the idle
//!   engine, and is the same delivery for the control plane and for the record of the run. Where the log says nothing it errs toward
//!   sending again: a message read twice costs a turn, and a message never read is lost. When the run ends with such a message still
//!   remembered (another module's stop, such as the goal loop's brake, can end it before a turn end or the seal sends the message
//!   again, or the time is spent), each is named to the user, once: "may not have been read" when a run that carried it began and did
//!   not complete, or when nothing could name it, and "not read" otherwise.
//! - Continuation: after the first done-looking stop 300 s of the run's time must remain for another message turn; a message that finds
//!   less ends rejected (`run-sealed`) and the run is sealed. While another session can follow, that time is not asked for
//!   (issue 1507). No count of turns and no limit on extra work apply by default. A stage may still set `AGENTD_MESSAGES_MAX_TURNS` and `AGENTD_MESSAGES_MAX_EXEC_S`: a message beyond them ends rejected (`continuation-limit`) and the
//!   run is sealed. The time is a boundary check: no new turn starts once it is spent, and the turn in flight is not cut short.
//!
//! What the module owes the control plane stays owned until it is settled: a claim is
//! checked against the session and the clock when the message is about to go out (not when the turn ended), a claim that comes back after
//! the session changed is given back, an interrupt is bound to the prompt it was aimed at, an outcome that could not be posted is kept
//! and tried again at the seal and at the close, and the seal waits for the acknowledgement of a send (the wire refuses a normal seal
//! while a message is dispatching).
//!
//! Settings come from `AGENTD_MESSAGES_*` ([`Settings::from_env`]); `AGENTD_MESSAGES=off` turns the module off. Nothing here says a
//! run is verified: the harness records how the engine stopped.

pub mod earlier;
pub mod http;
pub mod machine;
pub mod reap;
pub mod store;
pub mod types;

pub use machine::{Budget, Offered, Queue, Verdict};
pub use reap::{Reaper, TAG_ENV};
pub use store::{ConfirmRefused, MemoryStore, MessageStore, Op, WithdrawRefused};
/// Issue 1233: the reason of the user notice for a message the run's end rejected before it went out (`turn.progress`, kind `notify`). Issue 1515:
/// also for one that this session gave up and that waits for the next one.
pub const MESSAGE_NOT_DELIVERED: &str = "message-not-delivered";

pub use types::{
    ClaimOutcome, Delivered, FailReason, Held, History, HistoryError, MAX_TEXT_BYTES, Message,
    Mode, Notice, Refusal, RejectReason, SealMode, SealOutcome, State, StoreError,
};

use crate::BoxFuture;
use crate::acp::{AcpError, Dir, Watched};
use crate::direct::goal::rounds::{RoundsReader, RunNamed};
use crate::direct::hooks::{
    DirectHook, DriverCtl, EngineStop, Event, Finalize, FirstPromptAsk, HookEnv, ResumeAsk,
    SessionEnd, Shutdown, StartupCtx, SummaryCtx, TurnEnd, TurnVote, Wire, first_prompt_with,
    resume_with,
};
use crate::direct::retry::RESUME_PROMPT_INTERRUPTED;
use crate::events::EventRecorder;
use crate::logging::LogSink;
use harness_protocol::api::internal::PendingControl;
use harness_protocol::direct::DIRECT_TURN;
use harness_protocol::envelope::EventType;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;
use tokio::sync::{Notify, mpsc, oneshot, watch};
// The clock of tokio, so that a test with a paused clock measures the bounds of a decision and not the speed of its host (issue 1519).
use tokio::time::Instant;

// ---- settings -----------------------------------------------------------------------------------------------------------------------

/// The numbers of the module.
#[derive(Clone, Debug)]
pub struct Settings {
    /// `AGENTD_MESSAGES=off` turns the module off for a run.
    pub enabled: bool,
    /// Message-driven turns after the first done-looking stop. `None`: no count; `AGENTD_MESSAGES_MAX_TURNS` sets one.
    pub max_turns: Option<u32>,
    /// Extra agent execution after the first done-looking stop. `None`: no limit; `AGENTD_MESSAGES_MAX_EXEC_S` sets one.
    pub max_exec: Option<Duration>,
    /// Run time that must remain for another turn. The driver's deadline already holds the 900 s reserve for delivery.
    pub min_left: Duration,
    /// Interrupts (`/now`) in one session of a run.
    pub interrupts: u32,
    /// How long the module waits for the engine's tool processes to end after a cancel.
    pub quiesce: Duration,
    /// Hand-outs kept; the rest stay eligible on the server and come again.
    pub queue_cap: usize,
    /// One call to the store.
    pub store_timeout: Duration,
    /// Attempts per call; only a retryable failure is repeated.
    pub retries: u32,
    pub retry_pause: Duration,
    /// A reply this soon after its prompt, with no update, no usage and `end_turn`, is the engine's queue (the tripwire).
    pub trip_window: Duration,
    /// One decision of the module (a turn end or the seal) stops looking for another message after this long, and waits for the branches of
    /// its messages two thirds of it from its start (issue 1510), so the calls to the store that follow have the rest; the driver cuts a module
    /// off at 120 s ([`crate::direct::hooks::Limits`]).
    pub decision_cap: Duration,
    /// Where a later session takes the user's earlier messages from, and the bound of the question. The default asks the
    /// service; `AGENTD_MESSAGES_EARLIER=record` reads only the record in the run's storage, quoted as data.
    pub earlier: earlier::Ask,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_turns: None,
            max_exec: None,
            min_left: Duration::from_secs(300),
            interrupts: 5,
            quiesce: Duration::from_secs(10),
            queue_cap: harness_protocol::messages::MAX_OUTSTANDING_MESSAGES as usize,
            store_timeout: Duration::from_secs(8),
            retries: 3,
            retry_pause: Duration::from_millis(200),
            trip_window: Duration::from_secs(2),
            decision_cap: Duration::from_secs(90),
            earlier: earlier::Ask::default(),
        }
    }
}

impl Settings {
    /// Short pauses and bounds, for tests that run a whole agent in a few seconds.
    pub fn for_tests() -> Self {
        Self {
            quiesce: Duration::from_secs(5),
            store_timeout: Duration::from_secs(5),
            retry_pause: Duration::from_millis(2),
            earlier: earlier::Ask {
                pause: Duration::from_millis(2),
                ..earlier::Ask::default()
            },
            ..Self::default()
        }
    }

    /// The settings of a run from `AGENTD_MESSAGES*` variables; a value that does not parse is ignored.
    pub fn from_env(get: &dyn Fn(&str) -> Option<String>) -> Self {
        let mut s = Self::default();
        let num = |k: &str| get(k).and_then(|v| v.trim().parse::<u64>().ok());
        if get("AGENTD_MESSAGES").is_some_and(|v| matches!(v.trim(), "off" | "0" | "false")) {
            s.enabled = false;
        }
        if let Some(n) = num("AGENTD_MESSAGES_MAX_TURNS") {
            s.max_turns = u32::try_from(n).ok().or(s.max_turns);
        }
        if let Some(n) = num("AGENTD_MESSAGES_MAX_EXEC_S") {
            s.max_exec = Some(Duration::from_secs(n));
        }
        if let Some(n) = num("AGENTD_MESSAGES_MIN_LEFT_S") {
            s.min_left = Duration::from_secs(n);
        }
        if let Some(n) = num("AGENTD_MESSAGES_INTERRUPTS") {
            s.interrupts = u32::try_from(n).unwrap_or(s.interrupts);
        }
        if let Some(n) = num("AGENTD_MESSAGES_QUIESCE_S") {
            s.quiesce = Duration::from_secs(n);
        }
        if let Some(n) = num("AGENTD_MESSAGES_QUEUE") {
            s.queue_cap = usize::try_from(n).unwrap_or(s.queue_cap).max(1);
        }
        // `record` asks nobody and reads the record in the run's storage only; any other value is the default (the service).
        if get("AGENTD_MESSAGES_EARLIER").is_some_and(|v| v.trim() == "record") {
            s.earlier.source = earlier::Source::Record;
        }
        s
    }
}

// ---- what the module is wired to -------------------------------------------------------------------------------------------------

/// The parts of the run the module uses: the driver's interrupt, the user's cancel, the log, and the reaper of the engine's family.
/// `on_startup` makes it from the run's [`HookEnv`]; a test makes its own.
pub struct Wiring {
    pub ctl: DriverCtl,
    pub cancel: watch::Receiver<bool>,
    pub log: Arc<dyn LogSink>,
    pub reaper: Option<Reaper>,
    /// The run's event recorder: the notice that an interrupt could not cancel the turn is written to it (`turn.progress`, kind `notify`).
    pub events: Option<Arc<EventRecorder>>,
    /// The record of the messages that were delivered to an engine of this run: each delivery joins it, and the first
    /// prompt of a session that follows carries it.
    pub said: Option<Arc<earlier::Log>>,
    /// The observer's log of the engine's own runs: one start line when a run begins and one end line when it ends, also the runs
    /// of a loop the engine drives by itself (the goal plugin's follow-up rounds); both lines name the run and the user's messages its
    /// input carried (issue 1410). `None` when the engine has no such log: no prompt then carries a mark. The engine's user writes the
    /// file, so it vouches for nothing: here it only decides whether a message the engine took behind a round is sent again.
    pub rounds: Option<PathBuf>,
    /// Issue 1507: another session of the run can follow this one ([`HookEnv::session_can_follow`]).
    pub session_can_follow: bool,
}

impl std::fmt::Debug for Wiring {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wiring")
            .field("reaper", &self.reaper)
            .finish_non_exhaustive()
    }
}

impl Wiring {
    pub fn new(ctl: DriverCtl, cancel: watch::Receiver<bool>, log: Arc<dyn LogSink>) -> Self {
        Self {
            ctl,
            cancel,
            log,
            reaper: None,
            events: None,
            said: None,
            rounds: None,
            session_can_follow: false,
        }
    }

    /// Whether another session of the run can follow this one ([`Wiring::session_can_follow`]).
    pub fn with_session_can_follow(mut self, can_follow: bool) -> Self {
        self.session_can_follow = can_follow;
        self
    }

    pub fn with_reaper(mut self, r: Reaper) -> Self {
        self.reaper = Some(r);
        self
    }

    pub fn with_events(mut self, rec: Arc<EventRecorder>) -> Self {
        self.events = Some(rec);
        self
    }

    pub fn with_said(mut self, said: Arc<earlier::Log>) -> Self {
        self.said = Some(said);
        self
    }

    /// The file the engine's observer writes a start line to when a run begins and an end line to when it ends ([`Wiring::rounds`]).
    pub fn with_rounds(mut self, rounds: PathBuf) -> Self {
        self.rounds = Some(rounds);
        self
    }
}

/// What a test can count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub claims: u32,
    pub delivered: u32,
    pub interrupts: u32,
    pub released: u32,
    pub rejected: u32,
    pub tripwires: u32,
}

// ---- state ------------------------------------------------------------------------------------------------------------------------

/// The message whose prompt went out and has not been answered.
struct Sent {
    id: String,
    text: String,
    session: String,
    at: Instant,
    /// The vote was made while another module said the engine works by itself: the engine takes the
    /// prompt behind the round it is working on and answers the request at once.
    working: bool,
    /// Issue 1410, the identity read: the mark that names the message in the input of the run the engine runs it in
    /// ([`mark_of`]), when the engine has an observer's log (`Wiring::rounds`); it goes out after the prompt's text only while `working`
    /// holds ([`DirectHook::prompt_mark`]). The observer writes the id on the lines of that run. `None` when no
    /// mark went out: nothing can name the message then.
    taken: Option<String>,
}

/// How many pieces of the observer's log one look at the engine's runs reads ([`Inner::rounds_seen`]): 8 pieces of 256 KiB.
const RUNS_READS: usize = 8;

/// Issue 1410: the log line for a message the engine took behind a round and read, by the identity rule: a run of the engine that
/// carried this message by its id ended completed; no count of rounds decides it.
const READ_LINE: &str = "a run of the engine that carried this message by its id ended completed; no count of rounds decides it, and nothing is sent again";

/// The notice of a message whose round had begun and had not finished as a completed round when the run ended (the close): the engine
/// may have read part of it. "Round" is the engine's run; "the run" is the run of the harness.
const MAYBE_AT_END: &str = "may not have been read; the run ended before the engine finished the round that carried this message";

/// Issue 1507: the notice at a session that hands the run over, for every message its engine took and is not known to have read.
const MAYBE_AT_HAND_OVER: &str = "may not have been read; the session ended before the engine was done with this message, and a session that follows is told it";

/// The same notice when the message cannot go out again before the run ends ([`Inner::unread`]): too little of the run's time is left.
const MAYBE_TIME: &str =
    "may not have been read; time ran out before the round that carried this message completed";

/// The same notice when the run's allowance of message turns is spent ([`Inner::unread`]; a stage that sets one).
const MAYBE_ALLOWANCE: &str = "may not have been read; the run's allowance of message turns was spent before the round that carried this message completed";

/// What stopped a message whose round began and did not complete from going out again: the words of its notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stopped {
    /// The run ended (the close).
    RunEnded,
    /// Issue 1507: the session ended and handed the run over (the close).
    SessionEnded,
    /// Too little of the run's time is left for another message turn.
    Time,
    /// The run's allowance of message turns is spent.
    Allowance,
}

impl Stopped {
    /// What the budget's verdict says stopped the message: `None` for [`Verdict::Allowed`], which stops nothing (the caller sends the
    /// message again then), so no verdict maps to a word it does not mean.
    fn of(v: Verdict) -> Option<Self> {
        match v {
            Verdict::Allowed => None,
            Verdict::ContinuationLimit => Some(Self::Allowance),
            Verdict::TooLate => Some(Self::Time),
        }
    }

    fn words(self) -> &'static str {
        match self {
            Self::RunEnded => MAYBE_AT_END,
            Self::SessionEnded => MAYBE_AT_HAND_OVER,
            Self::Time => MAYBE_TIME,
            Self::Allowance => MAYBE_ALLOWANCE,
        }
    }
}

/// Issue 1493: the longest the run's first prompt waits for the model switch of a message ([`Inner::wait_for_switch`]). The events interval
/// the wait is made from has no maximum, and the driver gives a module 120 s for its answer; past that the module is out of the run.
const MAX_SWITCH_WAIT: Duration = Duration::from_secs(10);

/// The most message ids [`Named`] keeps of each kind. Past it an id is not recorded, which can only send a message again.
const MAX_NAMED: usize = 4096;

/// Issue 1410, the identity read: the mark that names the message `id` in the input of a run (`[harness message <id>]`), which the
/// observer copies to the lines of that run (`engine/plugins/harness-rounds/index.js`). `None` for an id the observer would not read (not
/// letters and digits, or longer than 64): no mark goes out, and the message cannot be named.
fn mark_of(id: &str) -> Option<String> {
    (!id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| format!("[harness message {id}]"))
}

/// Issue 1410 and its reviews, the identity read: what the observer's log names of the user's messages. The observer writes the ids of
/// the marks in a run's input on that run's start line and end line ([`crate::direct::goal::rounds::RunNamed`]). A message is read
/// exactly when an end line names it with the status `completed` and at least one model call; a run the engine cancelled (`aborted`), one
/// that `failed` and one that made no model call read nothing. `completed` is the only status that reads: a run that failed after its
/// model acted on part of the message sends it again, because a turn spent twice costs less than a message lost. Start lines decide
/// nothing: a run that carried the message began, and it may still be under way. Line numbers and counts of lines play no part, so a
/// queued run that never runs, an end line the observer did not write and a later engine process cannot make a message read or unread.
/// Where the log says nothing it errs toward sending again: a message read twice costs a turn, and a message never read is lost.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Named {
    /// The messages a line of a run that carried them named: the run began.
    begun: HashSet<String>,
    /// The messages the end line of a completed run with a model call named.
    read: HashSet<String>,
}

impl Named {
    /// Reads one line that names messages.
    fn note(&mut self, line: &RunNamed) {
        let done = line.end && line.status == "completed" && line.iterations >= 1;
        for id in &line.ids {
            if self.begun.len() < MAX_NAMED || self.begun.contains(id) {
                self.begun.insert(id.clone());
            }
            if done && (self.read.len() < MAX_NAMED || self.read.contains(id)) {
                self.read.insert(id.clone());
            }
        }
    }

    fn read(&self, id: &str) -> bool {
        self.read.contains(id)
    }

    /// A run that carried the message began and none of its runs ended completed.
    fn in_run(&self, id: &str) -> bool {
        self.begun.contains(id) && !self.read.contains(id)
    }
}

/// A message that went out while the engine worked by itself and that the engine took behind the round it was working on.
struct Behind {
    id: String,
    text: String,
    session: String,
    /// Issue 1410, the identity read: the mark its prompt carried ([`Sent::taken`]), so a line of the observer's log can name it; `None`
    /// when no mark went out, and then nothing can say that the engine read the message.
    taken: Option<String>,
    /// The message was voted again and its prompt has not been seen yet.
    again: bool,
    /// Review of issue 1325: the observer's log showed that the engine had not read the message ([`Inner::unread`] found it unread while
    /// the log could be read). The close names such a message "not read" although the log may say nothing at the close.
    known_unread: bool,
}

/// Issue 1410, the identity read: whether the engine read the message `b` by what the observer's log names (`now`, [`Named`]): its
/// prompt carried a mark and an end line named it as the input of a run that completed with a model call. A vote again that was not
/// sent (`Behind::again`) changes nothing: the second send carries no mark, so a line that names the message is of its first send's run.
fn read_by(now: Option<&Named>, b: &Behind) -> bool {
    b.taken.is_some() && now.is_some_and(|n| n.read(&b.id))
}

/// Whether a run of the engine that carried the message `b` began and none of its runs ended completed, by what the observer's log
/// names (`now`, [`Named::in_run`]): the engine may have read part of it. As in [`read_by`], a vote again that was not sent changes
/// nothing.
fn in_run(now: Option<&Named>, b: &Behind) -> bool {
    b.taken.is_some() && now.is_some_and(|n| n.in_run(&b.id))
}

/// How the close names a message the engine did not read ([`Inner::name_unread_at_end`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unread {
    /// The log showed it unread: "not read", and its record is marked not read.
    NotRead,
    /// A run that carried it began and did not complete: "may not have been read".
    InRun,
    /// Nothing could name it: "may not have been read".
    Unknown,
}

/// An outcome the control plane has not been told yet. It stays owned by the module until a call succeeds or the server refuses it for
/// good; the seal and the close try again.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Owed {
    Submitted(String, u32),
    Failed(String, FailReason),
    Release(String),
    Reject(String, RejectReason),
    /// Review of issue 1325: the mark of a delivered message the engine never reached (`MessageStore::not_read`).
    NotRead(String),
    /// Issue 1354: a message taken as a check result with no prompt (`MessageStore::check_taken`).
    CheckTaken(String),
}

/// Issue 1325: the owed outcomes with each not-read moved after the last owed acknowledgement (`Submitted`) of the same message, the rest
/// in the order they arose.
fn not_read_after_submitted(owed: Vec<Owed>) -> Vec<Owed> {
    let mut out: Vec<Owed> = Vec::with_capacity(owed.len());
    let mut moved: Vec<Owed> = Vec::new();
    for (at, o) in owed.iter().enumerate() {
        let later_ack = matches!(o, Owed::NotRead(id)
            if owed[at + 1..].iter().any(|l| matches!(l, Owed::Submitted(s, _) if s == id)));
        if later_ack {
            moved.push(o.clone());
            continue;
        }
        out.push(o.clone());
        if let Owed::Submitted(id, _) = o
            && !owed[at + 1..]
                .iter()
                .any(|l| matches!(l, Owed::Submitted(s, _) if s == id))
        {
            moved.retain(|m| {
                if m.id() == id {
                    out.push(m.clone());
                    false
                } else {
                    true
                }
            });
        }
    }
    out.extend(moved);
    out
}

impl Owed {
    fn id(&self) -> &str {
        match self {
            Self::Submitted(id, _)
            | Self::Failed(id, _)
            | Self::Release(id)
            | Self::Reject(id, _)
            | Self::NotRead(id)
            | Self::CheckTaken(id) => id,
        }
    }
}

struct Run {
    epoch: Option<String>,
    epoch_no: u32,
    /// The epoch the store has been told.
    reported: Option<String>,
    queue: Queue,
    /// Claimed and not yet handed to a vote (the interrupt's message waits here for the stage to end).
    ready: VecDeque<Message>,
    /// Returned in a `Prompt` vote; its `PromptSent` has not been seen.
    voted: Option<Message>,
    /// Issue 1507: the other messages the prompt of `voted` carries (the first prompt of a later session), delivered with it.
    riders: Vec<Message>,
    /// Issue 1507: the driver said that its engine session is over ([`Event::SessionEnded`]): no prompt goes out any more.
    driver_ended: bool,
    /// Issue 1507: the close is a hand-over, so a not-read says that the session ended and not the run.
    hands_over: bool,
    /// Issue 1233: the whole prompt `voted` goes out in when it is not its text alone: the resume of the retry ladder that carries it
    /// ([`crate::direct::hooks::resume_with`]). The acknowledgement compares the prompt that went out with this.
    voted_prompt: Option<String>,
    /// Issue 1525: by message id, the text it goes out with when that is not its own alone. A message whose prompt was not sent goes out with it
    /// again: its branch is not fetched, and its check result is not judged and told, a second time.
    made: HashMap<String, String>,
    /// What the poll said about the engine when `voted` was voted (`TurnEnd.engine_working`).
    voted_working: bool,
    sent: Option<Sent>,
    prompt_at: Option<Instant>,
    /// The number of the latest prompt written (`PromptSent.no`): an interrupt is aimed at the prompt that was open when it was asked.
    prompt_no: u32,
    interrupts: u32,
    interrupting: Option<String>,
    quarantined: bool,
    cancel_unsafe: bool,
    tripped: bool,
    budget: Budget,
    sealed: bool,
    terminal: bool,
    user_cancel: bool,
    /// The close has started: no interrupt starts, and a claim that comes back is left for the close to settle.
    closing: bool,
    /// Issue 1360: the next seal is the one the review round follows ([`DirectHook::on_seal_before_round`]); the seal reads it once. Issue
    /// 1354: also the seal while the driver holds for a check result ([`DirectHook::on_seal_before_hold`]): admission stays open.
    before_round: bool,
    /// Issue 1354: the seal that reads `before_round` is one of the check hold: with nothing to send it marks no review round as due.
    before_hold: bool,
    /// Issue 1360: the seal before the review round left admission open and the round is due: the next prompt is the round's when it
    /// is one of the harness's own (`PromptSent::origin` is `None`), and no round when a module voted it (a goal continue). Cleared
    /// at the next prompt and at the next turn end, so a round that does not follow (a cancel, the time guard) leaves nothing set.
    round_due: bool,
    /// Issue 1360: the review round's prompt is open, until the next turn end. A `now` message does not cut the round: it waits for
    /// that turn end and goes out after it.
    in_round: bool,
    owed: Vec<Owed>,
    /// Issue 1325: the messages whose acknowledgement (`Job::Submitted`) is queued or in flight. A not-read of such a message waits for
    /// it: the control plane takes `not-read` only for a delivered message.
    acking: HashSet<String>,
    /// A claim call ended without an answer: the control plane may hold a message this module does not know. The seal and the close ask
    /// what the module holds (a claim without an id) before they go on.
    claim_unsure: bool,
    /// Issue 1507: the question before a later session's first prompt is under way. The driver can cut it off (the session's limit) with
    /// claims no field here names, so [`Inner::reconcile`] then asks what the control plane holds, as for [`Run::claim_unsure`].
    first_open: bool,
    /// The review of issue 1493: the question before the run's first prompt ([`DirectHook::on_first_prompt`]) ended without an answer, so
    /// the control plane may hold a message it claimed. The job of the first prompt that opens ([`Inner::prompt_opened`]) asks again
    /// ([`Inner::reconcile`]) before it looks for a `now` message, so such a message goes by an interrupt of that prompt or at its end. A
    /// question that failed all its tries sets it again, for the job of the next prompt.
    first_unsure: bool,
    /// Messages that were voted as a prompt (or taken over), so a repeated claim of one is never sent a second time.
    handled: HashSet<String>,
    /// Protocol 1.90.0 (issue 1393): the messages whose branch the repo-gateway stages and whose object is not at its key yet, oldest first.
    /// Their claim is given back; the module looks at the key again at each decision and claims the head when the object is there, so a
    /// message is never sent without its branch while the stage is on the way. A message behind them waits for them (the order is kept).
    staging: VecDeque<Notice>,
    /// The pause of the next look at the key of the head of `staging`: it starts at `retry_pause` and doubles up to `store_timeout`.
    stage_pause: Duration,
    /// When the head of `staging` is looked at next, and the message `stage_pause` is counted for.
    stage_look_at: Instant,
    stage_for: Option<String>,
    /// The message `staging_step` last took from the head of `staging` back to the queue: when `dispatch` keeps it back again it goes back
    /// to the FRONT of `staging`, so the messages that wait for their branches keep the order they were sent in.
    stage_head: Option<String>,
    /// The run's deadline as the last decision saw it, for the hold at the seal ([`DirectHook::holds_seal`]).
    deadline: Option<Instant>,
    /// Issue 1510: when the decision in progress stops waiting for a message's branch ([`Inner::decide`]).
    branches_by: Option<Instant>,
    /// Issue 1515: the bundles of pending stages that are downloaded beside the run, by message id: a download outlives the decision that began
    /// it, and its result stays here until the message went out.
    fetching: HashMap<String, Fetching>,
    /// Issue 1515: the messages whose bundle took longer than a decision waits, oldest first. Their claims are given back, and unlike those in
    /// `staging` they hold no other message up ([`Inner::late_step`]).
    late: VecDeque<Notice>,
    /// Issue 1515: how many claims in a row failed at the looks at a message that waits for its branch.
    claims_failed: HashMap<String, u32>,
    /// Issue 1519: how many of [`Run::claims_failed`] were claims of another message, which was asked for at the look at this one. They end with
    /// the next claim the store answers.
    claims_failed_elsewhere: HashMap<String, u32>,
    /// Issue 1515: the messages this session gave up because their claims kept failing ([`Inner::claim_failed`]). It claims none of them again; they
    /// stay pending for the next session, and the seal of a run that ends rejects and names them.
    given_up: Vec<Notice>,
    /// Issue 1281: the messages a `switchModel` control names. Such a message never rides the resume of the
    /// retry ladder ([`DirectHook::on_resume`]), whose prompt runs on the ladder's model: it goes out as a prompt of its own, before which
    /// the driver switches the session.
    switching: HashSet<String>,
    /// Interrupt messages whose cancel the engine did not acknowledge: demoted to `next`, the claim kept across the restart of the engine,
    /// and sent first in the new session.
    demoted: HashSet<String>,
    /// Messages whose user was told "could not interrupt; delivered after this turn": one notice for a message, whichever path writes it
    /// first.
    told: HashSet<String>,
    /// Issue 1493: `now` messages the interrupt flow left in `ready` because no prompt of its aim was open when its claim came back. The job
    /// of the next prompt ([`Inner::prompt_opened`]) may still interrupt that prompt for one; the user is told "could not interrupt;
    /// delivered after this turn" when it goes out without an interrupt ([`Inner::next_message`]), not before. A message enters this set and
    /// `ready` under one lock, so no turn end takes it without its mark.
    untold: HashSet<String>,
    /// Messages the engine took behind a round it was working on, oldest first. One leaves the list when a round the engine ran
    /// after it took the message has ended (issue 1410), when the message went out again, or when the session ended.
    behind: VecDeque<Behind>,
    /// Issue 1233: the messages the run's terminal seal rejected before they went out, named by the close ([`Inner::name_sealed`]); the
    /// summary's observations list them ([`DirectHook::on_summary`]).
    not_delivered: Vec<(String, RejectReason)>,
    stats: Stats,
}

impl Run {
    /// The store answered a claim of message `id`: its failures are no longer in a row. Issue 1519: neither are the failures of other messages'
    /// claims that were counted for a message that waits; its own ones are, until its own claim is answered.
    fn claim_answered(&mut self, id: &str) {
        self.claims_failed.remove(id);
        for (waits, elsewhere) in self.claims_failed_elsewhere.drain() {
            if let Some(failed) = self.claims_failed.get_mut(&waits) {
                *failed = failed.saturating_sub(elsewhere);
            }
        }
        self.claims_failed.retain(|_, failed| *failed > 0);
    }

    /// The review of issue 1493: whether another path holds message `id` already: voted or sent in a prompt (`handled`, `voted`, `sent`),
    /// or claimed and waiting in `ready`. A notice of such a message is a repeat, and it never starts an interrupt.
    fn carries(&self, id: &str) -> bool {
        self.handled.contains(id)
            || self.voted.as_ref().is_some_and(|m| m.id == id)
            || self.sent.as_ref().is_some_and(|s| s.id == id)
            || self.ready.iter().any(|m| m.id == id)
    }

    /// Takes the voted message and the others its prompt carries, in the order they were sent.
    fn take_voted(&mut self) -> Vec<Message> {
        let mut all: Vec<Message> = self.voted.take().into_iter().collect();
        all.append(&mut self.riders);
        all.sort_by_key(|m| m.seq);
        all
    }

    /// Issue 1525: a module that is asked again knows that the prompt of its vote did not go out. The engine never got the messages of that
    /// vote, so they wait in `ready` again, claimed, before every other one but a `now` message.
    fn unvote(&mut self) {
        for m in self.take_voted().into_iter().rev() {
            self.handled.remove(&m.id);
            let first = |r: &&Message| r.mode == Mode::Now && m.mode == Mode::Next;
            let at = self.ready.iter().take_while(first).count();
            self.ready.insert(at, m);
        }
    }

    /// A turn end or a seal asks for the next message, with this deadline of the run.
    fn asked_until(&mut self, until: Instant) {
        self.unvote();
        self.deadline = Some(until);
    }

    /// Issue 1493: message `id` goes out now (voted, or taken as a check result). Two claims can return one message (the second question
    /// of a prompt's job and a turn end): the copy the other one put in `ready` leaves it in the same step, so the close does not name a
    /// message that went out not sent, and a session change does not give its claim back.
    fn take_over(&mut self, id: &str) {
        self.handled.insert(id.to_string());
        self.ready.retain(|m| m.id != id);
    }
}

enum Job {
    Epoch(String, u32),
    Submitted(String, u32),
    Release(String),
    Barrier(oneshot::Sender<()>),
}

/// Issue 1493: the message an interrupt is for ([`Inner::interrupt_for`]): a notice in the queue, which it claims, or a message in
/// `ready`, which is claimed already.
enum Pick {
    Queued(String),
    Ready(String),
}

impl Pick {
    fn id(&self) -> &str {
        match self {
            Self::Queued(id) | Self::Ready(id) => id,
        }
    }
}

/// What [`Inner::interrupt_for`] took under the lock: a notice to claim, or the message it took out of `ready`.
enum Got {
    Claim(Notice),
    Claimed(Message),
}

/// The review of issue 1493: what [`Inner::interrupt_for`] did with its message, for the line its caller writes after the decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Interrupted {
    /// The cancel of the prompt was asked for the message.
    Cut,
    /// It may not interrupt (the caps, a quarantined engine, an unsafe cancel, another interrupt under way): demoted and told.
    Refused,
    /// Nothing was cut: the message was taken by another path, refused for the allowance, left for the turn end or its claim failed.
    Nothing,
}

/// Issue 1354: what a claimed message is, for the check path of [`Inner::dispatch`].
enum CheckPath {
    /// No check result, or a run that holds none: the message as it is.
    NotACheck,
    /// Taken as the result with no prompt (`check-taken` posted).
    Taken,
    /// A failed result: this prompt goes out.
    Prompt(String),
}

struct Inner {
    store: Arc<dyn MessageStore>,
    settings: Settings,
    tag: String,
    st: Mutex<Run>,
    wiring: OnceLock<Wiring>,
    jobs: mpsc::UnboundedSender<Job>,
    jobs_rx: Mutex<Option<mpsc::UnboundedReceiver<Job>>>,
    /// The note that the store cannot serve this run was written.
    noted: AtomicBool,
    /// What the first call that learned it said.
    unavailable_because: Mutex<Option<String>>,
    /// Interrupts (`now`) each session of the run may make (issue 1507: the count is this machine's, and nothing the control plane answers
    /// tells a later session how many an earlier one made): the stage's count, or the request's `limits.interrupts` once the run's request is known.
    interrupt_cap: AtomicU32,
    /// `session/update` messages from the engine since the latest prompt was sent.
    updates: AtomicU32,
    /// Claims an interrupt is making; a turn end waits for them so a message claimed a moment ago is not lost.
    claiming: AtomicU32,
    claim_done: Notify,
    /// Interrupts are served one at a time, in the order the control plane gave.
    gate: tokio::sync::Mutex<()>,
    /// Issue 1493: the number of the latest prompt written to the engine (`Event::PromptWritten`) and of the latest one answered or failed
    /// (`Event::PromptReplied`), which the job of a prompt ([`Inner::prompt_opened`]) waits for: the prompt is open from just before its
    /// write until its answer.
    prompt_seen: watch::Sender<(u32, u32)>,
    /// Tests only: the next question whether a prompt is open is answered yes ([`MessagesHook::pretend_prompt_open`]).
    pretend_open: AtomicBool,
    /// Who hears of each delivery (issue 1155: the goal module), set by [`MessagesHook::tell`].
    heard: OnceLock<Arc<crate::direct::hooks::UserMessages>>,
    /// The reader of the observer's log ([`Wiring::rounds`]) and what it has read so far.
    runs: Mutex<Option<(RoundsReader, Named)>>,
    /// Issue 1257: the machine is the run's first (`HookEnv.turn` 1, set at the startup): its first prompt may carry a message the user
    /// sent before the run started ([`DirectHook::on_first_prompt`]). Issue 1507: in any other machine that prompt carries what waits.
    first_turn: AtomicBool,
    /// That question was asked: it is asked once.
    first_asked: AtomicBool,
    /// Issue 1393: where a message's branch comes from and goes to, set at the startup ([`BranchFetch`]).
    branch_fetch: OnceLock<Arc<BranchFetch>>,
    /// Issue 1354: the run's check state ([`MessagesHook::hold_checks`]), set on every run of this build (issue 1354):
    /// a claimed message that carries a check result is decided by it, whether or not the request asked for a hold. `None` (a module no
    /// run started): such a message is an ordinary message.
    checks: OnceLock<Arc<crate::direct::check_hold::CheckHold>>,
    /// The review of issue 1493: how long the run's first prompt waits for the model switch of a message the question before it claimed
    /// with no hand-out ([`DirectHook::on_first_prompt`]): twice the run's events interval (`AGENTD_DIRECT_EVENTS_EVERY_MS`), at most
    /// [`MAX_SWITCH_WAIT`], set at the startup. Unset: no wait.
    switch_wait: OnceLock<Duration>,
}

/// Issue 1393: what the module needs to bring the branch of a message into the session's clone: the run's bucket and credentials, agentd's
/// private folder for the bundle, the clone, and the engine's user, who owns the clone.
struct BranchFetch {
    run_id: String,
    bucket: String,
    region: String,
    s3_endpoint: Option<String>,
    creds: Arc<crate::creds::CredStore>,
    agent_data: PathBuf,
    repo: PathBuf,
    owner: Option<(u32, u32)>,
    upload_retry_pause: Duration,
}

use harness_protocol::messages::FetchStageState;

/// Issue 1515: the least time the bundles of a decision's messages, and git for each of them, get when a slow message store took the time the
/// decision had for them ([`Inner::branch_time`]).
const BRANCH_FLOOR: Duration = Duration::from_secs(3);
/// Issue 1515: how often a late bundle is looked at before its message goes out without the branch, a quarter of [`Settings::store_timeout`]
/// apart (2 s): four minutes of a run that waits for nothing else. A look is made at a turn end or a seal, so a turn at work makes none.
const LATE_LOOKS: u32 = 120;
/// Issue 1515: at every so many looks the message of a late bundle is claimed again, for a moment: a message that the user withdrew is dropped then,
/// and the run does not wait for it.
const LATE_CLAIMS: u32 = 15;
/// Issue 1515: how many claims in a row may fail at the looks at a message that waits for its branch before this session gives it up ([`Inner::claim_failed`]).
/// The looks at a staged one are [`Settings::store_timeout`] (8 s) apart at most, so a store that fails at once is asked for about two minutes; a
/// late one is claimed at every [`LATE_CLAIMS`] looks (30 s), so for longer, and at every look (2 s) once its bundle is here or given up.
const CLAIM_TRIES: u32 = 20;

/// Issue 1519: the time one answer of this module to the driver has ([`Inner::deciding`]).
#[derive(Clone, Copy)]
struct Decision {
    /// No further message is looked for after it.
    cap: Instant,
    /// Its calls to the store end here.
    end: Instant,
}

tokio::task_local! {
    /// The decision this task makes. Not set outside of one.
    static DECISION: Decision;
}

/// `bound`, or what the decision of this task has left for its calls when that is less.
fn within_decision(bound: Duration) -> Duration {
    DECISION
        .try_with(|d| bound.min(d.end.saturating_duration_since(Instant::now())))
        .unwrap_or(bound)
}
/// Issue 1515: how many decisions let git try to fetch the bundle of a pending stage.
const GIT_TRIES: u32 = 3;

/// Issue 1515: the download of the bundle of a pending stage, in a task of its own. Dropping it ends the task and removes the bundle.
struct Fetching {
    stage: harness_protocol::messages::MessageFetchStage,
    got: watch::Receiver<Option<Download>>,
    task: tokio::task::AbortHandle,
    since: Instant,
    look_at: Instant,
    looks: u32,
    /// The looks since the message was last claimed ([`LATE_CLAIMS`]); an object that is not there does not start them again.
    unclaimed: u32,
    git_tries: u32,
    /// A decision waited for the bundle in vain already: no other one waits again.
    late: bool,
}

impl Drop for Fetching {
    fn drop(&mut self) {
        self.task.abort();
        if let Some(Download::Here(dest)) = &*self.got.borrow() {
            let _ = std::fs::remove_file(dest);
        }
    }
}

/// Starts the download of the stage `s` of message `id`.
fn start_download(
    f: &Arc<BranchFetch>,
    id: &str,
    s: &harness_protocol::messages::MessageFetchStage,
) -> (watch::Receiver<Option<Download>>, tokio::task::AbortHandle) {
    let (tell, got) = watch::channel(None);
    let (f, id, s) = (f.clone(), id.to_string(), s.clone());
    let task = tokio::spawn(async move {
        let done = download_stage(&f, &id, &s).await;
        let _ = tell.send(Some(done));
    });
    (got, task.abort_handle())
}

/// Issue 1510: what the download of a message's bundle came to ([`Inner::download_branches`]), before git reads it.
#[derive(Clone)]
enum Download {
    /// The bundle is in agentd's private folder.
    Here(PathBuf),
    /// The object of a stage is not there yet ([`NO_KEY`], [`NOT_LISTED`]), or its read may be answered a moment later ([`stage_wait`]): the
    /// reason.
    NotYet(String),
    /// Issue 1515: the bundle of a pending stage did not arrive in the time of this decision; its download goes on ([`Run::fetching`]).
    Late(String),
    /// The branch cannot be brought in, or did not arrive in time: the reason.
    Failed(String),
}

/// The object at a stage's key downloaded into agentd's private folder.
async fn download_stage(
    f: &BranchFetch,
    id: &str,
    s: &harness_protocol::messages::MessageFetchStage,
) -> Download {
    let expected = harness_protocol::store::s3::message_fetch_bundle_key(&f.run_id, id);
    if s.key != expected {
        return Download::Failed(format!("the staged bundle is not at {expected}"));
    }
    let dest = crate::direct::fetch_branches::message_bundle_path(&f.agent_data, id);
    let creds = match f.creds.current().await {
        Ok(c) => c,
        // No credentials now may be credentials at the next look: the message waits.
        Err(e) => return Download::NotYet(format!("no credentials ({e})")),
    };
    let dir = f.agent_data.join(crate::direct::fetch_branches::DIR);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return Download::Failed(format!("the bundle folder: {e}"));
    }
    let objects = crate::s3::S3Objects::new(f.region.clone(), f.s3_endpoint.clone());
    let uri = harness_protocol::direct::s3::uri(&f.bucket, &s.key);
    let got = objects
        .get_to_file_retrying_told(&uri, &creds, &dest, 2, f.upload_retry_pause)
        .await;
    let Err(failed) = got else {
        return Download::Here(dest);
    };
    let _ = std::fs::remove_file(&dest);
    let why = format!("the bundle could not be read ({})", failed.error);
    match stage_wait(&failed, || objects.key_listed(&f.bucket, &s.key, &creds)).await {
        Some(how) => Download::NotYet(format!("{why}; {how}")),
        // Issue 1393: a lasting failure (the key is there and its read is refused, a bucket or key policy) is no stage that has
        // not landed: the text goes out with the reason, and the run is not held for it.
        None => Download::Failed(why),
    }
}

/// The downloads of one decision, by message id.
type Downloads = HashMap<String, Download>;

/// How many bundles of `downloads` git has to read yet.
fn for_git(downloads: &Downloads) -> usize {
    let here = |d: &&Download| matches!(d, Download::Here(_));
    downloads.values().filter(here).count()
}

/// Runs `futures` side by side and returns what each came to, in their order.
async fn side_by_side<F: std::future::Future>(futures: Vec<F>) -> Vec<F::Output> {
    use std::task::Poll;
    let mut all: Vec<_> = futures.into_iter().map(|f| (Box::pin(f), None)).collect();
    std::future::poll_fn(|cx| {
        let mut waits = false;
        for (f, done) in all.iter_mut().filter(|(_, done)| done.is_none()) {
            match f.as_mut().poll(cx) {
                Poll::Ready(v) => *done = Some(v),
                Poll::Pending => waits = true,
            }
        }
        if waits {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
    all.into_iter().filter_map(|(_, done)| done).collect()
}

/// What one read of a stage's object found ([`Inner::read_stage`]).
enum StageRead {
    /// The object is there: the tip fetched into the clone, or why the branch cannot be fetched (also a key that is there and whose read
    /// is refused for good).
    Landed(Result<String, String>),
    /// The object is not there yet, or its read may be answered a moment later ([`stage_wait`]): the reason.
    NotYet(String),
    /// Issue 1515: the object, or git's fetch of it, takes longer than this decision waits: the reason.
    Late(String),
}

/// What became of the branch of a pending stage at one decision ([`Inner::fetch_stage`]).
enum StageLine {
    /// The line before the text, and the result the ledger is told.
    Line(String, (FetchStageState, Option<String>)),
    /// The message waits in `staging`.
    Staging,
    /// The message waits in `late`.
    Late,
}

/// The words of [`stage_wait`] for an object that is not there: the stage is still at work.
const NO_KEY: &str = "the key is not there yet";
const NOT_LISTED: &str = "a listing finds no object at the key yet";

/// Issue 1393: whether a failed read of a stage's key leaves the message waiting, and in what words: `Some` for a key that is not there yet
/// (the bucket's 404 `NoSuchKey`, or a 403 for which a listing of the exact key finds nothing: S3 answers a missing key with 403 to a role
/// whose `s3:ListBucket` has an `s3:prefix` condition, as the worker's has, since a GET carries no prefix) and for an answer that may be
/// another one a moment later (a 5xx, a throttle, no whole answer, also from the listing). `None`: a lasting failure, the key there and its
/// read refused, or a listing that is refused too; the text then goes out with the reason.
async fn stage_wait<F, Fut>(failed: &crate::s3::GetFailed, listed: F) -> Option<&'static str>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<bool, crate::s3::GetFailed>>,
{
    if failed.error.contains(" returned 404") || failed.error.contains("NoSuchKey") {
        return Some(NO_KEY);
    }
    if failed.temporary {
        return Some("the read may be answered a moment later");
    }
    if !failed.error.contains(" returned 403") {
        return None;
    }
    match listed().await {
        Ok(false) => Some(NOT_LISTED),
        Ok(true) => None,
        Err(e) if e.temporary => Some("the listing may be answered a moment later"),
        Err(_) => None,
    }
}

/// Issue 1393: the harness line before the text of a message whose branch was fetched into the clone.
pub fn fetched_line(branch: &str, sha: &str) -> String {
    format!(
        "The harness fetched branch {branch} of the run's own repository into this session as origin/{branch}, at commit {sha}, before this message."
    )
}

/// Issue 1393: the start of the harness line before the text of a message whose branch could not be fetched; the reason follows in the same
/// sentence.
pub fn unfetched_head(branch: &str) -> String {
    format!(
        "The harness could not fetch branch {branch} of the run's own repository into this session, so origin/{branch} is not there:"
    )
}

/// The module.
pub struct MessagesHook {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for MessagesHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MessagesHook")
            .field("tag", &self.inner.tag)
            .finish_non_exhaustive()
    }
}

/// The module for a run, or `None` when `AGENTD_MESSAGES=off`. `Hooks::standard` calls it once per run. The store is the private internal
/// API ([`http::HttpMessageStore`]); a plane that serves no message routes answers 404 and the module stays out of that run.
pub fn hook(env: &HookEnv) -> Option<Arc<dyn DirectHook>> {
    hook_with(env, Settings::from_env(&|k| std::env::var(k).ok()))
}

/// As [`hook`] with these settings. The switch is read from the environment, which a test cannot change, so the constructor takes the
/// settings as a value. [`hook_telling`] is the same module wired to the goal module.
pub fn hook_with(env: &HookEnv, settings: Settings) -> Option<Arc<dyn DirectHook>> {
    built(env, settings).map(|h| h as Arc<dyn DirectHook>)
}

/// The module of the standard set (issue 1155): as [`hook`], telling `feed` of every message it delivers.
pub fn hook_telling(
    env: &HookEnv,
    feed: Arc<crate::direct::hooks::UserMessages>,
) -> Option<Arc<dyn DirectHook>> {
    built(env, Settings::from_env(&|k| std::env::var(k).ok())).map(|h| {
        h.tell(feed);
        h as Arc<dyn DirectHook>
    })
}

fn built(env: &HookEnv, settings: Settings) -> Option<Arc<MessagesHook>> {
    if !settings.enabled {
        // With the module off a run shows no earlier message, also none from a file an earlier process left in a machine that is used
        // again.
        earlier::forget_local(&env.agent_data, &env.log);
        return None;
    }
    let transport = http::SignedTransport::new(
        env.creds.clone(),
        env.internal_api_url.clone(),
        env.region.clone(),
    );
    let store = http::HttpMessageStore::new(
        Arc::new(transport),
        &env.run_id,
        &env.agent_id,
        &http::new_generation(),
    );
    Some(MessagesHook::new(Arc::new(store), settings))
}

/// The module of a run on `store`, or `None` when the settings switch it off (`AGENTD_MESSAGES=off`).
pub fn module(store: Arc<dyn MessageStore>, settings: Settings) -> Option<Arc<dyn DirectHook>> {
    if !settings.enabled {
        return None;
    }
    let hook: Arc<dyn DirectHook> = MessagesHook::new(store, settings);
    Some(hook)
}

impl MessagesHook {
    pub fn new(store: Arc<dyn MessageStore>, settings: Settings) -> Arc<Self> {
        let (jobs, rx) = mpsc::unbounded_channel();
        let budget = Budget::new(settings.max_turns, settings.max_exec, settings.min_left);
        let queue = Queue::new(settings.queue_cap);
        let interrupt_cap = AtomicU32::new(settings.interrupts);
        let retry_pause = settings.retry_pause;
        Arc::new(Self {
            inner: Arc::new(Inner {
                store,
                settings,
                tag: Reaper::new_tag(),
                st: Mutex::new(Run {
                    epoch: None,
                    epoch_no: 0,
                    reported: None,
                    queue,
                    ready: VecDeque::new(),
                    voted: None,
                    riders: Vec::new(),
                    driver_ended: false,
                    hands_over: false,
                    voted_prompt: None,
                    made: HashMap::new(),
                    voted_working: false,
                    sent: None,
                    prompt_at: None,
                    prompt_no: 0,
                    interrupts: 0,
                    interrupting: None,
                    quarantined: false,
                    cancel_unsafe: false,
                    tripped: false,
                    budget,
                    sealed: false,
                    terminal: false,
                    user_cancel: false,
                    closing: false,
                    before_round: false,
                    before_hold: false,
                    round_due: false,
                    in_round: false,
                    owed: Vec::new(),
                    acking: HashSet::new(),
                    claim_unsure: false,
                    first_open: false,
                    first_unsure: false,
                    handled: HashSet::new(),
                    staging: VecDeque::new(),
                    stage_pause: retry_pause,
                    stage_look_at: Instant::now(),
                    stage_for: None,
                    stage_head: None,
                    deadline: None,
                    branches_by: None,
                    fetching: HashMap::new(),
                    late: VecDeque::new(),
                    claims_failed: HashMap::new(),
                    claims_failed_elsewhere: HashMap::new(),
                    given_up: Vec::new(),
                    switching: HashSet::new(),
                    demoted: HashSet::new(),
                    told: HashSet::new(),
                    untold: HashSet::new(),
                    behind: VecDeque::new(),
                    not_delivered: Vec::new(),
                    stats: Stats::default(),
                }),
                wiring: OnceLock::new(),
                jobs,
                jobs_rx: Mutex::new(Some(rx)),
                noted: AtomicBool::new(false),
                unavailable_because: Mutex::new(None),
                interrupt_cap,
                updates: AtomicU32::new(0),
                claiming: AtomicU32::new(0),
                claim_done: Notify::new(),
                gate: tokio::sync::Mutex::new(()),
                prompt_seen: watch::channel((0, 0)).0,
                pretend_open: AtomicBool::new(false),
                branch_fetch: OnceLock::new(),
                heard: OnceLock::new(),
                runs: Mutex::new(None),
                first_turn: AtomicBool::new(false),
                first_asked: AtomicBool::new(false),
                checks: OnceLock::new(),
                switch_wait: OnceLock::new(),
            }),
        })
    }

    /// Issue 1354: the run's check hold. A claimed message that carries a check result is then decided by it ([`Inner::dispatch`]). Once.
    pub fn hold_checks(&self, hold: Arc<crate::direct::check_hold::CheckHold>) {
        let _ = self.inner.checks.set(hold);
    }

    /// Tells `feed` of every message this module delivers (issue 1155): once per delivery, with the message's text, at the moment the
    /// prompt that carries it went out (the goal module listens). Once; a second call changes nothing.
    pub fn tell(&self, feed: Arc<crate::direct::hooks::UserMessages>) {
        if self.inner.heard.set(feed.clone()).is_ok() {
            feed.add_teller();
        }
    }

    /// Wires the module to a run and starts its worker (the background calls to the store). Once; a second call changes nothing.
    /// `on_startup` does it; a test calls it itself. Needs a running tokio runtime.
    pub fn bind(&self, w: Wiring) {
        if w.session_can_follow {
            self.inner.lock().budget.session_can_follow();
        }
        if self.inner.wiring.set(w).is_ok() {
            let rx = self
                .inner
                .jobs_rx
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take();
            if let Some(rx) = rx {
                tokio::spawn(worker(Arc::downgrade(&self.inner), rx));
            }
        }
    }

    /// The tag that marks the engine's processes (`AGENTD_ENGINE_TAG`).
    pub fn tag(&self) -> &str {
        &self.inner.tag
    }

    pub fn stats(&self) -> Stats {
        self.inner.lock().stats
    }

    /// The ids of the messages the module has taken from a hand-out and not claimed yet (its [`Queue`]), for a test that must know a
    /// message is waiting here before the driver's next prompt.
    pub fn queued(&self) -> Vec<String> {
        self.inner.lock().queue.ids()
    }

    /// The request's `limits` member for this run: `interrupts` replaces the stage's count of interrupts; a member left out keeps it.
    /// `0` allows none, it never means without limit.
    pub fn apply_limits(&self, limits: &harness_protocol::direct::RunLimits) {
        if let Some(n) = limits.interrupts {
            self.inner.interrupt_cap.store(n, Ordering::SeqCst);
        }
    }

    /// The interrupts this session of the run may make.
    pub fn interrupt_cap(&self) -> u32 {
        self.inner.interrupt_cap.load(Ordering::SeqCst)
    }

    /// The reaper the module made at the run's start; `None` before the start (a test and a diagnosis read its words).
    pub fn reaper(&self) -> Option<Reaper> {
        self.inner.wiring.get().and_then(|w| w.reaper.clone())
    }

    /// The allowance used so far: message-driven turns started and the time they ran.
    pub fn allowance(&self) -> (u32, Duration) {
        let st = self.inner.lock();
        (st.budget.turns(), st.budget.exec())
    }

    /// For tests, which have no driver: the next time the module asks whether a prompt is open it is told yes (once). The driver's
    /// [`DriverCtl`] of a test is not connected to a client, so it never reports an open prompt.
    pub fn pretend_prompt_open(&self, open: bool) {
        self.inner.pretend_open.store(open, Ordering::SeqCst);
    }

    /// Takes a hand-out (the messages the control plane lists as eligible). Returns what the queue did with it.
    pub fn offer(&self, notices: Vec<Notice>) -> Offered {
        self.inner.offer(false, notices)
    }

    /// As [`offer`](Self::offer) for a batch of controls: a `Cancel` in the batch wins and none of its messages is taken.
    /// Returns how many were queued.
    pub fn offer_batch(&self, cancel: bool, notices: Vec<Notice>) -> usize {
        self.inner.offer(cancel, notices).added
    }

    /// Waits until the background calls made so far have reached the store.
    pub async fn flush(&self) {
        self.inner.flush().await;
    }

    /// The end of the run for the messages: waits for a claim an interrupt is making, settles what was claimed and never sent and every
    /// outcome still owed, seals the run for good (pending and held messages end rejected, nothing more is accepted) and reaps what the
    /// engine left. Idempotent; bounded.
    pub async fn close(&self) {
        self.close_for(false).await;
    }

    /// [`Self::close`]; `hands_over` (issue 1507): the run goes on in another session, so the run is not sealed: what waits stays pending on the
    /// control plane, and messages are accepted until that session takes them.
    async fn close_for(&self, hands_over: bool) {
        let started = Instant::now();
        let _ = tokio::time::timeout(Duration::from_secs(12), self.inner.close(hands_over)).await;
        // The record of what was delivered reaches the run's bucket before the end sequence goes on. A delivery was handed over
        // when its prompt went out, so this waits for the write in flight and the newest record behind it, within what is left of the
        // time the driver gives a module at the end (`earlier::flush_bound`).
        if let Some(said) = self.inner.wiring.get().and_then(|w| w.said.clone()) {
            said.flush(earlier::flush_bound(started.elapsed())).await;
        }
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, Run> {
        self.st.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn log(&self, line: &str) {
        if let Some(w) = self.wiring.get() {
            w.log.line(&format!("direct messages: {line}"));
        }
    }

    /// A call failed. When the store has learned it cannot serve this run the reason is kept for the one note the close writes (there, so
    /// that the note has the same place in the run's log every time, whichever call learned it first); otherwise the failure is logged.
    fn failed(&self, what: &str, e: &StoreError) {
        if self.store.unavailable() {
            let mut why = self
                .unavailable_because
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if why.is_none() {
                *why = Some(e.to_string());
            }
        } else {
            self.log(&format!("{what} failed: {e}"));
        }
    }

    /// The one note that the store cannot serve this run, if it learned so and the note was not written yet.
    fn note_unavailable(&self) {
        if !self.store.unavailable() || self.noted.swap(true, Ordering::SeqCst) {
            return;
        }
        let why = self
            .unavailable_because
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .unwrap_or_else(|| "the store said so".to_string());
        self.log(&format!(
            "the control plane cannot serve message control for this run ({why}); the module stayed out of it"
        ));
    }

    /// The module is wired to a run and the store can serve it.
    fn usable(&self) -> bool {
        self.wiring.get().is_some() && !self.store.unavailable()
    }

    fn cancelled(&self) -> bool {
        self.lock().user_cancel || self.wiring.get().is_some_and(|w| *w.cancel.borrow())
    }

    fn job(&self, j: Job) {
        let _ = self.jobs.send(j);
    }

    /// Whether a `session/prompt` is open now (the driver's answer; a test's pretence is used up by the first question).
    fn prompt_open_now(&self) -> bool {
        self.pretend_open.swap(false, Ordering::SeqCst)
            || self.wiring.get().is_some_and(|w| w.ctl.prompt_open())
    }

    fn offer(self: &Arc<Self>, cancel: bool, notices: Vec<Notice>) -> Offered {
        if cancel {
            self.lock().user_cancel = true;
            return Offered::default();
        }
        let (r, flows, aimed) = {
            let mut st = self.lock();
            if st.sealed || st.terminal || st.user_cancel || st.closing {
                return Offered::default();
            }
            // Only a `now` message that is new to the queue, and only while a prompt is open, starts an interrupt here (issue 1360: never the
            // review round's prompt). Issue 1493: a `now` message that still waits when a prompt opens is the job of that prompt's
            // `PromptSent` ([`Inner::prompt_opened`]).
            let flows: Vec<String> = notices
                .iter()
                .filter(|n| {
                    n.mode == Mode::Now && !st.queue.knows(&n.id) && !st.in_round && !st.round_due
                })
                .map(|n| n.id.clone())
                .collect();
            let r = st.queue.offer(notices);
            (
                r,
                flows
                    .into_iter()
                    .filter(|id| st.queue.contains(id))
                    .collect::<Vec<_>>(),
                st.prompt_no,
            )
        };
        if r.added > 0 && !flows.is_empty() && self.prompt_open_now() {
            for id in flows {
                let me = self.clone();
                tokio::spawn(async move { me.interrupt_flow(id, aimed).await });
            }
        }
        r
    }

    // ---- calls to the store, with their retries -------------------------------------------------------------------------------

    /// Makes `f` for each attempt; a retryable failure is repeated after a short pause, a timeout counts as retryable.
    async fn call<'a, T>(
        &self,
        what: &str,
        f: impl Fn() -> BoxFuture<'a, Result<T, StoreError>>,
    ) -> Result<T, StoreError> {
        let attempts = self.settings.retries.max(1);
        let mut last = StoreError::fatal("no attempt");
        for attempt in 1..=attempts {
            let bound = within_decision(self.settings.store_timeout);
            if bound.is_zero() {
                return Err(StoreError::retryable(format!(
                    "{what} not asked any more: the decision ends"
                )));
            }
            match tokio::time::timeout(bound, f()).await {
                Ok(Ok(v)) => return Ok(v),
                Ok(Err(e)) if e.retryable => last = e,
                Ok(Err(e)) => return Err(e),
                Err(_) => last = StoreError::retryable(format!("{what} timed out")),
            }
            if attempt < attempts {
                tokio::time::sleep(within_decision(self.settings.retry_pause * attempt)).await;
            }
        }
        Err(last)
    }

    /// One attempt, bounded by a few seconds: the calls of the close, which has a budget for all of them.
    async fn quick<'a, T>(
        &self,
        what: &str,
        f: impl Fn() -> BoxFuture<'a, Result<T, StoreError>>,
    ) -> Result<T, StoreError> {
        let bound = self.settings.store_timeout.min(Duration::from_secs(3));
        match tokio::time::timeout(bound, f()).await {
            Ok(r) => r,
            Err(_) => Err(StoreError::retryable(format!("{what} timed out"))),
        }
    }

    async fn attempt<'a, T>(
        &self,
        quick: bool,
        what: &str,
        f: impl Fn() -> BoxFuture<'a, Result<T, StoreError>>,
    ) -> Result<T, StoreError> {
        if quick {
            self.quick(what, f).await
        } else {
            self.call(what, f).await
        }
    }

    async fn flush(&self) {
        self.flush_for(self.settings.store_timeout * 2).await;
    }

    async fn flush_for(&self, bound: Duration) {
        let (tx, rx) = oneshot::channel();
        self.job(Job::Barrier(tx));
        let _ = tokio::time::timeout(within_decision(bound), rx).await;
    }

    /// Tells the store the session before a claim: the server commits the epoch before any later claim.
    async fn sync_epoch(&self) -> Option<String> {
        let (epoch, number, reported) = {
            let st = self.lock();
            (st.epoch.clone()?, st.epoch_no, st.reported.clone())
        };
        if reported.as_deref() != Some(epoch.as_str()) {
            match self
                .call("epoch", || self.store.report_epoch(&epoch, number))
                .await
            {
                Ok(()) => self.lock().reported = Some(epoch.clone()),
                Err(e) => self.failed("reporting the session", &e),
            }
        }
        Some(epoch)
    }

    // ---- outcomes the module owes ---------------------------------------------------------------------------------------------

    /// Keeps an outcome that could not be posted, to be tried again at the seal and at the close; a refusal for good, or a store that
    /// cannot serve the run, is only logged.
    fn owe_or_log(&self, o: Owed, what: &str, e: &StoreError) {
        if e.retryable && !self.store.unavailable() {
            let mut st = self.lock();
            if !st.owed.contains(&o) {
                st.owed.push(o);
            }
            drop(st);
            self.log(&format!("{what} not posted yet; it is tried again: {e}"));
        } else {
            self.failed(what, e);
        }
    }

    /// The claim of a message that will not be sent now goes back (the message stays pending, or is held in another session).
    async fn give_back(&self, id: &str) {
        // The message is not going out: a later claim of it may be sent.
        self.lock().handled.remove(id);
        match self.call("release", || self.store.release(id)).await {
            Ok(()) => self.lock().stats.released += 1,
            Err(e) => self.owe_or_log(Owed::Release(id.to_string()), "giving a claim back", &e),
        }
    }

    /// Issue 1507: the claim of a message that never went to the engine goes back at a hand-over, so that the next session delivers it.
    async fn hand_back(&self, id: &str, quick: bool) {
        self.log(&format!(
            "message {id} did not go out in this session; its claim is given back for the next session"
        ));
        match self
            .attempt(quick, "release", || self.store.release(id))
            .await
        {
            Ok(()) => self.lock().stats.released += 1,
            Err(e) => self.owe_or_log(Owed::Release(id.to_string()), "giving a claim back", &e),
        }
    }

    async fn settle_failed(&self, id: &str, why: FailReason, quick: bool) {
        if let Err(e) = self
            .attempt(quick, "failed", || self.store.failed(id, why))
            .await
        {
            self.owe_or_log(Owed::Failed(id.to_string(), why), "failing a message", &e);
        }
    }

    /// [`Self::reject_for_limit`] of a message no claim has brought in yet (the allowance was spent before its turn end or its interrupt).
    /// The check result of a message is known only from its claim (the production store reads it from the claim's answer), so a run that
    /// asked for a check hold (issue 1354) claims the message first, gives the claim back and then rejects it: the result is then kept as
    /// refused, and `summary.check` reads failed with the reason, not as if no result had come. The module cannot know before it claims which
    /// message carries a result, so while the run holds for a check every message the spent allowance refuses takes that step, not only one
    /// with a result (this costs one claim and release): its history in `ham say --status` shows `dispatching` and `released` before
    /// `rejected`. A run with no hold keeps the refusal with no claim, as before.
    async fn reject_unclaimed_for_limit(&self, n: &Notice) {
        if self.checks.get().is_some_and(|h| h.asked())
            && let Some(epoch) = self.sync_epoch().await
            && let Ok(Some(m)) = self.claim(n, &epoch).await
        {
            self.give_back(&m.id).await;
        }
        self.reject_for_limit(&n.id).await;
    }

    async fn reject_for_limit(&self, id: &str) {
        // Issue 1354 (the maintainers' decision): a message that carries a check result and is refused for the limit is that head's newest
        // result, failed with the refusal named (`DirectCheck.refused`), not a result that never came. The store knows the result of a
        // message it handed out (`MessageStore::check_of`).
        if let (Some(hold), Some(check)) = (self.checks.get(), self.store.check_of(id)) {
            hold.refused(
                id,
                &check,
                harness_protocol::messages::RejectReason::ContinuationLimit,
            );
        }
        match self
            .call("reject", || {
                self.store.reject(id, RejectReason::ContinuationLimit)
            })
            .await
        {
            Ok(()) => self.lock().stats.rejected += 1,
            Err(e) => self.owe_or_log(
                Owed::Reject(id.to_string(), RejectReason::ContinuationLimit),
                "rejecting a message",
                &e,
            ),
        }
    }

    /// Tries every outcome still owed, in the order they arose. An outcome that fails again stays owed, and so does every later one
    /// about the same message (a rejection waits for the release before it). A refusal for good drops the outcome. Issue 1325: a
    /// not-read goes after the acknowledgement of the same message, also one that became owed after it, and stays owed while that
    /// acknowledgement is still in flight: the control plane refuses `not-read` for good while the message is not delivered.
    async fn settle_owed(&self, quick: bool) {
        let (owed, acking): (Vec<Owed>, HashSet<String>) = {
            let mut st = self.lock();
            (
                not_read_after_submitted(std::mem::take(&mut st.owed)),
                st.acking.clone(),
            )
        };
        if owed.is_empty() {
            return;
        }
        let mut keep: Vec<Owed> = Vec::new();
        let mut blocked: HashSet<String> = HashSet::new();
        for o in owed {
            if blocked.contains(o.id()) || matches!(&o, Owed::NotRead(id) if acking.contains(id)) {
                blocked.insert(o.id().to_string());
                keep.push(o);
                continue;
            }
            let r = match &o {
                Owed::Submitted(id, turn) => {
                    self.attempt(quick, "submitted", || self.store.submitted(id, *turn))
                        .await
                }
                Owed::Failed(id, why) => {
                    self.attempt(quick, "failed", || self.store.failed(id, *why))
                        .await
                }
                Owed::Release(id) => {
                    self.attempt(quick, "release", || self.store.release(id))
                        .await
                }
                Owed::Reject(id, why) => {
                    self.attempt(quick, "reject", || self.store.reject(id, *why))
                        .await
                }
                Owed::NotRead(id) => {
                    let in_session = self.lock().hands_over;
                    self.attempt(quick, "not-read", || {
                        if in_session {
                            self.store.not_read_in_session(id)
                        } else {
                            self.store.not_read(id)
                        }
                    })
                    .await
                }
                Owed::CheckTaken(id) => {
                    self.attempt(quick, "check-taken", || self.store.check_taken(id))
                        .await
                }
            };
            match r {
                Ok(()) => {
                    let mut st = self.lock();
                    match &o {
                        Owed::Submitted(..) => st.stats.delivered += 1,
                        Owed::Release(_) => st.stats.released += 1,
                        Owed::Reject(..) => st.stats.rejected += 1,
                        Owed::Failed(..) | Owed::NotRead(_) | Owed::CheckTaken(_) => {}
                    }
                }
                Err(e) if e.retryable && !self.store.unavailable() => {
                    blocked.insert(o.id().to_string());
                    keep.push(o);
                }
                Err(e) => self.failed(&format!("settling message {}", o.id()), &e),
            }
        }
        if !keep.is_empty() {
            let mut st = self.lock();
            // what arose meanwhile follows what is still owed from before
            let later = std::mem::take(&mut st.owed);
            st.owed = keep;
            for o in later {
                if !st.owed.contains(&o) {
                    st.owed.push(o);
                }
            }
        }
    }

    /// Issue 1325: waits up to `bound` for the acknowledgements in flight of the messages a not-read is owed for, so that the mark can
    /// follow them; returns at once when no such not-read is owed.
    async fn acks_of_not_read_for(&self, bound: Duration) {
        let end = Instant::now() + bound;
        loop {
            let waiting = {
                let st = self.lock();
                st.owed
                    .iter()
                    .any(|o| matches!(o, Owed::NotRead(id) if st.acking.contains(id)))
            };
            if !waiting || Instant::now() >= end {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    // ---- claiming and voting ------------------------------------------------------------------------------------------------------

    /// Claims a message; `None` when another call has it, it was withdrawn, held or cancelled, or the session changed while the claim was
    /// out (the claim is then given back). An error means the store could not say (then the message stays eligible).
    async fn claim(&self, n: &Notice, epoch: &str) -> Result<Option<Message>, StoreError> {
        let outcome = match self.call("claim", || self.store.claim(&n.id, epoch)).await {
            Ok(o) => o,
            Err(e) => {
                // The answer may have been lost after the control plane applied the claim.
                self.lock().claim_unsure = true;
                return Err(e);
            }
        };
        self.lock().claim_answered(&n.id);
        match outcome {
            ClaimOutcome::Claimed(m) => {
                self.lock().stats.claims += 1;
                if self.lock().epoch.as_deref() != Some(epoch) {
                    // The text was written for a session that is over: it does not go into the new one.
                    self.log(&format!(
                        "message {} was claimed in session {epoch}, which ended meanwhile; the claim is given back",
                        m.id
                    ));
                    self.give_back(&m.id).await;
                    return Ok(None);
                }
                Ok(Some(m))
            }
            ClaimOutcome::Refused(why) => {
                // Issue 1515: nobody waits for its bundle any more.
                self.lock().fetching.remove(&n.id);
                self.log(&format!("claim of {} refused: {why:?}", n.id));
                Ok(None)
            }
        }
    }

    /// Turns a claimed message into the vote, or ends it: too long (failed), over the allowance or too late (given back, then
    /// rejected). The claim is never abandoned silently. The clock is read now, when the message is about to go out. `working`: the poll
    /// said the engine works by itself (`TurnEnd.engine_working`); it is kept with the vote for the answer of the prompt (the tripwire).
    async fn dispatch(&self, m: Message, until: Instant, working: bool) -> Option<TurnVote> {
        let (text, changed) = self.prepare(&m, until, &mut Downloads::new()).await?;
        let mut st = self.lock();
        st.unvote();
        st.take_over(&m.id);
        st.voted_working = working;
        st.voted_prompt = changed.then(|| text.clone());
        st.voted = Some(m);
        Some(TurnVote::Prompt(text))
    }

    /// The text a claimed message goes out with, and whether it is not the message's own text alone; `None` when it does not go out: it was
    /// ended, given back or taken without a prompt, as [`Inner::dispatch`] says. `downloads` are the bundles that were downloaded for the
    /// messages of this decision already; one that is not among them is downloaded here.
    async fn prepare(
        &self,
        m: &Message,
        until: Instant,
        downloads: &mut Downloads,
    ) -> Option<(String, bool)> {
        if m.text.len() > MAX_TEXT_BYTES {
            self.log(&format!("message {} is too long to send", m.id));
            self.settle_failed(&m.id, FailReason::TooLarge, false).await;
            return None;
        }
        if self.lock().handled.contains(&m.id) {
            // A repeated claim of a message this module already voted or sent: it is the same delivery, never a second prompt.
            self.log(&format!(
                "message {} was claimed again; it is not sent twice",
                m.id
            ));
            return None;
        }
        let left = until.saturating_duration_since(Instant::now());
        let verdict = self.lock().budget.verdict(left);
        if verdict != Verdict::Allowed {
            // A claimed message cannot be rejected; the claim goes back first. What is too late is sealed (and rejected as sealed)
            // by the seal, which knows the reason.
            self.give_back(&m.id).await;
            if verdict == Verdict::ContinuationLimit {
                self.reject_for_limit(&m.id).await;
            }
            self.log(&format!("message {} not sent: {verdict:?}", m.id));
            return None;
        }
        let again = self.lock().made.get(&m.id).cloned();
        if let Some(text) = again {
            return Some((text, true));
        }
        // Issue 1354: the one place a claimed message that carries a check result is decided, whichever path claimed it (a turn end, the
        // seal, a resume, the first prompt, a held message). A pass, or a result for another head, sends no prompt and is taken as the
        // result; a fail is the maintainers' feedback and goes to the engine with its block.
        // A fail's prompt is not the message's own text: the prompt that delivers it is the one this module made (`voted_prompt`).
        let (body, made) = match self.check_path(m).await {
            CheckPath::NotACheck => (m.text.clone(), false),
            CheckPath::Taken => return None,
            CheckPath::Prompt(text) => (text, true),
        };
        // Issue 1393: a message that brings in a branch has it fetched into the clone first, and its text goes out after one line that says
        // so; a fetch that fails is said in that line, and the text still goes out. Protocol 1.90.0 (issue 1393): a branch staged off the
        // request path comes as a stage; its object is read at its key (a bundle, or the repo-gateway's failure text). A message with a
        // check result that is taken sends no prompt, so its branch is not fetched; a fail's prompt follows the line as a text does.
        let line = match (
            self.store.staged_branch(&m.id),
            self.store.fetch_stage(&m.id),
        ) {
            (Some(b), _) => Some(self.fetch_branch(&m.id, &b, downloads).await),
            (None, Some(s)) => match self.fetch_stage(&m.id, &s, downloads).await {
                StageLine::Line(line, result) => {
                    // Protocol 1.90.0 (issue 1393): the ledger is told what became of the stage while this module holds the claim, so the
                    // owner's view stops saying pending. A stage stored failed has its result already.
                    if s.state == harness_protocol::messages::FetchStageState::Pending {
                        let (state, detail) = result;
                        if let Err(e) = self
                            .call("fetch-staged", || {
                                self.store.fetch_staged(&m.id, state, detail.clone())
                            })
                            .await
                        {
                            self.failed(&format!("telling the stage of message {}", m.id), &e);
                        }
                    }
                    Some(line)
                }
                StageLine::Late => {
                    // Issue 1515: the bundle is on the way and takes longer than this decision waits. The claim goes back, the messages behind
                    // this one go out, and later decisions look again.
                    self.give_back(&m.id).await;
                    self.keep_late(m.notice());
                    return None;
                }
                StageLine::Staging => {
                    // The stage is on the way and its object is not at the key yet: the message is not sent without its branch. The claim
                    // goes back and the message waits in `staging`, looked at again at the next decision, for as long as the run lasts.
                    self.give_back(&m.id).await;
                    self.keep_for_stage(m);
                    return None;
                }
            },
            (None, None) => None,
        };
        let text = match &line {
            Some(l) => format!("{l}\n\n{body}"),
            None => body,
        };
        let made = line.is_some() || made;
        if made {
            self.lock().made.insert(m.id.clone(), text.clone());
        }
        Some((text, made))
    }

    /// Issue 1393: downloads the bundle of message `id`'s branch with the run's credentials into agentd's private folder and fetches it into
    /// the clone as `refs/remotes/origin/<branch>` (`fetch_branches::place_one`), then gives the clone's git folder back to the engine's user.
    /// The line before the message's text: [`fetched_line`], or [`unfetched_head`] and the reason in one sentence.
    async fn fetch_branch(
        &self,
        id: &str,
        b: &harness_protocol::messages::StagedMessageBranch,
        downloads: &mut Downloads,
    ) -> String {
        let done = match self.branch_fetch.get() {
            None => Err("the session has no clone to fetch into".to_string()),
            Some(f) => match self.downloaded(id, downloads).await {
                Download::Here(dest) => self
                    .place_downloaded(f, id, &b.branch, &dest, for_git(downloads))
                    .await
                    .unwrap_or_else(|why| {
                        let _ = std::fs::remove_file(&dest);
                        Err(why)
                    }),
                Download::NotYet(why) | Download::Late(why) | Download::Failed(why) => Err(why),
            },
        };
        match done {
            Ok(()) => {
                self.log(&format!(
                    "message {id}: branch {} fetched into the clone as origin/{}",
                    b.branch, b.branch
                ));
                fetched_line(&b.branch, &b.sha)
            }
            Err(why) => {
                let why = crate::direct::classify::scrub_detail(&why)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                self.log(&format!(
                    "message {id}: branch {} not fetched: {why}",
                    b.branch
                ));
                format!("{} {why}.", unfetched_head(&b.branch))
            }
        }
    }

    /// Issue 1510: the decision that starts now waits for the branches of its messages until two thirds of [`Settings::decision_cap`] from
    /// here, whatever it does before: the driver switches a module off whose decision takes longer than its limit, and every message of the session with it.
    fn decide(&self) {
        self.lock().branches_by = Some(Instant::now() + self.settings.decision_cap / 3 * 2);
    }

    /// Issue 1519: `decision`, one answer of this module to the driver. Its calls to the store end together, two of them ([`Settings::store_timeout`])
    /// after [`Settings::decision_cap`] from here (106 s), however many it makes and whether the store answers or not: the driver switches a module
    /// off at 120 s, and every message of the session with it. An outcome that is cut off stays owed, and a claim that is cut off is a failed one.
    async fn deciding<T>(&self, decision: impl Future<Output = T>) -> T {
        let cap = Instant::now() + self.settings.decision_cap;
        let end = cap + self.settings.store_timeout * 2;
        DECISION.scope(Decision { cap, end }, decision).await
    }

    fn branches_by(&self) -> Instant {
        self.lock()
            .branches_by
            .unwrap_or_else(|| Instant::now() + self.settings.decision_cap / 3 * 2)
    }

    /// `share` of the time the decision has left for branches, and at least [`BRANCH_FLOOR`] (issue 1515), so a slow message store does not take a
    /// branch that is there. The floor ends with [`Settings::decision_cap`], before the driver's limit.
    fn branch_time(&self, share: impl FnOnce(Duration) -> Duration) -> Duration {
        let (by, now) = (self.branches_by(), Instant::now());
        let end = by + self.settings.decision_cap / 3;
        let floor = BRANCH_FLOOR.min(end.saturating_duration_since(now));
        share(by.saturating_duration_since(now)).max(floor)
    }

    /// Issue 1510: downloads the bundles of the messages `ids` side by side. All of them have three quarters of the time the decision has left,
    /// so git has the rest; one that is not here by then is given up, and only its own message goes out without its branch. The bundle of a
    /// pending stage is not given up: its download goes on beside the run ([`Download::Late`], issue 1515). A message that brings in none, or
    /// whose stage failed already, is not among the answers.
    async fn download_branches(&self, ids: &[&str]) -> Downloads {
        let time = self.branch_time(|left| left / 4 * 3);
        let one = |id: &str| {
            let id = id.to_string();
            // A bundle that was late before is not waited for again: it is here now, or the message goes back at once.
            let late = self.lock().fetching.get(&id).is_some_and(|f| f.late);
            let time = if late { Duration::ZERO } else { time };
            async move {
                let got = match tokio::time::timeout(time, self.download_of(&id)).await {
                    Ok(got) => got?,
                    Err(_) => {
                        let why = format!("the bundle had not arrived after {} s", time.as_secs());
                        if self.lock().fetching.contains_key(&id) {
                            Download::Late(why)
                        } else {
                            Download::Failed(why)
                        }
                    }
                };
                Some((id, got))
            }
        };
        let all = side_by_side(ids.iter().map(|id| one(id)).collect()).await;
        all.into_iter().flatten().collect()
    }

    /// The download of message `id`'s bundle; `None` for a message with none to download.
    async fn download_of(&self, id: &str) -> Option<Download> {
        let f = self.branch_fetch.get()?;
        if let Some(b) = self.store.staged_branch(id) {
            return Some(match self.download(f, id, &b.key).await {
                Ok(dest) => Download::Here(dest),
                Err(why) => Download::Failed(why),
            });
        }
        let s = self.store.fetch_stage(id)?;
        if s.state == FetchStageState::Failed {
            return None;
        }
        let mut got = {
            let mut st = self.lock();
            // The object was not there at the last look, or its read failed for a moment: this look reads it again.
            let again = |f: &Fetching| matches!(&*f.got.borrow(), Some(Download::NotYet(_)));
            if st.fetching.get(id).is_none_or(again) {
                let (got, task) = start_download(f, id, &s);
                let now = Instant::now();
                let old = st.fetching.remove(id);
                let new = Fetching {
                    stage: s,
                    got,
                    task,
                    since: old.as_ref().map_or(now, |o| o.since),
                    look_at: now,
                    looks: old.as_ref().map_or(0, |o| o.looks),
                    unclaimed: 0,
                    git_tries: old.as_ref().map_or(0, |o| o.git_tries),
                    late: old.as_ref().is_some_and(|o| o.late),
                };
                st.fetching.insert(id.to_string(), new);
            }
            st.fetching.get(id)?.got.clone()
        };
        let done = match got.wait_for(Option::is_some).await {
            Ok(d) => d.clone(),
            Err(_) => None,
        };
        Some(done.unwrap_or_else(|| Download::NotYet("the download ended".to_string())))
    }

    /// The download of message `id` out of `downloads`, or made now.
    async fn downloaded(&self, id: &str, downloads: &mut Downloads) -> Download {
        let got = match downloads.remove(id) {
            Some(got) => Some(got),
            None => self.download_branches(&[id]).await.remove(id),
        };
        got.unwrap_or_else(|| Download::Failed("it has no staged bundle".to_string()))
    }

    /// The bundle of message `id` downloaded with the run's credentials into agentd's private folder.
    async fn download(&self, f: &BranchFetch, id: &str, key: &str) -> Result<PathBuf, String> {
        let expected = harness_protocol::store::s3::message_fetch_bundle_key(&f.run_id, id);
        if key != expected {
            return Err(format!("the staged bundle is not at {expected}"));
        }
        let creds = f
            .creds
            .current()
            .await
            .map_err(|e| format!("no credentials ({e})"))?;
        let dir = f.agent_data.join(crate::direct::fetch_branches::DIR);
        std::fs::create_dir_all(&dir).map_err(|e| format!("the bundle folder: {e}"))?;
        let dest = crate::direct::fetch_branches::message_bundle_path(&f.agent_data, id);
        let objects = crate::s3::S3Objects::new(f.region.clone(), f.s3_endpoint.clone());
        let uri = harness_protocol::direct::s3::uri(&f.bucket, key);
        objects
            .get_to_file_retrying(&uri, &creds, &dest, 2, f.upload_retry_pause)
            .await
            .map_err(|e| {
                let _ = std::fs::remove_file(&dest);
                format!("the bundle could not be read ({e})")
            })?;
        Ok(dest)
    }

    /// Fetches the downloaded bundle into the clone and gives the clone's git folder back to the engine's user, also when the fetch was given
    /// up. `more` other bundles of the decision wait for git, and each has its share of the time that is left (issue 1510). The outer error is
    /// the reason of a fetch that ran out of its time: the bundle is still there (issue 1515).
    async fn place_downloaded(
        &self,
        f: &BranchFetch,
        id: &str,
        branch: &str,
        dest: &std::path::Path,
        more: usize,
    ) -> Result<Result<(), String>, String> {
        let of = u32::try_from(more + 1).unwrap_or(u32::MAX);
        let share = self.branch_time(|left| left / of);
        let place = crate::direct::fetch_branches::place_one(&f.repo, dest, id, branch);
        let placed = tokio::time::timeout(share, place)
            .await
            .map_err(|_| format!("git had not fetched the bundle after {} s", share.as_secs()));
        if let Some(owner) = f.owner {
            crate::engine::chown_tree(&[f.repo.join(".git").as_path()], owner).await;
        }
        placed
    }

    /// Protocol 1.90.0 (issue 1393): the line before the text of a message whose branch the repo-gateway stages off the request path. A stage
    /// stored failed is said with its sentence and nothing is read. Otherwise the object at the stage's key is read once: a bundle is fetched
    /// into the clone ([`fetched_line`] with the tip the clone now names), the gateway's failure text is said with its reason
    /// ([`unfetched_head`]), and so is a read that failed for any other reason than a missing key (a refused access: the bucket's 403).
    /// The object is not there yet (404), or it takes longer than this decision waits: the message is not sent (the caller keeps it back).
    async fn fetch_stage(
        &self,
        id: &str,
        s: &harness_protocol::messages::MessageFetchStage,
        downloads: &mut Downloads,
    ) -> StageLine {
        use harness_protocol::messages::FetchStageState;
        let done = match (s.state, self.branch_fetch.get()) {
            (FetchStageState::Failed, _) => Err(s
                .detail
                .clone()
                .unwrap_or_else(|| "the repo-gateway could not stage it".to_string())),
            (_, None) => Err("the session has no clone to fetch into".to_string()),
            (_, Some(f)) => match self.read_stage(f, id, s, downloads).await {
                StageRead::Landed(r) => r,
                StageRead::NotYet(why) => {
                    self.log(&format!(
                        "message {id}: the branch {} is not staged yet ({why}); the message waits for it",
                        s.branch
                    ));
                    return StageLine::Staging;
                }
                StageRead::Late(why) => {
                    self.log(&format!(
                        "message {id}: the branch {} takes longer ({why}); the messages behind it go first and the module looks again",
                        s.branch
                    ));
                    return StageLine::Late;
                }
            },
        };
        // The message goes out now, with its branch or with the reason: its download is over.
        self.lock().fetching.remove(id);
        match done {
            Ok(sha) => {
                self.log(&format!(
                    "message {id}: branch {} fetched into the clone as origin/{}",
                    s.branch, s.branch
                ));
                StageLine::Line(
                    fetched_line(&s.branch, &sha),
                    (FetchStageState::Ready, None),
                )
            }
            Err(why) => {
                let why = crate::direct::classify::scrub_detail(&why)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                self.log(&format!(
                    "message {id}: branch {} not fetched: {why}",
                    s.branch
                ));
                StageLine::Line(
                    format!("{} {why}.", unfetched_head(&s.branch)),
                    (FetchStageState::Failed, Some(why)),
                )
            }
        }
    }

    /// One read of the object at a stage's key: `Landed(Ok)` is the tip fetched into the clone, `Landed(Err)` the reason the branch cannot be
    /// fetched (the gateway's failure text, a bundle git refuses, a key that is not the message's, a key that is there and whose read is
    /// refused), `NotYet` an object that is not there yet or a read that may be answered a moment later ([`stage_wait`]), `Late` (issue 1515) a
    /// download, or git's fetch of the bundle, that takes longer than this decision waits.
    async fn read_stage(
        &self,
        f: &BranchFetch,
        id: &str,
        s: &harness_protocol::messages::MessageFetchStage,
        downloads: &mut Downloads,
    ) -> StageRead {
        let dest = match self.downloaded(id, downloads).await {
            Download::Here(dest) => dest,
            Download::NotYet(why) => return StageRead::NotYet(why),
            Download::Late(why) => return StageRead::Late(why),
            Download::Failed(why) => return StageRead::Landed(Err(why)),
        };
        let mut too_slow = None;
        let landed = async {
            let bytes = std::fs::read(&dest).map_err(|e| format!("the bundle: {e}"))?;
            if let Err(why) = harness_protocol::messages::stage_object_of(&bytes) {
                let _ = std::fs::remove_file(&dest);
                return Err(why);
            }
            let placed = self
                .place_downloaded(f, id, &s.branch, &dest, for_git(downloads))
                .await;
            placed.unwrap_or_else(|why| {
                too_slow = Some(why.clone());
                Err(why)
            })?;
            let at = format!("refs/remotes/origin/{}", s.branch);
            crate::workspace::git_with_env(&f.repo, &["rev-parse", &at], &[])
                .await
                .map(|out| out.trim().to_string())
                .map_err(|e| e.to_string())
        };
        let landed = landed.await;
        // git ran out of its time: a later decision lets it try the same bundle again, a limited number of times.
        if let (Some(why), Some(b)) = (too_slow, self.lock().fetching.get_mut(id)) {
            b.git_tries += 1;
            if b.git_tries < GIT_TRIES {
                return StageRead::Late(why);
            }
        }
        StageRead::Landed(landed)
    }

    /// Issue 1354: what a claimed message does when the claim brought a check result, on every run that has the check state
    /// ([`MessagesHook::hold_checks`], every run of this build): a pass for the candidate releases the hold, any other pass is stale, and both post `check-taken` and send no prompt;
    /// a fail goes out as the prompt [`crate::direct::check_hold::failed_prompt`] makes. Each records one `check-result` event, which
    /// names no log reference.
    async fn check_path(&self, m: &Message) -> CheckPath {
        let (Some(hold), Some(check)) = (self.checks.get(), self.store.check_of(&m.id)) else {
            return CheckPath::NotACheck;
        };
        let (taken, number) = hold.take(&m.id, &check);
        if let Some(rec) = self.wiring.get().and_then(|w| w.events.as_ref()) {
            rec.record(
                EventType::TurnProgress,
                serde_json::json!({
                    "turn": DIRECT_TURN,
                    "kind": harness_protocol::direct::PROGRESS_CHECK_RESULT,
                    "messageId": m.id,
                    "roundId": check.round_id,
                    "headSha": check.head_sha,
                    "outcome": check.outcome.word(),
                    "hold": number,
                    "taken": taken.word(),
                }),
            );
        }
        self.log(&format!(
            "message {} is the check result of round {} on {}: {}",
            m.id,
            check.round_id,
            check.head_sha,
            taken.word()
        ));
        if taken.prompts() {
            return CheckPath::Prompt(crate::direct::check_hold::failed_prompt(&m.text, &check));
        }
        self.lock().take_over(&m.id);
        if let Err(e) = self
            .call("check-taken", || self.store.check_taken(&m.id))
            .await
        {
            self.owe_or_log(
                Owed::CheckTaken(m.id.clone()),
                &format!("taking message {} as a check result", m.id),
                &e,
            );
        }
        CheckPath::Taken
    }

    /// Keeps message `m` back in `staging` while its branch is being staged (its claim was given back): a message already there keeps its
    /// place, the head `staging_step` just took back goes back to the front, and any other message goes behind those sent before it. The pause before the next
    /// look doubles for the same message, up to `store_timeout`.
    fn keep_for_stage(&self, m: &Message) {
        self.keep_staged(m.notice());
    }

    /// [`Inner::keep_for_stage`] for the notice of the message.
    fn keep_staged(&self, mut n: Notice) {
        n.mode = Mode::Next;
        let mut st = self.lock();
        if st.staging.iter().any(|s| s.id == n.id) {
            return;
        }
        st.stage_pause = if st.stage_for.as_deref() == Some(n.id.as_str()) {
            (st.stage_pause * 2).min(self.settings.store_timeout)
        } else {
            self.settings.retry_pause
        };
        st.stage_for = Some(n.id.clone());
        st.stage_look_at = Instant::now() + st.stage_pause;
        // The head that `staging_step` just took back goes back to the front, ahead of the messages sent after it. Issue 1515: any other one goes
        // behind those sent before it, also when it was claimed before them (a message sent as `now`).
        let head = st.stage_head.as_deref() == Some(n.id.as_str());
        if head {
            st.stage_head = None;
        }
        let after = |s: &Notice| s.seq > n.seq || (head && s.seq == n.seq);
        let at = st.staging.iter().position(after);
        let at = at.unwrap_or(st.staging.len());
        st.staging.insert(at, n);
    }

    /// Issue 1515: keeps the message of `n`, whose claim was given back or failed, until its late bundle is here ([`Inner::late_step`]).
    fn keep_late(&self, mut n: Notice) {
        let pause = self.settings.store_timeout / 4;
        let mut st = self.lock();
        if let Some(b) = st.fetching.get_mut(&n.id) {
            b.look_at = Instant::now() + pause;
            b.late = true;
        }
        if !st.late.iter().any(|l| l.id == n.id) {
            n.mode = Mode::Next;
            st.late.push_back(n);
        }
    }

    /// Whether message `id` waits for its branch: its download began, or its stage is pending.
    fn waits_for_branch(&self, id: &str) -> bool {
        self.lock().fetching.contains_key(id)
            || (self.store.staged_branch(id).is_none()
                && self
                    .store
                    .fetch_stage(id)
                    .is_some_and(|s| s.state == FetchStageState::Pending))
    }

    /// Issue 1515: the claim of `n`, a message that waits for its branch, failed, or that of another message did at the look at `n` (`own` is false,
    /// issue 1519). It is held, so a store that fails for a moment does not end the run over it, and it keeps its place: a late one goes back to `late`, which holds nobody up, and any other one to the front of `staging`
    /// (behind only what was sent before it), so no message sent after it goes out first. After [`CLAIM_TRIES`] failures in a row this session gives it up and says so to the user. A failed
    /// claim that was applied is found by [`Inner::reconcile`]: the message is taken over, or its claim goes back once it was given up. `true`: it waits
    /// no more, because it was given up or another path took it while the claim was out.
    fn claim_failed(&self, n: Notice, own: bool) -> bool {
        let mut st = self.lock();
        if st.carries(&n.id) {
            return true;
        }
        let failed = st.claims_failed.entry(n.id.clone()).or_default();
        *failed += 1;
        // The pause before the next look doubles with each failure, however many messages wait.
        let pause = self.settings.retry_pause * (1 << (*failed - 1).min(16));
        let last = *failed >= CLAIM_TRIES;
        if !own {
            *st.claims_failed_elsewhere.entry(n.id.clone()).or_default() += 1;
        }
        if last {
            let id = n.id.clone();
            st.claims_failed.remove(&id);
            let elsewhere = st.claims_failed_elsewhere.remove(&id).unwrap_or(0);
            st.fetching.remove(&id);
            // A later hand-out of it is a repeat.
            st.queue.adopt(&id);
            st.given_up.push(n);
            drop(st);
            self.notice_given_up(&id, elsewhere);
            return true;
        }
        let late = st.fetching.get(&n.id).is_some_and(|b| b.late);
        if !late {
            st.stage_head = Some(n.id.clone());
        }
        drop(st);
        if late {
            self.keep_late(n);
        } else {
            self.keep_staged(n);
            let mut st = self.lock();
            st.stage_pause = pause.min(self.settings.store_timeout).max(st.stage_pause);
            st.stage_look_at = Instant::now() + st.stage_pause;
        }
        false
    }

    /// Issue 1515: looks at the late bundles whose pause is over, without waiting for one. A message whose bundle is here (or cannot be had)
    /// goes back to the queue, where its place is by the order the messages were sent in, and the next claim takes it. A read that failed for a
    /// moment is made again. After [`LATE_LOOKS`] looks the download is given up and the message goes out with that reason. A message sent
    /// before this one that still waits in `staging` stays ahead of it.
    fn late_step(&self) {
        let pause = self.settings.store_timeout / 4;
        let mut st = self.lock();
        let st = &mut *st;
        let first = st.staging.front().map_or(u64::MAX, |n| n.seq);
        let now = Instant::now();
        let mut keep = VecDeque::new();
        for n in std::mem::take(&mut st.late) {
            let Some(b) = st.fetching.get_mut(&n.id) else {
                st.queue.requeue(n);
                continue;
            };
            if b.look_at > now || n.seq > first {
                keep.push_back(n);
                continue;
            }
            b.looks += 1;
            b.unclaimed += 1;
            b.look_at = now + pause;
            let got = b.got.borrow().clone();
            if matches!(got, Some(Download::Here(_) | Download::Failed(_))) {
                st.queue.requeue(n);
            } else if b.looks >= LATE_LOOKS {
                b.task.abort();
                let why = format!(
                    "the bundle had not arrived after {} s",
                    now.saturating_duration_since(b.since).as_secs()
                );
                b.got = watch::channel(Some(Download::Failed(why))).1;
                st.queue.requeue(n);
            } else {
                if let (Some(Download::NotYet(why)), Some(f)) = (got, self.branch_fetch.get()) {
                    // An object that is not there is a stage at work, which a message waits for as long as the run lasts, as in `staging`: the
                    // looks start again. A read that fails for a moment is a late bundle still.
                    if why.ends_with(NO_KEY) || why.ends_with(NOT_LISTED) {
                        (b.looks, b.since) = (0, now);
                    }
                    (b.got, b.task) = start_download(f, &n.id, &b.stage);
                }
                if b.unclaimed >= LATE_CLAIMS {
                    b.unclaimed = 0;
                    st.queue.requeue(n);
                } else {
                    keep.push_back(n);
                }
            }
        }
        st.late = keep;
    }

    /// The look at the message kept back for its stage: `true` while it is not yet time to look (no message goes out before it: the order of the
    /// messages is kept), `false` when nothing is kept back or the pause is over, in which case the message goes back to the head of the queue
    /// and the next claim takes it. The claim carries the stage as the ledger holds it now, so a stage the control plane marked failed (the
    /// repo-gateway died on every try) is seen at the look, and the message is read again at its key; `dispatch` keeps it back once more when
    /// the object is still not there.
    async fn staging_step(&self) -> bool {
        let mut st = self.lock();
        if st.staging.is_empty() {
            return false;
        }
        if st.stage_look_at > Instant::now() {
            return true;
        }
        if let Some(head) = st.staging.pop_front() {
            st.stage_head = Some(head.id.clone());
            st.queue.requeue(head);
        }
        false
    }

    /// Whether nothing goes out now because the head of `staging` waits: [`Inner::staging_step`], once the late bundles were looked at (issue
    /// 1515). A message sent before that head, whose late bundle came, goes out.
    async fn waits_for_stage(&self) -> bool {
        self.late_step();
        if !self.staging_step().await {
            return false;
        }
        let st = self.lock();
        let head = st.staging.front().map_or(0, |n| n.seq);
        st.queue.peek().is_none_or(|n| n.seq >= head)
    }

    /// The pause before the module looks again at a message it keeps back for its stage or its late bundle, while the run can still use the message: `None`
    /// when nothing is kept back, the user cancelled, the run is closing or sealed, or the allowance or the time left no longer lets a
    /// message go out (the seal then rejects it and names it).
    fn staging_hold(&self) -> Option<Duration> {
        if !self.usable() || self.cancelled() {
            return None;
        }
        let st = self.lock();
        if (st.staging.is_empty() && st.late.is_empty()) || st.sealed || st.terminal || st.closing {
            return None;
        }
        let pause = if st.staging.is_empty() {
            self.settings.store_timeout / 4
        } else {
            st.stage_pause
        };
        let left = st.deadline.map_or(Duration::MAX, |d| {
            d.saturating_duration_since(Instant::now())
        });
        (st.budget.verdict(left) == Verdict::Allowed).then_some(pause)
    }

    /// The next message to send, claimed: the interrupt's message first, then the queue. `until` is the run's deadline; `working` is what
    /// the poll said about the engine (`TurnEnd.engine_working`, always false at the seal).
    async fn next_message(&self, until: Instant, working: bool) -> Option<TurnVote> {
        self.next_message_told(until, working, true).await
    }

    /// [`Inner::next_message`]; `tell: false` writes no "could not interrupt" notice for a `now` message it sends (issue 1493: the run's
    /// first prompt, which is the soonest delivery of a message written before the engine read anything, not an interrupt that failed).
    async fn next_message_told(
        &self,
        until: Instant,
        working: bool,
        tell: bool,
    ) -> Option<TurnVote> {
        let cap = DECISION
            .try_with(|d| d.cap)
            .unwrap_or_else(|_| Instant::now() + self.settings.decision_cap);
        let mut claims_until: Option<Instant> = None;
        loop {
            // Issue 1515: each late bundle takes a part of the decision, so with one of them the decision counts from its start.
            let over = !self.lock().late.is_empty()
                && Instant::now() >= self.branches_by() + self.settings.decision_cap / 3;
            if over || Instant::now() >= cap {
                self.log("the decision took too long; the rest waits for the next turn end");
                return None;
            }
            let ready = self.lock().ready.pop_front();
            if let Some(m) = ready {
                let id = m.id.clone();
                if let Some(v) = self.dispatch(m, until, working).await {
                    // Issue 1493: a `now` message the interrupt flow left here goes out without an interrupt: the user is told now.
                    if self.lock().untold.remove(&id) && tell {
                        self.notice("could not interrupt; delivered after this turn", &id);
                    }
                    return Some(v);
                }
                continue;
            }
            // Protocol 1.90.0 (issue 1393): a message whose branch is still being staged goes first and waits for it; none goes before it.
            if self.waits_for_stage().await {
                return None;
            }
            let left = until.saturating_duration_since(Instant::now());
            // Out of time: what waits is dealt with by the seal, which says why.
            if self.lock().budget.verdict(left) == Verdict::TooLate {
                return None;
            }
            let Some(n) = self.lock().queue.take_next() else {
                // Nothing is queued. An interrupt that is claiming a message right now has already taken it out of the queue: wait for
                // that claim (bounded) so the message it is claiming is seen by this turn end and not lost to the seal.
                let bound = *claims_until
                    .get_or_insert_with(|| Instant::now() + self.settings.store_timeout * 2);
                if self.claiming.load(Ordering::SeqCst) > 0 && Instant::now() < bound {
                    let _ =
                        tokio::time::timeout(Duration::from_millis(50), self.claim_done.notified())
                            .await;
                    continue;
                }
                return None;
            };
            if self.cancelled() {
                return None;
            }
            if self.lock().budget.verdict(left) == Verdict::ContinuationLimit {
                // The allowance is spent: the message is refused for it without a claim; while the run holds for a check it is claimed, given
                // back and rejected (`reject_unclaimed_for_limit`), so its history shows `dispatching` and `released` before `rejected`.
                self.reject_unclaimed_for_limit(&n).await;
                self.log(&format!(
                    "message {} not sent: the continuation allowance is spent",
                    n.id
                ));
                continue;
            }
            let epoch = self.sync_epoch().await?;
            match self.claim(&n, &epoch).await {
                Ok(Some(m)) => {
                    let id = m.id.clone();
                    if let Some(v) = self.dispatch(m, until, working).await {
                        // A message that is still `now` here interrupted nothing: no prompt was open when it came and none
                        // opened after it (the engine was working through the goal plugin's follow-up rounds; issue 1493: one that came
                        // between two prompts interrupts the next prompt instead). Nothing was cancelled for it, at the first ask of a
                        // stop as at a later one, and the user is told in the words of every other interrupt that could not cancel (a
                        // demoted message is `next` by now and was told then).
                        if n.mode == Mode::Now && tell {
                            self.notice("could not interrupt; delivered after this turn", &id);
                        }
                        return Some(v);
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    // The store cannot answer: the message stays eligible there and here, and the run is not held for it, but for one that waits
                    // for its branch (issue 1515, [`Inner::claim_failed`]).
                    self.failed(&format!("claim of {}", n.id), &e);
                    if !self.waits_for_branch(&n.id) {
                        self.lock().queue.requeue(n);
                        // A message that this look took back to the queue for its branch was not asked for: it waits again, and the look counts
                        // as a failed one, so a store that keeps failing does not hold the run open for it.
                        let queued = self.lock().queue.ids();
                        for id in queued.iter().filter(|id| self.waits_for_branch(id)) {
                            let waits = self.lock().queue.take(id);
                            if let Some(waits) = waits {
                                self.claim_failed(waits, false);
                            }
                        }
                    } else if self.claim_failed(n, true) {
                        // It holds up no other message, or it is in `ready`.
                        continue;
                    }
                    return None;
                }
            }
        }
    }

    /// After a claim whose answer may have been lost: asks the control plane what this agentd holds in `dispatching` (a claim without an id)
    /// and takes over what it does not know. A message it never sent and that was claimed in the current session is queued to go out
    /// (`ready`); one claimed in an older session is given back, and the control plane holds it for the user to confirm. Nothing the module
    /// already handles is touched. A failed question leaves the doubt for the next try.
    ///
    /// Issue 1507: with `hands_over` (the close of a session that hands the run over) a pending message this question claimed just now goes
    /// back at once: it was on no way to the engine, and the next session takes it. So does one of an earlier claim whose answer was lost
    /// once the driver said that its engine session is over: this module never sent it.
    async fn reconcile(&self, quick: bool, hands_over: bool) {
        let epoch = {
            let st = self.lock();
            if !st.claim_unsure && !st.first_open {
                return;
            }
            let Some(epoch) = st.epoch.clone() else {
                return;
            };
            epoch
        };
        let held = match self
            .attempt(quick, "held", || self.store.held(&epoch))
            .await
        {
            Ok(h) => h,
            Err(e) => {
                self.failed("asking what the agent holds", &e);
                return;
            }
        };
        let known: HashSet<String> = {
            let mut st = self.lock();
            st.claim_unsure = false;
            st.first_open = false;
            let mut k: HashSet<String> = st.handled.clone();
            k.extend(st.ready.iter().map(|m| m.id.clone()));
            k.extend(st.voted.iter().map(|m| m.id.clone()));
            k.extend(st.sent.iter().map(|s| s.id.clone()));
            k.extend(st.owed.iter().map(|o| o.id().to_string()));
            k
        };
        for h in held {
            if known.contains(&h.message.id) {
                continue;
            }
            let id = h.message.id.clone();
            // Issue 1515: a message this session gave up stays pending for the next one.
            let given_up = self.lock().given_up.iter().any(|n| n.id == id);
            if given_up || (hands_over && (!h.redelivered || self.lock().driver_ended)) {
                self.hand_back(&id, quick).await;
                continue;
            }
            // The decision is taken under the lock; the call to the control plane is made after it.
            let adopt = {
                let mut st = self.lock();
                // The review of issue 1493: two questions may meet (the job of the first prompt and a seal): a message the other one took
                // meanwhile is not taken twice.
                if st.carries(&id) {
                    continue;
                }
                // A hand-out read before this take-over may still name the message; it is a repeat.
                st.queue.adopt(&id);
                if h.current_session && st.epoch.as_deref() == Some(epoch.as_str()) {
                    st.stats.claims += 1;
                    // Issue 1515: it is claimed, so it waits for its branch no more; the next decision says where it waits, if it still has to.
                    st.staging.retain(|n| n.id != id);
                    st.late.retain(|n| n.id != id);
                    st.ready.push_back(h.message);
                    true
                } else {
                    false
                }
            };
            if adopt {
                self.log(&format!(
                    "message {id} was claimed and its answer lost; it is taken over"
                ));
            } else {
                self.log(&format!(
                    "message {id} was claimed in an earlier session; the claim is given back"
                ));
                self.give_back(&id).await;
            }
        }
    }

    /// Issue 1257: before the run's first prompt, with no hand-out yet: the claim without an id ([`MessageStore::held`]) claims the next
    /// message pending in this session, and a message of the current session that the module does not know goes to `ready`, the way
    /// [`Inner::reconcile`] takes one over. A claimed message of another session is given back. A failed question is a claim whose answer
    /// may be lost: the job of the first prompt that opens asks again (the review of issue 1493), and so does the seal. Returns the ids it
    /// took into `ready` of which no hand-out had come (the model question of the review of issue 1493: such a message's model switch may
    /// not have come either).
    /// Issue 1507: `most` is how many pending messages the question claims.
    async fn adopt_first(&self, epoch: &str, most: u8) -> Vec<String> {
        let held = match self
            .quick("held", || self.store.held_up_to(epoch, most))
            .await
        {
            Ok(h) => h,
            Err(e) => {
                {
                    let mut st = self.lock();
                    st.claim_unsure = true;
                    st.first_unsure = true;
                }
                self.failed("asking for a message before the first prompt", &e);
                return Vec::new();
            }
        };
        let mut unseen = Vec::new();
        for h in held {
            let id = h.message.id.clone();
            let adopt = {
                let mut st = self.lock();
                if st.handled.contains(&id) || st.ready.iter().any(|m| m.id == id) {
                    continue;
                }
                let new = !st.queue.knows(&id);
                // The review of issue 1493: an events answer read before this claim may still name the message, and its hand-out may
                // come after this prompt went out; the queue takes it as a repeat, so it never interrupts the prompt that carries it.
                st.queue.adopt(&id);
                if h.current_session && st.epoch.as_deref() == Some(epoch) {
                    st.stats.claims += 1;
                    st.ready.push_back(h.message.clone());
                    if new {
                        unseen.push(id.clone());
                    }
                    true
                } else {
                    false
                }
            };
            if adopt {
                // Issue 1493: the claim is in the log, so a message that waits after it can be followed.
                self.log(&format!(
                    "message {id} ({}) was claimed before the first prompt",
                    h.message.mode.as_str()
                ));
            } else {
                self.give_back(&id).await;
            }
        }
        unseen
    }

    /// Issue 1507: before the first prompt of a later session, claims what waits: up to one claim's messages the control plane picks (those
    /// sent as `now` first; that claim also makes each other one that was sent as `now` name itself so in the hand-out) and every message a
    /// hand-out named ([`Inner::claim_queued`]). A hand-out from before that claim names each as `next`, and only its claim says how it was
    /// sent. `None`: no session. Returns what [`Inner::adopt_first`] returns.
    async fn claim_waiting(&self) -> Option<Vec<String>> {
        let epoch = self.sync_epoch().await?;
        let unseen = self
            .adopt_first(&epoch, harness_protocol::messages::MAX_CLAIM_BATCH)
            .await;
        self.claim_queued(&epoch).await;
        Some(unseen)
    }

    /// Issue 1507: claims every message a hand-out named, for the first prompt of a later session. A notice leaves the queue when its claim
    /// was answered.
    async fn claim_queued(&self, epoch: &str) {
        loop {
            let Some(n) = self.lock().queue.peek().cloned() else {
                break;
            };
            if self.cancelled() {
                break;
            }
            match self.claim(&n, epoch).await {
                Ok(m) => {
                    let mut st = self.lock();
                    st.queue.adopt(&n.id);
                    if let Some(m) = m
                        && !st.carries(&m.id)
                    {
                        st.ready.push_back(m);
                    }
                }
                Err(e) => {
                    // The job of the first prompt asks again what the control plane holds.
                    self.lock().first_unsure = true;
                    self.failed(&format!("claim of {}", n.id), &e);
                    break;
                }
            }
        }
    }

    /// Issue 1507: what the first prompt of a later session carries: the claimed messages in the order they were sent, each under
    /// [`later_prompt_words`], as many as fit the size of one message ([`MAX_TEXT_BYTES`]; the first always goes). One prompt runs on one
    /// model, so a second message that asks for a model does not fit either, and nothing overtakes a message that waits for its branch. What
    /// is left and was sent as `now` waits in `ready` and interrupts that prompt once it is open ([`Inner::prompt_opened`]); what is left
    /// and was sent as `next` goes back, so the user can still withdraw it, and goes out at the end of the first turn. The branches the
    /// messages bring in are downloaded side by side ([`Inner::download_branches`]), so a slow one costs its own message only.
    async fn carry_waiting(&self, prompt: &str, until: Instant) -> Option<String> {
        let mut waiting: Vec<Message> = self.lock().ready.drain(..).collect();
        waiting.sort_by_key(|m| m.seq);
        // Issue 1510: the branches of all of them side by side, before the messages are put together in their order.
        let ids: Vec<&str> = waiting.iter().map(|m| m.id.as_str()).collect();
        let mut downloads = self.download_branches(&ids).await;
        let mut carried: Vec<Message> = Vec::new();
        let mut words: Vec<String> = Vec::new();
        let mut left: Vec<Message> = Vec::new();
        let mut bytes = 0usize;
        // The place in `carried` of the message whose model the prompt runs on.
        let mut model: Option<usize> = None;
        for m in waiting {
            let asks = self.lock().switching.contains(&m.id);
            let fits = carried.is_empty()
                || (bytes + m.text.len() <= MAX_TEXT_BYTES && !(asks && model.is_some()));
            if !left.is_empty() || !self.lock().staging.is_empty() || !fits {
                left.push(m);
                continue;
            }
            if let Some((text, _)) = self.prepare(&m, until, &mut downloads).await {
                bytes += m.text.len();
                if asks {
                    model = Some(carried.len());
                }
                words.push(later_prompt_words(&text));
                carried.push(m);
            }
        }
        // A message that stays behind has its branch fetched when it goes out; the bundle of a pending stage is kept for it.
        for (id, d) in downloads {
            if let Download::Here(dest) = d
                && !self.lock().fetching.contains_key(&id)
            {
                let _ = std::fs::remove_file(dest);
            }
        }
        for m in left {
            if m.mode == Mode::Now {
                self.lock().ready.push_back(m);
            } else {
                self.give_back(&m.id).await;
                self.lock().queue.requeue(m.notice());
            }
        }
        if carried.is_empty() {
            return None;
        }
        let words = words.join("\n\n");
        let ids: Vec<&str> = carried.iter().map(|m| m.id.as_str()).collect();
        self.log(&format!(
            "message {} waited for this session; it goes out with the first prompt",
            ids.join(", ")
        ));
        let first = carried.remove(model.unwrap_or(0));
        let mut st = self.lock();
        for m in carried.iter().chain(std::iter::once(&first)) {
            st.take_over(&m.id);
        }
        st.voted_working = false;
        st.voted_prompt = Some(first_prompt_with(prompt, &words));
        st.voted = Some(first);
        st.riders = carried;
        Some(words)
    }

    /// The review of issue 1493, the model question: a message the question before the first prompt claimed while no hand-out had named
    /// it may ask for a model whose switch (`PendingControl::SwitchModel`) has not reached agentd yet: control-api stores the switch before
    /// it admits the message, and the events answer that hands it out may come after the claim. The first prompt carries the message and
    /// the driver applies only the switch of the message it carries, before that prompt (`driver::apply_requested_model`), so the message
    /// waits for its switch, as long as `switch_wait` (twice the run's events interval, at most [`MAX_SWITCH_WAIT`]), the user's cancel or
    /// the switch's arrival allow. The claim tells no model, so a message that asks for none waits that long too; one whose notice came
    /// first is not held. A wait that ends with no switch and no cancel says in one line that the message goes out on the run's model.
    async fn wait_for_switch(&self, ids: &[String]) {
        let Some(bound) = self.switch_wait.get().copied().filter(|b| !b.is_zero()) else {
            return;
        };
        let waits = |st: &Run| ids.iter().any(|id| !st.switching.contains(id));
        if ids.is_empty() || !waits(&self.lock()) {
            return;
        }
        self.log(&format!(
            "message {} waits for the model it may ask for (at most {} ms)",
            ids.join(", "),
            bound.as_millis()
        ));
        let end = Instant::now() + bound;
        while Instant::now() < end && !self.cancelled() && waits(&self.lock()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if self.cancelled() {
            // The caller sends no message.
            return;
        }
        let without: Vec<String> = {
            let st = self.lock();
            ids.iter()
                .filter(|id| !st.switching.contains(*id))
                .cloned()
                .collect()
        };
        if !without.is_empty() {
            self.log(&format!(
                "message {} waited {} ms and no model switch came; it goes out on the run's model",
                without.join(", "),
                bound.as_millis()
            ));
        }
    }

    /// Waits (bounded) for the claims an interrupt is making.
    async fn settle_claims(&self) {
        self.settle_claims_for(self.settings.store_timeout * 2)
            .await;
    }

    async fn settle_claims_for(&self, bound: Duration) {
        let end = Instant::now() + within_decision(bound);
        while self.claiming.load(Ordering::SeqCst) > 0 && Instant::now() < end {
            let _ =
                tokio::time::timeout(Duration::from_millis(50), self.claim_done.notified()).await;
        }
    }

    // ---- /now --------------------------------------------------------------------------------------------------------------------

    /// One `now` message, asked while the prompt numbered `aimed` was open. The cancel it makes must hit that prompt and no other.
    async fn interrupt_flow(self: Arc<Self>, id: String, aimed: u32) {
        let _turn = self.gate.lock().await;
        let _ = self.interrupt_for(Pick::Queued(id), aimed).await;
    }

    /// The interrupt of the prompt numbered `aimed` for one `now` message, under the gate: the one body of [`Inner::interrupt_flow`] (a
    /// notice new to the queue while a prompt is open) and of [`Inner::prompt_opened`] (issue 1493: a message that waits when a prompt
    /// opens). The allowance, the preconditions, the caps and the notices are the same for both. A queued notice is claimed; a message in
    /// `ready` is claimed already and is never claimed again. The review of issue 1493: a queued notice of a message another path holds
    /// ([`Run::carries`]) is dropped before anything else, with no notice and no interrupt spent. Returns what became of the message.
    async fn interrupt_for(&self, pick: Pick, aimed: u32) -> Interrupted {
        let Some(w) = self.wiring.get() else {
            return Interrupted::Nothing;
        };
        // The allowance decides first. When it is spent the message is refused whatever the interrupt does, so cutting the turn that is
        // running would lose its work for nothing: the message is refused at once and the turn goes on, without a claim on a run with no
        // check hold; while the run holds for a check it is claimed, given back and rejected (`reject_unclaimed_for_limit`), so its history in
        // `ham say --status` shows `dispatching` and `released` steps before `rejected`. The user is not told it will be delivered. (The time left is not known here; the turn end still refuses a message that comes too late.)
        let refused = {
            let mut st = self.lock();
            if st.sealed || st.terminal || st.user_cancel || st.closing || *w.cancel.borrow() {
                return Interrupted::Nothing;
            }
            // The review of issue 1493: a notice of a message another path claimed (the claim without an id before the first prompt, or
            // a take-over of a claim whose answer was lost) and voted, sent or put in `ready` is a late hand-out of that message. Its claim
            // would be answered `Claimed` again while the acknowledgement is under way, and its interrupt would cut the prompt that carries
            // it: it is dropped here, before the allowance and the cap, so it costs no interrupt and tells the user nothing.
            if let Pick::Queued(id) = &pick
                && st.carries(id)
            {
                st.queue.adopt(id);
                drop(st);
                self.log(&format!(
                    "message {id} was handed out again after another path took it; it interrupts nothing"
                ));
                return Interrupted::Nothing;
            }
            if st.budget.verdict(Duration::MAX) == Verdict::ContinuationLimit {
                // A message in `ready` is claimed already: it interrupts nothing, and the turn end refuses it for the limit (`dispatch`).
                let Pick::Queued(id) = &pick else {
                    return Interrupted::Nothing;
                };
                let n = st.queue.take(id);
                if n.is_some() {
                    // Counted while the queue is locked, as a claim is: a turn end or a seal that comes now waits for the refusal to reach
                    // the store.
                    self.claiming.fetch_add(1, Ordering::SeqCst);
                }
                Some(n)
            } else {
                None
            }
        };
        if let Some(n) = refused {
            if let Some(n) = n {
                self.log(&format!(
                    "message {} cannot interrupt (the continuation allowance is spent); it is refused and the turn goes on",
                    n.id
                ));
                self.reject_unclaimed_for_limit(&n).await;
                self.claiming.fetch_sub(1, Ordering::SeqCst);
                self.claim_done.notify_waiters();
            }
            return Interrupted::Nothing;
        }
        // Preconditions, read once.
        let got = {
            let mut st = self.lock();
            if st.sealed || st.terminal || st.user_cancel || st.closing || *w.cancel.borrow() {
                return Interrupted::Nothing;
            }
            // Issue 1493: the message still waits where it was found; one another path took meanwhile is not this interrupt's.
            let id = pick.id().to_string();
            let waits = match &pick {
                Pick::Queued(id) => st.queue.contains(id),
                Pick::Ready(id) => st.ready.iter().any(|m| m.id == *id),
            };
            if !waits {
                return Interrupted::Nothing;
            }
            let cap = self.interrupt_cap.load(Ordering::SeqCst);
            let why = if st.interrupts >= cap {
                Some(format!("the {cap} interrupts of the session are spent"))
            } else if st.quarantined {
                Some("the engine was replaced after a cancel it did not answer".to_string())
            } else if st.cancel_unsafe {
                Some("the engine's cancel is not safe in this session".to_string())
            } else if st.interrupting.is_some() {
                Some("another interrupt is under way".to_string())
            } else {
                None
            };
            if let Some(why) = why {
                // It cannot interrupt: it goes out at the next turn end, as a next message (a queued one at the head of the queue), and the
                // user is told in the words of an interrupt the engine did not answer.
                match &pick {
                    Pick::Queued(id) => st.queue.demote(id),
                    Pick::Ready(id) => {
                        if let Some(m) = st.ready.iter_mut().find(|m| m.id == *id) {
                            m.mode = Mode::Next;
                        }
                    }
                }
                drop(st);
                self.log(&format!(
                    "message {id} cannot interrupt ({why}); it is delivered after this turn"
                ));
                self.notice("could not interrupt; delivered after this turn", &id);
                return Interrupted::Refused;
            }
            // Counted while the queue is still locked: a turn end that finds the queue (and `ready`) empty then sees this claim.
            let got = match &pick {
                Pick::Queued(id) => st.queue.take(id).map(Got::Claim),
                Pick::Ready(id) => st
                    .ready
                    .iter()
                    .position(|m| m.id == *id)
                    .and_then(|at| st.ready.remove(at))
                    .map(Got::Claimed),
            };
            let Some(got) = got else {
                return Interrupted::Nothing;
            };
            self.claiming.fetch_add(1, Ordering::SeqCst);
            got
        };
        let (claimed, notice) = match got {
            Got::Claim(notice) => match self.sync_epoch().await {
                Some(epoch) => (self.claim(&notice, &epoch).await, Some(notice)),
                None => (Ok(None), Some(notice)),
            },
            Got::Claimed(m) => (Ok(Some(m)), None),
        };
        let done = match claimed {
            Ok(Some(m)) => self.place_interrupt(w, m, aimed).await,
            Ok(None) => Interrupted::Nothing,
            Err(e) => {
                if let Some(notice) = notice {
                    self.failed(&format!("claim of {}", notice.id), &e);
                    // The review of issue 1493: a message another path took while this claim was out is not put back.
                    let mut st = self.lock();
                    if st.carries(&notice.id) {
                        st.queue.adopt(&notice.id);
                    } else {
                        st.queue.requeue(notice);
                    }
                }
                Interrupted::Nothing
            }
        };
        self.claiming.fetch_sub(1, Ordering::SeqCst);
        self.claim_done.notify_waiters();
        done
    }

    /// The claimed message `m` of an interrupt aimed at the prompt numbered `aimed`: the cancel of that prompt with `m` at the front of
    /// `ready` (the turn end of the interrupt sends it, [`Inner::after_interrupt`]), or, when it may not cut that prompt, `m` in `ready` for
    /// the turn end, or its claim given back while its branch is staged. The review of issue 1493: a claim that comes back for a message
    /// another path took while it was out ([`Run::carries`]) is the same delivery and is dropped. Returns what became of the message.
    async fn place_interrupt(&self, w: &Wiring, m: Message, aimed: u32) -> Interrupted {
        let id = m.id.clone();
        let kept = m.notice();
        // Protocol 1.90.0 (issue 1393): the branch the message brings in is still being staged (its stage is pending and no bundle
        // is staged at once), read before the lock: the stores answer it from the claim.
        let stage_pending = self.store.staged_branch(&id).is_none()
            && self
                .store
                .fetch_stage(&id)
                .is_some_and(|s| s.state == harness_protocol::messages::FetchStageState::Pending);
        let mut held_for_stage = false;
        let mut done = Interrupted::Nothing;
        {
            let mut st = self.lock();
            if st.carries(&id) {
                // The review of issue 1493: another path voted, sent or took over this message while the claim was out; the store answered
                // this claim `Claimed` again because the acknowledgement had not reached it. It is the same delivery: nothing is placed.
                st.queue.adopt(&id);
                drop(st);
                self.log(&format!(
                    "message {id} was claimed again while another path holds it; it interrupts nothing"
                ));
                return Interrupted::Nothing;
            }
            if st.terminal || st.sealed || st.user_cancel || st.closing {
                // The run ended while the claim was out: the close fails it as not sent.
                st.ready.push_back(m);
            } else if st.prompt_no != aimed {
                // The prompt the user saw has ended and another has started: a cancel now would hit the other one. Nothing was
                // cancelled for it. Issue 1493: the job of the prompt that is open now looks next (it waits for the gate held here) and may
                // interrupt that prompt for it; the user is told when it goes out without an interrupt. The mark is set in the step that
                // puts the message in `ready`: a turn end that takes it a moment later finds the mark.
                st.untold.insert(id.clone());
                st.ready.push_front(m);
                drop(st);
                self.log(&format!(
                    "message {id} claimed; a later prompt is open than the one it was aimed at; it may interrupt that prompt, or it goes out at the turn end"
                ));
            } else if self
                .store
                .check_of(&id)
                .is_some_and(|c| c.outcome == harness_protocol::messages::CheckOutcome::Passed)
            {
                // Issue 1354: a pass sends no prompt, so cutting the running turn (its shell killed, an interrupt spent) would take it
                // for nothing: it waits in ready for the turn end, where the check path takes it.
                st.ready.push_front(m);
                drop(st);
                self.log(&format!(
                    "message {id} claimed; it is a passed check result, which sends no prompt, so it waits for the turn end"
                ));
            } else if stage_pending {
                // The message cannot go out before its bundle lands, so cutting the running turn would lose its work for nothing. The
                // claim goes back (below, outside the lock) and the message waits for the turn end as a next message, where `dispatch`
                // keeps it back in `staging` until its bundle lands. A message whose bundle has landed interrupts as before.
                drop(st);
                held_for_stage = true;
            } else {
                st.ready.push_front(m);
                // The check and the call are one step under the lock, so a prompt that opens in between is not the one cancelled
                // and the message cannot be taken by a turn end that is running at the same moment.
                let interrupted = st.interrupting.is_none() && w.ctl.interrupt();
                if interrupted {
                    st.interrupting = Some(id.clone());
                    // Issue 1493: it interrupts after all; the notice an earlier flow kept back for it is not owed.
                    st.untold.remove(&id);
                } else {
                    // The prompt the user saw ended while the claim was out; nothing was cancelled. Issue 1493: the job of the
                    // next prompt may still interrupt that prompt for it; the user is told when it goes out without an interrupt. The
                    // mark is set in the step that puts the message in `ready`, so a turn end that takes it finds the mark.
                    st.untold.insert(id.clone());
                }
                drop(st);
                if interrupted {
                    done = Interrupted::Cut;
                    self.log(&format!("interrupt for message {id}"));
                } else {
                    self.log(&format!(
                        "message {id} claimed; no prompt was open; it may interrupt the next prompt that opens, or it goes out at the turn end"
                    ));
                }
            }
        }
        if held_for_stage {
            self.give_back(&id).await;
            let mut n = kept;
            n.mode = Mode::Next;
            self.lock().queue.requeue(n);
            self.log(&format!(
                "message {id} claimed; its branch is being staged, so it waits for the turn end and interrupts nothing"
            ));
            self.notice("its branch is being staged; delivered after this turn", &id);
        }
        done
    }

    /// Issue 1493: the job of the prompt numbered `no`, which [`Event::PromptSent`] posts. A `now` message that still waits when a prompt
    /// opens interrupts that prompt: under the gate of the interrupt flow (a claim in flight is in `ready` by then), once the prompt is
    /// open, the first `now` message in `ready`, else the first queued `now` notice in the order they go out, that is neither demoted, a
    /// passed check result nor waiting for its branch goes through [`Inner::interrupt_for`], aimed at this prompt, and the job logs what
    /// that decided. Nothing happens for the review round's prompt, a run that is sealed, closing or cancelled, a prompt that is no longer
    /// the latest, or while an interrupt is under way. The review of issue 1493: when the question before the run's first prompt ended
    /// without an answer (`Run::first_unsure`), the job of the first prompt that opens asks the control plane first what it holds for this
    /// agentd ([`Inner::reconcile`]) and takes such a message into `ready`, so it goes by an interrupt of that prompt or at its end. When
    /// every try of that question failed, the job of the next prompt asks again.
    async fn prompt_opened(self: Arc<Self>, no: u32) {
        if !self.may_look(no) {
            return;
        }
        // Counted as a claim in flight under the lock that takes the flag: a turn end or a seal that comes meanwhile waits for it.
        let ask = {
            let mut st = self.lock();
            let ask = std::mem::take(&mut st.first_unsure) && st.claim_unsure;
            if ask {
                self.claiming.fetch_add(1, Ordering::SeqCst);
            }
            ask
        };
        if ask {
            self.log("the question before the first prompt got no answer; the control plane is asked again");
            // Issue 1493: when the first question never reached the store, the second one can take a waiting `next` message. It then goes out
            // at the end of the first turn (after a `now` message that interrupts that turn, which goes first) and cannot be withdrawn before
            // that.
            self.reconcile(false, false).await;
            {
                // Every try failed: the doubt stays, and the job of the next prompt asks again.
                let mut st = self.lock();
                st.first_unsure |= st.claim_unsure;
            }
            self.claiming.fetch_sub(1, Ordering::SeqCst);
            self.claim_done.notify_waiters();
        }
        // The prompt is open from just before its write until its answer: wait (bounded) for the write, so a cancel can hit it. The gate
        // is not held meanwhile, so an interrupt flow is not kept waiting. Whether a `now` message waits is read after the wait: one handed
        // out before the prompt was open found no prompt to interrupt in `offer`, and this job is its way to the prompt.
        let mut seen = self.prompt_seen.subscribe();
        let written = tokio::time::timeout(
            self.settings.store_timeout,
            seen.wait_for(|(written, replied)| *written >= no || *replied >= no),
        )
        .await
        .is_ok_and(|r| r.is_ok());
        if !written {
            return;
        }
        let _turn = self.gate.lock().await;
        // Under the gate a claim in flight is published: look again, at this prompt only, while it is open.
        let answered = self.prompt_seen.borrow().1 >= no;
        if answered || !self.now_waits(no) || !self.prompt_open_now() {
            return;
        }
        let pick = {
            let st = self.lock();
            let usable = |id: &str| {
                !st.demoted.contains(id)
                    && self.store.check_of(id).is_none_or(|c| {
                        c.outcome != harness_protocol::messages::CheckOutcome::Passed
                    })
                    && !(self.store.staged_branch(id).is_none()
                        && self.store.fetch_stage(id).is_some_and(|s| {
                            s.state == harness_protocol::messages::FetchStageState::Pending
                        }))
            };
            // The review of issue 1493: the queued `now` notices in the order they go out, and the first that may interrupt, so one that
            // may not (a passed check result, one that waits for its branch) leaves the next to interrupt.
            st.ready
                .iter()
                .find(|m| m.mode == Mode::Now && usable(&m.id))
                .map(|m| Pick::Ready(m.id.clone()))
                .or_else(|| {
                    st.queue
                        .nows()
                        .into_iter()
                        .find(|n| usable(&n.id))
                        .map(|n| Pick::Queued(n.id.clone()))
                })
        };
        let Some(pick) = pick else {
            return;
        };
        let id = pick.id().to_string();
        // The line says what was decided, after the caps, the allowance and the claim had their say.
        let line = match self.interrupt_for(pick, no).await {
            Interrupted::Cut => "it interrupted that prompt",
            Interrupted::Refused | Interrupted::Nothing => "it did not interrupt that prompt",
        };
        self.log(&format!(
            "message {id} waited as prompt {no} opened; {line}"
        ));
    }

    /// Issue 1493: whether the job of prompt `no` may interrupt it: the prompt is the latest and not the review round's, no interrupt is
    /// under way, and the run is not sealed, closing or cancelled.
    fn may_look(&self, no: u32) -> bool {
        if self.cancelled() {
            return false;
        }
        let st = self.lock();
        st.prompt_no == no
            && st.interrupting.is_none()
            && !st.in_round
            && !st.round_due
            && !(st.sealed || st.terminal || st.closing)
    }

    /// Issue 1493: [`Inner::may_look`], and a `now` message waits in `ready` or in the queue.
    fn now_waits(&self, no: u32) -> bool {
        self.may_look(no) && {
            let st = self.lock();
            st.queue.has_now() || st.ready.iter().any(|m| m.mode == Mode::Now)
        }
    }

    /// The stage ended because of this module's interrupt. Issue 1493: an engine that answered the prompt with the provider's error has
    /// ended it too, so the message goes out as after `cancelled`, in the same session, and the engine is not killed.
    async fn after_interrupt(&self, end: &TurnEnd<'_>, until: Instant) -> TurnVote {
        let acknowledged = matches!(
            end.raw.watched,
            Watched::Done(Ok(_) | Err(AcpError::Rpc { .. } | AcpError::EngineBlocked { .. }))
        );
        if acknowledged {
            // The engine answered the cancel. Its tools are not told: a cancel kills the shell, not what the shell started.
            let report = self.reap(true, self.settings.quiesce).await;
            if report.remaining.is_empty() && !report.unverified {
                let m = {
                    let mut st = self.lock();
                    st.interrupts += 1;
                    st.stats.interrupts += 1;
                    st.interrupting = None;
                    st.ready.pop_front()
                };
                // The engine answered the cancel and is idle: the prompt that follows is an ordinary one.
                if let Some(m) = m
                    && let Some(v) = self.dispatch(m, until, false).await
                {
                    return v;
                }
                return TurnVote::Prompt(RESUME_PROMPT_INTERRUPTED.to_string());
            }
            self.log(&reap::survived_line(&report));
            self.demote_ready();
        } else {
            self.log(
                "could not interrupt; the engine did not answer the cancel: delivered after this turn",
            );
            self.demote_ready();
        }
        {
            let mut st = self.lock();
            st.interrupting = None;
            st.quarantined = true;
        }
        self.hard_reset().await
    }

    /// An interrupt that could not cancel the turn: its message is demoted to `next`. The claim is kept (the message is not given back and
    /// so is not held by the restart that follows), the user is told, and it is sent first in the new session.
    fn demote_ready(&self) {
        let ids: Vec<String> = {
            let mut st = self.lock();
            let ids: Vec<String> = st.ready.iter().map(|m| m.id.clone()).collect();
            st.demoted.extend(ids.iter().cloned());
            ids
        };
        for id in ids {
            self.notice("could not interrupt; delivered after this turn", &id);
        }
    }

    /// One line the user sees (`turn.progress`, kind `notify`, which the terminal app shows as a notice of the run). A message is told
    /// once: a second notice for the same message is not written.
    fn notice(&self, detail: &str, message_id: &str) {
        if !self.lock().told.insert(message_id.to_string()) {
            return;
        }
        self.log(&format!("message {message_id}: {detail}"));
        if let Some(rec) = self.wiring.get().and_then(|w| w.events.as_ref()) {
            rec.record(
                EventType::TurnProgress,
                serde_json::json!({
                    "turn": DIRECT_TURN,
                    "kind": "notify",
                    "reason": "message-not-interrupted",
                    "detail": detail,
                    "messageId": message_id,
                }),
            );
        }
    }

    /// What the observer's log names of the user's messages. `None` when the engine has
    /// no such log, the file is not there, or it shrank or was replaced. One call reads at most [`RUNS_READS`] pieces (2 MiB), and the
    /// next call reads on from where this one stopped; what a call read is kept, so a log longer than one call reads is read across calls.
    /// A call that did not reach the end of the file answers `None` too: the lines a later call reads may name the message.
    fn rounds_seen(&self) -> Option<Named> {
        let path = self.wiring.get()?.rounds.clone()?;
        let mut guard = self.runs.lock().unwrap_or_else(|p| p.into_inner());
        let (reader, named) =
            guard.get_or_insert_with(|| (RoundsReader::new(path), Named::default()));
        let mut present = false;
        let mut whole = false;
        for _ in 0..RUNS_READS {
            let before = reader.offset();
            let polled = reader.poll();
            present |= polled.present;
            for line in &polled.named {
                named.note(line);
            }
            if polled.damaged {
                return None;
            }
            // A read that moved nothing found the end of the file.
            if reader.offset() == before {
                whole = true;
                break;
            }
        }
        if !(present && whole) {
            return None;
        }
        Some(named.clone())
    }

    /// The first message the engine took behind a round and cannot have read, voted again; `None` when there is none. Asked
    /// when no module says the engine works by itself (a turn end, the seal). Issue 1410 and its reviews, the identity read: a message is
    /// read exactly when an end line of the observer's log names it as the input of a run that completed with a model call ([`Named`]);
    /// each such message is settled, wherever it stands in the list. A start line, a count of lines and the end of any other run prove
    /// nothing. The first message left goes out once more, as an ordinary prompt to the idle engine, and the rest wait behind it; a
    /// message nothing could name (no log, one that cannot be read to its end, no mark on its prompt) is treated the same way, because a
    /// message read twice costs a turn and a message never read is lost. A message that cannot go out any more (the run's time, the
    /// allowance) is named to the user: "may not have been read", with what stopped it ([`Stopped`]), when a round that carried it began
    /// and did not complete, "not read" otherwise. `until` is the run's deadline.
    fn unread(&self, until: Instant) -> Option<TurnVote> {
        let now = self.rounds_seen();
        if self.lock().behind.is_empty() {
            return None;
        }
        let mut settled: Vec<String> = Vec::new();
        // The messages that cannot go out any more, each with whether a run that carried it began, and what stopped them.
        let mut dropped: Vec<(String, bool)> = Vec::new();
        let mut stopped = Stopped::Time;
        let mut vote: Option<(String, String)> = None;
        {
            let mut st = self.lock();
            let epoch = st.epoch.clone();
            let mut keep = VecDeque::new();
            for b in st.behind.drain(..) {
                if epoch.as_deref() != Some(b.session.as_str()) {
                    continue;
                }
                if read_by(now.as_ref(), &b) {
                    settled.push(b.id);
                } else {
                    keep.push_back(b);
                }
            }
            st.behind = keep;
            if let Some(front) = st.behind.front() {
                // Review of issue 1325: the log shows the engine has not read the first message left (it carried a mark and the log was
                // read), as opposed to nothing being able to say; the messages behind it wait behind it.
                let known =
                    front.known_unread || (now.is_some() && front.taken.is_some() && !front.again);
                if known {
                    for b in st.behind.iter_mut() {
                        b.known_unread = true;
                    }
                }
                let left = until.saturating_duration_since(Instant::now());
                match Stopped::of(st.budget.verdict(left)) {
                    None => {
                        if let Some(b) = st.behind.front_mut() {
                            b.again = true;
                            vote = Some((b.id.clone(), b.text.clone()));
                        }
                    }
                    Some(why) => {
                        stopped = why;
                        dropped = st
                            .behind
                            .drain(..)
                            .map(|b| {
                                let begun = in_run(now.as_ref(), &b);
                                (b.id, begun)
                            })
                            .collect();
                    }
                }
            }
        }
        for id in settled {
            self.log(&format!("message {id}: {READ_LINE}"));
        }
        for (id, begun) in dropped {
            if begun {
                self.notice_unread_in_run(&id, stopped);
            } else {
                self.notice_unread(&id, http::NOT_READ_DETAIL);
                // Review of issue 1325: the record says so too (the outcome `not-read`), posted with what the module still owes.
                self.owe_not_read(&id);
            }
        }
        let (id, text) = vote?;
        // The identity rule: rounds of the engine may well have ended; none that completed named this message.
        self.log(&format!(
            "message {id}: the engine is idle and no completed round named the message{}; the message goes out again",
            if now.is_none() {
                " (the observer's log could not be read)"
            } else {
                ""
            }
        ));
        Some(TurnVote::Prompt(text))
    }

    /// Issue 1325: the run ends. A message the engine took behind a round and did not read by then (issue 1410: no end line names it as a
    /// completed run's input, [`Inner::unread`]) can no longer go out; the turn end and the seal that would send it again are not asked
    /// when another module's stop ends the run (the goal loop's brake). Each such message is named to the user once, oldest first, and
    /// the list is emptied. A message whose run began and did not complete "may not have been read" (its record stays delivered); one the
    /// log showed unread (`Behind::known_unread`, or the log now) is named "not read" and its record is taken to never sent (the outcome
    /// `not-read`, owed and posted by the close after the acknowledgements in flight); one nothing could name "may not have been read".
    /// Issue 1507: with `hands_over` the session ends and not the run, and the words say so. A message the log showed unread has its record
    /// marked not read here too, so the next session is told it as one whose delivery is not confirmed.
    fn name_unread_at_end(&self, hands_over: bool) {
        let now = self.rounds_seen();
        if self.lock().behind.is_empty() {
            return;
        }
        let mut settled = Vec::new();
        // Each message not read, with how it is named.
        let mut unread: Vec<(String, Unread)> = Vec::new();
        {
            let mut st = self.lock();
            let epoch = st.epoch.clone();
            for b in st.behind.drain(..) {
                if epoch.as_deref() != Some(b.session.as_str()) {
                    continue;
                }
                if read_by(now.as_ref(), &b) {
                    settled.push(b.id);
                    continue;
                }
                let how = if in_run(now.as_ref(), &b) {
                    Unread::InRun
                } else if b.known_unread || (now.is_some() && b.taken.is_some() && !b.again) {
                    Unread::NotRead
                } else {
                    Unread::Unknown
                };
                unread.push((b.id, how));
            }
        }
        for id in settled {
            self.log(&format!("message {id}: {READ_LINE}"));
        }
        for (id, how) in unread {
            match how {
                Unread::NotRead => {
                    let words = if hands_over {
                        http::NOT_READ_IN_SESSION
                    } else {
                        http::NOT_READ_DETAIL
                    };
                    self.notice_unread(&id, words);
                    self.owe_not_read(&id);
                }
                _ if hands_over => self.notice_unread_in_run(&id, Stopped::SessionEnded),
                Unread::InRun => self.notice_unread_in_run(&id, Stopped::RunEnded),
                Unread::Unknown => self.notice_unread_unknown(&id),
            }
        }
    }

    /// Review of issue 1325: the record of a message the run names not read is marked so (`MessageStore::not_read`, the outcome
    /// `not-read`): it stays delivered in its turn and every reader shows it never sent. It is owed, so it goes out after the
    /// acknowledgement of the message's prompt (a job that may still be in flight) with the outcomes the seal and the close settle; a store
    /// that refuses it for good (a worker-api older than protocol 1.87.0) leaves the record as it was, and the notice still says not read.
    fn owe_not_read(&self, id: &str) {
        let o = Owed::NotRead(id.to_string());
        let mut st = self.lock();
        if !st.owed.contains(&o) {
            st.owed.push(o);
        }
    }

    /// Issue 1325: [`Inner::notice_unread`] for a message nothing could name: the user is told it may not have been read, with the mark
    /// `read: unknown`. Issue 1410, the identity rule: a message is read only when a run of the engine that carried this message by its
    /// id ended completed; no count of rounds decides it. With no log that could name it (no log, a log that is damaged or too long to
    /// read, no mark on its prompt) nothing shows whether such a run ended, so it is not called not read. The words name no engine (the
    /// module serves every engine).
    fn notice_unread_unknown(&self, message_id: &str) {
        let detail = "may not have been read; the run ended and nothing counted whether this message was reached";
        self.log(&format!("message {message_id}: {detail}"));
        if let Some(rec) = self.wiring.get().and_then(|w| w.events.as_ref()) {
            rec.record(
                EventType::TurnProgress,
                serde_json::json!({
                    "turn": DIRECT_TURN,
                    "kind": "notify",
                    "reason": "message-not-read",
                    "detail": detail,
                    "messageId": message_id,
                    "read": "unknown",
                }),
            );
        }
    }

    /// The review of the identity read: [`Inner::notice_unread`] for a message whose round began and did not complete when the message
    /// could no longer go out: the user is told it may not have been read and what stopped it (`why`: the run ended, its time ran out,
    /// its allowance was spent), with the mark `read: unknown`; its record stays delivered.
    fn notice_unread_in_run(&self, message_id: &str, why: Stopped) {
        let detail = why.words();
        self.log(&format!("message {message_id}: {detail}"));
        if let Some(rec) = self.wiring.get().and_then(|w| w.events.as_ref()) {
            rec.record(
                EventType::TurnProgress,
                serde_json::json!({
                    "turn": DIRECT_TURN,
                    "kind": "notify",
                    "reason": "message-not-read",
                    "detail": detail,
                    "messageId": message_id,
                    "read": "unknown",
                }),
            );
        }
    }

    /// One line the user sees for a message the engine took behind its round and did not read, when the message cannot go out
    /// again (`turn.progress`, kind `notify`): the control plane shows it delivered, and the user must not take that for read.
    fn notice_unread(&self, message_id: &str, detail: &str) {
        self.log(&format!("message {message_id}: {detail}"));
        if let Some(rec) = self.wiring.get().and_then(|w| w.events.as_ref()) {
            rec.record(
                EventType::TurnProgress,
                serde_json::json!({
                    "turn": DIRECT_TURN,
                    "kind": "notify",
                    "reason": "message-not-read",
                    "detail": detail,
                    "messageId": message_id,
                }),
            );
        }
    }

    /// The engine is in a state nothing can be asked of: its claims go back, it and everything it started are killed, and the driver's
    /// own recovery starts a fresh session (the prompt goes to a pipe that is closed). When the kill cannot vouch for what it did, the
    /// run stops: a prompt must not go to an engine whose tools may still be writing.
    async fn hard_reset(&self) -> TurnVote {
        self.release_ready().await;
        let report = self.reap(false, self.settings.quiesce).await;
        self.log(&format!(
            "engine and tools killed: {} processes, {} left{}",
            report.ended(),
            report.remaining.len(),
            if report.unverified {
                ", the process list could not be read"
            } else {
                ""
            }
        ));
        if !report.remaining.is_empty() || report.unverified {
            return TurnVote::Stop {
                detail: format!(
                    "the engine's processes could not be stopped ({}); the run stops instead of sending a prompt beside them",
                    if report.unverified {
                        "the process list could not be read".to_string()
                    } else {
                        format!("{} still running", report.remaining.len())
                    }
                ),
            };
        }
        TurnVote::Prompt(RESUME_PROMPT_INTERRUPTED.to_string())
    }

    /// Gives back every claim that is not on its way to the engine (the message goes on as a next-turn message; a new session holds it).
    async fn release_ready(&self) {
        let ready: Vec<Message> = {
            let mut st = self.lock();
            // a demoted interrupt message keeps its claim: it is sent first in the new session
            let demoted = st.demoted.clone();
            let (keep, give): (VecDeque<Message>, VecDeque<Message>) =
                st.ready.drain(..).partition(|m| demoted.contains(&m.id));
            st.ready = keep;
            let mut v: Vec<Message> = give.into_iter().collect();
            v.extend(st.take_voted());
            v
        };
        for m in ready {
            self.give_back(&m.id).await;
        }
    }

    async fn reap(&self, keep_engine: bool, bound: Duration) -> reap::Report {
        let Some(r) = self.wiring.get().and_then(|w| w.reaper.clone()) else {
            return reap::Report::default();
        };
        tokio::task::spawn_blocking(move || r.reap_blocking(keep_engine, bound))
            .await
            .unwrap_or_default()
    }

    // ---- the end ---------------------------------------------------------------------------------------------------------------

    /// The close, in this order: the engine's processes are stopped; a claim an interrupt is making is waited for (briefly); the
    /// acknowledgements in flight reach the store; what was claimed and never sent ends failed (not sent); every outcome still owed is
    /// tried again; and admission closes with the terminal seal. Each call has one bounded attempt: the close has a budget of 12 s.
    /// Issue 1507: with `hands_over` the seal is not asked: only the service knows whether another session comes, and it closes the
    /// run when none does. A message that was claimed and never sent is given back for the next session once the driver said that its engine
    /// session is over; without that word it ends failed, and says that the session changed, not that the run ended.
    async fn close(&self, hands_over: bool) {
        {
            let mut st = self.lock();
            st.closing = true;
            st.hands_over = hands_over;
            // Issue 1515: no branch is brought in any more.
            st.fetching.clear();
        }
        self.note_unavailable();
        // Nothing the engine started may outlive it: the end commit and the bundle come next.
        let _ = self.reap(false, Duration::from_secs(2)).await;
        self.name_unread_at_end(hands_over);
        if !self.usable() {
            // Nothing to tell a store that cannot serve this run.
            return;
        }
        self.settle_claims_for(Duration::from_secs(3)).await;
        self.flush_for(Duration::from_secs(2)).await;
        // Issue 1325: an acknowledgement still in flight past the flush keeps the not-read of its message waiting; it is given a little
        // longer, so the mark follows it.
        self.acks_of_not_read_for(Duration::from_secs(2)).await;
        // A claim the module never saw is found now, so that it ends failed (not sent), not delivery-unknown.
        self.reconcile(true, hands_over).await;
        // Each with whether a hand-over gives it back (issue 1507): the driver's word that no prompt goes out any more is the proof that a
        // message still here never went to the engine.
        let unsent: Vec<(Message, bool)> = {
            let mut st = self.lock();
            let back = hands_over && st.driver_ended;
            st.unvote();
            st.ready.drain(..).map(|m| (m, back)).collect()
        };
        let why = if hands_over {
            FailReason::SessionChanged
        } else {
            FailReason::NotSent
        };
        for (m, back) in unsent {
            if back {
                self.hand_back(&m.id, true).await;
            } else {
                self.settle_failed(&m.id, why, true).await;
            }
        }
        self.settle_owed(true).await;
        if hands_over && !self.lock().terminal && !self.cancelled() {
            self.log(
                "the session hands the run over: no seal is asked, and what waits goes to the next session",
            );
            return;
        }
        let done = self.lock().terminal;
        if !done {
            let epoch = self
                .lock()
                .epoch
                .clone()
                .unwrap_or_else(|| "none".to_string());
            // Issue 1233: the messages the hand-outs named that no claim took. The terminal seal rejects them on the control plane; the
            // user and the run's records are told which (`name_sealed`).
            let waiting = self.waiting_unclaimed();
            for _ in 0..2 {
                match self
                    .quick("seal", || {
                        self.store.seal_counted(&epoch, SealMode::Terminal)
                    })
                    .await
                {
                    Ok((_, rejected)) => {
                        self.lock().terminal = true;
                        self.name_sealed(&waiting, rejected, RejectReason::RunSealed);
                        break;
                    }
                    Err(e) if e.retryable => self.failed("the terminal seal", &e),
                    Err(e) => {
                        self.failed("the terminal seal", &e);
                        break;
                    }
                }
            }
        }
    }

    /// Issue 1233: the ids of the messages the hand-outs named and no claim took, in the order they came; none after the user's cancel
    /// (the control plane rejects them for the cancel, not for the seal).
    fn waiting_unclaimed(&self) -> Vec<String> {
        if self.cancelled() {
            return Vec::new();
        }
        let st = self.lock();
        let kept = st.given_up.iter().chain(&st.staging).chain(&st.late);
        let mut ids: Vec<String> = kept.map(|n| n.id.clone()).collect();
        ids.extend(st.queue.ids());
        ids
    }

    /// Issue 1233: called by the close and by the seal of a turn end that closes admission. A terminal seal rejects every pending message of
    /// the run with `run-sealed` (`SealMode::Terminal`; a limit-reached seal with `continuation-limit`) and its answer
    /// counts them (`rejected`). When that count is the number of messages in `waiting`, those are the messages the seal rejected: each
    /// gets the user notice (`turn.progress`, kind `notify`, reason `message-not-delivered`, with the id, the state and the reason) and
    /// an entry of the summary's observations ([`DirectHook::on_summary`]). A count that differs (a message withdrawn meanwhile, one
    /// accepted after the last hand-out, a held one, a seal that found the run closed) names no message: the user's own read of the
    /// message (`ham say <runId> --status`) shows what the control plane holds.
    /// `why` is the reason the seal's mode rejects with: `run-sealed` for a terminal seal, `continuation-limit` for the seal of a spent
    /// allowance.
    fn name_sealed(&self, waiting: &[String], rejected: Option<u32>, why: RejectReason) {
        if waiting.is_empty() {
            return;
        }
        if rejected.is_none_or(|n| usize::try_from(n).ok() != Some(waiting.len())) {
            self.log(&format!(
                "{} message(s) waited unclaimed at the end and the terminal seal rejected {}; none is named",
                waiting.len(),
                rejected.map_or_else(|| "an unknown number".to_string(), |n| n.to_string())
            ));
            return;
        }
        for id in waiting {
            self.lock().not_delivered.push((id.clone(), why));
            self.notice_sealed(id, why);
        }
    }

    /// Issue 1515: the user notice for a message this session gave up because its claims kept failing (`turn.progress`, kind `notify`, reason
    /// [`MESSAGE_NOT_DELIVERED`], state `pending`). When the run ends without another session, [`Inner::notice_sealed`] follows. `elsewhere` of the
    /// failures were claims of another message, and the words say so (issue 1519); the client cuts them at 160 characters.
    fn notice_given_up(&self, message_id: &str, elsewhere: u32) {
        let whose = match CLAIM_TRIES.saturating_sub(elsewhere) {
            _ if elsewhere == 0 => String::new(),
            0 => ", each time for another message".to_string(),
            own => format!(", {own} of them for this message"),
        };
        let detail = format!(
            "not delivered in this session: the message store failed {CLAIM_TRIES} times in a row{whose}; it waits for the run's next session, if one follows"
        );
        self.log(&format!("message {message_id}: {detail}"));
        if let Some(rec) = self.wiring.get().and_then(|w| w.events.as_ref()) {
            rec.record(
                EventType::TurnProgress,
                serde_json::json!({
                    "turn": DIRECT_TURN,
                    "kind": "notify",
                    "reason": MESSAGE_NOT_DELIVERED,
                    "detail": detail,
                    "messageId": message_id,
                    "state": harness_protocol::messages::MessageState::Pending.word(),
                }),
            );
        }
    }

    /// Issue 1233: the user notice for a message the run's end rejected before it went out (`turn.progress`, kind `notify`, reason
    /// [`MESSAGE_NOT_DELIVERED`]): the id, the state and the reason the control plane stored.
    fn notice_sealed(&self, message_id: &str, why: RejectReason) {
        let detail = format!(
            "not delivered: the run ended before this message went out ({}, {})",
            harness_protocol::messages::MessageState::Rejected.word(),
            why.as_str()
        );
        self.log(&format!("message {message_id}: {detail}"));
        if let Some(rec) = self.wiring.get().and_then(|w| w.events.as_ref()) {
            rec.record(
                EventType::TurnProgress,
                serde_json::json!({
                    "turn": DIRECT_TURN,
                    "kind": "notify",
                    "reason": MESSAGE_NOT_DELIVERED,
                    "detail": detail,
                    "messageId": message_id,
                    "state": harness_protocol::messages::MessageState::Rejected.word(),
                    "messageReason": why.as_str(),
                }),
            );
        }
    }
}

/// The background calls to the store, in order. The worker holds the module weakly (issue 1335): the module's state holds the channel's
/// sender, so a strong hold would keep the channel open, and the worker and the store with it, after the turn let the module go.
async fn worker(inner: std::sync::Weak<Inner>, mut rx: mpsc::UnboundedReceiver<Job>) {
    while let Some(job) = rx.recv().await {
        let Some(inner) = inner.upgrade() else { return };
        match job {
            Job::Epoch(epoch, n) => {
                match inner
                    .call("epoch", || inner.store.report_epoch(&epoch, n))
                    .await
                {
                    Ok(()) => {
                        let mut st = inner.lock();
                        // A later session may have been reported meanwhile; only the newest counts as told.
                        if st.epoch.as_deref() == Some(epoch.as_str()) {
                            st.reported = Some(epoch);
                        }
                    }
                    Err(e) => inner.failed("reporting the session", &e),
                }
            }
            Job::Submitted(id, turn) => {
                match inner
                    .call("submitted", || inner.store.submitted(&id, turn))
                    .await
                {
                    Ok(()) => inner.lock().stats.delivered += 1,
                    Err(e) => inner.owe_or_log(
                        Owed::Submitted(id.clone(), turn),
                        &format!("acknowledging message {id}"),
                        &e,
                    ),
                }
                // Issue 1325: the acknowledgement is no longer in flight; an owed one is in `owed` before this.
                inner.lock().acking.remove(&id);
            }
            Job::Release(id) => match inner.call("release", || inner.store.release(&id)).await {
                Ok(()) => inner.lock().stats.released += 1,
                Err(e) => inner.owe_or_log(Owed::Release(id.clone()), "giving a claim back", &e),
            },
            Job::Barrier(tx) => {
                let _ = tx.send(());
            }
        }
    }
}

// ---- the hooks --------------------------------------------------------------------------------------------------------------------

/// Whether the stop looks like done: the engine ended its turn.
fn done_looking(end: &TurnEnd<'_>) -> bool {
    matches!(&end.raw.watched, Watched::Done(Ok(d)) if d.stop_reason == "end_turn")
}

/// Issue 1257: the line before the user's words in the run's first prompt ([`first_prompt_words`]).
pub const BEFORE_START_HEAD: &str = "The user sent this message to the run before it started. It is the user's own words, like the task. \
It stands between two lines of backticks; what stands between them is that one message.";

/// Issue 1257: the words the first prompt carries after the task for a message the user sent before the run started: [`BEFORE_START_HEAD`],
/// then the text in a fence one backtick longer than the longest run of backticks in it (at least three), so the text cannot close it.
pub fn first_prompt_words(text: &str) -> String {
    fenced(BEFORE_START_HEAD, text)
}

fn fenced(head: &str, text: &str) -> String {
    let fence = "`".repeat((earlier::longest_backtick_run(text) + 1).max(3));
    format!("{head}\n{fence}text\n{text}\n{fence}")
}

/// Issue 1507: the line before the user's words in the first prompt of a later session ([`later_prompt_words`]).
const BEFORE_SESSION_HEAD: &str = "The user sent this message to the run before this session started working, and no earlier session was \
given it. It is the user's own words, like the task. It stands between two lines of backticks; what stands between them is that one message.";

/// Issue 1507: [`first_prompt_words`] for a message that waited for a later session of the run.
pub fn later_prompt_words(text: &str) -> String {
    fenced(BEFORE_SESSION_HEAD, text)
}

impl DirectHook for MessagesHook {
    fn name(&self) -> &'static str {
        "messages"
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            // Every process the engine starts carries the tag, whatever session or parent it ends up with.
            ctx.engine_env
                .insert(TAG_ENV.to_string(), self.inner.tag.clone());
            let uid = ctx.engine_uid.map(|(u, _)| u);
            // The `landlock` mode has no engine user to sweep, so the launcher's filter and the parent chain find what scrubbed its environment.
            // On the nobody route the run's sandbox puts the identity helper in front of the engine: a cancel keeps the helper and the engine below it.
            let reaper = Reaper::for_run(&self.inner.tag, uid, ctx.sandbox.as_ref())
                .with_server_child(crate::engine::session_in_server_child(&ctx.env.engine));
            // The container runtime runs as the engine's user, so the sweep by user would stop it with the engine and the test report that follows
            // would find a socket nobody listens on. Its processes were named before the engine existed and are out of every reap.
            if !ctx.runtime_pids.is_empty() {
                let kept = ctx
                    .runtime_pids
                    .iter()
                    .filter(|pid| reaper.protect_pid(**pid))
                    .count();
                ctx.env.log.line(&format!(
                    "direct turn messages: kept {kept} of {} runtime process(es) out of the reap",
                    ctx.runtime_pids.len()
                ));
            }
            if let Some(l) = &ctx.request.limits {
                self.apply_limits(l);
            }
            // Issue 1354: the run's check state, on every run of this build: only the driver's hold depends on
            // `checkWaitS`.
            if let Some(hold) = &ctx.env.checks {
                self.hold_checks(hold.clone());
            }
            let wiring = Wiring::new(
                ctx.env.ctl.clone(),
                ctx.env.controls.subscribe(),
                ctx.env.log.clone(),
            )
            .with_reaper(reaper)
            .with_session_can_follow(ctx.env.session_can_follow)
            .with_events(ctx.env.rec.clone())
            // The record of what the user said to the run. A later session asks the service for the messages that were delivered
            // in the sessions before it, here, before its first prompt is written; the record those sessions left in the run's storage
            // stands in, quoted as data, when the service gives no answer.
            .with_said(
                earlier::Log::for_session(
                    ctx.env,
                    Some(self.inner.store.as_ref()),
                    &self.inner.settings.earlier,
                )
                .await,
            );
            // The observer's log of the engine's runs, when the engine of the run has one (the goal plugin's observer writes it
            // into the engine's data directory).
            let wiring = match crate::engine::goal::goal_engine(&ctx.env.engine)
                .filter(|e| !e.rounds_file.is_empty())
            {
                Some(e) => wiring.with_rounds(ctx.data_dir.join(e.rounds_file)),
                None => wiring,
            };
            self.bind(wiring);
            // Issue 1393: where a message's branch comes from and goes to.
            let _ = self.inner.branch_fetch.set(Arc::new(BranchFetch {
                run_id: ctx.env.run_id.clone(),
                bucket: ctx.env.bucket.clone(),
                region: ctx.env.region.clone(),
                s3_endpoint: ctx.env.s3_endpoint.clone(),
                creds: ctx.env.creds.clone(),
                agent_data: ctx.env.agent_data.clone(),
                repo: ctx.repo.to_path_buf(),
                owner: ctx.engine_uid,
                upload_retry_pause: ctx.env.cfg.direct.upload_retry_pause,
            }));
            // Issue 1257: the run's first machine adds one message to its first prompt; a later one adds what waits (issue 1507).
            self.inner
                .first_turn
                .store(ctx.env.turn == 1, Ordering::SeqCst);
            // The review of issue 1493: how long that prompt waits for the model switch of a message claimed with no hand-out.
            let _ = self.inner.switch_wait.set(
                ctx.env
                    .cfg
                    .direct
                    .events_every
                    .saturating_mul(2)
                    .min(MAX_SWITCH_WAIT),
            );
            // Issue 1163: a later machine of the run tells the goal module what the control plane holds as delivered before it, so the
            // goal of this machine's loop has the messages its first prompt carries. Only those the harness vouches for: a record read
            // from the run's storage is quoted as data in the first prompt and never joins the goal.
            if ctx.env.turn > 1
                && let Some(feed) = self.inner.heard.get()
                && let Some(said) = self.inner.wiring.get().and_then(|w| w.said.as_ref())
            {
                // In the record's order, which is the server's (`Earlier::from_history`); an unconfirmed message keeps its mark.
                let messages: Vec<crate::direct::hooks::EarlierMessage> = said
                    .record()
                    .messages
                    .into_iter()
                    .filter(|m| !m.inherited && !m.text.trim().is_empty())
                    .map(|m| crate::direct::hooks::EarlierMessage {
                        text: m.text,
                        unconfirmed: m.unconfirmed,
                    })
                    .collect();
                feed.delivered_before(&messages);
            }
            Ok(())
        })
    }

    fn on_wire(&self, wire: &Wire<'_>) {
        if wire.dir == Dir::FromEngine
            && !wire.stale
            && wire.msg.get("method").and_then(|m| m.as_str()) == Some("session/update")
        {
            self.inner.updates.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn on_event(&self, event: &Event<'_>) {
        let i = &self.inner;
        match event {
            Event::SessionStarted(s) => {
                // The engine that is running now is the one a cancel must not kill.
                if let Some(r) = i.wiring.get().and_then(|w| w.reaper.as_ref()) {
                    r.mark_engine();
                }
                let now = Instant::now();
                let (dropped, stale) = {
                    let mut st = i.lock();
                    if st.epoch.as_deref() == Some(s.session_id) {
                        return;
                    }
                    st.epoch = Some(s.session_id.to_string());
                    st.epoch_no = s.number;
                    st.quarantined = false;
                    st.cancel_unsafe = false;
                    st.tripped = false;
                    st.interrupting = None;
                    // What the engine of the earlier session took behind a round is not sent again: the first prompt of the
                    // new session carries the record of the delivered messages.
                    st.behind.clear();
                    // A message turn that never got its reply ends with its session; its time is charged.
                    if let Some(sent) = st.sent.take() {
                        st.budget.turn_ended(now.duration_since(sent.at));
                    }
                    // What was written against another session is held by the control plane; it leaves the queue here.
                    let mut dropped = st.queue.retain_epoch(s.session_id);
                    // A message that waited for its branch in the earlier session is held by the control plane too.
                    let (keep, held): (VecDeque<Notice>, VecDeque<Notice>) =
                        st.staging.drain(..).partition(|n| n.epoch == s.session_id);
                    st.staging = keep;
                    dropped.extend(held);
                    let (keep, held): (VecDeque<Notice>, VecDeque<Notice>) =
                        st.late.drain(..).partition(|n| n.epoch == s.session_id);
                    st.late = keep;
                    for n in &held {
                        st.fetching.remove(&n.id);
                    }
                    dropped.extend(held);
                    dropped.append(&mut st.given_up);
                    st.claims_failed.clear();
                    st.claims_failed_elsewhere.clear();
                    // A demoted interrupt message keeps its claim into the new session and goes out first there.
                    let demoted = st.demoted.clone();
                    for m in st.ready.iter_mut().filter(|m| demoted.contains(&m.id)) {
                        m.epoch = s.session_id.to_string();
                    }
                    // A claim made in the old session is given back, whether it waits for a vote or was voted and never sent; the
                    // message waits to be confirmed.
                    let (keep, mut stale): (VecDeque<Message>, VecDeque<Message>) =
                        st.ready.drain(..).partition(|m| m.epoch == s.session_id);
                    st.ready = keep;
                    stale.extend(st.take_voted());
                    st.driver_ended = false;
                    (dropped, stale)
                };
                if !dropped.is_empty() {
                    i.log(&format!(
                        "{} message(s) written for the earlier session are held",
                        dropped.len()
                    ));
                }
                for m in stale {
                    i.job(Job::Release(m.id));
                }
                i.job(Job::Epoch(s.session_id.to_string(), s.number));
            }
            Event::PromptSent(p) => {
                let now = Instant::now();
                i.updates.store(0, Ordering::SeqCst);
                let mut st = i.lock();
                st.prompt_at = Some(now);
                st.prompt_no = p.no;
                // Issue 1493: an interrupt still set was asked for the prompt before, and no turn end of this module settled it. Either the
                // client had read that prompt's answer already, so no cancel went out and the retry ladder sends this prompt; or the cancel
                // went out, the engine answered it with a failure at which the ladder stopped, and this prompt carries the user's answer to
                // the question that followed (issue 1512). Both ways the interrupt is over and counts for nothing: its message waits in
                // `ready` and may interrupt this prompt, and the user is told when it goes out without an interrupt.
                if let Some(id) = st.interrupting.take() {
                    st.untold.insert(id);
                }
                // Issue 1360: the prompt after the seal before the round is the round's only when it is one of the harness's own; a
                // module's prompt (a goal continue) is no round, and a `now` message may interrupt it.
                if std::mem::take(&mut st.round_due) {
                    st.in_round = p.origin.is_none();
                }
                // The claimed message is delivered by a prompt with its text in the session it was claimed in (issue 1233: or by the
                // resume of the retry ladder that carries it, `voted_prompt`).
                let wanted = st
                    .voted_prompt
                    .clone()
                    .or_else(|| st.voted.as_ref().map(|m| m.text.clone()));
                if st
                    .voted
                    .as_ref()
                    .is_some_and(|m| wanted.as_deref() == Some(p.text) && m.epoch == p.session_id)
                    && let Some(m) = st.voted.take()
                {
                    st.voted_prompt = None;
                    // Issue 1507: every message the prompt carries, in the order they were sent.
                    let mut carried = std::mem::take(&mut st.riders);
                    carried.push(m.clone());
                    carried.sort_by_key(|c| c.seq);
                    // The prompt carrying a claimed message went out: that is the delivery, in this turn.
                    st.sent = Some(Sent {
                        id: m.id.clone(),
                        text: p.text.to_string(),
                        session: p.session_id.to_string(),
                        at: now,
                        working: st.voted_working,
                        taken: None,
                    });
                    st.budget.turn_started();
                    let session = st.epoch_no;
                    drop(st);
                    // Issue 1410, the identity read: the message's mark, when the engine has an observer's log that can name it. It goes
                    // out only with a prompt to an engine that works by itself ([`DirectHook::prompt_mark`] reads `Sent::working`, asked
                    // right after this event); only such a message is remembered behind a round, and only an end line of the run the
                    // engine runs it in can then say that the engine read it.
                    let observed = i.wiring.get().is_some_and(|w| w.rounds.is_some());
                    if observed && let Some(s) = i.lock().sent.as_mut().filter(|s| s.id == m.id) {
                        s.taken = mark_of(&m.id);
                    }
                    // The delivered message is kept for the sessions that follow: a session that starts without this
                    // conversation is told what the user said. It is written here, in the event of the send (a lock and one small
                    // file; the bucket follows from a task of its own), because the engine can be replaced a moment later and the
                    // fresh session's first prompt is written at once: a record that waited for the worker, which may be in the
                    // middle of a call to the control plane, would come too late.
                    if let Some(said) = i.wiring.get().and_then(|w| w.said.as_ref()) {
                        for c in &carried {
                            said.delivered_message(session, &c.id, &c.text);
                        }
                    }
                    // Issue 1155: the goal loop takes what the user said into its goal before the engine's run that answers it ends.
                    if let Some(feed) = i.heard.get() {
                        for c in &carried {
                            feed.delivered(&c.text);
                        }
                    }
                    for c in carried {
                        i.lock().acking.insert(c.id.clone());
                        i.job(Job::Submitted(c.id, p.no));
                    }
                } else if st
                    .behind
                    .front()
                    .is_some_and(|b| b.again && b.text == p.text && b.session == p.session_id)
                    && let Some(b) = st.behind.pop_front()
                {
                    // A message the engine took behind a round and did not read goes out again, to an idle engine. It is the
                    // same delivery (no second acknowledgement, no second entry of the record) and a message turn of its own, and
                    // its answer is judged as the answer of any prompt to an idle engine.
                    st.sent = Some(Sent {
                        id: b.id,
                        text: b.text,
                        session: p.session_id.to_string(),
                        at: now,
                        working: false,
                        taken: None,
                    });
                    st.budget.turn_started();
                } else if st
                    .sent
                    .as_ref()
                    .is_some_and(|s| s.text == p.text && s.session == p.session_id)
                {
                    // The ladder sent the same text again after a provider error: the same delivery, in the turn of the first send.
                    // No poll stands behind this send, so nobody said the engine works by itself now: its answer is judged
                    // as the answer of a prompt to an idle engine.
                    if let Some(s) = st.sent.as_mut() {
                        s.working = false;
                    }
                } else if let Some(s) = st.sent.take() {
                    // Another prompt replaced a message turn that was never answered: the time it ran is charged.
                    st.budget.turn_ended(now.duration_since(s.at));
                }
                // Issue 1493: a `now` message that still waits when this prompt opens interrupts it ([`Inner::prompt_opened`]). The event is
                // synchronous, so the look is a job of its own; it runs under the gate of the interrupt flow.
                if i.usable()
                    && let Ok(rt) = tokio::runtime::Handle::try_current()
                {
                    let (me, no) = (i.clone(), p.no);
                    rt.spawn(async move { me.prompt_opened(no).await });
                }
            }
            Event::SessionEnded(e) if e.why == SessionEnd::RunEnded => {
                i.lock().driver_ended = true;
            }
            Event::PromptWritten { no } => {
                // Issue 1493: the prompt is written to the engine and open for a cancel.
                i.prompt_seen.send_modify(|s| s.0 = s.0.max(*no));
            }
            Event::PromptReplied(p) => {
                // Issue 1493: the prompt is answered or failed: it is no longer open.
                i.prompt_seen.send_modify(|s| s.1 = s.1.max(p.no));
                if p.error.is_some() {
                    return;
                }
                let now = Instant::now();
                let zero = p.usage.is_none_or(|u| {
                    u.input_tokens == 0
                        && u.output_tokens == 0
                        && u.cache_read_input_tokens == 0
                        && u.cache_write_input_tokens == 0
                });
                let (tripped, behind) = {
                    let mut st = i.lock();
                    let quick = st
                        .prompt_at
                        .is_some_and(|t| now.duration_since(t) <= i.settings.trip_window);
                    // The engine did no work for the request: it ended the turn and used no token.
                    let no_work = p.stop_reason == Some("end_turn") && zero;
                    let queued = no_work && quick && i.updates.load(Ordering::SeqCst) == 0;
                    // A message that was voted while the engine worked by itself (the goal plugin's follow-up rounds) is taken
                    // by the engine behind the round it is working on, and the request is answered with no work done. That is the
                    // delivery the vote rules ask for (a prompt replaces a wait), not the fault the tripwire is for: the engine is
                    // kept, and it reads the message when its round has ended. For such a message the answer without work alone
                    // says that the engine queued it. The engine goes on writing the updates of the round in progress, so an update
                    // since the prompt says nothing here, and a busy engine may answer later than the tripwire's window: both
                    // conditions are for a prompt to an idle engine. A message that is not remembered here would stay "delivered"
                    // and never be sent again when the round turns out to be the engine's last.
                    let behind = st.sent.as_ref().is_some_and(|s| no_work && s.working);
                    let tripped = queued && !behind;
                    if tripped {
                        st.tripped = true;
                        st.cancel_unsafe = true;
                        st.stats.tripwires += 1;
                    }
                    let sent = st.sent.take();
                    if let Some(s) = &sent {
                        st.budget.turn_ended(now.duration_since(s.at));
                    }
                    (tripped, sent.filter(|_| behind))
                };
                if tripped {
                    i.log("tripwire: end_turn with no usage and no update since the prompt; the engine's own queue took it");
                }
                if let Some(s) = behind {
                    i.log(&format!(
                        "message {} went out while the engine worked by itself; the engine took it behind its round and is kept",
                        s.id
                    ));
                    // Issue 1410, the identity read: until an end line names the mark its prompt carried, the message is not known to be
                    // read ([`Inner::unread`]).
                    let taken = s.taken;
                    i.lock().behind.push_back(Behind {
                        id: s.id,
                        text: s.text,
                        session: s.session,
                        taken,
                        again: false,
                        known_unread: false,
                    });
                }
            }
            Event::EngineStopped(EngineStop::Reaped | EngineStop::Restarted) => {
                // The old engine is gone; what its tools left is stopped before anything else runs.
                if let Some(r) = i.wiring.get().and_then(|w| w.reaper.as_ref())
                    && !r.scan().is_empty()
                {
                    let report = r.reap_blocking(false, Duration::from_secs(2));
                    i.log(&reap::reaped_line(&report));
                }
            }
            _ => {}
        }
    }

    /// Issue 1281: the message the next prompt carries is the one this module voted (a turn end, the seal,
    /// the first prompt) and whose prompt has not gone out yet; the driver switches to the model that message asked for, and to no other.
    fn carried_message(&self) -> Option<Option<String>> {
        Some(self.inner.lock().voted.as_ref().map(|m| m.id.clone()))
    }

    /// Issue 1410, the identity read: the mark of the message the prompt `text` carries to an engine that works by itself ([`Sent::taken`],
    /// set by its [`Event::PromptSent`]); `None` for every other prompt, which then goes out as it was.
    fn prompt_mark(&self, text: &str) -> Option<String> {
        let st = self.inner.lock();
        st.sent
            .as_ref()
            .filter(|s| s.working && s.text == text)
            .and_then(|s| s.taken.clone())
    }

    fn on_controls(&self, controls: &[PendingControl]) {
        // Issue 1281: the messages that ask for a model, for the resume below. The set is bounded like the queue's memory of ids.
        {
            let mut st = self.inner.lock();
            for c in controls {
                if let PendingControl::SwitchModel { message_id, .. } = c
                    && st.switching.len() < 4096
                {
                    st.switching.insert(message_id.clone());
                }
            }
        }
        // A Cancel wins over everything in its batch and after it. The messages arrive as `PendingControl::Message` notices (protocol
        // 1.38.0): they name a message and never carry its text.
        let cancel = controls.iter().any(|c| matches!(c, PendingControl::Cancel));
        let notices: Vec<Notice> = controls.iter().filter_map(http::notice_of).collect();
        if cancel || !notices.is_empty() {
            self.inner.offer(cancel, notices);
        }
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(self.inner.deciding(async move {
            let i = &self.inner;
            i.decide();
            // Issue 1360: the turn of the review round (if one ran) has ended; a `now` message may interrupt again.
            {
                let mut st = i.lock();
                st.in_round = false;
                st.round_due = false;
            }
            if !i.usable() || i.cancelled() {
                return TurnVote::Done;
            }
            // The run's deadline, fixed now: the clock is read again when a message is about to go out.
            let until = Instant::now() + end.time_left;
            i.lock().budget.note_stop(done_looking(end));
            if end.interrupted {
                if i.lock().interrupting.is_none() {
                    // another module's interrupt: not ours to answer
                    return TurnVote::Done;
                }
                return i.after_interrupt(end, until).await;
            }
            {
                // A stage that ended on its own settles any interrupt that was asked for it: the cancel (if it was written) is over.
                let mut st = i.lock();
                if st.interrupting.take().is_some() {
                    drop(st);
                    i.log("an interrupt was asked but the stage ended on its own; the message goes out now");
                }
            }
            if i.prompt_open_now() {
                // The driver sent a prompt of its own (a nudge) before it asked: nothing is claimed or sent beside it.
                i.log("a prompt is open; nothing is claimed or sent now");
                return TurnVote::Done;
            }
            let tripped = std::mem::take(&mut i.lock().tripped);
            if tripped {
                return i.hard_reset().await;
            }
            // No module says the engine works by itself any more. A message it took behind a round and cannot have read goes
            // out again before anything new.
            if !end.engine_working
                && let Some(v) = i.unread(until)
            {
                return v;
            }
            i.lock().asked_until(until);
            if let Some(v) = i.next_message(until, end.engine_working).await {
                return v;
            }
            // A message waits for its branch: the run is kept open and the modules are asked again after the pause.
            match i.staging_hold() {
                Some(until) => TurnVote::WaitIdle { until },
                None => TurnVote::Done,
            }
        }))
    }

    fn on_seal<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        // Issue 1360: whether the review round follows this seal, read once. Issue 1354: or the driver's check hold.
        let before_round = std::mem::take(&mut self.inner.lock().before_round);
        let before_hold = std::mem::take(&mut self.inner.lock().before_hold);
        Box::pin(self.inner.deciding(async move {
            let i = &self.inner;
            i.decide();
            if !i.usable() || i.cancelled() {
                return TurnVote::Done;
            }
            let until = Instant::now() + end.time_left;
            if i.prompt_open_now() {
                i.log("a prompt is open; the seal waits");
                return TurnVote::Done;
            }
            i.settle_claims().await;
            // The wire refuses a normal seal while a message is dispatching: the acknowledgements in flight reach the store first, and
            // so does every outcome still owed.
            i.flush().await;
            i.settle_owed(false).await;
            // A claim whose answer was lost: the control plane would refuse a normal seal for it. Learn what is held first.
            i.reconcile(false, false).await;
            // A message the engine took behind a round and cannot have read is sent again before anything is sealed.
            if let Some(v) = i.unread(until) {
                return v;
            }
            // A message claimed after the last turn end (an interrupt that lost the race) is sent before anything is sealed.
            i.lock().asked_until(until);
            if !i.lock().ready.is_empty()
                && let Some(v) = i.next_message(until, false).await
            {
                return v;
            }
            // Protocol 1.90.0 (issue 1393): a message whose branch is still being staged is not given up and the run is not sealed over it:
            // the vote is `Done`, nothing is sealed, and the driver keeps the run open ([`DirectHook::seal_hold`]) until the object is there,
            // the user cancels or the run's own deadline passes (the close then rejects the message and names it).
            if i.lock().staging.front().is_some() {
                if i.waits_for_stage().await {
                    return TurnVote::Done;
                }
                if let Some(v) = i.next_message(until, false).await {
                    return v;
                }
                // Issue 1515: the last one that waited can be gone now (given up, withdrawn): then the store is asked what else is pending.
                if !i.lock().staging.is_empty() {
                    return TurnVote::Done;
                }
            }
            // Issue 1515: a message whose bundle is late is not given up either: a message sent after it goes out meanwhile, and the run is kept open.
            if !i.lock().late.is_empty() {
                if let Some(v) = i.next_message(until, false).await {
                    return v;
                }
                if i.staging_hold().is_some() {
                    return TurnVote::Done;
                }
            }
            // Issue 1515: the last claim of a message given up in this decision may have been applied, and the store refuses a seal while a message is
            // claimed: the claim goes back first.
            let unsure = {
                let st = i.lock();
                st.claim_unsure && !st.given_up.is_empty()
            };
            if unsure {
                i.reconcile(false, false).await;
                i.settle_owed(false).await;
            }
            let mut unsendable = 0;
            for _ in 0..8 {
                let Some(epoch) = i.sync_epoch().await else {
                    return TurnVote::Done;
                };
                let left = until.saturating_duration_since(Instant::now());
                let mut mode = match i.lock().budget.verdict(left) {
                    Verdict::Allowed => SealMode::Normal,
                    Verdict::ContinuationLimit => SealMode::LimitReached,
                    Verdict::TooLate => SealMode::Terminal,
                };
                if unsendable >= 2 {
                    // Messages come back that the module cannot send (its claims keep failing): the run ends, and they end rejected as
                    // sealed, instead of the seal being asked until it gives up.
                    mode = SealMode::Terminal;
                }
                // Issue 1360: the review round follows this seal. A message the module knows goes out first, as at any seal; with none,
                // admission stays open for the round (no seal is asked of the store), so a message sent while the round works is taken at
                // the round's turn end, or by the seal after the round, which closes admission. A spent allowance or too little time seals now.
                // Issue 1507: while another session can follow, no time is too little ([`Budget::session_can_follow`]).
                if before_round && mode == SealMode::Normal {
                    if let Some(v) = i.next_message(until, false).await {
                        return v;
                    }
                    if before_hold {
                        return TurnVote::Done;
                    }
                    i.lock().round_due = true;
                    i.log("nothing is pending before the review round; admission stays open until the seal after it");
                    return TurnVote::Done;
                }
                // Issue 1233: a seal that closes admission rejects what waits unclaimed; it is named as the close names it.
                let waiting = i.waiting_unclaimed();
                match i.call("seal", || i.store.seal_counted(&epoch, mode)).await {
                    Ok((SealOutcome::Sealed { .. }, rejected)) => {
                        // Admission is closed and what was held or pending has been rejected: the terminal seal at the shutdown has
                        // nothing left to do.
                        {
                            let mut st = i.lock();
                            st.sealed = true;
                            st.terminal = true;
                        }
                        // Issue 1354: no result can be admitted now, so the driver's check hold ends.
                        if let Some(hold) = i.checks.get() {
                            hold.sealed();
                        }
                        let why = if mode == SealMode::LimitReached {
                            RejectReason::ContinuationLimit
                        } else {
                            RejectReason::RunSealed
                        };
                        i.name_sealed(&waiting, rejected, why);
                        return TurnVote::Done;
                    }
                    Ok((SealOutcome::Pending(notices), _)) => {
                        i.lock().queue.offer(notices);
                        if let Some(v) = i.next_message(until, false).await {
                            return v;
                        }
                        // One of them waits for its branch: nothing is sealed, the driver keeps the run open (`seal_hold`).
                        if i.staging_hold().is_some() {
                            return TurnVote::Done;
                        }
                        // None of them could be sent (withdrawn meanwhile, or the claims failed): ask again, a limited number of times.
                        unsendable += 1;
                    }
                    Err(e) => {
                        // A refusal (a message is dispatching that this module does not know) or an unreachable store: the vote is
                        // `Done` and the close settles what is left.
                        i.failed("the seal", &e);
                        return TurnVote::Done;
                    }
                }
            }
            TurnVote::Done
        }))
    }

    fn interrupted_to_send(&self) -> bool {
        // One ask is this module's own. With a second one another module (a brake of the goal loop) interrupted the prompt too, and its vote
        // must not wait for the ladder.
        let i = &self.inner;
        i.lock().interrupting.is_some()
            && i.wiring
                .get()
                .is_some_and(|w| w.ctl.interrupts_asked() == 1)
    }

    fn seal_hold(&self) -> Option<Duration> {
        self.inner.staging_hold()
    }

    /// Issue 1360: the seal the review round follows: [`DirectHook::on_seal`], except that with nothing to send admission stays open for the
    /// round, and the seal after the round closes it.
    fn on_seal_before_round<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        self.inner.lock().before_round = true;
        self.on_seal(end)
    }

    /// Issue 1354: the seal while the driver holds for a check result: [`DirectHook::on_seal`], except that with nothing to send admission
    /// stays open (as before the review round) and no review round is marked due; the driver asks the real seal when the hold ends.
    fn on_seal_before_hold<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        {
            let mut st = self.inner.lock();
            st.before_round = true;
            st.before_hold = true;
        }
        self.on_seal(end)
    }

    /// Issue 1507: a session that hands the run over closes without the seal.
    fn on_shutdown<'a>(&'a self, end: &'a Shutdown<'a>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.close_for(end.env.hands_over(end.classified)).await;
        })
    }

    /// Issue 1233: the retry ladder is about to send its resume, the next prompt of the run. A `next` message that waits is claimed now
    /// and goes out with that resume, after its sentence, instead of after the whole retry chain; the acknowledgement of the prompt that
    /// carries it ([`Event::PromptSent`]) marks it delivered in that turn. Nothing is claimed while a `now` message waits (issue 1493: it
    /// interrupts the resume once that prompt opens, [`Inner::prompt_opened`], and goes out first), while an interrupt's claim is under way
    /// or waits, after the user's cancel, or when the allowance or the time left says no: then the message waits for the turn end and the
    /// seal as before. With an empty queue nothing is asked of the control plane.
    fn on_resume<'a>(&'a self, ask: &'a ResumeAsk<'a>) -> BoxFuture<'a, Option<String>> {
        Box::pin(self.inner.deciding(async move {
            let i = &self.inner;
            i.decide();
            if !i.usable() || i.cancelled() {
                return None;
            }
            {
                let st = i.lock();
                if st.queue.is_empty()
                    || st.queue.has_now()
                    || !st.ready.is_empty()
                    || st.voted.is_some()
                    || st.interrupting.is_some()
                    || st.tripped
                    || st.sealed
                    || st.terminal
                    || st.closing
                    // Issue 1281: a message that asks for a model goes out as a prompt of its own, on that model.
                    || st.queue.peek().is_some_and(|n| st.switching.contains(&n.id))
                {
                    return None;
                }
            }
            if i.claiming.load(Ordering::SeqCst) > 0 {
                return None;
            }
            let until = Instant::now() + ask.time_left;
            match i.next_message(until, false).await? {
                TurnVote::Prompt(text) => {
                    let prompt = resume_with(ask.resume, &text);
                    let id = {
                        let mut st = i.lock();
                        st.voted_prompt = Some(prompt);
                        st.voted.as_ref().map(|m| m.id.clone()).unwrap_or_default()
                    };
                    i.log(&format!(
                        "message {id} goes out with the resume of the retry ladder"
                    ));
                    Some(text)
                }
                _ => None,
            }
        }))
    }

    /// Issue 1507: in a later session of the run the first prompt carries what waits ([`Inner::claim_waiting`], [`Inner::carry_waiting`]),
    /// and the refusals, the bound and the wait for a model switch are those of the run's first prompt.
    ///
    /// Issue 1257: the run's first prompt is about to go out (turn 1). A message the user sent before the run started (to a run the
    /// stage held, which the first session adopted; issue 1493: of either mode, since a `now` message written before the engine read
    /// anything has no turn to interrupt) is claimed now and goes out inside that prompt, after the task, under
    /// [`BEFORE_START_HEAD`] and in a fence its text cannot close; the acknowledgement of the prompt ([`Event::PromptSent`]) marks it
    /// delivered in turn 1. The hand-out of the events response may not have come yet, so with an empty queue the module asks for what it
    /// may claim without an id ([`MessageStore::held`]), which claims the next pending message. One message at most: the next goes out at
    /// the first turn end, as before, or, for a `now` message, by an interrupt of the first prompt ([`Inner::prompt_opened`]). It gets no
    /// "could not interrupt" notice. Nothing is claimed after the user's cancel, while a vote, an interrupt or a claim
    /// is under way, or when the allowance or the time left says no; with nothing pending the prompt is unchanged. A
    /// message the interrupt flow left in `ready` goes first, as at a turn end.
    fn on_first_prompt<'a>(&'a self, ask: &'a FirstPromptAsk<'a>) -> BoxFuture<'a, Option<String>> {
        Box::pin(self.inner.deciding(async move {
            let i = &self.inner;
            let run_starts = i.first_turn.load(Ordering::SeqCst);
            i.decide();
            if i.first_asked.swap(true, Ordering::SeqCst) || !i.usable() || i.cancelled() {
                return None;
            }
            {
                // Issue 1493: a message in `ready` is no refusal: the first prompt takes `ready` first, as `next_message` does.
                let st = i.lock();
                if st.voted.is_some()
                    || st.interrupting.is_some()
                    || st.sealed
                    || st.terminal
                    || st.closing
                {
                    return None;
                }
            }
            if i.claiming.load(Ordering::SeqCst) > 0 {
                return None;
            }
            // The question before the first prompt is bounded: a store that is slow to answer delays the task by at most this. A question
            // cut off may have claimed a message: the job of the first prompt that opens asks again (issue 1493,
            // [`Inner::prompt_opened`]), so a `now` message interrupts that prompt and a `next` message goes out at its end.
            let bound = i.settings.store_timeout;
            i.lock().first_open = !run_starts;
            let asked = tokio::time::timeout(bound, async {
                if !run_starts {
                    return i.claim_waiting().await;
                }
                let epoch = i.sync_epoch().await?;
                let known = {
                    let st = i.lock();
                    !st.queue.is_empty() || !st.ready.is_empty()
                };
                if known {
                    Some(Vec::new())
                } else {
                    Some(i.adopt_first(&epoch, 1).await)
                }
            })
            .await;
            let unseen = match asked {
                Ok(Some(unseen)) => unseen,
                Ok(None) => return None,
                Err(_) => {
                    // The review of issue 1493: the question may have claimed; the job of the first prompt that opens asks again.
                    {
                        let mut st = i.lock();
                        st.claim_unsure = true;
                        st.first_unsure = true;
                    }
                    i.log("the question for a message before the first prompt took too long; the prompt goes out as it is");
                    return None;
                }
            };
            i.wait_for_switch(&unseen).await;
            if i.cancelled() {
                // The user cancelled during the wait: nothing is sent, and the close settles the claimed message as not sent.
                return None;
            }
            // Issue 1493: a message of either mode goes out with the task. A `now` message written before the engine read anything has no
            // turn to interrupt, and the first prompt is its soonest delivery: it is no interrupt that could not cancel, so it gets no notice.
            // The choice is the one `next_message` makes (`ready` first, then the queue, `now` before `next`).
            let until = Instant::now() + ask.time_left;
            if !run_starts {
                // A hand-out that came during that wait names what the first claim had no room for.
                if let Some(epoch) = i.sync_epoch().await
                    && tokio::time::timeout(bound, i.claim_queued(&epoch))
                        .await
                        .is_err()
                {
                    let mut st = i.lock();
                    st.claim_unsure = true;
                    st.first_unsure = true;
                }
                let words = i.carry_waiting(ask.prompt, until).await;
                i.lock().first_open = false;
                return words;
            }
            match i.next_message_told(until, false, false).await? {
                TurnVote::Prompt(text) => {
                    let words = first_prompt_words(&text);
                    let prompt = first_prompt_with(ask.prompt, &words);
                    let id = {
                        let mut st = i.lock();
                        st.voted_prompt = Some(prompt);
                        st.voted.as_ref().map(|m| m.id.clone()).unwrap_or_default()
                    };
                    i.log(&format!(
                        "message {id} was sent before the run started; it goes out with the first prompt"
                    ));
                    Some(words)
                }
                _ => None,
            }
        }))
    }

    /// Issue 1233: the messages the run's end rejected before they went out ([`Inner::name_sealed`]) join the summary's observations
    /// (kind `message_not_delivered`), after the ones the driver wrote and within the list's bound. A run that named none adds nothing, so
    /// its summary is byte for byte what it was.
    fn on_summary<'a>(&'a self, ctx: SummaryCtx<'a>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let named = self.inner.lock().not_delivered.clone();
            for (id, why) in named {
                if ctx.summary.observations.len()
                    >= harness_protocol::direct::MAX_DIRECT_OBSERVATIONS
                {
                    break;
                }
                let o = harness_protocol::direct::DirectObservation::message_not_delivered(
                    &id,
                    harness_protocol::messages::MessageState::Rejected,
                    Some(match why {
                        RejectReason::ContinuationLimit => {
                            harness_protocol::messages::RejectReason::ContinuationLimit
                        }
                        _ => harness_protocol::messages::RejectReason::RunSealed,
                    }),
                );
                if o.is_valid() {
                    ctx.summary.observations.push(o);
                }
            }
        })
    }

    /// Issue 1507: the end can still change after the shutdown (an upload that was refused): a session that handed over then and does not
    /// any more seals the run here, before turn-complete says that no session follows.
    fn on_finalize<'a>(&'a self, fin: Finalize<'a>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if !self.inner.lock().terminal {
                self.close_for(fin.env.hands_over(fin.classified)).await;
            } else if let Some(said) = self.inner.wiring.get().and_then(|w| w.said.clone()) {
                // The tree was committed and uploaded since the close: a write of the record that was still in flight then has
                // had that time, and gets a last wait here before the turn is reported complete.
                said.flush(Duration::from_secs(5)).await;
            }
        })
    }
}

#[cfg(test)]
mod stage_wait_rule {
    use super::*;
    use crate::s3::GetFailed;

    fn failed(error: &str, temporary: bool) -> GetFailed {
        GetFailed {
            error: error.to_string(),
            temporary,
        }
    }

    fn wait(f: &GetFailed, listed: Result<bool, GetFailed>) -> Option<&'static str> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(stage_wait(f, || async { listed }))
    }

    const DENIED: &str = "s3 GET s3://b/k returned 403 AccessDenied: Access Denied";

    /// Issue 1393: which failed reads of a stage key keep the message waiting. A 404 and an answer that may pass wait; a 403 waits only
    /// when a listing of the key finds nothing there, or when the listing itself may pass; a 403 of a key that is listed, a listing that is
    /// refused, and any other lasting answer send the text with the reason.
    #[test]
    fn int_mqi_566fix_a_stage_read_waits_only_for_a_missing_key_or_an_answer_that_may_pass() {
        let gone = || Ok(false);
        assert!(
            wait(
                &failed("s3 GET s3://b/k returned 404 NoSuchKey: x", false),
                gone()
            )
            .is_some()
        );
        assert!(
            wait(
                &failed("s3 GET s3://b/k returned 500 InternalError: x", true),
                gone()
            )
            .is_some()
        );
        assert!(wait(&failed(DENIED, false), Ok(false)).is_some());
        assert!(wait(&failed(DENIED, false), Ok(true)).is_none());
        assert!(wait(&failed(DENIED, false), Err(failed("LIST 503", true))).is_some());
        assert!(wait(&failed(DENIED, false), Err(failed("LIST 403", false))).is_none());
        assert!(
            wait(
                &failed("s3 GET s3://b/k returned 400 InvalidRequest: x", false),
                gone()
            )
            .is_none()
        );
    }
}

#[cfg(test)]
mod staging_order {
    use super::*;

    fn message(id: &str, seq: u64) -> Message {
        Message {
            id: id.into(),
            text: "text".into(),
            mode: Mode::Next,
            epoch: "s1".into(),
            seq,
        }
    }

    /// Issue 1393: two messages wait in `staging` for their branches. `staging_step` takes the
    /// head (the first one sent) back to the queue; its object is still not there, so `dispatch` keeps it back again. It goes back to the
    /// FRONT of `staging`, so the first message sent stays ahead of the second and is delivered first.
    #[test]
    fn the_head_kept_back_again_keeps_its_place_ahead_of_the_second() {
        let hook = MessagesHook::new(store::MemoryStore::new(), Settings::for_tests());
        let i = &hook.inner;
        i.keep_for_stage(&message("m1", 1));
        i.keep_for_stage(&message("m2", 2));
        i.lock().stage_look_at = Instant::now();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        assert!(
            !rt.block_on(i.staging_step()),
            "the pause is over: the head goes back to the queue"
        );
        let taken = i.lock().queue.take_next().expect("the head was requeued");
        assert_eq!(taken.id, "m1");
        // The object of m1 is still not at its key: dispatch keeps it back again.
        i.keep_for_stage(&message("m1", 1));
        let order: Vec<String> = i.lock().staging.iter().map(|n| n.id.clone()).collect();
        assert_eq!(order, ["m1", "m2"], "the order the messages were sent in");
    }

    /// Message `id` waits for a late bundle that is here now (issue 1515).
    fn late_and_here(i: &Inner, id: &str, seq: u64) {
        let key = format!("m-{id}.bundle");
        let here = Download::Here(PathBuf::from("no-such-folder").join(&key));
        let now = Instant::now();
        let bundle = Fetching {
            stage: harness_protocol::messages::MessageFetchStage {
                branch: "feature/x".into(),
                key,
                state: FetchStageState::Pending,
                detail: None,
            },
            got: watch::channel(Some(here)).1,
            task: tokio::spawn(async {}).abort_handle(),
            since: now,
            look_at: now,
            looks: 1,
            unclaimed: 1,
            git_tries: 0,
            late: true,
        };
        let mut st = i.lock();
        st.fetching.insert(id.to_string(), bundle);
        st.late.push_back(message(id, seq).notice());
    }

    /// The download of a stage whose object is not there.
    fn not_there() -> Fetching {
        let now = Instant::now();
        Fetching {
            stage: harness_protocol::messages::MessageFetchStage {
                branch: "feature/x".into(),
                key: "m-x.bundle".into(),
                state: FetchStageState::Pending,
                detail: None,
            },
            got: watch::channel(Some(Download::NotYet(NO_KEY.into()))).1,
            task: tokio::spawn(async {}).abort_handle(),
            since: now,
            look_at: now,
            looks: 0,
            unclaimed: 0,
            git_tries: 0,
            late: false,
        }
    }

    /// Issue 1515: a late message whose bundle came does not go out before a message that was sent earlier and still waits for its stage.
    #[tokio::test]
    async fn i1515_a_late_message_does_not_pass_an_earlier_one_that_is_being_staged() {
        let hook = MessagesHook::new(store::MemoryStore::new(), Settings::for_tests());
        let i = &hook.inner;
        i.keep_for_stage(&message("m1", 1));
        late_and_here(i, "m2", 2);
        i.lock().stage_look_at = Instant::now() + Duration::from_secs(60);
        assert!(i.waits_for_stage().await, "nothing goes out");
        assert!(i.lock().queue.is_empty(), "the later message waits");
        // The look at the earlier one: it is the next to be claimed.
        i.lock().stage_look_at = Instant::now();
        assert!(!i.waits_for_stage().await);
        let next = i.lock().queue.take_next().map(|n| n.id);
        assert_eq!(next.as_deref(), Some("m1"));
    }

    /// Issue 1515: a late message that was sent before the one in `staging` goes out as soon as its bundle came.
    #[tokio::test]
    async fn i1515_an_earlier_late_message_does_not_wait_for_a_later_one_that_is_being_staged() {
        let hook = MessagesHook::new(store::MemoryStore::new(), Settings::for_tests());
        let i = &hook.inner;
        i.keep_for_stage(&message("m2", 2));
        i.lock().stage_look_at = Instant::now() + Duration::from_secs(60);
        late_and_here(i, "m1", 1);
        assert!(!i.waits_for_stage().await, "the earlier message goes out");
        let next = i.lock().queue.take_next().map(|n| n.id);
        assert_eq!(next.as_deref(), Some("m1"));
        assert_eq!(i.lock().staging.len(), 1, "the later one waits on");
    }

    /// Issue 1515: a message whose branch is being staged and of which no download began (an interrupt gave its claim back) keeps the run open and
    /// its place too when its next claim fails.
    #[tokio::test]
    async fn i1515_a_failed_claim_before_the_first_download_keeps_the_place() {
        let store = store::MemoryStore::new();
        let hook = MessagesHook::new(store.clone(), Settings::for_tests());
        let (_cancel, rx) = watch::channel(false);
        let log = crate::logging::MemoryLog::new();
        hook.bind(Wiring::new(DriverCtl::new(), rx, log));
        let i = &hook.inner;
        i.lock().epoch = Some("s1".into());
        i.sync_epoch().await;
        for (id, seq) in [("m1", 1), ("m2", 2)] {
            store.accept(message(id, seq)).unwrap();
            i.lock().queue.requeue(message(id, seq).notice());
        }
        store.stage_pending(
            "m1",
            harness_protocol::messages::MessageFetchStage {
                branch: "feature/x".into(),
                key: "m-m1.bundle".into(),
                state: FetchStageState::Pending,
                detail: None,
            },
        );
        store.fail(Op::Claim, 3);
        let until = Instant::now() + Duration::from_secs(3600);
        assert!(i.next_message(until, false).await.is_none());
        assert!(i.staging_hold().is_some(), "the run is kept open");
        i.lock().stage_look_at = Instant::now() + Duration::from_secs(60);
        assert!(i.next_message(until, false).await.is_none());
        assert_eq!(store.state("m2"), Some(State::Pending), "m2 waits");
        assert_eq!(i.waiting_unclaimed(), ["m1", "m2"]);
    }

    /// A module bound to a run in session `s1`, over `store`; each call is made once.
    async fn in_session(store: &Arc<store::MemoryStore>) -> Arc<MessagesHook> {
        let mut settings = Settings::for_tests();
        settings.retries = 1;
        settings.min_left = Duration::ZERO;
        let hook = MessagesHook::new(store.clone(), settings);
        let log = crate::logging::MemoryLog::new();
        hook.bind(Wiring::new(DriverCtl::new(), watch::channel(false).1, log));
        hook.inner.lock().epoch = Some("s1".into());
        hook.inner.sync_epoch().await;
        hook
    }

    /// The vote of the module at the seal of a run whose engine reported done, with an hour left.
    async fn sealed(hook: &Arc<MessagesHook>) -> TurnVote {
        asked_for_a_vote(hook, true).await
    }

    /// The same at the end of a turn.
    async fn turn_ended(hook: &Arc<MessagesHook>) -> TurnVote {
        asked_for_a_vote(hook, false).await
    }

    async fn asked_for_a_vote(hook: &Arc<MessagesHook>, seal: bool) -> TurnVote {
        use crate::direct::classify::{PromptDone, RawEnd, classify};
        let raw = RawEnd {
            watched: Watched::Done(Ok(PromptDone {
                stop_reason: "end_turn".into(),
                usage: None,
            })),
            cancel_sent: false,
            message: "Done.".into(),
            setup_error: None,
        };
        let classified = classify(&raw);
        let end = TurnEnd {
            n: 1,
            session_id: Some("s1"),
            session: 1,
            raw: &raw,
            classified: &classified,
            files_changed: Some(1),
            interrupted: false,
            engine_working: false,
            time_left: Duration::from_secs(3600),
            tool_calls: 0,
        };
        if seal {
            hook.on_seal(&end).await
        } else {
            hook.on_turn_end(&end).await
        }
    }

    /// Issue 1515: the claim of another message (sent as `now`) fails at the look at a message that waits for its branch, and so does the seal: the
    /// run is still kept open for the one that waits, which keeps its place.
    #[tokio::test]
    async fn i1515_a_failed_claim_of_another_message_keeps_the_staged_one_waiting() {
        let store = store::MemoryStore::new();
        let hook = in_session(&store).await;
        let i = &hook.inner;
        store.accept(message("m1", 1)).unwrap();
        i.keep_for_stage(&message("m1", 1));
        i.lock().fetching.insert("m1".into(), not_there());
        i.lock().stage_look_at = Instant::now();
        let now = Message {
            mode: Mode::Now,
            ..message("m2", 2)
        };
        store.accept(now.clone()).unwrap();
        i.lock().queue.requeue(now.notice());
        store.fail(Op::Claim, 1);
        store.fail(Op::Seal, 1);
        assert_eq!(sealed(&hook).await, TurnVote::Done);
        assert!(hook.seal_hold().is_some(), "the run is kept open");
        assert_eq!(i.waiting_unclaimed(), ["m1", "m2"]);
    }

    /// Issue 1515: the store fails every claim, and another message (sent as `now`, or before it) is claimed first at each look at one that waits for its
    /// branch. The looks of the one that waits are counted all the same, so the run is not held open until its deadline.
    #[tokio::test]
    async fn i1515_the_claims_of_another_message_that_keep_failing_do_not_hold_the_run() {
        for (mode, seq) in [(Mode::Now, 2), (Mode::Next, 0)] {
            let store = store::MemoryStore::new();
            let hook = in_session(&store).await;
            let i = &hook.inner;
            store.accept(message("m1", 1)).unwrap();
            i.keep_for_stage(&message("m1", 1));
            i.lock().fetching.insert("m1".into(), not_there());
            let other = Message {
                mode,
                ..message("m2", seq)
            };
            store.accept(other.clone()).unwrap();
            i.lock().queue.requeue(other.notice());
            store.fail(Op::Claim, 100_000);
            let until = Instant::now() + Duration::from_secs(3600);
            let mut looks = 0;
            while i.staging_hold().is_some() {
                looks += 1;
                assert!(looks <= CLAIM_TRIES, "{mode:?}: the run is held open");
                i.lock().stage_look_at = Instant::now();
                assert!(i.next_message(until, false).await.is_none());
            }
            assert_eq!(looks, CLAIM_TRIES);
            assert_eq!(i.waiting_unclaimed(), ["m1", "m2"]);
        }
    }

    /// Issue 1515: the same look at a late message, whose bundle is here: the claim of the other message and the seal fail once, and the late one still
    /// keeps the run open.
    #[tokio::test]
    async fn i1515_a_failed_claim_of_another_message_keeps_a_late_one_waiting() {
        let store = store::MemoryStore::new();
        let hook = in_session(&store).await;
        let i = &hook.inner;
        store.accept(message("m1", 1)).unwrap();
        late_and_here(i, "m1", 1);
        let now = Message {
            mode: Mode::Now,
            ..message("m2", 2)
        };
        store.accept(now.clone()).unwrap();
        i.lock().queue.requeue(now.notice());
        store.fail(Op::Claim, 1);
        store.fail(Op::Seal, 1);
        assert_eq!(sealed(&hook).await, TurnVote::Done);
        assert!(hook.seal_hold().is_some(), "the run is kept open");
        assert_eq!(i.waiting_unclaimed(), ["m1", "m2"]);
    }

    /// Issue 1515: a claim of a message that waits for its branch, staged or late, was applied and its answer lost. Once it is taken over it waits in no
    /// list, and when it turns out to be late it waits in one only, so it holds nobody up.
    #[tokio::test]
    async fn i1515_a_message_taken_over_waits_in_one_list_only() {
        for late in [false, true] {
            let store = store::MemoryStore::new();
            let hook = in_session(&store).await;
            let i = &hook.inner;
            store.accept(message("m1", 1)).unwrap();
            if late {
                late_and_here(i, "m1", 1);
            } else {
                i.keep_for_stage(&message("m1", 1));
                i.lock().fetching.insert("m1".into(), not_there());
                i.lock().stage_look_at = Instant::now();
            }
            store.lose_response(Op::Claim, 1);
            let until = Instant::now() + Duration::from_secs(3600);
            assert!(i.next_message(until, false).await.is_none());
            assert_eq!(i.waiting_unclaimed(), ["m1"], "TRIGGER PRESENT");
            i.reconcile(false, false).await;
            assert!(i.waiting_unclaimed().is_empty(), "late {late}");
            // What `prepare` does with a claimed message whose bundle is late.
            let m = i.lock().ready.pop_front().unwrap();
            i.give_back(&m.id).await;
            i.keep_late(m.notice());
            assert_eq!(i.waiting_unclaimed(), ["m1"], "it waits once");
        }
    }

    /// Issue 1515: two messages wait for their branches, a third one is claimed first and the store fails. The pause between two looks grows for them
    /// as it does for one, so the tries are not used up in seconds.
    #[tokio::test]
    async fn i1515_the_pause_of_two_staged_messages_grows_while_the_store_fails() {
        let store = store::MemoryStore::new();
        let hook = in_session(&store).await;
        let i = &hook.inner;
        for (id, seq) in [("m1", 1), ("m2", 2)] {
            store.accept(message(id, seq)).unwrap();
            i.keep_for_stage(&message(id, seq));
            i.lock().fetching.insert(id.into(), not_there());
        }
        let now = Message {
            mode: Mode::Now,
            ..message("m3", 3)
        };
        store.accept(now.clone()).unwrap();
        i.lock().queue.requeue(now.notice());
        store.fail(Op::Claim, 100_000);
        for _ in 0..CLAIM_TRIES - 1 {
            i.lock().stage_look_at = Instant::now();
            assert_eq!(sealed(&hook).await, TurnVote::Done);
        }
        assert_eq!(hook.seal_hold(), Some(i.settings.store_timeout));
        let next = i.lock().stage_look_at;
        assert!(next > Instant::now() + i.settings.store_timeout / 2);
        assert_eq!(i.waiting_unclaimed(), ["m1", "m2", "m3"]);
    }

    /// Issue 1515: the pause of a message whose object is not there has grown; one failed claim does not make the looks frequent again.
    #[tokio::test]
    async fn i1515_a_failed_claim_does_not_shorten_a_pause_that_has_grown() {
        let store = store::MemoryStore::new();
        let hook = in_session(&store).await;
        let i = &hook.inner;
        store.accept(message("m1", 1)).unwrap();
        i.keep_for_stage(&message("m1", 1));
        i.lock().fetching.insert("m1".into(), not_there());
        i.lock().stage_pause = i.settings.store_timeout;
        i.lock().stage_look_at = Instant::now();
        store.fail(Op::Claim, 1);
        let until = Instant::now() + Duration::from_secs(3600);
        assert!(i.next_message(until, false).await.is_none());
        assert_eq!(hook.seal_hold(), Some(i.settings.store_timeout));
    }

    /// Issue 1515: while the claim of a staged message is out, another path takes the message over, and then that claim fails: the message goes out and
    /// is not put back to wait.
    #[tokio::test]
    async fn i1515_a_failed_claim_puts_no_message_back_that_another_path_took() {
        let store = store::MemoryStore::new();
        let hook = in_session(&store).await;
        let i = &hook.inner;
        store.accept(message("m1", 1)).unwrap();
        i.keep_for_stage(&message("m1", 1));
        i.lock().fetching.insert("m1".into(), not_there());
        i.lock().stage_look_at = Instant::now();
        store.delay(Op::Claim, Duration::from_millis(200));
        store.fail(Op::Claim, 1);
        let until = Instant::now() + Duration::from_secs(3600);
        let taken = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            i.lock().ready.push_back(message("m1", 1));
        };
        let (vote, ()) = tokio::join!(i.next_message(until, false), taken);
        assert!(i.waiting_unclaimed().is_empty(), "it waits for nothing");
        assert_eq!(vote, Some(TurnVote::Prompt("text".into())));
    }

    /// Issue 1515: the last try of a message was applied and its answer lost. The seal of that decision gives the claim back before it asks the store,
    /// which refuses a seal while a message is claimed: the message behind it goes out.
    #[tokio::test]
    async fn i1515_a_message_given_up_with_its_claim_applied_does_not_end_the_run() {
        let store = store::MemoryStore::new();
        let hook = in_session(&store).await;
        let i = &hook.inner;
        store.accept(message("m1", 1)).unwrap();
        i.keep_for_stage(&message("m1", 1));
        i.lock().fetching.insert("m1".into(), not_there());
        i.lock().stage_look_at = Instant::now();
        i.lock().claims_failed.insert("m1".into(), CLAIM_TRIES - 1);
        store.accept(message("m2", 2)).unwrap();
        store.lose_response(Op::Claim, 1);
        assert_eq!(sealed(&hook).await, TurnVote::Prompt("text".into()));
        assert_eq!(i.lock().given_up.len(), 1, "TRIGGER PRESENT");
        assert_eq!(store.state("m1"), Some(State::Pending));
        assert_eq!(store.state("m2"), Some(State::Dispatching));
    }

    /// Issue 1515: the seal that gives a message up still asks the store what is pending: a message that no hand-out had named yet goes out.
    #[tokio::test]
    async fn i1515_the_seal_that_gives_a_message_up_sends_the_one_behind_it() {
        let store = store::MemoryStore::new();
        let hook = in_session(&store).await;
        let i = &hook.inner;
        store.accept(message("m1", 1)).unwrap();
        i.keep_for_stage(&message("m1", 1));
        i.lock().fetching.insert("m1".into(), not_there());
        store.accept(message("m2", 2)).unwrap();
        // Each claim of m1, and between two of them the question what this worker holds.
        store.fail(Op::Claim, 2 * CLAIM_TRIES - 1);
        let mut vote = TurnVote::Done;
        for _ in 0..CLAIM_TRIES {
            assert!(hook.seal_hold().is_some(), "the run is kept open");
            i.lock().stage_look_at = Instant::now();
            vote = sealed(&hook).await;
        }
        assert_eq!(i.lock().given_up.len(), 1, "TRIGGER PRESENT");
        assert_eq!(vote, TurnVote::Prompt("text".into()));
        assert_eq!(store.state("m2"), Some(State::Dispatching));
        assert_eq!(store.state("m1"), Some(State::Pending));
    }

    /// Issue 1515: the looks at a late bundle are over and its text is to go out with the reason, and the claims fail: that is bounded as well, and the
    /// person is told. Failures count in a row: a claim that is answered starts the count again.
    #[tokio::test]
    async fn i1515_a_late_message_whose_looks_are_over_is_bounded_too() {
        let store = store::MemoryStore::new();
        let hook = in_session(&store).await;
        let i = &hook.inner;
        store.accept(message("m1", 1)).unwrap();
        late_and_here(i, "m1", 1);
        i.lock().claims_failed.insert("m1".into(), CLAIM_TRIES - 1);
        i.claim(&message("m1", 1).notice(), "s1").await.unwrap();
        i.give_back("m1").await;
        {
            let mut st = i.lock();
            let b = st.fetching.get_mut("m1").unwrap();
            b.looks = LATE_LOOKS;
            b.got = watch::channel(Some(Download::Failed("too late".into()))).1;
        }
        store.fail(Op::Claim, 100_000);
        let until = Instant::now() + Duration::from_secs(3600);
        let mut looks = 0;
        while i.staging_hold().is_some() {
            looks += 1;
            assert!(looks <= CLAIM_TRIES, "the run is held open");
            if let Some(b) = i.lock().fetching.get_mut("m1") {
                b.look_at = Instant::now();
            }
            assert!(i.next_message(until, false).await.is_none());
        }
        assert_eq!(looks, CLAIM_TRIES);
        assert_eq!(i.lock().given_up.len(), 1);
    }

    /// What the person is told of the message `id`.
    fn told(rec: &EventRecorder, id: &str) -> Vec<String> {
        rec.drain()
            .iter()
            .filter_map(|e| match &e.payload {
                harness_protocol::envelope::Payload::Inline { value } => Some(value.clone()),
                harness_protocol::envelope::Payload::ClaimCheck { .. } => None,
            })
            .filter(|v| v["reason"] == MESSAGE_NOT_DELIVERED && v["messageId"] == id)
            .map(|v| v["detail"].as_str().unwrap().to_string())
            .collect()
    }

    /// [`in_session`] with the run's events.
    async fn in_session_with_events(
        store: &Arc<store::MemoryStore>,
        settings: Settings,
    ) -> (Arc<MessagesHook>, Arc<EventRecorder>) {
        let hook = MessagesHook::new(store.clone(), settings);
        let log = crate::logging::MemoryLog::new();
        let rec = EventRecorder::new("01K5ZQ4T8M3N6P7R9S0V1W2X3Y", "direct");
        hook.bind(
            Wiring::new(DriverCtl::new(), watch::channel(false).1, log).with_events(rec.clone()),
        );
        hook.inner.lock().epoch = Some("s1".into());
        (hook, rec)
    }

    /// Issue 1519: the message m1 waits for its branch while the claims of m2, sent as `now`, fail: the store was never asked for m1, and the notice
    /// says so. The one of a message whose own claims failed says what it always said.
    #[tokio::test]
    async fn i1519_a_message_given_up_over_another_ones_claims_says_so() {
        for own in [0, 3, CLAIM_TRIES] {
            let store = store::MemoryStore::new();
            let mut settings = Settings::for_tests();
            settings.retries = 1;
            settings.min_left = Duration::ZERO;
            let (hook, rec) = in_session_with_events(&store, settings).await;
            let i = &hook.inner;
            store.accept(message("m1", 1)).unwrap();
            i.keep_for_stage(&message("m1", 1));
            i.lock().fetching.insert("m1".into(), not_there());
            let now = Message {
                mode: Mode::Now,
                ..message("m2", 2)
            };
            store.accept(now.clone()).unwrap();
            store.fail(Op::Claim, 100_000);
            let until = Instant::now() + Duration::from_secs(3600);
            for look in 0..CLAIM_TRIES {
                if look == own {
                    i.lock().queue.requeue(now.notice());
                }
                assert!(i.staging_hold().is_some(), "TRIGGER ABSENT");
                i.lock().stage_look_at = Instant::now();
                assert!(i.next_message(until, false).await.is_none());
            }
            assert!(i.staging_hold().is_none(), "the run is held open");
            let words = told(&rec, "m1");
            assert_eq!(words.len(), 1, "{words:?}");
            let says = match own {
                0 => "failed 20 times in a row, each time for another message; it waits",
                3 => "failed 20 times in a row, 3 of them for this message; it waits",
                _ => "failed 20 times in a row; it waits",
            };
            assert!(words[0].contains(says), "{own}: {words:?}");
            // The client cuts a notice at 160 characters.
            assert!(words[0].chars().count() <= 160, "{words:?}");
        }
    }

    /// Issue 1519: a claim of the other message that the store answers ends the row of its failures, for the message that waits too.
    #[tokio::test]
    async fn i1519_an_answered_claim_of_another_message_starts_the_count_again() {
        let store = store::MemoryStore::new();
        let hook = in_session(&store).await;
        let i = &hook.inner;
        store.accept(message("m1", 1)).unwrap();
        i.keep_for_stage(&message("m1", 1));
        i.lock().fetching.insert("m1".into(), not_there());
        let until = Instant::now() + Duration::from_secs(3600);
        for n in 2..CLAIM_TRIES + 4 {
            let other = Message {
                mode: Mode::Now,
                ..message(&format!("m{n}"), u64::from(n))
            };
            store.accept(other.clone()).unwrap();
            i.lock().queue.requeue(other.notice());
            store.fail(Op::Claim, 1);
            i.lock().stage_look_at = Instant::now();
            assert!(i.next_message(until, false).await.is_none());
            i.lock().queue.take(&other.id);
            i.claim(&other.notice(), "s1").await.unwrap();
        }
        assert!(
            i.lock().given_up.is_empty(),
            "the store did not fail 20 times in a row"
        );
        assert!(i.staging_hold().is_some());
    }

    /// How long a decision takes over a store that answers no call, at the real bounds and by the clock of the test: a seal, or the end of a turn,
    /// with an outcome that is still owed or with none.
    async fn decision_over_a_dead_store(owed: bool, seal: bool) -> Duration {
        let store = store::MemoryStore::new();
        let settings = Settings {
            min_left: Duration::ZERO,
            ..Settings::default()
        };
        let (hook, _rec) = in_session_with_events(&store, settings).await;
        let i = &hook.inner;
        for op in [Op::ReportEpoch, Op::Claim, Op::Release, Op::Seal] {
            store.delay(op, Duration::from_secs(3600));
        }
        for n in 1..=4 {
            let id = format!("m{n}");
            late_and_here(i, &id, n);
            i.lock().claims_failed.insert(id, CLAIM_TRIES - 1);
        }
        i.lock().claim_unsure = true;
        if owed {
            i.lock().owed.push(Owed::Release("m9".into()));
        }
        let started = Instant::now();
        let vote = if seal {
            sealed(&hook).await
        } else {
            turn_ended(&hook).await
        };
        let took = started.elapsed();
        assert_eq!(vote, TurnVote::Done);
        assert!(!i.lock().given_up.is_empty(), "TRIGGER ABSENT");
        took
    }

    /// Issue 1519: the decision that gives a message up ends before the driver switches the module off (120 s), also when no call to the store is
    /// answered. The clock is paused: it moves only when every task waits for it, so a slow host changes nothing.
    #[tokio::test(start_paused = true)]
    async fn i1519_a_decision_over_a_store_that_never_answers_ends_before_the_drivers_limit() {
        let limit = crate::direct::hooks::Limits::default().decision;
        for (owed, seal) in [(false, true), (true, true), (true, false)] {
            let took = decision_over_a_dead_store(owed, seal).await;
            assert!(took < limit, "{owed} {seal}: {took:?} of {limit:?}");
            // TRIGGER: the calls were waited for.
            assert!(took > Settings::default().store_timeout, "{took:?}");
        }
    }

    /// Issue 1515: a late message whose claim fails holds nobody up, and the message behind one that is given up goes out in the same decision.
    #[tokio::test]
    async fn i1515_a_failing_claim_of_a_late_message_holds_nobody_up() {
        for tries in [1, CLAIM_TRIES] {
            let store = store::MemoryStore::new();
            let hook = in_session(&store).await;
            let i = &hook.inner;
            for (id, seq) in [("m1", 1), ("m2", 2)] {
                store.accept(message(id, seq)).unwrap();
            }
            late_and_here(i, "m1", 1);
            i.lock().claims_failed.insert("m1".into(), tries - 1);
            i.lock().queue.requeue(message("m2", 2).notice());
            store.fail(Op::Claim, 1);
            let until = Instant::now() + Duration::from_secs(3600);
            let mut vote = i.next_message(until, false).await;
            if tries == 1 {
                assert!(vote.is_none() && i.lock().late.len() == 1);
                vote = i.next_message(until, false).await;
            }
            assert_eq!(vote, Some(TurnVote::Prompt("text".into())), "{tries}");
            assert_eq!(store.state("m2"), Some(State::Dispatching));
        }
    }

    /// Issue 1515: a `now` message whose branch is being staged is claimed before an earlier one that waits too, and that claim fails: the earlier
    /// one stays first.
    #[tokio::test]
    async fn i1515_a_failed_claim_does_not_put_a_message_before_an_earlier_one() {
        let store = store::MemoryStore::new();
        let hook = in_session(&store).await;
        let i = &hook.inner;
        store.accept(message("m1", 1)).unwrap();
        i.keep_for_stage(&message("m1", 1));
        let now = Message {
            mode: Mode::Now,
            ..message("m2", 2)
        };
        store.accept(now.clone()).unwrap();
        i.lock().queue.requeue(now.notice());
        for id in ["m1", "m2"] {
            i.lock().fetching.insert(id.into(), not_there());
        }
        i.lock().stage_look_at = Instant::now();
        store.fail(Op::Claim, 1);
        let until = Instant::now() + Duration::from_secs(3600);
        assert!(i.next_message(until, false).await.is_none());
        // The earlier one is claimed next; its object is still not there, so it is kept back again.
        let next = i.lock().queue.take_next().map(|n| n.id);
        assert_eq!(next.as_deref(), Some("m1"));
        i.keep_for_stage(&message("m1", 1));
        let order: Vec<String> = i.lock().staging.iter().map(|n| n.id.clone()).collect();
        assert_eq!(order, ["m1", "m2"]);
    }

    /// Issue 1515: a failed claim was applied. The message is taken over once and leaves the messages that wait for a branch; a change of the session
    /// forgets what this one counted and gave up.
    #[tokio::test]
    async fn i1515_a_claim_whose_answer_was_lost_is_sent_once_and_a_new_session_counts_anew() {
        let store = store::MemoryStore::new();
        let hook = in_session(&store).await;
        let i = &hook.inner;
        store.accept(message("m1", 1)).unwrap();
        i.keep_for_stage(&message("m1", 1));
        i.lock().fetching.insert("m1".into(), not_there());
        i.lock().stage_look_at = Instant::now();
        store.lose_response(Op::Claim, 1);
        let until = Instant::now() + Duration::from_secs(3600);
        assert!(i.next_message(until, false).await.is_none());
        i.reconcile(false, false).await;
        let vote = i.next_message(until, false).await;
        assert_eq!(vote, Some(TurnVote::Prompt("text".into())));
        assert!(i.lock().staging.is_empty() && i.staging_hold().is_none());
        i.lock().given_up.push(message("m2", 2).notice());
        i.lock().claims_failed.insert("m3".into(), 1);
        hook.on_event(&Event::SessionStarted(
            crate::direct::hooks::SessionStarted {
                session_id: "s2",
                number: 2,
                response: &serde_json::json!({}),
                cwd: "/w",
                trigger: None,
            },
        ));
        let st = i.lock();
        assert!(st.given_up.is_empty() && st.claims_failed.is_empty());
    }

    /// Issue 1515: every claim of a message that waits for its stage fails, or is applied and its answer is lost. After a bounded number of
    /// tries the run is not held open for it, this session does not send it, and it is pending for the next session.
    #[tokio::test]
    async fn i1515_a_message_whose_claims_keep_failing_is_given_back_for_the_next_session() {
        for lost in [false, true] {
            let store = store::MemoryStore::new();
            let hook = MessagesHook::new(store.clone(), Settings::for_tests());
            let (_cancel, rx) = watch::channel(false);
            let log = crate::logging::MemoryLog::new();
            hook.bind(Wiring::new(DriverCtl::new(), rx, log));
            let i = &hook.inner;
            i.lock().epoch = Some("s1".into());
            i.sync_epoch().await;
            store.accept(message("m1", 1)).unwrap();
            late_and_here(i, "m1", 1);
            {
                // Its object is not there, and it is no late one.
                let mut st = i.lock();
                st.late.clear();
                let b = st.fetching.get_mut("m1").unwrap();
                b.late = false;
                b.got = watch::channel(Some(Download::NotYet(NO_KEY.into()))).1;
            }
            i.keep_for_stage(&message("m1", 1));
            if lost {
                store.lose_response(Op::Claim, 100_000);
            } else {
                store.fail(Op::Claim, 100_000);
            }
            let until = Instant::now() + Duration::from_secs(3600);
            let mut looks = 0;
            while i.staging_hold().is_some() {
                looks += 1;
                assert!(looks < 200, "the run is held open");
                i.lock().stage_look_at = Instant::now();
                assert!(i.next_message(until, false).await.is_none());
            }
            assert!(looks > 5, "it gave up after {looks} tries");
            store.lose_response(Op::Claim, 0);
            store.fail(Op::Claim, 0);
            // What the seal asks, then the end of a session that hands the run over.
            i.reconcile(false, false).await;
            assert!(i.next_message(until, false).await.is_none());
            assert_eq!(store.state("m1"), Some(State::Pending), "lost {lost}");
            assert_eq!(i.waiting_unclaimed(), ["m1"]);
            i.lock().driver_ended = true;
            i.close(true).await;
            assert_eq!(store.state("m1"), Some(State::Pending), "lost {lost}");
        }
    }
}

#[cfg(test)]
mod late_notice {
    use super::*;

    /// The review of issue 1493, ruling H1 (b): a notice can come back into the queue without passing its memory of taken ids
    /// (`Queue::requeue` after a claim that failed while another path took the message, or a memory that is full). When the message is
    /// one another path holds (here: voted and sent, `handled`), the interrupt drops the notice before the cap: no notice to the user, no
    /// interrupt spent and no claim, also with the cap at 0.
    #[test]
    fn i1493fix_a_requeued_notice_of_a_message_another_path_holds_is_dropped_before_the_cap() {
        let store = store::MemoryStore::new();
        let mut settings = Settings::for_tests();
        settings.interrupts = 0;
        let hook = MessagesHook::new(store.clone(), settings);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_cancel, rx) = watch::channel(false);
        // The worker of the module's background calls is spawned at the bind: inside the runtime.
        rt.block_on(async {
            hook.bind(Wiring::new(
                DriverCtl::new(),
                rx,
                crate::logging::MemoryLog::new(),
            ));
        });
        let i = &hook.inner;
        {
            let mut st = i.lock();
            st.epoch = Some("s1".into());
            st.handled.insert("m1".into());
            st.queue.requeue(Notice {
                id: "m1".into(),
                seq: 0,
                mode: Mode::Now,
                epoch: "s1".into(),
                bytes: 4,
            });
        }
        let _ = rt.block_on(i.interrupt_for(Pick::Queued("m1".into()), 1));
        let st = i.lock();
        assert!(st.told.is_empty(), "no notice: {:?}", st.told);
        assert!(!st.queue.contains("m1"), "the notice is dropped");
        assert_eq!(st.interrupts, 0);
        drop(st);
        assert!(
            !store.calls().iter().any(|c| c.starts_with("claim ")),
            "{:?}",
            store.calls()
        );
    }
}
