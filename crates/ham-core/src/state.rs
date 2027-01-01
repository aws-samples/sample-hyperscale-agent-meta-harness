//! Run state from the event log.
//!
//! [`RunState`] keeps every accepted envelope keyed by its ULID and derives [`RunView`] by folding
//! them in ULID order, so duplicate, out-of-order and gapped delivery across the 32 shard cursors
//! converge to one view. An envelope that fails [`harness_protocol::envelope::validate`] is
//! rejected: an agent-authored `goal.status`, `goal.blocked`, `delivery.*` or `run.completed`
//! (stored with `authority=agent` by `/internal/events`) never changes status or shows a link.
//! Agent text is shown only after [`crate::sanitize::sanitize_line`].
//!
//! Payload fields read (inline JSON; `harness_protocol::orchestration` holds the harness payload
//! types; the phase changes only by `goal.status`): `goal.status` {status, phase?}; `goal.blocked`
//! {reason}; `delivery.pr` {url}; `delivery.ready` {artifactId, sha256, sizeBytes, prUrl?};
//! `run.completed` {status?, outcome?, label?, detail?}; `run.aborted` {status, error?, cause?,
//! stoppedAt}; `session.started` {agentId?, engine, modelId, contextTokens?}; `tool.summary`
//! {toolCallId?, title, kind?, status?}; a tool call's update, a `turn.progress` with {toolCallId,
//! status} and no `kind`; `turn.progress` {text | summary}, whose `kind` `provider-retry`, `provider-switch`, `engine-stop`, `notify`,
//! `provider-wait` and `provider-outage` (and `permission.requested`) are the harness notices of [`crate::notice`];
//! `turn.ended` {text | summary}; `run.waiting` of kind `session-lost`: the service's word that a session
//! was lost and what follows, which changes no status; `run.waiting` of kind `session-ended` (issue 1368, [`crate::session_end`]): its
//! word about every other session end, which changes no status either. `turn.started` may carry `session` and `beatS`. A notice about a copy
//! whose words say that the session was asked to end is kept as [`RunView::end_asked`]. The direct line
//! writes no other event type that the client reads: an event of any other type is accepted and changes nothing.

use crate::input::{InputView, RestartNote};
use crate::models::Catalog;
use crate::notice::{Notice, NoticeKind, notice_of_for};
use crate::render::{model_name, model_text};
use crate::sanitize::{display_line, sanitize_line};
use harness_protocol::api::v1::EventsPage;
use harness_protocol::common::Engine;
use harness_protocol::direct::{DIRECT_AGENT_ID, DirectOutcome};
use harness_protocol::direct_input::{Follows, PROGRESS_NEW_SESSION, SessionWord};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, validate};
use harness_protocol::goal::{GoalPhase, GoalStatus};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Applied {
    Accepted,
    Duplicate,
    Rejected(String),
    OtherRun,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejection {
    pub event_id: String,
    pub event_type: EventType,
    pub authority: Authority,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZipLink {
    pub artifact_id: String,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentLine {
    pub agent_id: String,
    pub engine: Option<String>,
    pub model_id: Option<String>,
    /// Issue 1502: the Region the session calls the model in, from the same event.
    pub region: Option<String>,
    /// Latest agent summary, sanitized to one line.
    pub last_summary: String,
    pub turns: u32,
    /// The session's effective context window in tokens.
    /// `None` when the engine's own window applies.
    pub context_tokens: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockedView {
    pub reason: String,
}

/// Why a run ended early: its `run` execution ended ABORTED, FAILED or
/// TIMED_OUT and the harness cleared it. Every field is sanitized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbortedView {
    /// The execution's end: `ABORTED`, `FAILED` or `TIMED_OUT`.
    pub status: String,
    pub error: Option<String>,
    pub cause: Option<String>,
    pub stopped_at: Option<String>,
}

impl AbortedView {
    /// `<status>[ <error>][: <cause>]`, the line the TUI, `ham watch` and `ham runs` show.
    pub fn line(&self) -> String {
        let mut s = self.status.clone();
        if let Some(e) = &self.error {
            s.push(' ');
            s.push_str(e);
        }
        if let Some(c) = &self.cause {
            s.push_str(": ");
            s.push_str(c);
        }
        s
    }

    /// The view of a Run item's or a summary's `aborted`.
    pub fn of(p: &harness_protocol::orchestration::RunAbortedPayload) -> Self {
        Self {
            status: p.status.as_str().to_string(),
            error: p.error.as_deref().map(sanitize_line),
            cause: p.cause.as_deref().map(sanitize_line),
            stopped_at: Some(sanitize_line(&p.stopped_at)),
        }
    }
}

/// How a direct run's Cline session ended, as the harness wrote it on `run.completed` (protocol 1.30.0): the product's whole claim
/// about the work. "Cline reported done" or "Cline stopped: <reason>" is shown exactly as delivered, and nothing here says the
/// harness checked anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunResult {
    /// The wire word (`reported_done`, `stopped_silence`, ...), sanitized; `None` when the event carried a label alone.
    pub outcome: Option<String>,
    /// The sentence `ham` shows. The event's `label` as delivered (a label a later harness adds is shown as it is); when the event
    /// names a known outcome and no label, the label of that outcome and detail (`DirectOutcome::label_for`).
    pub label: String,
    /// The specifics (the silence seconds, why no pull request was opened), sanitized.
    pub detail: Option<String>,
    /// Issue 1235 (protocol 1.82.0): the goal loop's stop the event carries (`goalStop`), when its rule is a plain word; a value this client
    /// cannot read is left out. Shown as delivered: nothing here decides from it.
    pub goal_stop: Option<harness_protocol::direct::DirectGoalStop>,
}

/// A fact the harness read at the end of the run and wrote down as it found it. It says
/// nothing about whether the work is good: the card shows it beside the label, one line each, and never rebuilds the sentence.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Observation {
    /// The kind word as the event wrote it (`last_log_entry_red`); a kind this client does not know is kept.
    pub kind: String,
    /// The sentence the harness wrote, cleaned of control characters and of anything that looks like a token.
    pub text: String,
}

impl Observation {
    /// The kinds that wear the screen's warning marker: the last entry of the run log is a red run, and (issue 1148) the harness left
    /// files out of its commit because the secret scan flags them or (issue 1456) because they match `.hamignore` at the run's base.
    pub fn warns(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "last_log_entry_red" | "untracked_files_left_out"
        )
    }
}

/// At most this many observations are kept (the protocol lists at most four).
const MAX_OBSERVATIONS: usize = 4;

/// One tool call of a run: the `tool.summary` event that names it (`title`, `kind`, `status`) and the later `turn.progress`
/// updates that carry its newer `status`, joined by `toolCallId`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolRow {
    /// The engine's call id, sanitized; empty when the event named none (such a row is never joined to a later one).
    pub call_id: String,
    /// What the call does (`run_commands: pytest -q`), terminal safe; empty until the summary arrives.
    pub title: String,
    /// `read`, `edit`, `execute`, `search`, ... as the engine sent it.
    pub kind: Option<String>,
    /// `pending`, `in_progress`, `completed` or `failed`: the furthest one reached (see [`merge_status`]).
    pub status: Option<String>,
    /// The id of the first event that named the call: where the call sits in the log.
    pub event_id: String,
}

/// The status a call has after `new` arrives: a call only moves forward (`pending`, `in_progress`, then `completed` or `failed`), and
/// a later finished status replaces an earlier one. In the recorded stream the summary (`pending`) arrives after the `in_progress`
/// update, and a repeated update can arrive late.
pub fn merge_status(old: Option<&str>, new: Option<&str>) -> Option<String> {
    fn rank(s: &str) -> u8 {
        match s {
            "pending" => 0,
            "completed" | "failed" => 2,
            _ => 1,
        }
    }
    match (old, new) {
        (None, n) => n.map(str::to_string),
        (o, None) => o.map(str::to_string),
        (Some(o), Some(n)) => Some(if rank(n) >= rank(o) { n } else { o }.to_string()),
    }
}

/// What [`ToolTracker::apply`] did with an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolTouch {
    /// The index of the row the event created or changed.
    pub index: usize,
    /// The row is new.
    pub created: bool,
}

/// Folds `tool.summary` events and tool-call updates into rows, one per call, in the order the calls began. The run view and the chat
/// view use the same tracker, so they never disagree about a call.
#[derive(Clone, Debug, Default)]
pub struct ToolTracker {
    rows: Vec<ToolRow>,
    index: HashMap<String, usize>,
}

impl ToolTracker {
    pub fn rows(&self) -> &[ToolRow] {
        &self.rows
    }

    pub fn into_rows(self) -> Vec<ToolRow> {
        self.rows
    }

    /// Applies one event (in event-id order). `None` for an event that is neither a tool summary nor a tool-call update.
    pub fn apply(&mut self, e: &Envelope) -> Option<ToolTouch> {
        let v = inline(e)?;
        let text = |k: &str| v.get(k).and_then(Value::as_str);
        let call_id = text("toolCallId")
            .map(sanitize_line)
            .filter(|c| !c.is_empty());
        match e.event_type {
            EventType::ToolSummary => {
                let title = text("title")
                    .map(display_line)
                    .filter(|t| !t.trim().is_empty());
                // The old `text` member was never written; a summary with no title and no call id says nothing.
                if title.is_none() && call_id.is_none() {
                    return None;
                }
                let kind = text("kind").map(sanitize_line).filter(|k| !k.is_empty());
                let status = text("status").map(sanitize_line).filter(|s| !s.is_empty());
                Some(self.upsert(e, call_id, title, kind, status))
            }
            // A tool call's update: {toolCallId, status} and no `kind` (the message and notice progress events all carry one).
            EventType::TurnProgress if v.get("kind").is_none() => {
                let id = call_id?;
                let status = text("status")
                    .map(sanitize_line)
                    .filter(|s| !s.is_empty())?;
                Some(self.upsert(e, Some(id), None, None, Some(status)))
            }
            _ => None,
        }
    }

    fn upsert(
        &mut self,
        e: &Envelope,
        call_id: Option<String>,
        title: Option<String>,
        kind: Option<String>,
        status: Option<String>,
    ) -> ToolTouch {
        let existing = call_id.as_ref().and_then(|id| self.index.get(id).copied());
        match existing {
            Some(i) => {
                let row = &mut self.rows[i];
                if let Some(t) = title {
                    row.title = t;
                }
                if kind.is_some() {
                    row.kind = kind;
                }
                row.status = merge_status(row.status.as_deref(), status.as_deref());
                ToolTouch {
                    index: i,
                    created: false,
                }
            }
            None => {
                let i = self.rows.len();
                if let Some(id) = &call_id {
                    self.index.insert(id.clone(), i);
                }
                self.rows.push(ToolRow {
                    call_id: call_id.unwrap_or_default(),
                    title: title.unwrap_or_default(),
                    kind,
                    status,
                    event_id: e.event_id.clone(),
                });
                ToolTouch {
                    index: i,
                    created: true,
                }
            }
        }
    }
}

