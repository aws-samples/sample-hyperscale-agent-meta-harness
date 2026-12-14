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
//!   confirmation. The interrupt counter and the rule that an interrupt stop opens no question are unchanged. A `now` message that
//!   found no prompt to interrupt (the engine works through the goal plugin's follow-up rounds, or the run is between two prompts, in a
//!   retry wait or setting a session up) goes out at the next turn end, and the user reads the same notice, once.
//! - The user's cancel stays final and separate from the interrupt: a vote that comes back after it is dropped by the driver; this
//!   module claims nothing once it is up and closes the run for the cancel.
//! - `on_shutdown` / `on_finalize`: every ending. A claimed message that never went out ends failed (not sent), admission closes
//!   with a terminal seal (pending and held messages end rejected), and the engine's leftover processes are reaped before the end
//!   commit and the bundle.
//! - Tripwire: a reply of `end_turn` with usage 0, no update since the prompt and an answer within moments is the engine's queue, never
//!   a done report. The engine is replaced (processes reaped, a fresh session follows) and no `/now` relies on its cancel. When
//!   the reap cannot vouch that the engine's processes are gone the run stops instead of sending a prompt beside them. One answer of
//!   that shape is expected and trips nothing: the answer to a message this module voted while another module said the engine
//!   works by itself (`TurnEnd.engine_working`: the goal plugin's follow-up rounds). The engine takes that message behind the round it
//!   is working on, and the engine is kept. The module remembers such a message until the engine has begun a run after it took the
//!   message (the observer's log of the engine's runs counts them). When no module says the engine works any more and no run began
//!   since, the round the message arrived in was the engine's last and the engine cannot have read the message: it goes out once
//!   more, as an ordinary prompt to the idle engine, and is the same delivery for the control plane and for the record of the run.
//!   The engine's runs are counted when such a message's prompt goes out (issue 1325), so a run the engine began for it before it
//!   answered counts as the message's own. When the run ends with such a message still remembered (another module's stop, such as the
//!   goal loop's brake, can end it before a turn end or the seal sends the message again), the close names each to the user, once.
//! - Continuation: after the first done-looking stop 300 s of the run's time must remain for another message turn; a message that finds
//!   less ends rejected (`run-sealed`) and the run is sealed. No count of turns and no limit on extra work apply by default. A stage may
//!   still set `AGENTD_MESSAGES_MAX_TURNS` and `AGENTD_MESSAGES_MAX_EXEC_S`: a message beyond them ends rejected (`continuation-limit`) and the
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
/// Issue 1233: the reason of the user notice for a message the run's end rejected before it went out (`turn.progress`, kind `notify`).
pub const MESSAGE_NOT_DELIVERED: &str = "message-not-delivered";

pub use types::{
    ClaimOutcome, Delivered, FailReason, Held, History, HistoryError, MAX_TEXT_BYTES, Message,
    Mode, Notice, Refusal, RejectReason, SealMode, SealOutcome, State, StoreError,
};

use crate::BoxFuture;
use crate::acp::{Dir, Watched};
use crate::direct::goal::rounds::{RoundLine, RoundsReader};
use crate::direct::hooks::{
    DirectHook, DriverCtl, EngineStop, Event, Finalize, FirstPromptAsk, HookEnv, ResumeAsk,
    Shutdown, StartupCtx, SummaryCtx, TurnEnd, TurnVote, Wire, first_prompt_with, resume_with,
};
use crate::direct::retry::RESUME_PROMPT_INTERRUPTED;
use crate::events::EventRecorder;
use crate::logging::LogSink;
use harness_protocol::api::internal::PendingControl;
use harness_protocol::direct::DIRECT_TURN;
use harness_protocol::envelope::EventType;
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc, oneshot, watch};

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
    /// Interrupts (`/now`) per run.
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
    /// One decision of the module (a turn end or the seal) stops looking for another message after this long; the driver cuts a module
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
    /// The observer's log of the engine's own runs: one start line for each run the engine begins, also the runs of a loop it
    /// drives by itself (the goal plugin's follow-up rounds). `None` when the engine has no such log. The engine's user writes the
    /// file, so it vouches for nothing: here it only decides whether a message the engine took behind a round is sent again.
    pub rounds: Option<PathBuf>,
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
        }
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

    /// The file the engine's observer writes a start line to for each run the engine begins ([`Wiring::rounds`]).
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
    /// Issue 1325: how many runs the engine had begun when the prompt of such a vote went out ([`Inner::runs_begun`]). An engine that
    /// ran the prompt at once answers after that run began, so a count taken at the answer would hold the message's own run.
    runs: Option<u64>,
}