/// Where the run's model calls stand: the route in use after switches, and a retry or wait in progress. The status line shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RouteStatus {
    /// The model id after the latest `provider-switch`; `None` while the run is on the model it started with.
    pub model: Option<String>,
    /// How many `provider-switch` events the run has.
    pub switches: u32,
    /// `(try, of)` of the latest `provider-retry`, until the engine works again.
    pub retry: Option<(u32, u32)>,
    /// Every route failed and agentd waits before it probes (`provider-wait`).
    pub waiting: bool,
    /// Minutes every route has been down (`provider-outage`).
    pub outage_minutes: Option<u64>,
    /// Issue 1362: the model id of the newest `provider-switch` since the worker's session began (its `turn.started`); `None` before
    /// one, and after a `new-session` event put the run back on the model it was started with.
    pub session_model: Option<String>,
    /// Issue 1362: the switches the summary of the worker's session lists: the `n` of the newest `provider-switch` since its
    /// `turn.started` (agentd numbers them from 1 in each worker and a fresh session keeps them), else how many there were. 0 before one.
    pub session_switches: u32,
}

impl RouteStatus {
    fn working_again(&mut self) {
        self.retry = None;
        self.waiting = false;
        self.outage_minutes = None;
    }
}

/// What `ham` shows for one run.
#[derive(Clone, Debug, PartialEq)]
pub struct RunView {
    pub run_id: String,
    pub status: Option<GoalStatus>,
    pub phase: Option<GoalPhase>,
    /// Issue 1151: why a paused, stalled or blocked run stopped, as the service's summary of the run stores it (`statusReason`, `code:
    /// sentence`), cleaned like every API string. No event carries it: the screens set it from the run's detail when they read one
    /// ([`RunView::with_status_reason`]); `None` until then.
    pub status_reason: Option<String>,
    /// Issue 1466: what the run waits for while the stage holds it, from the run's summary (`startWhen`, `updateWaitSince`). No event
    /// carries it: `ham watch` sets it from the run's detail ([`RunView::with_held`]); `None` until then and for every run that is not held.
    pub held: Option<crate::held::HeldView>,
    pub pr_url: Option<String>,
    pub zip: Option<ZipLink>,
    pub agents: BTreeMap<String, AgentLine>,
    pub blocked: Option<BlockedView>,
    /// Why the run ended early, once `run.aborted` is read.
    pub aborted: Option<AbortedView>,
    /// Rejected events that claimed a harness-only type (for example a forged completion).
    pub untrusted: u32,
    /// Accepted events.
    pub events: usize,
    pub completed: bool,
    /// How the Cline session ended, once `run.completed` carries it. `None` for a run the harness has not finished.
    pub result: Option<RunResult>,
    /// The question the run waits on and the last few that ended; empty for a run that never asked.
    pub input: InputView,
    /// The Cline sessions of the run: 1, plus one for every fresh session.
    pub sessions: u32,
    /// The latest fresh session, once there is one.
    pub restarted: Option<RestartNote>,
    /// The facts the harness read at the end of the run, in the order `run.completed` lists them; empty for a run without any.
    pub observations: Vec<Observation>,
    /// The run's tool calls, one row each, in the order they began.
    pub tools: Vec<ToolRow>,
    /// The provider and engine notices in event order; the question and answer events are `input`.
    pub notices: Vec<Notice>,
    /// What the run says about the copies of its work since the newest stored copy (a copy that is late, a copy that could not
    /// be saved), in event order: the newest `notice::MAX_COPY_NOTICES`. A stored copy empties the list, because the worker says these
    /// once for each streak and a stored copy ends the streak. They are in `notices` too. The run screen shows them in the
    /// conversation; a surface without one (`ham watch` in line mode) prints these, each once by its event.
    pub copy_notices: Vec<Notice>,
    /// What the run said about the disks of its session, in event order and in the worker's own sentences: a disk that
    /// is running low (`disk_low`) and the note about a large workspace folder at the start of a session (`disk_note`). The newest
    /// `notice::MAX_DISK_NOTICES`. They are in `notices` too. The run screen shows them in the conversation; `ham watch` prints
    /// these, each once by its event, and its JSON view carries them as `diskNotices`.
    pub disk_notices: Vec<crate::notice::DiskNotice>,
    /// Issue 876: the stops of the engine's own guards (its repeat guard against the same tool call, its mistake limit), in event order
    /// and in the client's sentence, the newest `notice::MAX_ENGINE_STOPS`. They are in `notices` too. The run screen shows them in the
    /// conversation; `ham watch` prints these, each once by its event, and its JSON view carries them as `engineStops`.
    pub engine_stops: Vec<crate::notice::EngineStopNotice>,
    /// What the run said about the memory of its session machine, in event order and in the worker's own sentences: a
    /// command of the engine that the memory guard ended, a crossing at which it ended nothing, a guard that is off. The newest
    /// `notice::MAX_MEMORY_NOTICES`. They are in `notices` too. The run screen shows them in the conversation; `ham watch` prints
    /// these, each once by its event, and its JSON view carries them as `memoryNotices`.
    pub memory_notices: Vec<crate::notice::MemoryNotice>,
    /// Issue 1369: how many memory notices the view dropped to keep the newest `notice::MAX_MEMORY_NOTICES` entries: the notices each
    /// dropped entry stood for (its `count`), not the entries.
    pub memory_notices_dropped: u32,
    /// Issue 885: what the run said about a message of the user, in event order and in the worker's own sentences: a `/now` message
    /// that could not interrupt and goes out after the turn, and a message the engine took and did not read. The newest
    /// `notice::MAX_MESSAGE_NOTICES`. They are in `notices` too. The run screen shows them in the conversation; `ham watch` prints
    /// these, each once by its event, and its JSON view carries them as `messageNotices`.
    pub message_notices: Vec<crate::notice::MessageNotice>,
    /// The route in use and a retry or wait in progress.
    pub route: RouteStatus,
    /// Issue 1439: why the goal loop went on after rounds without a changed file (`turn.progress` of kind `goal-loop`, phase `go-on`), as the
    /// event's id and the worker's sentence, in event order, the newest `notice::MAX_GO_ON_NOTES`. They are in `notices` too. The run screen
    /// shows them in the conversation; `ham watch` prints these, each once by its event.
    pub goal_go_on: Vec<(String, String)>,
    /// The card of a goal-loop brake: which stopping rule ended the run, how far the loop got and the follow-up command.
    pub goal_brake: Option<crate::goal_card::GoalBrakeCard>,
    /// How many prompts the run's own events say the harness sent to the engine on its own: a goal-loop continue
    /// (`goal-loop`, phase `kick`), a provider retry (agentd sends a fixed resume sentence after each) and a fresh session (its first prompt
    /// is harness-written). Each event counts once, whatever order it arrived in. It is a count of events the client read, not a
    /// verified count of sends; the first prompt, a person's message and the engine's own goal rounds are not in it.
    pub harness_prompts: u32,
    /// Issue 885: the goal loop's follow-up rounds are under way: a `goal-loop` event of phase `round` was read and none of phase `done`,
    /// `off`, `brake` or `stop` after it. The engine then works through its own rounds and no turn of the service is open, so a message waits
    /// for the round, not for the turn.
    pub goal_rounds_running: bool,
    /// The skills the run was given: names, digests, sizes and whether the engine's own list showed them, from the `skills`
    /// event of the direct agent; `None` for a run that carried none.
    pub skills: Option<crate::skills_card::SkillsCard>,
    /// The engine settings placed for the run (the configuration program): the settings hash and the keys, from the `engine-config` event agentd
    /// posts after it wrote them where the engine reads them and read them back; `None` for a run that carried none.
    pub engine_config: Option<crate::engine_config_card::EngineConfigCard>,
    /// The newest `report` event of the clean-checkout test report: what the report was doing when the run last said so. `None` for a run
    /// that wrote none (a stage without the report, a report switched off, an agentd older than the events).
    pub report: Option<crate::report_progress::ReportNow>,
    /// The newest copy of its work the run saved, from the `savedCopy` member of the direct agent's progress events. `None` for a
    /// run that saved none and for a service older than the member.
    pub saved: Option<crate::saved_copy::SavedCopy>,
    /// What the run said about its session's storage refusing writes (`crate::storage_notice`): how many notices, over every
    /// session, the first one, and the lines of the newest ones. The card of a run that ended has its `Storage` rows from it.
    pub storage: crate::storage_notice::StorageSeen,
    /// When the engine last started a session (`session.started`, Unix seconds). A copy of an end from before it is the end of an
    /// earlier session of a run that renewed its session, so the view does not call it the end.
    pub engine_started_unix: Option<i64>,
    /// The sessions the service said were lost (its `run.waiting` events of kind `session-lost`), oldest first, at most the
    /// newest [`crate::lost_session::MAX_KEPT`].
    pub lost: Vec<crate::lost_session::SessionLost>,
    /// Issue 1368: each session of the run, in session order, at most the newest [`crate::session_end::MAX_KEPT`]: its number and start
    /// from its worker's `turn.started`, its end from the service's `run.waiting` of kind `session-ended` or `session-lost`.
    pub session_list: Vec<crate::session_end::SessionRow>,
    /// Issue 1507: the running session whose start could not reach the message ledger (`session_end::MESSAGES_CLOSED_KIND`).
    pub messages_closed: Option<u32>,
    /// The time of the newest event of the run that was read (RFC 3339 UTC, as the event wrote it).
    pub heard_at: Option<String>,
    /// The seconds between two events the session in progress promised at its start (`beatS` of `turn.started`); `None` for a
    /// worker that writes no beat.
    pub beat_s: Option<u64>,
    /// The service said in its `session.started` event that it reads a stopped session's storage back for this run
    /// (`storageReadBack`). False for a run that switched the read off, for a machine that keeps no storage, and on a stage of a
    /// release before the read: the notice of a silent session then promises none.
    pub reads_back: bool,
    /// The number of the session in progress, when its `turn.started` named it.
    pub session_now: Option<u32>,
    /// A session has started and neither ended nor been called lost.
    pub session_open: bool,
    /// The sessions in a row that were lost or could not start, as the run's events tell them: the service's count in its
    /// last word about a lost session, one more for each later session that ended as `stopped_setup_failed` (the service counts a
    /// session that could not restore the work among the lost ones and writes no word of its own), and none once a session ended
    /// with a result of its own.
    pub lost_in_a_row: u32,
    /// When the newest session started (the time of the newest `turn.started`, Unix seconds).
    pub session_started_unix: Option<i64>,
    /// The session in progress has been silent for two beats or more at the clock the view was built with ([`RunView::silence`]).
    pub silent: Option<crate::lost_session::Silence>,
    /// When the session in progress said that it was asked to end: the time of the worker's notice
    /// ([`crate::notice::is_end_request`]). `None` once the service called the session lost or a later session started.
    pub end_asked: Option<String>,
    /// The copy the view holds ([`RunView::saved`]) was stored after the word of [`RunView::end_asked`]: the worker tries the
    /// copy of a request to end again every few seconds while its process runs on. False without such a word, and again after a
    /// later one.
    pub saved_after_end_asked: bool,
    /// Issue 864, point N3: the worker's notice that the session in progress was asked to end and that the work as it was then is kept
    /// (`crate::notice::STOP_WORK_SAVED`; it sets [`RunView::end_asked`] too). It is no notice about trouble with a copy and is not in
    /// [`RunView::copy_notices`]. `None` without one, after the notice of a request whose copy could not be saved, once the service
    /// called the session lost and once a later session started.
    pub end_work_saved: Option<Notice>,
    /// Issue 1375: the service's newest word on the run's sessions, by the rule control-api refuses by. [`RunView::makes_test_report`],
    /// [`RunView::run_ends`], [`RunView::between_sessions`] and [`RunView::not_opened`] read it.
    pub session_word: SessionWord,
    /// The user's cancel as the service recorded it (its `run.waiting` event of kind `cancel-recorded`; the first one of the
    /// run). It stays on the view; [`RunView::cancel_recorded`] answers it while the run goes on.
    pub cancel: Option<crate::cancel_note::CancelNote>,
    /// Issue 470: the run's one repair attempt after a refusal for secret findings alone, as the service announced it (its `run.waiting`
    /// event of kind `secret-repair`). It changes no status and no label.
    pub secret_repair: Option<crate::secret_repair::SecretRepair>,
    /// Issue 637: which machine a Rust run got and why, in the service's sentence; `None` for every other run.
    pub machine: Option<String>,
    /// Issue 1413: why the repository part of the run's delivery failed, as its `delivery.ready` event names it (`deliveryProblem`); `None`
    /// for a run whose pull request opened, a run without one by design and an event from a stage that predates the member.
    pub delivery_problem: Option<harness_protocol::delivery_problem::DeliveryProblem>,
}

/// What a run that goes on is missing while no session of it is known to answer. The status stays `active` all the while.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionGap {
    /// The user's cancel is recorded: the run starts no further session and ends when its session has answered or is called
    /// lost. It wins over the other three: whatever the session does, the run is ending.
    Cancelling,
    /// The worker said that its session was asked to end.
    Ending,
    /// The session in progress has been silent for two beats or more.
    Silent,
    /// The service called the session lost and starts the session of this number, which has not written its start.
    Awaiting(u32),
    /// Issue 1420 (the callback pause): the start of a session did not run and the run waits a pause before it starts the
    /// session of this number: the service's newest word carries `pauseS` and `startFailure`, or the row of the run list carries `pause`.
    /// No session was lost.
    Paused(u32),
}

impl SessionGap {
    /// The words beside the status: `cancel recorded`, `session asked to end`, `session silent`, `waiting for session 2`.
    pub fn words(&self) -> String {
        match self {
            Self::Cancelling => crate::cancel_note::RECORDED_WORDS.to_string(),
            Self::Ending => "session asked to end".to_string(),
            Self::Silent => "session silent".to_string(),
            Self::Awaiting(n) => format!("waiting for session {n}"),
            Self::Paused(n) => format!("paused before session {n}"),
        }
    }

    /// Issue 864: the gap as one word for a reader of `ham runs --json` (`sessionGap.gap`): `cancelling`, `ending`, `silent`,
    /// `awaiting`, and (issue 1420) `paused`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Cancelling => "cancelling",
            Self::Ending => "ending",
            Self::Silent => "silent",
            Self::Awaiting(_) => "awaiting",
            Self::Paused(_) => "paused",
        }
    }

    /// Issue 864: the words of the Runs screen's STATUS cell in place of `active`, at most 14 columns: `cancelling`, `session ending`,
    /// `session silent`, `session lost` (the service called it lost and starts the next one), and (issue 1420) `session paused` (a start
    /// did not run and the run waits before the next one). The note under the table gives the whole words ([`SessionGap::words`]).
    pub fn cell(&self) -> &'static str {
        match self {
            Self::Cancelling => "cancelling",
            Self::Ending => "session ending",
            Self::Silent => "session silent",
            Self::Awaiting(_) => "session lost",
            Self::Paused(_) => "session paused",
        }
    }

    /// Issue 864: the gap a row of the run list says from its own facts, the service's members: a recorded cancel
    /// (`cancelRequestedAt`) wins over a pause the run waits in (`pause`, issue 1420), which wins over a session the service finds silent
    /// (`sessionSilentSince`), as on the run screen. `None` for a
    /// run that is not `active`, for a run with neither member, and for a time that is no UTC time. The client's clock is not asked.
    /// A row carries no fact of a session the service called lost and whose next one has not started, nor of a session asked to end:
    /// those are in the run's events alone ([`SessionGap::listed`]).
    pub fn of_summary(r: &harness_protocol::api::v1::RunSummary) -> Option<SessionGap> {
        if r.status != GoalStatus::Active {
            return None;
        }
        let utc = |t: &Option<String>| {
            t.as_deref()
                .is_some_and(harness_protocol::common::is_utc_timestamp)
        };
        if utc(&r.cancel_requested_at) {
            Some(Self::Cancelling)
        } else if let Some(p) = r
            .pause
            .as_ref()
            .filter(|p| harness_protocol::common::is_utc_timestamp(&p.ends_at))
        {
            Some(Self::Paused(p.session))
        } else if utc(&r.session_silent_since) {
            Some(Self::Silent)
        } else {
            None
        }
    }

    /// Issue 864: the gap of a row of the run list, [`SessionGap::of_summary`], else, for the run whose view the caller holds (the run
    /// the terminal app watched last), the gap of that view ([`RunView::session_gap_at`] at `read_at`, its last read that succeeded),
    /// while that read is younger than a silence ([`crate::lost_session::notice_after_s`] of the session's beat, 60 s without one) at
    /// `now`. An older read says nothing about now, and neither does a view of an earlier session than the row names, a view of
    /// another run or a row of a run that has ended.
    pub fn listed(
        r: &harness_protocol::api::v1::RunSummary,
        view: Option<&RunView>,
        read_at: Option<i64>,
        now: Option<i64>,
    ) -> Option<SessionGap> {
        if r.status != GoalStatus::Active {
            return None;
        }
        if let Some(gap) = Self::of_summary(r) {
            return Some(gap);
        }
        let v = view.filter(|v| v.run_id == r.run_id)?;
        let (read, now) = (read_at?, now?);
        let fresh = i64::try_from(crate::lost_session::notice_after_s(v.beat_s.unwrap_or(60)))
            .unwrap_or(i64::MAX);
        if now.saturating_sub(read) >= fresh {
            return None;
        }
        let gap = v.session_gap_at(Some(read))?;
        // The row names a later session than the one the view waits for or watches: the view is behind the list.
        let of_view = match gap {
            Self::Awaiting(n) | Self::Paused(n) => Some(n),
            _ => v.session_now,
        };
        match (r.session, of_view) {
            (Some(listed), Some(seen)) if listed > seen => None,
            _ => Some(gap),
        }
    }
}

/// Issue 864: the run said that a copy of its work is late or could not be saved, and no stored copy, later session or end of the run
/// has cleared it ([`RunView::copy_late`]). While it holds, a session that dies can lose more than the bound of root invariant 9
/// (about 15 seconds of file changes by default): everything since the newest stored copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyLate {
    /// The time of the newest such notice (RFC 3339 UTC, as the event wrote it, cleaned).
    pub since: String,
    /// When the newest stored copy was stored (RFC 3339 UTC); `None` for a run that has saved none.
    pub last_saved: Option<String>,
    /// [`CopyLate::last_saved`] in Unix seconds.
    pub last_saved_unix: Option<i64>,
}

impl CopyLate {
    /// Issue 864, points 2 and 3: the copy state a row of a run list shows. A row holds no copy state, so it is the view the caller holds of
    /// the same run, under the freshness rule of [`SessionGap::listed`]: the row is active, the view is of its run, and its last read that
    /// succeeded (`read_at`) is younger than a silence (`lost_session::notice_after_s` of its beat) at `now`, and the row names no later
    /// session than the view watches (a new session clears the state, so such a view is behind the list). `None` otherwise.
    pub fn listed(
        r: &harness_protocol::api::v1::RunSummary,
        view: Option<&RunView>,
        read_at: Option<i64>,
        now: Option<i64>,
    ) -> Option<CopyLate> {
        if r.status != GoalStatus::Active {
            return None;
        }
        let v = view.filter(|v| v.run_id == r.run_id)?;
        let (read, now) = (read_at?, now?);
        let fresh = i64::try_from(crate::lost_session::notice_after_s(v.beat_s.unwrap_or(60)))
            .unwrap_or(i64::MAX);
        if now.saturating_sub(read) >= fresh {
            return None;
        }
        // The row names a later session than the one the view watches: the view is behind the list, as in `SessionGap::listed`.
        if let (Some(listed), Some(seen)) = (r.session, v.session_now)
            && listed > seen
        {
            return None;
        }
        v.copy_late()
    }

    /// The short form of the STATUS cell of a run list (at most 14 columns): `copy late`.
    pub fn cell(&self) -> &'static str {
        "copy late"
    }

    /// The words beside the status: `copy late, last saved 08:15 UTC` (the time written by `clock`, the screen's clock), or
    /// `copy late, no copy saved yet`.
    pub fn words(&self, clock: &dyn Fn(i64) -> String) -> String {
        match self.last_saved_unix {
            Some(t) => format!("copy late, last saved {}", sanitize_line(&clock(t))),
            None => "copy late, no copy saved yet".to_string(),
        }
    }
}