/// How many pieces of the observer's log one count of the engine's runs reads ([`Inner::runs_begun`]): 8 pieces of 256 KiB.
const RUNS_READS: usize = 8;

/// A message that went out while the engine worked by itself and that the engine took behind the round it was working on.
struct Behind {
    id: String,
    text: String,
    session: String,
    /// How many runs the engine had begun when it answered the prompt ([`Inner::runs_begun`]); `None` when nothing counts them, and for
    /// a message that waits behind one that had to go out again.
    runs: Option<u64>,
    /// The message was voted again and its prompt has not been seen yet.
    again: bool,
    /// Review of issue 1325: a count of the engine's runs showed that the engine had not reached the message ([`Inner::unread`] found it
    /// unread, as the front voted again or as one behind it). The close names such a message "not read" although `runs` and `again`
    /// no longer give a count.
    known_unread: bool,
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
            | Self::NotRead(id) => id,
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
    /// Issue 1233: the whole prompt `voted` goes out in when it is not its text alone: the resume of the retry ladder that carries it
    /// ([`crate::direct::hooks::resume_with`]). The acknowledgement compares the prompt that went out with this.
    voted_prompt: Option<String>,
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
    /// Issue 1360: the next seal is the one the review round follows ([`DirectHook::on_seal_before_round`]); the seal reads it once.
    before_round: bool,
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
    /// Messages that were voted as a prompt (or taken over), so a repeated claim of one is never sent a second time.
    handled: HashSet<String>,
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
    /// Messages the engine took behind a round it was working on, oldest first. One leaves the list when the engine began a
    /// run after it took the message, when the message went out again, or when the session ended.
    behind: VecDeque<Behind>,
    /// Issue 1233: the messages the run's terminal seal rejected before they went out, named by the close ([`Inner::name_sealed`]); the
    /// summary's observations list them ([`DirectHook::on_summary`]).
    not_delivered: Vec<(String, RejectReason)>,
    stats: Stats,
}