impl RunView {
    /// Issue 1151: the view with the reason the run's summary stores (`RunSummary.status_reason`), cleaned like every API string; a blank
    /// reason is none.
    pub fn with_status_reason(mut self, reason: Option<&str>) -> Self {
        self.status_reason = reason
            .map(crate::sanitize::sanitize_line)
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty());
        self
    }

    /// Issue 1470: the view with the count of files the run's summary says `ham` uploaded (`RunSummary.uploads`). A known count wins over the
    /// worker's words: `Some(n)` marks the goal-loop card as a run started with uploads when `n > 0`, and `None` (a run without uploads,
    /// or an older service) leaves the card as the events built it. Whether the card can be resumed does not change.
    pub fn with_uploads(mut self, uploads: Option<u32>) -> Self {
        if let (Some(n), Some(card)) = (uploads, self.goal_brake.as_mut()) {
            card.uploaded = n > 0;
        }
        self
    }

    /// Issue 1466: the view with the hold of `summary` ([`crate::held::HeldView::of`]): set only while the stage holds the run, its members
    /// name what it waits for, and the view's own events do not say that the run ended (its status is `active` or not known yet), so a view
    /// whose events say `blocked`, `cleared` or `complete` never shows a hold, also from an earlier read. Every other summary takes the hold
    /// off.
    pub fn with_held(mut self, summary: &harness_protocol::api::v1::RunSummary) -> Self {
        let waits = !self.has_ended();
        self.held = crate::held::HeldView::of(summary).filter(|_| waits);
        self
    }

    /// The session in progress says it writes an event at least every `beatS` seconds, and nothing of the run has been read for
    /// two beats or more: since when, and what the service does when that lasts. `None` for a view built without a clock, for a run that
    /// has ended or is delivering, between two sessions, for a session of a worker that writes no beat, and while the run waits for the
    /// user's answer to a question (a waiting session writes no beat).
    pub fn silence(&self) -> Option<&crate::lost_session::Silence> {
        self.silent.as_ref()
    }

    /// What the status block of a run that goes on says about the newest session the service lost, at the clock `now`.
    /// Until the session that follows it has started: the service's word ([`crate::lost_session::SessionLost::sentence`]). Once it
    /// has started: the same in the past tense, while that session is the one in progress and for
    /// [`crate::lost_session::TOLD_AFTER_START_S`] seconds after its start. Nothing after that, nothing once another session has
    /// started since or the session has ended, and nothing for a run that has ended: the conversation and the card keep the lost
    /// session.
    pub fn lost_note(&self, now: Option<i64>) -> Option<String> {
        use crate::lost_session::TOLD_AFTER_START_S;
        if self.has_ended() {
            return None;
        }
        let lost = self.lost_as_it_went(self.lost.last()?);
        let Some(next) = lost.restart() else {
            return Some(lost.sentence());
        };
        let decided = harness_protocol::common::parse_utc_unix(&lost.decided_at)?;
        // The session the service started then has written its start: the newest `turn.started` names it, or, from a worker that
        // names no session, is newer than the service's word.
        let started = match (self.session_now, self.session_started_unix) {
            (Some(s), _) if s > next => return None,
            (Some(s), Some(at)) if s == next => Some(at),
            (None, Some(at)) if at >= decided => Some(at),
            _ => None,
        };
        match started {
            None => Some(lost.sentence()),
            Some(at) => {
                let told = now.is_some_and(|now| now.saturating_sub(at) < TOLD_AFTER_START_S);
                (self.session_open && told).then(|| lost.sentence_started())
            }
        }
    }

    /// Issue 1507: the run's newest closed question when its close ended the run ([`crate::input::close_ends_the_run`]): no turn follows.
    /// A question that closed at the time limit ends its session, and not the run when another session follows. While the service has not
    /// told how the newest session ended (its end sequence takes minutes), that is not known here, and the service answers the message.
    /// Issue 1375: a `finish` the service accepted ends the run too, taken or not, until its session is lost; a question of a lost session
    /// ended the run when no session follows.
    pub fn close_that_ended_the_run(&self) -> Option<&crate::input::InputOutcome> {
        let last = self.input.history.last()?;
        if last.then.as_deref() == Some(crate::lost_session::THEN_END) {
            return Some(last);
        }
        if !crate::input::close_ends_the_run(&last.how) {
            return None;
        }
        if self.repair_follows(last) || self.session_follows_lost_finish(last) {
            return None;
        }
        let goes_on = last.how == "deadline"
            && !self.run_ends()
            && self
                .session_list
                .last()
                .is_some_and(|r| r.next_session.is_some() || !r.has_ended());
        (!goes_on).then_some(last)
    }

    /// Issue 1375: the session took the `finish` and was lost before the run ended: the session that follows works and takes messages.
    fn session_follows_lost_finish(&self, last: &crate::input::InputOutcome) -> bool {
        use harness_protocol::common::parse_utc_unix;
        last.how == "finish"
            && self.cancel.is_none()
            && !self.makes_test_report()
            && !self.run_ends()
            && self.lost.last().is_some_and(|l| {
                l.restart().is_some() && parse_utc_unix(&l.decided_at) >= parse_utc_unix(&last.ts)
            })
    }

    /// Issue 1375: the question closed before the one repair session of the run, which takes messages like any session.
    fn repair_follows(&self, last: &crate::input::InputOutcome) -> bool {
        use harness_protocol::common::parse_utc_unix;
        let Some(repair) = self.secret_repair.as_ref().filter(|r| !r.not_started) else {
            return false;
        };
        // The end of the session before the repair; without it the service answers the message.
        self.session_list
            .iter()
            .rev()
            .find(|r| r.session < repair.session)
            .and_then(|r| parse_utc_unix(r.ended_at.as_deref()?))
            .is_none_or(|end| parse_utc_unix(&last.ts).is_some_and(|closed| closed <= end))
    }

    /// Issue 1375: why the run takes no message any more, in words that follow its name: the one refusal of `ham say --next` and of the
    /// message box ([`Self::close_that_ended_the_run`]).
    pub fn no_further_turn(&self) -> Option<String> {
        self.close_that_ended_the_run().map(|last| {
            format!(
                "takes no further turn: its last question was {}",
                last.phrase
            )
        })
    }

    /// Issue 1507: the run goes on with a session that makes only its test report ([`crate::session_end::events_say_test_report`]).
    pub fn makes_test_report(&self) -> bool {
        self.session_word.after(u32::MAX) == Some(Follows::Report) && !self.has_ended()
    }

    /// Issue 1375: the service said that the run ends and it has not ended yet: no session of it takes a message or an answer.
    pub fn run_ends(&self) -> bool {
        self.session_word.now() == Some(Follows::End) && !self.has_ended()
    }

    /// Issue 1375: the session is over and the service starts another one that goes on with the work: what waits, waits for that one.
    /// A worker that names no session cannot be told from the one before it once it works.
    pub fn between_sessions(&self) -> bool {
        self.session_word.now() == Some(Follows::Session)
            && !self.has_ended()
            && (self.session_now.is_some() || !self.session_open)
    }

    /// Issue 1507: the start of the running session could not open the run to messages, and a next session, which opens it, can still start.
    pub fn not_opened(&self) -> bool {
        self.messages_closed
            .is_some_and(|n| self.session_word.may_follow(n))
    }

    /// Issue 1375: the service announced session `next` after session `session` at `decided_at`, that session wrote no start and no word names
    /// it, and it does not start any more: the run has ended, the service said that it ends, or the user's cancel is recorded.
    fn never_started(&self, session: u32, next: u32, decided_at: &str) -> bool {
        use harness_protocol::common::parse_utc_unix;
        let started = match (self.session_now, self.session_started_unix) {
            (Some(s), _) => s >= next,
            (None, Some(at)) => parse_utc_unix(decided_at).is_none_or(|decided| at >= decided),
            (None, None) => false,
        };
        // A cancel that found that session at work: it has not written its start yet.
        let starting = !self.session_word.delivering()
            && self.cancel.as_ref().is_some_and(|c| {
                c.session_live && !c.delivering && c.session.is_some_and(|s| s >= next)
            });
        !started
            && (self.has_ended() || !starting)
            && self.session_list.iter().all(|r| r.session < next)
            && (self.has_ended() || !self.session_word.may_follow(session))
    }

    /// Issue 1375: the service said that the run delivers what it has, and the run did not end without a delivery. Before that word nothing says
    /// whether there is a copy to deliver.
    fn delivers_its_copy(&self) -> bool {
        self.session_word.delivering()
            && self.aborted.is_none()
            && !matches!(self.status, Some(GoalStatus::Blocked | GoalStatus::Cleared))
    }

    /// A lost session as it went: [`crate::lost_session::SessionLost::none_followed`] when the session it announced does not start.
    pub fn lost_as_it_went(
        &self,
        lost: &crate::lost_session::SessionLost,
    ) -> crate::lost_session::SessionLost {
        // A cancel that came while the run delivered already is not why no session started.
        let cancel = self.cancel.as_ref().filter(|c| !c.delivering);
        let cancel = cancel.map(|c| c.requested_at.as_str());
        match lost.restart() {
            Some(next) if self.never_started(lost.session, next, &lost.decided_at) => {
                lost.none_followed(cancel)
            }
            _ => lost.clone(),
        }
    }

    /// [`Self::lost`] for a reader outside the crate: each as it went ([`Self::lost_as_it_went`]). One whose announced session does not start
    /// says what the run delivers once the service said that it delivers: a saved copy or the files read back
    /// ([`crate::lost_session::DELIVERS_COPY`] stands for both), because the lost session left no final files and no session followed it.
    pub fn lost_list_as_it_went(&self) -> Vec<crate::lost_session::SessionLost> {
        let told = |lost: &crate::lost_session::SessionLost| {
            let mut l = self.lost_as_it_went(lost);
            if lost.restart().is_some() && l.restart().is_none() && self.delivers_its_copy() {
                l.delivers = Some(crate::lost_session::DELIVERS_COPY.to_string());
            }
            l
        };
        self.lost.iter().map(told).collect()
    }

    /// [`Self::lost_as_it_went`] for a session that handed over.
    pub fn ended_as_it_went(
        &self,
        ended: &crate::session_end::SessionEnded,
    ) -> crate::session_end::SessionEnded {
        match ended.restart() {
            Some(next) if self.never_started(ended.session, next, &ended.decided_at) => {
                ended.none_followed()
            }
            _ => ended.clone(),
        }
    }

    /// [`Self::session_list`] for a reader outside the crate: a row names no next session that never started ([`Self::lost_as_it_went`]).
    pub fn session_list_as_it_went(&self) -> Vec<crate::session_end::SessionRow> {
        let mut list = self.session_list.clone();
        for row in &mut list {
            let ended_at = row.ended_at.as_deref().unwrap_or_default();
            if let Some(next) = row.next_session
                && self.never_started(row.session, next, ended_at)
            {
                row.then = Some(crate::lost_session::THEN_END.to_string());
                row.next_session = None;
                row.from = None;
            }
        }
        list
    }

    /// The number of the session the service starts in place of the newest lost one, while that session has not written its
    /// start. `None` when it has, when the service starts none, and for a run that lost no session.
    fn awaiting_session(&self) -> Option<u32> {
        let lost = self.lost_as_it_went(self.lost.last()?);
        let next = lost.restart()?;
        let decided = harness_protocol::common::parse_utc_unix(&lost.decided_at)?;
        let started = match (self.session_now, self.session_started_unix) {
            (Some(s), _) => s >= next,
            (None, Some(at)) => at >= decided,
            (None, None) => false,
        };
        (!started).then_some(next)
    }

    /// What a run that goes on is missing at the clock `now` (Unix seconds; without one a silence is not seen): the session
    /// the service starts has not written its start, the session in progress is silent, or its worker said that it was asked to end.
    /// `None` for a run with a session that answers and for a run that has ended.
    pub fn session_gap_at(&self, now: Option<i64>) -> Option<SessionGap> {
        if self.has_ended() {
            return None;
        }
        // A recorded cancel says more than what the session does: the run starts no further session and is ending.
        if self.cancel.is_some() {
            return Some(SessionGap::Cancelling);
        }
        if let Some(next) = self.awaiting_session() {
            // Issue 1420: a start that never ran is a pause before the next start, never a lost session.
            let paused = self
                .lost
                .last()
                .is_some_and(|l| l.pause_s.is_some() && l.start_failure.is_some());
            return Some(if paused {
                SessionGap::Paused(next)
            } else {
                SessionGap::Awaiting(next)
            });
        }
        if now.is_some_and(|now| self.silence_at(now).is_some()) {
            return Some(SessionGap::Silent);
        }
        self.end_asked.as_ref().map(|_| SessionGap::Ending)
    }

    /// The user's cancel that the service recorded, while the run goes on: the run starts no further session and ends when its
    /// session has answered or is called lost. `None` for a run without one and for a run that has ended (the record is history then).
    pub fn cancel_recorded(&self) -> Option<&crate::cancel_note::CancelNote> {
        if self.has_ended() {
            return None;
        }
        self.cancel.as_ref()
    }

    /// The note of a run whose session said that it was asked to end ([`RunView::end_asked`]): when, what is true about the
    /// copies of the work (the last saved copy is from before that request, [`crate::saved_copy::before_end_request`], or a copy was
    /// stored after it, [`crate::saved_copy::after_end_request`]), and whose question an open or answered question is
    /// ([`crate::input::question_of_ending_session`], which promises a new session only where the service starts one). `None` for every
    /// other run and for a run that has ended.
    pub fn end_request_note(&self) -> Option<String> {
        if self.has_ended() {
            return None;
        }
        let at = self.end_asked.as_deref()?;
        let copies = match self.saved.as_ref() {
            Some(c) if self.saved_after_end_asked => {
                crate::saved_copy::after_end_request(c, &self.run_id)
            }
            // Issue 864, point N3: the worker said that the work at the request is kept; the note names what holds it.
            copy if self.end_work_saved.is_some() => {
                crate::saved_copy::work_kept_at_request(copy, self.read_back_in_use(), &self.run_id)
            }
            copy => crate::saved_copy::before_end_request(
                copy,
                &self.run_id,
                self.copies_failed_before_end_request(),
            ),
        };
        let mut note = format!(
            "The session was asked to end at {}. {copies}",
            crate::saved_copy::utc_minute(at)
        );
        // Issue 885: the service's read of the stopped session's storage, when it makes one for this run. Issue 864, point N3: not after
        // the worker's word that the work at the request is kept, which a copy or the files the session started from hold.
        if self.reads_back && self.end_work_saved.is_none() {
            note.push(' ');
            note.push_str(crate::saved_copy::READS_STORAGE_BACK);
        }
        // Issue 1375: also while the question has an answer the session has not used.
        if let Some(whose) =
            crate::input::question_of_ending_session(&self.input, self.cancel.is_some())
        {
            note.push(' ');
            note.push_str(&whose);
        }
        Some(note)
    }

    /// Issue 864, point N3: the session whose storage the service read back that the run's newest copy is, when the newest lost session's
    /// files read back are in use and no later session saved a copy of its own: `ham pull <runId> --snapshot` downloads those files then.
    /// The card's `Saved` row makes the same choice (`render::final_card`).
    pub fn read_back_in_use(&self) -> Option<u32> {
        self.lost
            .last()
            .and_then(crate::lost_session::SessionLost::read_back_in_use)
            .filter(|k| self.saved.as_ref().is_none_or(|c| c.session <= *k))
    }

    /// Issue 864: what the service does next after the run's word that its session was asked to end ([`RunView::end_asked`]), in one
    /// sentence after [`RunView::end_request_note`]: the first notice of a session that stops answering, which comes before the
    /// notice of a silence ([`crate::lost_session::Silence::sentence`]) and follows its rules with the number of the service's rule
    /// (`SESSION_LOST_AFTER_S`). A recorded cancel starts no new session; else a new session starts "when the run has time left", the
    /// time the client cannot see, however many sessions were lost in a row (issue 1402: no count ends a run). "At the latest": the
    /// worker's own notice of the end can end the service's wait sooner. `None` without such a word and for a run that has ended.
    pub fn end_request_next(&self) -> Option<String> {
        use harness_protocol::direct::SESSION_LOST_AFTER_S;
        if self.has_ended() {
            return None;
        }
        self.end_asked.as_ref()?;
        let head = format!(
            "The service calls the session lost at the latest when it has received no heartbeat from it for {SESSION_LOST_AFTER_S} \
             seconds"
        );
        Some(if self.cancel.is_some() {
            format!("{head}; you stopped the run, so no new session starts and the run ends.")
        } else {
            format!("{head}, and then starts a new session when the run has time left.")
        })
    }

    /// When the run's last session began (Unix seconds): the time of the newest start a session wrote
    /// ([`RunView::session_started_unix`]). `None` when no session named itself at its start, and when the service named a later
    /// session that has not written its start (a session it started in place of a lost one, or a session it called lost): the
    /// newest start is then not the last session's. The stored conversation ties an `end` record to the run's last session with it
    /// (`crate::stored::StoredChat::timed_for`).
    pub fn last_session_began(&self) -> Option<i64> {
        let newest = self.session_now?;
        let named_later = self
            .lost
            .iter()
            .any(|l| l.session > newest || l.restart().is_some_and(|next| next > newest));
        if named_later {
            return None;
        }
        self.session_started_unix
    }

    /// Issue 864: the run said that a copy of its work is late or could not be saved ([`RunView::copy_notices`] holds a notice that is
    /// not the word that the session was asked to end), with the time of the newest such notice and of the newest stored copy. `None`
    /// once a copy is stored, a later session starts or the service calls the session lost (each empties the list), and for a run that
    /// has ended. The run screen says it beside the status, after the session gap; `ham watch --json` carries it as `copyLate`.
    pub fn copy_late(&self) -> Option<CopyLate> {
        if self.has_ended() {
            return None;
        }
        let newest = self
            .copy_notices
            .iter()
            .rev()
            .find(|n| !crate::notice::is_end_request(&n.text))?;
        Some(CopyLate {
            since: sanitize_line(&newest.ts),
            last_saved: self.saved.as_ref().map(|c| c.at.clone()),
            last_saved_unix: self.saved.as_ref().map(|c| c.at_unix),
        })
    }

    /// The run said that a copy of its work was late, could not be saved or cannot be saved in this session, and after that
    /// that its session was asked to end ([`RunView::copy_notices`] holds both, in event order). A run without a copy then has file
    /// changes that no copy holds. False without a request to end and when the request is the first thing the run said about its
    /// copies since its newest stored copy.
    pub fn copies_failed_before_end_request(&self) -> bool {
        let is_request = |n: &Notice| crate::notice::is_end_request(&n.text);
        self.copy_notices
            .iter()
            .rposition(is_request)
            .is_some_and(|at| self.copy_notices.iter().take(at).any(|n| !is_request(n)))
    }

    /// [`RunView::silence`] at the clock `now` (Unix seconds), for a surface that holds its own clock (the run screen).
    pub fn silence_at(&self, now: i64) -> Option<crate::lost_session::Silence> {
        use crate::lost_session::{Silence, notice_after_s};
        if self.has_ended()
            || self.status != Some(GoalStatus::Active)
            || self.phase == Some(GoalPhase::Delivering)
            || !self.session_open
            || self.input.waiting().is_some()
            // A session writes no beat from its question until the question closes (issue 1375: also while the question has an answer).
            || self.input.answered().is_some()
        {
            return None;
        }
        let beat_s = self.beat_s?;
        let since = self.heard_at.as_deref()?;
        let since_unix = harness_protocol::common::parse_utc_unix(since)?;
        let secs = now.saturating_sub(since_unix);
        if secs < i64::try_from(notice_after_s(beat_s)).unwrap_or(i64::MAX) {
            return None;
        }
        // Issue 1402: the notice predicts no end from the count of lost sessions in a row; a new session follows while the run has time.
        Some(Silence {
            since_unix,
            since: since.to_string(),
            secs,
            saved_at: self.saved.as_ref().map(|c| c.at.clone()),
            reads_back: self.reads_back,
            // A run whose cancel is recorded starts no further session.
            cancelled_at: self.cancel.as_ref().map(|c| c.requested_at.clone()),
        })
    }

    /// The clean-checkout test report is going on now: its newest event says it began or a command runs, the run is not over, the stored status
    /// is `active` and delivery has not begun. A lost end event cannot hold the words past delivery or the end of the run.
    pub fn report_running(&self) -> bool {
        !self.is_over()
            && self.status == Some(GoalStatus::Active)
            && self.phase != Some(GoalPhase::Delivering)
            && self
                .report
                .as_ref()
                .is_some_and(crate::report_progress::ReportNow::is_running)
    }

    /// The phase the screens of a run that goes on show: `running the repository's tests` while the report runs ([`RunView::report_running`]),
    /// else the stored phase as [`crate::render::phase_shown`] says it (`None` for a run that is over). The stored `phase` is not changed.
    pub fn phase_now(&self) -> Option<&'static str> {
        if self.report_running() {
            return Some(crate::report_progress::PHASE_WORDS);
        }
        crate::render::phase_shown_for(self.status, self.phase, self.status_reason.as_deref())
    }

    /// The status line's route part: `running on GPT-6.1 Sol after 2 switches`, `provider error, try 2 of 4`,
    /// `waiting on the model provider`, `every model route down for 30 min`; parts joined with `; `. `None` when there is nothing to say.
    pub fn route_line(&self) -> Option<String> {
        let r = &self.route;
        let mut parts: Vec<String> = Vec::new();
        if let Some(m) = &r.model {
            let name = if crate::models::builtin().find(m).is_some() {
                model_name(m)
            } else {
                model_text(m)
            };
            let n = r.switches;
            parts.push(format!(
                "running on {name} after {n} switch{}",
                if n == 1 { "" } else { "es" }
            ));
        }
        parts.extend(self.trouble_parts());
        (!parts.is_empty()).then(|| parts.join("; "))
    }

    /// The parts of the route line that say something is going wrong with the model calls: a retry in progress, a wait, an outage.
    fn trouble_parts(&self) -> Vec<String> {
        let r = &self.route;
        let mut parts: Vec<String> = Vec::new();
        if let Some((a, o)) = r.retry {
            parts.push(format!("provider error, try {a} of {o}"));
        }
        if r.waiting {
            parts.push("waiting on the model provider".to_string());
        }
        if let Some(m) = r.outage_minutes {
            parts.push(format!("every model route down for {m} min"));
        }
        parts
    }

    /// The run works no more: its last word is read ([`Self::is_over`]), or its status is any word but `active` (a blocked,
    /// paused or stalled run has ended although its status admits another transition).
    pub fn has_ended(&self) -> bool {
        self.is_over() || self.status.is_some_and(|s| s != GoalStatus::Active)
    }

    /// The run's last word is read: `run.completed` or `run.aborted`, or a terminal goal status.
    fn is_over(&self) -> bool {
        self.completed || self.aborted.is_some() || self.status.is_some_and(GoalStatus::is_terminal)
    }

    /// Issue 1233: `(try, of)` of the provider retry in progress while the run goes on (`RouteStatus::retry`); `None` with no retry and once
    /// the run is over, as [`Self::route_trouble`]. The words of a `--next` message that waits name it.
    pub fn retry_now(&self) -> Option<(u32, u32)> {
        if self.is_over() {
            return None;
        }
        self.route.retry
    }

    /// The trouble part of the route line (`provider error, try 2 of 4`; `waiting on the model provider`; `every model route down for 30 min`)
    /// while the run goes on. The header of the chat view names the model in use itself and adds only this. `None` when the model
    /// calls work and once the run is over: a retry that was the last event before the end is no longer going on.
    pub fn route_trouble(&self) -> Option<String> {
        if self.is_over() {
            return None;
        }
        let parts = self.trouble_parts();
        (!parts.is_empty()).then(|| parts.join("; "))
    }

    /// [`RunView::route_line`] while the run goes on, for the status block's Route row. A run that is over says where it ended in its
    /// `Ran on` row ([`crate::render::ended_on`]) and has no live route.
    pub fn route_now(&self) -> Option<String> {
        if self.is_over() {
            return None;
        }
        self.route_line()
    }

    /// Issue 135: the Region and profile kind of the route the run is on after a switch ([`crate::route_list::region_line`]), while the run
    /// goes on. Issue 1502: a run stays in the Region its session names, also after a switch and once the run is over, when the profile kind is that of
    /// the model it ended on; `None` when the session names none (an older stage) and the run made no switch or is over.
    pub fn region_now(&self) -> Option<String> {
        let own = self.agents.get(DIRECT_AGENT_ID);
        let own = own.and_then(|a| a.region.as_deref().zip(a.model_id.as_deref()));
        let on = self.route.model.clone().filter(|_| !self.is_over());
        let Some((region, id)) = own else {
            return on.map(|id| crate::route_list::region_line(&id));
        };
        let on = on.or_else(|| crate::render::ended_on(self).map(|e| e.model_id));
        let kind = crate::route_list::profile_kind(on.as_deref().unwrap_or(id));
        Some(format!("{region} ({kind})"))
    }

    /// Issue 1502: why the run cannot switch to the route `model`, in the words of the stage ([`Catalog::switch_refusal`]), when `catalog` shows that the
    /// model has no record in the Region of the run. `None`: the stage decides. It alone knows the run's approved list, and its list can be newer: so
    /// also when the session names no Region (an older stage) or one in which `catalog` has no record of the run's own model.
    pub fn switch_refusal(&self, catalog: &Catalog, model: &str) -> Option<String> {
        let session = self.agents.get(DIRECT_AGENT_ID)?;
        let own = session.model_id.as_deref()?;
        let region = session.region.as_deref()?;
        let engine = Engine::or_default(session.engine.as_deref().and_then(|e| e.parse().ok()));
        let here = |id| catalog.has_route_in(engine, id, region);
        if here(own) != Some(true) || here(model) != Some(false) {
            return None;
        }
        // A run on a model that needs AWS data review agreed to it at its start; for any other the agreement changes nothing.
        catalog.switch_refusal(engine, (own, Some(region)), true, &[], model)
    }

    /// The model id the direct session ran on, as the harness wrote it on `session.started` (sanitized); `None` before the
    /// session starts.
    pub fn direct_model_id(&self) -> Option<&str> {
        self.agents
            .get(DIRECT_AGENT_ID)
            .and_then(|a| a.model_id.as_deref())
            .filter(|m| !m.trim().is_empty())
    }

    /// Issue 1362: the model the run is on after a switch (or ended on, once it is over) and the switches its session's summary lists, from
    /// the `provider-switch` events, never from the detail. `None` while the session recorded no switch. After a `new-session` event the
    /// model is the one the run was started with ([`Self::direct_model_id`]). A switch to a model id that
    /// [`crate::run_index::is_plain_model_id`] refuses as the event wrote it gives `None`, the choice `ham runs --json` makes for the stored
    /// row ([`crate::run_index::ended_on_pair`]), so both views carry the same members.
    pub fn switched_route(&self) -> Option<(&str, u32)> {
        let r = &self.route;
        if r.session_switches == 0 {
            return None;
        }
        // A switch whose model was no plain id left no session model while the route model (cleaned) names it.
        if r.session_model.is_none() && r.model.is_some() {
            return None;
        }
        let model = r
            .session_model
            .as_deref()
            .or_else(|| self.direct_model_id())
            .filter(|m| crate::run_index::is_plain_model_id(m))?;
        Some((model, r.session_switches))
    }

    /// Each model's effective context window as its agents report it: the largest of
    /// its sessions', sorted by model id. Models whose sessions report none are left out.
    pub fn windows(&self) -> Vec<(String, u32)> {
        let mut by_model: BTreeMap<&str, u32> = BTreeMap::new();
        for a in self.agents.values() {
            if let (Some(m), Some(t)) = (a.model_id.as_deref(), a.context_tokens) {
                let w = by_model.entry(m).or_insert(0);
                *w = (*w).max(t);
            }
        }
        by_model
            .into_iter()
            .map(|(m, t)| (m.to_string(), t))
            .collect()
    }
}

/// Issue 1527: the `kind` of the run's last word about a test report that followed the delivery.
pub const REPORT_ADDED_KIND: &str = "report-added";

#[derive(Clone, Debug)]
pub struct RunState {
    run_id: String,
    events: BTreeMap<String, Envelope>,
    rejected: BTreeMap<String, Rejection>,
    cursors: BTreeMap<u8, String>,
    /// An accepted `session.started` named the model its session runs on.
    model_seen: bool,
    /// An accepted harness `run.completed` or `run.aborted`: the run's last event was read (EVT1).
    ended: bool,
}

impl RunState {
    pub fn new(run_id: &str) -> Self {
        Self {
            run_id: run_id.to_string(),
            events: BTreeMap::new(),
            rejected: BTreeMap::new(),
            cursors: BTreeMap::new(),
            model_seen: false,
            ended: false,
        }
    }

    /// Whether the harness's `run.completed` or `run.aborted` has been read. Only a harness event counts (the envelope check refuses the
    /// types to anyone else): the poll plan reads the harness shard from its start on every cycle until it is true, and for a few cycles after.
    pub fn ended(&self) -> bool {
        self.ended
    }

    /// Whether an accepted `session.started` named the model: until it does, the poll plan reads the harness shard again from its start now
    /// and then, because the event may have been written with an id below a cursor that has already passed it.
    pub fn model_seen(&self) -> bool {
        self.model_seen
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// The accepted envelopes in event-id order (ULIDs, so the order the harness wrote them).
    pub fn accepted(&self) -> impl Iterator<Item = &Envelope> {
        self.events.values()
    }

    pub fn apply(&mut self, e: Envelope) -> Applied {
        if e.run_id != self.run_id {
            return Applied::OtherRun;
        }
        if self.events.contains_key(&e.event_id) || self.rejected.contains_key(&e.event_id) {
            return Applied::Duplicate;
        }
        if let Err(err) = validate(&e) {
            let reason = err.to_string();
            self.rejected.insert(
                e.event_id.clone(),
                Rejection {
                    event_id: e.event_id.clone(),
                    event_type: e.event_type,
                    authority: e.authority,
                    reason: reason.clone(),
                },
            );
            return Applied::Rejected(reason);
        }
        if e.event_type == EventType::SessionStarted
            && inline(&e)
                .and_then(|v| v.get("modelId"))
                .and_then(Value::as_str)
                .is_some_and(|m| !m.trim().is_empty())
        {
            self.model_seen = true;
        }
        if matches!(
            e.event_type,
            EventType::RunCompleted | EventType::RunAborted
        ) {
            self.ended = true;
        }
        self.events.insert(e.event_id.clone(), e);
        Applied::Accepted
    }

    /// Applies one shard page and advances that shard's cursor.
    pub fn apply_page(&mut self, shard: u8, page: EventsPage) {
        let last = page.events.iter().map(|e| e.event_id.clone()).max();
        for e in page.events {
            self.apply(e);
        }
        if let Some(next) = page.next_after.or(last) {
            let keep = self.cursors.get(&shard).is_some_and(|c| *c >= next);
            if !keep {
                self.cursors.insert(shard, next);
            }
        }
    }

    /// Issue 1527: the harness's word that the test report which followed the delivery has ended, and whether the stage made the zip with it.
    pub fn report_added(&self) -> Option<bool> {
        let mut words = self.events.values().rev();
        let word = words.find(|e| {
            e.event_type == EventType::RunWaiting
                && str_field(e, "kind").as_deref() == Some(REPORT_ADDED_KIND)
        })?;
        Some(typed(word, "packaged") == Some(true))
    }

    /// How many events the state holds (cheap: no view is built).
    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    pub fn cursor(&self, shard: u8) -> Option<&str> {
        self.cursors.get(&shard).map(String::as_str)
    }

    pub fn rejected(&self) -> Vec<&Rejection> {
        self.rejected.values().collect()
    }

    pub fn view(&self) -> RunView {
        self.view_at(None)
    }

    /// [`RunState::view`] with the client's clock (Unix seconds), which fills the seconds left to answer a question.
    pub fn view_at(&self, now: Option<i64>) -> RunView {
        let mut v = RunView {
            run_id: self.run_id.clone(),
            status: None,
            phase: None,
            status_reason: None,
            held: None,
            pr_url: None,
            zip: None,
            agents: BTreeMap::new(),
            blocked: None,
            aborted: None,
            untrusted: self
                .rejected
                .values()
                .filter(|r| r.event_type.required_authority() == Authority::Harness)
                .count() as u32,
            events: self.events.len(),
            completed: false,
            result: None,
            input: InputView::default(),
            observations: Vec::new(),
            sessions: 1,
            restarted: None,
            tools: Vec::new(),
            notices: Vec::new(),
            copy_notices: Vec::new(),
            disk_notices: Vec::new(),
            engine_stops: Vec::new(),
            memory_notices: Vec::new(),
            memory_notices_dropped: 0,
            message_notices: Vec::new(),
            route: RouteStatus::default(),
            goal_go_on: Vec::new(),
            goal_brake: None,
            harness_prompts: 0,
            goal_rounds_running: false,
            skills: None,
            engine_config: None,
            report: None,
            saved: None,
            storage: crate::storage_notice::StorageSeen::default(),
            engine_started_unix: None,
            lost: Vec::new(),
            session_list: Vec::new(),
            messages_closed: None,
            heard_at: None,
            beat_s: None,
            reads_back: false,
            session_now: None,
            session_open: false,
            lost_in_a_row: 0,
            session_started_unix: None,
            silent: None,
            end_asked: None,
            saved_after_end_asked: false,
            end_work_saved: None,
            cancel: None,
            secret_repair: None,
            machine: crate::rust_machine::from_events(self.events.values()),
            delivery_problem: None,
            session_word: SessionWord::default(),
        };
        let mut tools = ToolTracker::default();
        for e in self.events.values() {
            fold(&mut v, e, &mut tools);
        }
        v.tools = tools.into_rows();
        let engine = crate::engines::of_view(&v);
        let built = crate::input::build_for(self.events.values(), now, Some(engine.id));
        v.input = built.input;
        v.sessions = built.sessions;
        // Every fresh session starts with a prompt the harness wrote.
        v.harness_prompts = v
            .harness_prompts
            .saturating_add(built.sessions.saturating_sub(1));
        v.restarted = built.restarted;
        v.session_word = SessionWord::of(self.events.values());
        v.goal_brake = crate::goal_card::from_events(self.events.values()).map(|mut card| {
            // Issue 1423: the card's next step follows the status the run ended in.
            card.run_status = v.status;
            card
        });
        v.skills = crate::skills_card::from_events(self.events.values());
        v.engine_config = crate::engine_config_card::from_events(self.events.values());
        v.silent = now.and_then(|now| v.silence_at(now));
        v
    }
}

fn inline(e: &Envelope) -> Option<&Value> {
    match &e.payload {
        Payload::Inline { value } => Some(value),
        Payload::ClaimCheck { .. } => None,
    }
}

/// The `outcome`, `label` and `detail` of a `run.completed` (1.30.0), and its `goalStop` (1.82.0, issue 1235). Nothing without a label or a
/// known outcome.
fn run_result(e: &Envelope) -> Option<RunResult> {
    let clean = |k: &str| {
        str_field(e, k)
            .map(|x| sanitize_line(&x))
            .filter(|x| !x.trim().is_empty())
    };
    let outcome = clean("outcome");
    let detail = clean("detail");
    let label = clean("label").or_else(|| {
        let word = outcome.as_deref()?;
        DirectOutcome::ALL
            .iter()
            .find(|o| o.as_str() == word)
            .map(|o| o.label_for(detail.as_deref()))
    })?;
    let goal_stop = inline(e)
        .and_then(|v| v.get("goalStop"))
        .and_then(|g| {
            serde_json::from_value::<harness_protocol::direct::DirectGoalStop>(g.clone()).ok()
        })
        .filter(harness_protocol::direct::DirectGoalStop::is_valid);
    Some(RunResult {
        outcome,
        label,
        detail,
        goal_stop,
    })
}

/// The `observations` of a `run.completed`: entries with a text, in order, at most [`MAX_OBSERVATIONS`].
fn observations(e: &Envelope) -> Vec<Observation> {
    let Some(list) = inline(e)
        .and_then(|v| v.get("observations"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|o| {
            let text = crate::redact::redact_tokens(&sanitize_line(o.get("text")?.as_str()?));
            let text = text.trim().to_string();
            (!text.is_empty()).then(|| Observation {
                kind: o
                    .get("kind")
                    .and_then(Value::as_str)
                    .map(|k| sanitize_line(k).trim().to_string())
                    .unwrap_or_default(),
                text,
            })
        })
        .take(MAX_OBSERVATIONS)
        .collect()
}

fn str_field(e: &Envelope, k: &str) -> Option<String> {
    inline(e)?.get(k)?.as_str().map(str::to_string)
}

fn typed<T: DeserializeOwned>(e: &Envelope, k: &str) -> Option<T> {
    serde_json::from_value(inline(e)?.get(k)?.clone()).ok()
}

/// The saved copy of the view is the end of the run only while no session started after it. A run that renewed its session works
/// on after the copy of the end of the session before: `e` is a `session.started` or a `turn.started`, and a copy of an end that is older
/// than it is held as an ordinary copy. The two times are the service's and the worker's own (a session takes seconds to start).
fn engine_started(v: &mut RunView, e: &Envelope) {
    if let Some(t) = harness_protocol::common::parse_utc_unix(&e.ts) {
        v.engine_started_unix = Some(v.engine_started_unix.map_or(t, |held| held.max(t)));
        if let Some(copy) = v.saved.as_mut().filter(|c| c.at_unix < t) {
            copy.final_copy = false;
        }
    }
}

fn agent<'a>(v: &'a mut RunView, id: &str) -> &'a mut AgentLine {
    v.agents.entry(id.to_string()).or_insert_with(|| AgentLine {
        agent_id: id.to_string(),
        ..AgentLine::default()
    })
}