enum Job {
    Epoch(String, u32),
    Submitted(String, u32),
    Release(String),
    Barrier(oneshot::Sender<()>),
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
    /// Interrupts (`now`) the run may make: the stage's count, or the request's `limits.interrupts` once the run's request is known.
    interrupt_cap: AtomicU32,
    /// `session/update` messages from the engine since the latest prompt was sent.
    updates: AtomicU32,
    /// Claims an interrupt is making; a turn end waits for them so a message claimed a moment ago is not lost.
    claiming: AtomicU32,
    claim_done: Notify,
    /// Interrupts are served one at a time, in the order the control plane gave.
    gate: tokio::sync::Mutex<()>,
    /// Tests only: the next question whether a prompt is open is answered yes ([`MessagesHook::pretend_prompt_open`]).
    pretend_open: AtomicBool,
    /// Who hears of each delivery (issue 1155: the goal module), set by [`MessagesHook::tell`].
    heard: OnceLock<Arc<crate::direct::hooks::UserMessages>>,
    /// The reader of the observer's log ([`Wiring::rounds`]) and the start lines it has read so far.
    runs: Mutex<Option<(RoundsReader, u64)>>,
    /// Issue 1257: the machine is the run's first (`HookEnv.turn` 1, set at the startup): its first prompt may carry a message the user
    /// sent before the run started ([`DirectHook::on_first_prompt`]). Taken by that one question.
    first_turn: AtomicBool,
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
                    voted_prompt: None,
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
                    round_due: false,
                    in_round: false,
                    owed: Vec::new(),
                    acking: HashSet::new(),
                    claim_unsure: false,
                    handled: HashSet::new(),
                    switching: HashSet::new(),
                    demoted: HashSet::new(),
                    told: HashSet::new(),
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
                pretend_open: AtomicBool::new(false),
                heard: OnceLock::new(),
                runs: Mutex::new(None),
                first_turn: AtomicBool::new(false),
            }),
        })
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
        if self.inner.wiring.set(w).is_ok() {
            let rx = self
                .inner
                .jobs_rx
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take();
            if let Some(rx) = rx {
                tokio::spawn(worker(self.inner.clone(), rx));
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

    /// The interrupts this run may make.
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
        let started = Instant::now();
        let _ = tokio::time::timeout(Duration::from_secs(12), self.inner.close()).await;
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
            // Only a `now` message that is new to the queue, and only while a prompt is open, starts an interrupt (issue 1360: never the
            // review round's prompt).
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
            match tokio::time::timeout(self.settings.store_timeout, f()).await {
                Ok(Ok(v)) => return Ok(v),
                Ok(Err(e)) if e.retryable => last = e,
                Ok(Err(e)) => return Err(e),
                Err(_) => last = StoreError::retryable(format!("{what} timed out")),
            }
            if attempt < attempts {
                tokio::time::sleep(self.settings.retry_pause * attempt).await;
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
        let _ = tokio::time::timeout(bound, rx).await;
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

    async fn settle_failed(&self, id: &str, why: FailReason, quick: bool) {
        if let Err(e) = self
            .attempt(quick, "failed", || self.store.failed(id, why))
            .await
        {
            self.owe_or_log(Owed::Failed(id.to_string(), why), "failing a message", &e);
        }
    }

    async fn reject_for_limit(&self, id: &str) {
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
                    self.attempt(quick, "not-read", || self.store.not_read(id))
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
                        Owed::Failed(..) | Owed::NotRead(_) => {}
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
                self.log(&format!("claim of {} refused: {why:?}", n.id));
                Ok(None)
            }
        }
    }

    /// Turns a claimed message into the vote, or ends it: too long (failed), over the allowance or too late (given back, then
    /// rejected). The claim is never abandoned silently. The clock is read now, when the message is about to go out. `working`: the poll
    /// said the engine works by itself (`TurnEnd.engine_working`); it is kept with the vote for the answer of the prompt (the tripwire).
    async fn dispatch(&self, m: Message, until: Instant, working: bool) -> Option<TurnVote> {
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
        let text = m.text.clone();
        self.lock().handled.insert(m.id.clone());
        // A vote the driver never sent is given back before this one replaces it.
        let older = {
            let mut st = self.lock();
            st.voted_working = working;
            st.voted_prompt = None;
            st.voted.replace(m)
        };
        if let Some(old) = older {
            self.give_back(&old.id).await;
        }
        Some(TurnVote::Prompt(text))
    }

    /// The next message to send, claimed: the interrupt's message first, then the queue. `until` is the run's deadline; `working` is what
    /// the poll said about the engine (`TurnEnd.engine_working`, always false at the seal).
    async fn next_message(&self, until: Instant, working: bool) -> Option<TurnVote> {
        let cap = Instant::now() + self.settings.decision_cap;
        let mut claims_until: Option<Instant> = None;
        loop {
            if Instant::now() >= cap {
                self.log("the decision took too long; the rest waits for the next turn end");
                return None;
            }
            let ready = self.lock().ready.pop_front();
            if let Some(m) = ready {
                if let Some(v) = self.dispatch(m, until, working).await {
                    return Some(v);
                }
                continue;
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
                // The allowance is spent: the message is refused for it without a claim.
                self.reject_for_limit(&n.id).await;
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
                        // A message that is still `now` here started no interrupt, because no prompt was open when it came:
                        // the engine was working through the goal plugin's follow-up rounds, or the run was between two prompts, in
                        // a retry wait or setting a session up. Nothing was cancelled for it, at the first ask of a stop as at a
                        // later one, and the user is told in the words of every other interrupt that could not cancel (a demoted
                        // message is `next` by now and was told then).
                        if n.mode == Mode::Now {
                            self.notice("could not interrupt; delivered after this turn", &id);
                        }
                        return Some(v);
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    // The store cannot answer: the message stays eligible there and here, and the run is not held for it.
                    self.failed(&format!("claim of {}", n.id), &e);
                    self.lock().queue.requeue(n);
                    return None;
                }
            }
        }
    }

    /// After a claim whose answer may have been lost: asks the control plane what this agentd holds in `dispatching` (a claim without an id)
    /// and takes over what it does not know. A message it never sent and that was claimed in the current session is queued to go out
    /// (`ready`); one claimed in an older session is given back, and the control plane holds it for the user to confirm. Nothing the module
    /// already handles is touched. A failed question leaves the doubt for the next try.
    async fn reconcile(&self, quick: bool) {
        let epoch = {
            let st = self.lock();
            if !st.claim_unsure {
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
            // The decision is taken under the lock; the call to the control plane is made after it.
            let adopt = {
                let mut st = self.lock();
                st.queue.remove(&id);
                if h.current_session && st.epoch.as_deref() == Some(epoch.as_str()) {
                    st.stats.claims += 1;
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
    /// may be lost: the seal asks again.
    async fn adopt_first(&self, epoch: &str) {
        let held = match self.quick("held", || self.store.held(epoch)).await {
            Ok(h) => h,
            Err(e) => {
                self.lock().claim_unsure = true;
                self.failed("asking for a message before the first prompt", &e);
                return;
            }
        };
        for h in held {
            let id = h.message.id.clone();
            let adopt = {
                let mut st = self.lock();
                if st.handled.contains(&id) || st.ready.iter().any(|m| m.id == id) {
                    continue;
                }
                st.queue.remove(&id);
                if h.current_session && st.epoch.as_deref() == Some(epoch) {
                    st.stats.claims += 1;
                    st.ready.push_back(h.message);
                    true
                } else {
                    false
                }
            };
            if !adopt {
                self.give_back(&id).await;
            }
        }
    }

    /// Waits (bounded) for the claims an interrupt is making.
    async fn settle_claims(&self) {
        self.settle_claims_for(self.settings.store_timeout * 2)
            .await;
    }

    async fn settle_claims_for(&self, bound: Duration) {
        let end = Instant::now() + bound;
        while self.claiming.load(Ordering::SeqCst) > 0 && Instant::now() < end {
            let _ =
                tokio::time::timeout(Duration::from_millis(50), self.claim_done.notified()).await;
        }
    }

    // ---- /now --------------------------------------------------------------------------------------------------------------------

    /// One `now` message, asked while the prompt numbered `aimed` was open. The cancel it makes must hit that prompt and no other.
    async fn interrupt_flow(self: Arc<Self>, id: String, aimed: u32) {
        let _turn = self.gate.lock().await;
        let Some(w) = self.wiring.get() else {
            return;
        };
        // The allowance decides first. When it is spent the message is refused whatever the interrupt does, so cutting the turn that is
        // running would lose its work for nothing: the message is refused at once, without a claim, and the turn goes on. The user is not
        // told it will be delivered. (The time left is not known here; the turn end still refuses a message that comes too late.)
        let refused = {
            let mut st = self.lock();
            if st.sealed || st.terminal || st.user_cancel || st.closing || *w.cancel.borrow() {
                return;
            }
            if st.budget.verdict(Duration::MAX) == Verdict::ContinuationLimit {
                let n = st.queue.take(&id);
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
                self.reject_for_limit(&n.id).await;
                self.claiming.fetch_sub(1, Ordering::SeqCst);
                self.claim_done.notify_waiters();
            }
            return;
        }
        // Preconditions, read once.
        let notice = {
            let mut st = self.lock();
            if st.sealed || st.terminal || st.user_cancel || st.closing || *w.cancel.borrow() {
                return;
            }
            let cap = self.interrupt_cap.load(Ordering::SeqCst);
            let why = if st.interrupts >= cap {
                Some(format!("the {cap} interrupts of the run are spent"))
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
                // It cannot interrupt: it goes out at the next turn end, as a next message at the head of the queue, and the user is told
                // in the words of an interrupt the engine did not answer.
                st.queue.demote(&id);
                drop(st);
                self.log(&format!(
                    "message {id} cannot interrupt ({why}); it is delivered after this turn"
                ));
                self.notice("could not interrupt; delivered after this turn", &id);
                return;
            }
            let Some(n) = st.queue.take(&id) else {
                return;
            };
            // Counted while the queue is still locked: a turn end that finds the queue empty then sees this claim.
            self.claiming.fetch_add(1, Ordering::SeqCst);
            n
        };
        let claimed = match self.sync_epoch().await {
            Some(epoch) => self.claim(&notice, &epoch).await,
            None => Ok(None),
        };
        match claimed {
            Ok(Some(m)) => {
                let id = m.id.clone();
                let mut st = self.lock();
                if st.terminal || st.sealed || st.user_cancel || st.closing {
                    // The run ended while the claim was out: the close fails it as not sent.
                    st.ready.push_back(m);
                } else if st.prompt_no != aimed {
                    // The prompt the user saw has ended and another has started: a cancel now would hit the other one.
                    st.ready.push_front(m);
                    drop(st);
                    self.log(&format!(
                        "message {id} claimed; a later prompt is open than the one it was aimed at, so it goes out at the turn end"
                    ));
                    // Nothing was cancelled for it, and the user is told so.
                    self.notice("could not interrupt; delivered after this turn", &id);
                } else {
                    st.ready.push_front(m);
                    // The check and the call are one step under the lock, so a prompt that opens in between is not the one cancelled
                    // and the message cannot be taken by a turn end that is running at the same moment.
                    let interrupted = st.interrupting.is_none() && w.ctl.interrupt();
                    if interrupted {
                        st.interrupting = Some(id.clone());
                    }
                    drop(st);
                    if interrupted {
                        self.log(&format!("interrupt for message {id}"));
                    } else {
                        self.log(&format!(
                            "message {id} claimed; no prompt was open, it goes out at the turn end"
                        ));
                        // The prompt the user saw ended while the claim was out; nothing was cancelled, and the user is told so.
                        self.notice("could not interrupt; delivered after this turn", &id);
                    }
                }
            }
            Ok(None) => {}
            Err(e) => {
                self.failed(&format!("claim of {}", notice.id), &e);
                self.lock().queue.requeue(notice);
            }
        }
        self.claiming.fetch_sub(1, Ordering::SeqCst);
        self.claim_done.notify_waiters();
    }

    /// The stage ended because of this module's interrupt.
    async fn after_interrupt(&self, end: &TurnEnd<'_>, until: Instant) -> TurnVote {
        let acknowledged = matches!(end.raw.watched, Watched::Done(Ok(_)));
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

    /// How many runs the engine has begun, by the observer's log: its start lines. `None` when the engine has no such log, the
    /// file is not there, or it shrank or was replaced. One call reads at most [`RUNS_READS`] pieces (2 MiB). When that does not reach
    /// the end of the file the answer is `None` as well: a count of part of the file is no count, because the lines a later call reads
    /// would look like runs begun since. The next call reads on from where this one stopped.
    fn runs_begun(&self) -> Option<u64> {
        let path = self.wiring.get()?.rounds.clone()?;
        let mut guard = self.runs.lock().unwrap_or_else(|p| p.into_inner());
        let (reader, starts) = guard.get_or_insert_with(|| (RoundsReader::new(path), 0));
        let mut present = false;
        let mut whole = false;
        for _ in 0..RUNS_READS {
            let before = reader.offset();
            let polled = reader.poll();
            present |= polled.present;
            let begun = polled
                .lines
                .iter()
                .filter(|l| matches!(l, RoundLine::Start { .. }))
                .count();
            *starts = starts.saturating_add(u64::try_from(begun).unwrap_or(u64::MAX));
            if polled.damaged {
                return None;
            }
            // A read that moved nothing found the end of the file.
            if reader.offset() == before {
                whole = true;
                break;
            }
        }
        (present && whole).then_some(*starts)
    }

    /// The first message the engine took behind a round and cannot have read, voted again; `None` when there is none. Asked
    /// when no module says the engine works by itself (a turn end, the seal). A message is settled when the engine began a run after
    /// it took the message: the engine goes through its own queue, one run for each message it took. A message that saw no run begin
    /// since arrived in the round that ended the engine's loop, and so did every message behind it; a message nothing counts runs for
    /// is treated the same way, because a message read twice costs a turn and a message never read is lost. Such a message goes out
    /// once more, as an ordinary prompt to the idle engine. A message that cannot go out any more (the run's time, the allowance) is
    /// named to the user as not read. `until` is the run's deadline.
    fn unread(&self, until: Instant) -> Option<TurnVote> {
        if self.lock().behind.is_empty() {
            return None;
        }
        let now = self.runs_begun();
        let mut settled: Vec<String> = Vec::new();
        let mut dropped: Vec<String> = Vec::new();
        let mut vote: Option<(String, String)> = None;
        // The first message left behind was shown unread by a count (or was before).
        let mut known = false;
        {
            let mut st = self.lock();
            let epoch = st.epoch.clone();
            // The run each message needs: one after the engine took it, and one more for each message in front of it.
            let mut need = 0u64;
            while let Some(b) = st.behind.front() {
                if epoch.as_deref() != Some(b.session.as_str()) {
                    st.behind.pop_front();
                    continue;
                }
                let read = match (now, b.runs) {
                    (Some(now), Some(then)) if !b.again => {
                        need = then.max(need).saturating_add(1);
                        now >= need
                    }
                    _ => false,
                };
                if !read {
                    // Review of issue 1325: a count shows the engine has not reached this message (it began no run for it since it took
                    // it), as opposed to nothing counting the runs; the messages behind it wait behind it in the engine's queue.
                    known = b.known_unread || (now.is_some() && b.runs.is_some() && !b.again);
                    break;
                }
                settled.extend(st.behind.pop_front().map(|b| b.id));
            }
            if !st.behind.is_empty() {
                let left = until.saturating_duration_since(Instant::now());
                if known {
                    for b in st.behind.iter_mut() {
                        b.known_unread = true;
                    }
                }
                if st.budget.verdict(left) == Verdict::Allowed {
                    // What waits behind it was not read either, and the run of this send is not a run of theirs.
                    for b in st.behind.iter_mut().skip(1) {
                        b.runs = None;
                    }
                    if let Some(b) = st.behind.front_mut() {
                        b.again = true;
                        vote = Some((b.id.clone(), b.text.clone()));
                    }
                } else {
                    dropped = st.behind.drain(..).map(|b| b.id).collect();
                }
            }
        }
        for id in settled {
            self.log(&format!(
                "message {id}: the engine began a run after it took the message; nothing is sent again"
            ));
        }
        for id in dropped {
            self.notice_unread(&id);
            // Review of issue 1325: the record says so too (the outcome `not-read`), posted with what the module still owes.
            self.owe_not_read(&id);
        }
        let (id, text) = vote?;
        self.log(&format!(
            "message {id}: the engine is idle and began no run after it took the message{}; the message goes out again",
            if now.is_none() {
                " (nothing counts the engine's runs)"
            } else {
                ""
            }
        ));
        Some(TurnVote::Prompt(text))
    }

    /// Issue 1325: the run ends. A message the engine took behind a round and did not reach by then (no run began for it) can no longer go
    /// out; the turn end and the seal that would send it again are not asked when another module's stop ends the run (the goal loop's
    /// brake). Each such message is named to the user once, oldest first, and the list is emptied. The runs are counted as in
    /// [`Inner::unread`]; a message nothing counts runs for is named too, because nothing shows that the engine reached it. A message a count
    /// showed unread (`Behind::known_unread`, or a count now) is named "not read" and its record is taken to never sent (the outcome
    /// `not-read`, owed and posted by the close after the acknowledgements in flight); one nothing counted "may not have been read", and
    /// its record stays delivered.
    fn name_unread_at_end(&self) {
        if self.lock().behind.is_empty() {
            return;
        }
        let now = self.runs_begun();
        let (settled, unread): (Vec<String>, Vec<(String, bool)>) = {
            let mut st = self.lock();
            let epoch = st.epoch.clone();
            let mut need = 0u64;
            let mut settled = Vec::new();
            let mut unread = Vec::new();
            let mut reached = true;
            for b in st.behind.drain(..) {
                if epoch.as_deref() != Some(b.session.as_str()) {
                    continue;
                }
                // Issue 1325: a message that has no count of the engine's runs (no log, a damaged one, one too long to read) cannot be judged: it
                // may have been read. Review of issue 1325: a message an earlier count showed unread (the front voted again, or one that
                // waited behind it) keeps that count.
                let counted = b.known_unread || (now.is_some() && b.runs.is_some() && !b.again);
                reached = reached
                    && match (now, b.runs) {
                        (Some(now), Some(then)) if !b.again => {
                            need = then.max(need).saturating_add(1);
                            now >= need
                        }
                        _ => false,
                    };
                if reached {
                    settled.push(b.id);
                } else {
                    unread.push((b.id, counted));
                }
            }
            (settled, unread)
        };
        for id in settled {
            self.log(&format!(
                "message {id}: the engine began a run after it took the message; nothing is sent again"
            ));
        }
        for (id, counted) in unread {
            if counted {
                self.notice_unread(&id);
                self.owe_not_read(&id);
            } else {
                self.notice_unread_unknown(&id);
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

    /// Issue 1325: [`Inner::notice_unread`] for a message nothing counts the engine's runs for: the user is told it may not have been read, with
    /// the mark `read: unknown`, because no count shows whether the engine reached it. The words name no engine (the module serves every
    /// engine).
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

    /// One line the user sees for a message the engine took behind its round and did not read, when the message cannot go out
    /// again (`turn.progress`, kind `notify`): the control plane shows it delivered, and the user must not take that for read.
    fn notice_unread(&self, message_id: &str) {
        let detail = http::NOT_READ_DETAIL;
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
            report.killed.len(),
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
            v.extend(st.voted.take());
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
    async fn close(&self) {
        self.lock().closing = true;
        self.note_unavailable();
        // Nothing the engine started may outlive it: the end commit and the bundle come next.
        let _ = self.reap(false, Duration::from_secs(2)).await;
        self.name_unread_at_end();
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
        self.reconcile(true).await;
        let unsent: Vec<Message> = {
            let mut st = self.lock();
            let mut v: Vec<Message> = st.ready.drain(..).collect();
            v.extend(st.voted.take());
            v
        };
        for m in unsent {
            self.settle_failed(&m.id, FailReason::NotSent, true).await;
        }
        self.settle_owed(true).await;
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
        self.lock().queue.ids()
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

/// The background calls to the store, in order.
async fn worker(inner: Arc<Inner>, mut rx: mpsc::UnboundedReceiver<Job>) {
    while let Some(job) = rx.recv().await {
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
    let fence = "`".repeat((earlier::longest_backtick_run(text) + 1).max(3));
    format!("{BEFORE_START_HEAD}\n{fence}text\n{text}\n{fence}")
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
            let wiring = Wiring::new(
                ctx.env.ctl.clone(),
                ctx.env.controls.subscribe(),
                ctx.env.log.clone(),
            )
            .with_reaper(reaper)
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
            // Issue 1257: only the run's first machine may add a message to its first prompt.
            self.inner
                .first_turn
                .store(ctx.env.turn == 1, Ordering::SeqCst);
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
                    let dropped = st.queue.retain_epoch(s.session_id);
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
                    stale.extend(st.voted.take());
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
                    // The prompt carrying a claimed message went out: that is the delivery, in this turn.
                    st.sent = Some(Sent {
                        id: m.id.clone(),
                        text: p.text.to_string(),
                        session: p.session_id.to_string(),
                        at: now,
                        working: st.voted_working,
                        runs: None,
                    });
                    st.budget.turn_started();
                    let session = st.epoch_no;
                    let working = st.voted_working;
                    drop(st);
                    // Issue 1325: the runs the engine has begun are counted as the prompt goes out, before the engine can begin the
                    // prompt's own run: a run it begins from here on is one it began with the message in its queue.
                    if working {
                        let runs = i.runs_begun();
                        if let Some(s) = i.lock().sent.as_mut().filter(|s| s.id == m.id) {
                            s.runs = runs;
                        }
                    }
                    // The delivered message is kept for the sessions that follow: a session that starts without this
                    // conversation is told what the user said. It is written here, in the event of the send (a lock and one small
                    // file; the bucket follows from a task of its own), because the engine can be replaced a moment later and the
                    // fresh session's first prompt is written at once: a record that waited for the worker, which may be in the
                    // middle of a call to the control plane, would come too late.
                    if let Some(said) = i.wiring.get().and_then(|w| w.said.as_ref()) {
                        said.delivered_message(session, &m.id, &m.text);
                    }
                    // Issue 1155: the goal loop takes what the user said into its goal before the engine's run that answers it ends.
                    if let Some(feed) = i.heard.get() {
                        feed.delivered(&m.text);
                    }
                    i.lock().acking.insert(m.id.clone());
                    i.job(Job::Submitted(m.id, p.no));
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
                        runs: None,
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
            }
            Event::PromptReplied(p) => {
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
                    // The runs the engine had begun when the prompt went out (issue 1325), or, when nothing counted them then, the runs
                    // it has begun so far: a run it begins from there on is one it began with the message in its queue. Until one is
                    // seen the message is not known to be read ([`Inner::unread`]).
                    let runs = s.runs.or_else(|| i.runs_begun());
                    i.lock().behind.push_back(Behind {
                        id: s.id,
                        text: s.text,
                        session: s.session,
                        runs,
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
        Box::pin(async move {
            let i = &self.inner;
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
            i.next_message(until, end.engine_working)
                .await
                .unwrap_or(TurnVote::Done)
        })
    }

    fn on_seal<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        // Issue 1360: whether the review round follows this seal, read once.
        let before_round = std::mem::take(&mut self.inner.lock().before_round);
        Box::pin(async move {
            let i = &self.inner;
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
            i.reconcile(false).await;
            // A message the engine took behind a round and cannot have read is sent again before anything is sealed.
            if let Some(v) = i.unread(until) {
                return v;
            }
            // A message claimed after the last turn end (an interrupt that lost the race) is sent before anything is sealed.
            if !i.lock().ready.is_empty()
                && let Some(v) = i.next_message(until, false).await
            {
                return v;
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
                if before_round && mode == SealMode::Normal {
                    if let Some(v) = i.next_message(until, false).await {
                        return v;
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
        })
    }

    /// Issue 1360: the seal the review round follows: [`DirectHook::on_seal`], except that with nothing to send admission stays open for the
    /// round, and the seal after the round closes it.
    fn on_seal_before_round<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        self.inner.lock().before_round = true;
        self.on_seal(end)
    }

    fn on_shutdown<'a>(&'a self, _end: &'a Shutdown<'a>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.close().await;
        })
    }

    /// Issue 1233: the retry ladder is about to send its resume, the next prompt of the run. A `next` message that waits is claimed now
    /// and goes out with that resume, after its sentence, instead of after the whole retry chain; the acknowledgement of the prompt that
    /// carries it ([`Event::PromptSent`]) marks it delivered in that turn. Nothing is claimed while a `now` message waits (it goes out
    /// first, at the turn end, as before), while an interrupt's claim is under way or waits, after the user's cancel, or when the
    /// allowance or the time left says no: then the message waits for the turn end and the seal as before. With an empty queue nothing is
    /// asked of the control plane.
    fn on_resume<'a>(&'a self, ask: &'a ResumeAsk<'a>) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let i = &self.inner;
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
        })
    }

    /// Issue 1257: the run's first prompt is about to go out (turn 1 only). A `next` message the user sent before the run started (to a
    /// run the stage held, which the first session adopted) is claimed now and goes out inside that prompt, after the task, under
    /// [`BEFORE_START_HEAD`] and in a fence its text cannot close; the acknowledgement of the prompt ([`Event::PromptSent`]) marks it
    /// delivered in turn 1. The hand-out of the events response may not have come yet, so with an empty queue the module asks for what it
    /// may claim without an id ([`MessageStore::held`]), which claims the next pending message. One message at most: the next goes out at
    /// the first turn end, as before. Nothing is claimed in a later machine, after the user's cancel, while a `now` message waits, or when
    /// the allowance or the time left says no; with nothing pending the prompt is unchanged.
    fn on_first_prompt<'a>(&'a self, ask: &'a FirstPromptAsk<'a>) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let i = &self.inner;
            if !i.first_turn.swap(false, Ordering::SeqCst) || !i.usable() || i.cancelled() {
                return None;
            }
            {
                let st = i.lock();
                if st.queue.has_now()
                    || !st.ready.is_empty()
                    || st.voted.is_some()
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
            // The question before the first prompt is bounded: a store that is slow to answer delays the task by at most this, and the
            // message then goes out at the first turn end, as before. A question cut off may have claimed: the seal asks again.
            let bound = i.settings.store_timeout;
            let asked = tokio::time::timeout(bound, async {
                let epoch = i.sync_epoch().await?;
                if i.lock().queue.is_empty() {
                    i.adopt_first(&epoch).await;
                }
                Some(())
            })
            .await;
            match asked {
                Ok(Some(())) => {}
                Ok(None) => return None,
                Err(_) => {
                    i.lock().claim_unsure = true;
                    i.log("the question for a message before the first prompt took too long; the prompt goes out as it is");
                    return None;
                }
            }
            // Only a `next` message goes out with the task; an interrupt the question claimed waits for the turn end, as before.
            {
                let st = i.lock();
                let next_first = match st.ready.front() {
                    Some(m) => m.mode == Mode::Next,
                    None => st.queue.peek().is_some_and(|n| n.mode == Mode::Next),
                };
                if !next_first {
                    return None;
                }
            }
            let until = Instant::now() + ask.time_left;
            match i.next_message(until, false).await? {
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
        })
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

    fn on_finalize<'a>(&'a self, _fin: Finalize<'a>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if !self.inner.lock().terminal {
                self.close().await;
            } else if let Some(said) = self.inner.wiring.get().and_then(|w| w.said.clone()) {
                // The tree was committed and uploaded since the close: a write of the record that was still in flight then has
                // had that time, and gets a last wait here before the turn is reported complete.
                said.flush(Duration::from_secs(5)).await;
            }
        })
    }
}