fn set_status(v: &mut RunView, s: GoalStatus, phase: Option<GoalPhase>) {
    if v.status.is_some_and(GoalStatus::is_terminal) {
        return;
    }
    v.status = Some(s);
    if phase.is_some() {
        v.phase = phase;
    }
}

/// The parts of a `turn.progress` event beyond its text: a tool call's update and a provider or engine notice.
fn fold_progress(v: &mut RunView, e: &Envelope, tools: &mut ToolTracker) {
    if tools.apply(e).is_some() {
        v.route.working_again();
        return;
    }
    let kind = inline(e)
        .and_then(|p| p.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if kind == "message" {
        v.route.working_again();
        return;
    }
    // A fresh session begins on the route the user chose, whatever the ladder did before (agentd, `crates/agentd/src/direct/fresh.rs`): the model calls
    // start over there, and the route in use is the chosen one until the next switch.
    if kind == PROGRESS_NEW_SESSION {
        v.route.working_again();
        v.route.model = None;
        v.route.session_model = None;
    }
    // The clean-checkout test report: the newest event says what it is doing; an event of a state this client does not know changes nothing.
    if kind == harness_protocol::direct::PROGRESS_REPORT
        && let Some(now) = crate::report_progress::parse(e)
    {
        v.report = Some(now);
    }
    // A notice that the session's storage refused a write is counted for the card of the run, whichever session wrote it.
    if e.agent_id.as_deref() == Some(harness_protocol::direct::DIRECT_AGENT_ID) {
        let run_id = v.run_id.clone();
        v.storage.fold(e, &run_id);
    }
    let Some(n) = notice_of_for(e, crate::engines::of_view(v)) else {
        return;
    };
    let payload = inline(e);
    let num = |k: &str| payload.and_then(|p| p.get(k)).and_then(Value::as_u64);
    match n.kind {
        NoticeKind::ProviderSwitch => {
            v.route.working_again();
            v.route.switches += 1;
            v.route.model = payload
                .and_then(|p| p.get("to"))
                .and_then(Value::as_str)
                .map(sanitize_line)
                .filter(|m| !m.is_empty());
            // Issue 1362: the switch's own number is the count its session's summary lists.
            v.route.session_switches = num("n")
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0)
                .unwrap_or_else(|| v.route.session_switches.saturating_add(1));
            // Issue 1362: the model the JSON views name, only for a plain model id as the event wrote it, the choice `ham runs --json`
            // makes for the stored row (`run_index::ended_on_pair`); a cleaned id would differ from it.
            v.route.session_model = payload
                .and_then(|p| p.get("to"))
                .and_then(Value::as_str)
                .filter(|m| crate::run_index::is_plain_model_id(m))
                .map(str::to_string);
        }
        // Issue 885: whether the loop's follow-up rounds are under way.
        NoticeKind::GoalRound => v.goal_rounds_running = true,
        NoticeKind::GoalLoop
            if matches!(
                payload.and_then(|p| p.get("phase")).and_then(Value::as_str),
                Some("done" | "off" | "brake" | "stop")
            ) =>
        {
            v.goal_rounds_running = false;
        }
        NoticeKind::GoalLoop
            if payload.and_then(|p| p.get("phase")).and_then(Value::as_str) == Some("go-on") =>
        {
            if v.goal_go_on.len() >= crate::notice::MAX_GO_ON_NOTES {
                v.goal_go_on.remove(0);
            }
            v.goal_go_on.push((n.event_id.clone(), n.text.clone()));
        }
        NoticeKind::GoalLoop
            if payload.and_then(|p| p.get("phase")).and_then(Value::as_str) == Some("kick") =>
        {
            v.harness_prompts = v.harness_prompts.saturating_add(1);
        }
        NoticeKind::ProviderRetry => {
            v.harness_prompts = v.harness_prompts.saturating_add(1);
            v.route.retry = Some((
                u32::try_from(num("attempt").unwrap_or(1)).unwrap_or(u32::MAX),
                u32::try_from(num("of").unwrap_or(1)).unwrap_or(u32::MAX),
            ));
        }
        NoticeKind::ProviderWait => v.route.waiting = true,
        NoticeKind::ProviderOutage => {
            v.route.outage_minutes =
                num("outageMinutes").or_else(|| num("waitedS").map(|s| s / 60));
        }
        _ => {}
    }
    if n.kind.is_run_notice() {
        // What the run said about the disks of its session is kept apart as well, for `ham watch`.
        if let Some(reason) = crate::notice::disk_reason(e) {
            if v.disk_notices.len() >= crate::notice::MAX_DISK_NOTICES {
                v.disk_notices.remove(0);
            }
            v.disk_notices.push(crate::notice::DiskNotice {
                event_id: n.event_id.clone(),
                ts: n.ts.clone(),
                reason,
                text: n.text.clone(),
            });
        }
        // Issue 876: a stop of the engine's own guards is kept apart as well, for `ham watch`.
        if let Some(hint) = crate::notice::engine_stop_hint(e) {
            if v.engine_stops.len() >= crate::notice::MAX_ENGINE_STOPS {
                v.engine_stops.remove(0);
            }
            v.engine_stops.push(crate::notice::EngineStopNotice {
                event_id: n.event_id.clone(),
                ts: n.ts.clone(),
                hint,
                text: n.text.clone(),
            });
        }
        // What the run said about the memory of its session machine is kept apart as well, for `ham watch`.
        if crate::notice::is_memory_notice(e) {
            let lines = crate::notice::memory_lines(e).unwrap_or_else(|| vec![n.text.clone()]);
            let fold_key = crate::notice::memory_fold_key(e, &lines);
            let left = crate::notice::memory_left_mib(e);
            // Issue 1369: a notice at which nothing was ended, with the words of the entry before it, folds into that entry.
            match v.memory_notices.last_mut() {
                Some(last) if fold_key.is_some() && last.fold_key == fold_key => {
                    last.count = last.count.saturating_add(1);
                    last.last_ts = n.ts.clone();
                    last.lowest_mib = match (last.lowest_mib, left) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (a, b) => a.or(b),
                    };
                }
                _ => {
                    if v.memory_notices.len() >= crate::notice::MAX_MEMORY_NOTICES {
                        let gone = v.memory_notices.remove(0);
                        v.memory_notices_dropped =
                            v.memory_notices_dropped.saturating_add(gone.count);
                    }
                    v.memory_notices.push(crate::notice::MemoryNotice {
                        event_id: n.event_id.clone(),
                        ts: n.ts.clone(),
                        lines,
                        count: 1,
                        last_ts: n.ts.clone(),
                        lowest_mib: left,
                        fold_key,
                    });
                }
            }
        }
        // Issue 885: what the run said about a message of the user is kept apart as well, for `ham watch`.
        if let Some(reason) = crate::notice::message_reason(e) {
            if v.message_notices.len() >= crate::notice::MAX_MESSAGE_NOTICES {
                v.message_notices.remove(0);
            }
            v.message_notices.push(crate::notice::MessageNotice {
                event_id: n.event_id.clone(),
                ts: n.ts.clone(),
                reason,
                message_id: crate::notice::message_id_of(e),
                text: n.text.clone(),
                state: crate::notice::plain_word_of(e, "state"),
                message_reason: crate::notice::plain_word_of(e, "messageReason"),
                read_unknown: crate::notice::plain_word_of(e, "read").as_deref() == Some("unknown"),
            });
        }
        if crate::notice::is_copy_notice(e) {
            if v.copy_notices.len() >= crate::notice::MAX_COPY_NOTICES {
                v.copy_notices.remove(0);
            }
            v.copy_notices.push(n.clone());
            // The worker's word that its session was asked to end. The copy the view holds is from before it. Issue 885: the
            // time is the request's, which the worker names (`askedAt`), and the time of the notice for a worker that names none.
            if crate::notice::is_end_request(&n.text) {
                let asked = str_field(e, "askedAt")
                    .filter(|t| harness_protocol::common::is_utc_timestamp(t))
                    .unwrap_or_else(|| e.ts.clone());
                v.end_asked = Some(sanitize_line(&asked));
                v.saved_after_end_asked = false;
                // Issue 864, point N3: this request's copy failed, so an earlier word that the work was kept is no longer the news.
                v.end_work_saved = None;
            }
        }
        // Issue 864, point N3: the worker's word that its session was asked to end and that the work as it was then is kept. It is the
        // request to end, dated as the notice of a failed stop is, and no notice about trouble with a copy: the copy notices stay as they
        // are, so a failed copy before it keeps its meaning.
        if crate::notice::is_stop_work_saved(e) {
            let asked = str_field(e, "askedAt")
                .filter(|t| harness_protocol::common::is_utc_timestamp(t))
                .unwrap_or_else(|| e.ts.clone());
            v.end_asked = Some(sanitize_line(&asked));
            v.saved_after_end_asked = false;
            v.end_work_saved = Some(n.clone());
        }
        v.notices.push(n);
    }
}

fn fold(v: &mut RunView, e: &Envelope, tools: &mut ToolTracker) {
    // Defense in depth: validate() already enforced this at apply time.
    if e.authority != e.event_type.required_authority() {
        return;
    }
    let agent_id = e.agent_id.clone();
    // The newest time anything of the run was heard. The events are folded by id; the times of two writers need not follow it.
    if let Some(t) = harness_protocol::common::parse_utc_unix(&e.ts) {
        let newer = v
            .heard_at
            .as_deref()
            .and_then(harness_protocol::common::parse_utc_unix)
            .is_none_or(|held| t > held);
        if newer {
            v.heard_at = Some(sanitize_line(&e.ts));
        }
    }
    match e.event_type {
        // The service's word that a session was lost and what follows. It changes no status; the session it names is over.
        EventType::RunWaiting => {
            if let Some(lost) = crate::lost_session::SessionLost::parse(e) {
                v.session_open = false;
                // What the session said about its copies is over with it; nothing keeps trying for a session that is gone.
                v.copy_notices.clear();
                // So is its word that it was asked to end: the service's word about the session takes its place.
                v.end_asked = None;
                v.saved_after_end_asked = false;
                v.end_work_saved = None;
                v.lost_in_a_row = lost.lost_in_a_row;
                // Issue 1368: the lost session's end in the list of sessions.
                crate::session_end::note_lost(&mut v.session_list, &lost);
                v.messages_closed = v.messages_closed.filter(|n| lost.session < *n);
                v.lost.push(lost);
                let excess = v.lost.len().saturating_sub(crate::lost_session::MAX_KEPT);
                v.lost.drain(..excess);
            } else if let Some(ended) = crate::session_end::SessionEnded::parse(e) {
                // Issue 1368: the service's word that a session ended without being lost. It changes no status and no label.
                crate::session_end::note_ended(&mut v.session_list, &ended);
                v.messages_closed = v.messages_closed.filter(|n| ended.session < *n);
            } else if let Some(n) = crate::session_end::messages_closed_of(e) {
                v.messages_closed = Some(n);
            } else if let Some(note) = crate::cancel_note::CancelNote::parse(e)
                && v.cancel.is_none()
            {
                // The service's word that the user's cancel is recorded. It changes no status; the first one of the run stands.
                v.cancel = Some(note);
            } else if let Some(repair) = crate::secret_repair::SecretRepair::parse(e) {
                // Issue 470: the service's word about the run's one repair attempt. It changes no status and no label.
                v.secret_repair = Some(repair);
            } else if let Some(n) = crate::older_worker::OlderWorker::session_of(e) {
                // Issue 1247 part B: the run's worker is older than the stage, so the session the attempt planned was not started.
                if let Some(repair) = v.secret_repair.as_mut().filter(|r| r.session == n) {
                    repair.not_started = true;
                }
            }
        }
        EventType::RunCreated => {
            if v.status.is_none() {
                v.status = Some(GoalStatus::Active);
                v.phase = Some(GoalPhase::Planning);
            }
        }
        EventType::SessionStarted => {
            engine_started(v, e);
            // Only the service's own event is believed, and only its `true`.
            if e.authority == Authority::Harness
                && typed::<bool>(e, "storageReadBack") == Some(true)
            {
                v.reads_back = true;
            }
            if let Some(id) = str_field(e, "agentId").or(agent_id) {
                let line = agent(v, &id);
                let word = |member: &str| str_field(e, member).map(|s| sanitize_line(&s));
                [line.engine, line.model_id, line.region] =
                    ["engine", "modelId", "region"].map(word);
                // A window of 0 is no window.
                line.context_tokens = typed::<u32>(e, "contextTokens").filter(|w| *w > 0);
            }
        }
        EventType::TurnStarted => {
            // Every session's worker writes this once, the sessions after the first included (the service writes `session.started` for
            // the first only).
            engine_started(v, e);
            v.route.working_again();
            // Issue 1362: a new worker starts on the chosen model and numbers its switches from 1 again.
            v.route.session_model = None;
            v.route.session_switches = 0;
            // A session is in progress; a worker that writes beats says how often, and names the session.
            v.session_open = true;
            // A request to end was an earlier session's.
            v.end_asked = None;
            v.saved_after_end_asked = false;
            v.end_work_saved = None;
            if let Some(t) = harness_protocol::common::parse_utc_unix(&e.ts) {
                v.session_started_unix = Some(v.session_started_unix.map_or(t, |held| held.max(t)));
            }
            v.beat_s = typed::<u64>(e, "beatS").filter(|s| *s > 0);
            let session = typed::<u32>(e, "session").filter(|s| *s > 0);
            // What an earlier session said about its copies is over when a later session starts.
            if session
                .zip(v.session_now)
                .is_some_and(|(now, before)| now > before)
            {
                v.copy_notices.clear();
            }
            v.session_now = session;
            // Issue 1368: the session's start in the list of sessions.
            if let Some(n) = session {
                crate::session_end::note_started(&mut v.session_list, n, &e.ts);
            }
            if let Some(id) = agent_id {
                agent(v, &id).turns += 1;
            }
        }
        // A tool call: its title is the agent's newest words until Cline writes more.
        EventType::ToolSummary => {
            v.route.working_again();
            if let Some(t) = tools.apply(e) {
                let title = tools.rows()[t.index].title.clone();
                if let (Some(id), false) = (agent_id, title.is_empty()) {
                    agent(v, &id).last_summary = title;
                }
            }
        }
        EventType::TurnProgress | EventType::TurnEnded => {
            // A stored copy of the work. The event carries nothing else, and only a newer copy replaces the one the view holds.
            if let Some(mut copy) = crate::saved_copy::parse(e) {
                // A copy is stored again: what the run said about a copy that was late or could not be saved is over (the worker says it
                // once for each streak, and a stored copy ends the streak).
                v.copy_notices.clear();
                if v.saved.as_ref().is_none_or(|held| copy.newer_than(held)) {
                    // The events of two sessions can arrive in either order.
                    copy.final_copy =
                        copy.final_copy && v.engine_started_unix.is_none_or(|t| t <= copy.at_unix);
                    // A copy stored after the session's word that it was asked to end (the worker's next try) is no copy
                    // from before that word.
                    v.saved_after_end_asked = v.end_asked.is_some();
                    v.saved = Some(copy);
                }
                return;
            }
            if e.event_type == EventType::TurnProgress {
                fold_progress(v, e, tools);
            } else {
                // The session ended by itself; the service works on the run now. A session that could not start counts among
                // the lost ones in a row, as in the service's loop; any other end starts that count again.
                v.session_open = false;
                let could_not_start = str_field(e, "directOutcome").as_deref()
                    == Some(harness_protocol::direct::DirectOutcome::StoppedSetupFailed.as_str());
                v.lost_in_a_row = if could_not_start {
                    v.lost_in_a_row.saturating_add(1)
                } else {
                    0
                };
            }
            if let (Some(id), Some(text)) = (
                agent_id,
                str_field(e, "text").or_else(|| str_field(e, "summary")),
            ) {
                agent(v, &id).last_summary = sanitize_line(&text);
            }
        }
        EventType::PermissionRequested => {
            if let Some(n) = notice_of_for(e, crate::engines::of_view(v)) {
                v.notices.push(n);
            }
        }
        // A task's own goal (task_id set) is not the run's: only the run-level goal completes or blocks the run.
        EventType::GoalStatus | EventType::GoalBlocked if e.task_id.is_some() => {}
        EventType::GoalStatus => {
            if let Some(s) = typed::<GoalStatus>(e, "status") {
                set_status(v, s, typed::<GoalPhase>(e, "phase"));
            }
        }
        EventType::GoalBlocked => {
            set_status(v, GoalStatus::Blocked, None);
            if v.status == Some(GoalStatus::Blocked) {
                v.blocked = Some(BlockedView {
                    reason: sanitize_line(&str_field(e, "reason").unwrap_or_default()),
                });
            }
        }
        EventType::DeliveryPr => {
            if let Some(url) = str_field(e, "url") {
                v.pr_url = Some(sanitize_line(&url));
            }
        }
        EventType::DeliveryReady => {
            if let (Some(artifact_id), Some(sha256), Some(size_bytes)) = (
                str_field(e, "artifactId"),
                str_field(e, "sha256"),
                typed::<u64>(e, "sizeBytes"),
            ) {
                v.zip = Some(ZipLink {
                    artifact_id: sanitize_line(&artifact_id),
                    sha256: sanitize_line(&sha256),
                    size_bytes,
                });
            }
            if v.pr_url.is_none() {
                v.pr_url = str_field(e, "prUrl").map(|u| sanitize_line(&u));
            }
            // Issue 1413: why the repository part of the delivery failed; a member this client cannot read is left out. The reason and the
            // branch are cleaned like every API string, so `ham watch --json` writes them as the card does.
            v.delivery_problem =
                typed::<harness_protocol::delivery_problem::DeliveryProblem>(e, "deliveryProblem")
                    .map(|mut p| {
                        p.reason = sanitize_line(&p.reason);
                        p.pushed_branch = p.pushed_branch.as_deref().map(sanitize_line);
                        p
                    });
        }
        EventType::RunCompleted => {
            v.completed = true;
            if let Some(s) = typed::<GoalStatus>(e, "status") {
                set_status(v, s, None);
            }
            // A later `run.completed` that carries no label does not erase the result an earlier one gave.
            if let Some(r) = run_result(e) {
                v.result = Some(r);
            }
            // Nor does one without observations erase the facts an earlier one listed.
            let seen = observations(e);
            if !seen.is_empty() {
                v.observations = seen;
            }
        }
        // The harness cleared the run with it; the view is cleared even before the goal.status
        // page is read.
        EventType::RunAborted => {
            if let Some(status) = str_field(e, "status") {
                set_status(v, GoalStatus::Cleared, None);
                v.aborted = Some(AbortedView {
                    status: sanitize_line(&status),
                    error: str_field(e, "error").map(|x| sanitize_line(&x)),
                    cause: str_field(e, "cause").map(|x| sanitize_line(&x)),
                    stopped_at: str_field(e, "stoppedAt").map(|x| sanitize_line(&x)),
                });
            }
        }
        // Every other type belongs to a line this client no longer folds: accepted, shown nowhere.
        _ => {}
    }
}
