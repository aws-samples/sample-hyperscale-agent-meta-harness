//! Agent events: envelopes with `authority=agent`, batched to `/internal/events` every
//! 2 s with a heartbeat every 60 s. A failed post is logged and never fails the turn.

use crate::BoxFuture;
use crate::acp::{Activity, HeldFor};
use crate::creds::CredStore;
use crate::direct::goal::rounds::{OPEN_READS, RoundsReader, read_to_end};
use crate::http::{SignedHttp, SignedRequest, gateway_said};
use crate::logging::LogSink;
use crate::time::{format_rfc3339, new_ulid, now_millis, now_unix, seed_ulid, ulid_millis};
use harness_protocol::api::internal::{
    EventsBatchRequest, EventsBatchResponse, HeartbeatRequest, HeartbeatResponse, PendingControl,
    ReportCompleteRequest, TurnCompleteRequest,
};
use harness_protocol::common::{CallSize, LONG_CONTEXT_TOKENS, ModelUsage, Usage};
use harness_protocol::direct::{InstructAction, InstructOrigin};
use harness_protocol::direct_input::{
    AnswerTaken, AnswerTakenPayload, PROGRESS_INPUT_CLOSED, PROGRESS_INPUT_IGNORED,
    PROGRESS_INPUT_RECEIVED, PROGRESS_NEEDS_INPUT,
};
use harness_protocol::envelope::{
    Authority, Envelope, EventType, MAX_INLINE_PAYLOAD_BYTES, Payload, SCHEMA_VERSION,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

/// Events kept while the internal API is unreachable; older ones are dropped first.
const MAX_BUFFERED: usize = 2000;

use harness_protocol::store::append::EVENT_BEHIND_SHARD;

/// Issue 309: the error text of [`EventSink::post_events`] when worker-api refused the batch with 409 `event-behind-shard`: an event id
/// of the batch is below one already stored in the agent's shard, and nothing of the batch was stored. [`HttpEventSink`] reads the code.
pub const BEHIND_SHARD_POST_ERROR: &str = "/internal/events returned 409 event-behind-shard";

/// Issue 309: how often one post is re-minted and sent again after a refusal before the flush treats it as a failed post.
pub const BEHIND_SHARD_REMINTS_MAX: u32 = 3;

pub trait EventSink: Send + Sync {
    fn post_events<'a>(
        &'a self,
        batch: EventsBatchRequest,
    ) -> BoxFuture<'a, Result<EventsBatchResponse, String>>;
    fn heartbeat<'a>(&'a self, req: HeartbeatRequest) -> BoxFuture<'a, Result<(), String>>;
    /// Issue 308: [`heartbeat`](Self::heartbeat) that also returns the answer's `shardTail`, the newest stored event id of the caller's
    /// shard. A sink that does not read the answer returns none, which leaves the event id generator as it is.
    fn heartbeat_tail<'a>(
        &'a self,
        req: HeartbeatRequest,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move { self.heartbeat(req).await.map(|()| None) })
    }
}

/// The private internal API, signed with the session credentials.
#[derive(Debug)]
pub struct HttpEventSink {
    http: SignedHttp,
    creds: Arc<CredStore>,
    base_url: String,
    region: String,
    /// The run's completion key: sent as a header on `/internal/events` and `/internal/turn-complete`, the two routes
    /// worker-api guards with it. The engine holds the same session credentials and never this key. Never printed.
    completion_key: Option<String>,
}

impl HttpEventSink {
    pub fn new(creds: Arc<CredStore>, base_url: String, region: String) -> Self {
        Self {
            http: SignedHttp::new(),
            creds,
            base_url,
            region,
            completion_key: None,
        }
    }

    /// The sink with the run's completion key.
    #[must_use]
    pub fn with_completion_key(mut self, key: String) -> Self {
        self.completion_key = Some(key);
        self
    }

    /// `keyed`: the request carries the run's completion key. The routes worker-api guards with it always do; a heartbeat does only
    /// when it is the notice of an end.
    async fn post(&self, path: &str, body: Vec<u8>, keyed: bool) -> Result<Vec<u8>, String> {
        let creds = self.creds.current().await.map_err(|e| e.to_string())?;
        let url = format!("{}{path}", self.base_url.trim_end_matches('/'));
        let guarded = keyed || matches!(path, "/internal/events" | "/internal/turn-complete");
        let key_header = self
            .completion_key
            .as_deref()
            .filter(|_| guarded)
            .map(|k| [(harness_protocol::store::COMPLETION_KEY_HEADER, k)]);
        let resp = self
            .http
            .send_with_headers(
                SignedRequest {
                    method: "POST",
                    url: &url,
                    service: "execute-api",
                    region: &self.region,
                    creds: &creds,
                    content_type: Some("application/json"),
                    body,
                },
                key_header.as_ref().map_or(&[][..], |h| &h[..]),
            )
            .await
            .map_err(|e| e.to_string())?;
        if resp.status == 409
            && path == "/internal/events"
            && serde_json::from_slice::<harness_protocol::api::ApiError>(&resp.body)
                .is_ok_and(|e| e.code == EVENT_BEHIND_SHARD)
        {
            return Err(BEHIND_SHARD_POST_ERROR.to_string());
        }
        if resp.status != 200 {
            return Err(gateway_said(path, resp.status));
        }
        Ok(resp.body)
    }
}

impl HttpEventSink {
    /// `POST /internal/turn-complete`: the turn's facts, no verdict.
    pub async fn turn_complete(&self, req: &TurnCompleteRequest) -> Result<(), String> {
        let body = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        self.post("/internal/turn-complete", body, true)
            .await
            .map(|_| ())
    }

    /// `POST /internal/report-complete` (issue 1527): the report that followed the turn-complete has ended.
    pub async fn report_complete(&self, req: &ReportCompleteRequest) -> Result<(), String> {
        let body = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        self.post("/internal/report-complete", body, true)
            .await
            .map(|_| ())
    }
}

impl EventSink for HttpEventSink {
    fn post_events<'a>(
        &'a self,
        batch: EventsBatchRequest,
    ) -> BoxFuture<'a, Result<EventsBatchResponse, String>> {
        Box::pin(async move {
            let body = serde_json::to_vec(&batch).map_err(|e| e.to_string())?;
            let bytes = self.post("/internal/events", body, true).await?;
            serde_json::from_slice(&bytes)
                .map_err(|_| "events response is not an EventsBatchResponse".to_string())
        })
    }

    fn heartbeat<'a>(&'a self, req: HeartbeatRequest) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let body = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
            // The notice of an end carries the run's completion key; a plain heartbeat is the request it always was.
            let keyed = req.ending == Some(true);
            self.post("/internal/heartbeat", body, keyed)
                .await
                .map(|_| ())
        })
    }

    fn heartbeat_tail<'a>(
        &'a self,
        req: HeartbeatRequest,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            let body = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
            let bytes = self.post("/internal/heartbeat", body, false).await?;
            // An answer that is no `HeartbeatResponse` (or holds no member) carries no tail: the heartbeat itself was taken.
            Ok(serde_json::from_slice::<HeartbeatResponse>(&bytes)
                .ok()
                .and_then(|r| r.shard_tail))
        })
    }
}

/// Builds and buffers this agent's envelopes.
#[derive(Debug)]
pub struct EventRecorder {
    run_id: String,
    agent_id: String,
    /// The buffer and the numbers that must follow its order: an event gets its `seq` and, when this recorder names it, its id inside
    /// the critical section that appends it, so the order of the buffer, of `seq` and of the ids is one order.
    buf: Mutex<Buffer>,
    /// Makes the id of an event this recorder names itself ([`new_ulid`] unless a test gives another).
    mint: fn() -> String,
    /// Issue 308: raises the generator of `mint` to an id ([`seed_ulid`] unless a test gives another); `true` when it moved.
    seed: fn(&str) -> bool,
    /// Issue 308: the milliseconds of the clock of `mint`, read only for the seed's log line ([`seed_from_shard_tail`]): `now_millis` for a
    /// recorder of [`new_ulid`], 0 for one of a test generator (whose frozen clock the recorder cannot read: every tail is ahead of it).
    clock: fn() -> u64,
    /// Woken by [`EventRecorder::record_urgent`]: the flusher posts without waiting for its tick.
    nudge: Notify,
    /// When this recorder was made; the time of its newest event is counted from it.
    born: tokio::time::Instant,
    /// The milliseconds from `born` to the newest event this recorder took (0 until the first).
    last_event_ms: AtomicU64,
    /// The session waits for the user's answer: a blocking `needs-input` was recorded, and neither its `input-received` or
    /// `input-closed` nor the end of the turn has followed. No beat is written meanwhile ([`EventRecorder::waits_for_answer`]).
    question_open: AtomicBool,
    /// Issue 1519: the blocking questions this session asked, by the id each was first made with.
    asked: Mutex<std::collections::HashSet<String>>,
    /// The milliseconds between two beats of a quiet session ([`EventRecorder::beat_when_quiet`]); 0 while the recorder writes none.
    beat_ms: AtomicU64,
    /// Issue 309: the new id of each event re-minted after a refusal `event-behind-shard`, with the id it was first made with.
    reminted: Mutex<std::collections::HashMap<String, String>>,
    /// Issue 1335: what the session counts of the open turn's usage so far, for the plain heartbeats ([`EventRecorder::live_usage`]).
    live: Mutex<LiveFigure>,
}

/// Issue 1335: the source of the modules' usage outside the answered prompts so far (`Hooks::usage_outside_prompts_so_far`).
pub type LiveOutside = Arc<dyn Fn() -> Option<Usage> + Send + Sync>;

/// Issue 1335: the parts of the open turn's usage so far. The driver writes its tally of the answered prompts, the collector the engine's
/// latest streamed figure, and the direct module the source of what the modules saw outside the answered prompts, once, when the stage
/// sends the figure (`AGENTD_LIVE_USAGE`). Without that source the recorder answers no figure.
///
/// The engine's session figure (`update._meta.harness.sessionUsage`, what the ACP session spent since it was opened in the engine process)
/// belongs to one engine session: `session_gen` is its number (1 for the first, as `DirectCollector` counts them), `session` the newest
/// figure of that session the recorder accepted, and `session_base` the recorder's figure at the moment that session began (none for the
/// first session).
struct LiveFigure {
    tally: Option<Usage>,
    streamed: Option<Usage>,
    outside: Option<LiveOutside>,
    session_gen: u32,
    session: Option<Usage>,
    session_base: Option<Usage>,
    /// Issues 894, 21 and 1290: the model the engine is on, and the tokens of its requests by model and size.
    model: String,
    by_model: BTreeMap<(String, CallSize), Usage>,
    /// The engine's log of its runs, and the model of a switch that waits for the next round.
    rounds: Option<RoundsReader>,
    next_model: Option<String>,
    /// The rounds begun when a switch was asked for that is not confirmed yet.
    rounds_at_switch: Option<u64>,
    /// The rounds and the runs begun when the newest prompt went out.
    rounds_at_prompt: u64,
    runs_at_prompt: u64,
}

impl LiveFigure {
    /// Adds the tokens of one request, or of a total whose requests are not known (`one` false). At or below the threshold no request of a
    /// total can be above it, so it is `short`.
    fn count(&mut self, tokens: Usage, one: bool) {
        if tokens == Usage::default() {
            return;
        }
        if self.next_model.is_some() {
            self.look();
        }
        let size = match (tokens.prompt_tokens() > LONG_CONTEXT_TOKENS, one) {
            (false, _) => CallSize::Short,
            (true, true) => CallSize::Long,
            (true, false) => CallSize::Unsplit,
        };
        let sum = self.by_model.entry((self.model.clone(), size)).or_default();
        *sum = sum.plus(tokens);
    }

    /// Reads the log of the engine's runs to its end and says whether a round is open. The switch that waits counts from the first round begun
    /// since the look before; a log that is not to be trusted holds nothing back.
    fn look(&mut self) -> bool {
        let Some(log) = &mut self.rounds else {
            return false;
        };
        let begun = log.rounds_begun();
        let mut damaged = false;
        read_to_end(log, OPEN_READS, |read| damaged |= read.damaged);
        if (damaged || log.rounds_begun() > begun)
            && let Some(model) = self.next_model.take()
        {
            self.model = model;
        }
        log.round_open()
    }
}

impl Default for LiveFigure {
    fn default() -> Self {
        Self {
            tally: None,
            streamed: None,
            outside: None,
            // The first engine session is session 1 from the recorder's start: its figures count with no `note_session_start`.
            session_gen: 1,
            session: None,
            session_base: None,
            model: String::new(),
            by_model: BTreeMap::new(),
            rounds: None,
            next_model: None,
            rounds_at_switch: None,
            rounds_at_prompt: 0,
            runs_at_prompt: 0,
        }
    }
}

impl std::fmt::Debug for LiveFigure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveFigure")
            .field("tally", &self.tally)
            .field("streamed", &self.streamed)
            .field("outside", &self.outside.is_some())
            .field("session_gen", &self.session_gen)
            .field("session", &self.session)
            .field("session_base", &self.session_base)
            .field("model", &self.model)
            .field("by_model", &self.by_model)
            .field("next_model", &self.next_model)
            .finish()
    }
}

/// Issue 1335: `a` is no lower than `b` in any of the four counts.
fn no_lower(a: Usage, b: Usage) -> bool {
    a.input_tokens >= b.input_tokens
        && a.output_tokens >= b.output_tokens
        && a.cache_read_input_tokens >= b.cache_read_input_tokens
        && a.cache_write_input_tokens >= b.cache_write_input_tokens
}

impl EventRecorder {
    pub fn new(run_id: &str, agent_id: &str) -> Arc<Self> {
        Self::with_generator_clock(run_id, agent_id, new_ulid, seed_ulid, now_millis)
    }

    /// A recorder whose own event ids come from `mint` (tests give a frozen clock and a descending random source). Its seed does nothing.
    pub fn with_mint(run_id: &str, agent_id: &str, mint: fn() -> String) -> Arc<Self> {
        Self::with_generator(run_id, agent_id, mint, |_| false)
    }

    /// A recorder whose own event ids come from `mint` and whose [`seed`](Self::seed) raises that generator with `seed`. The
    /// seed's log line takes the clock of `mint` to be behind every tail; [`with_generator_clock`](Self::with_generator_clock) gives one.
    pub fn with_generator(
        run_id: &str,
        agent_id: &str,
        mint: fn() -> String,
        seed: fn(&str) -> bool,
    ) -> Arc<Self> {
        Self::with_generator_clock(run_id, agent_id, mint, seed, || 0)
    }

    /// [`with_generator`](Self::with_generator) with the clock of `mint`, in milliseconds since the epoch, for the seed's log line.
    pub fn with_generator_clock(
        run_id: &str,
        agent_id: &str,
        mint: fn() -> String,
        seed: fn(&str) -> bool,
        clock: fn() -> u64,
    ) -> Arc<Self> {
        Arc::new(Self {
            run_id: run_id.into(),
            agent_id: agent_id.into(),
            buf: Mutex::new(Buffer::default()),
            mint,
            seed,
            clock,
            nudge: Notify::new(),
            born: tokio::time::Instant::now(),
            last_event_ms: AtomicU64::new(0),
            question_open: AtomicBool::new(false),
            asked: Mutex::default(),
            beat_ms: AtomicU64::new(0),
            live: Mutex::new(LiveFigure::default()),
            reminted: Mutex::new(std::collections::HashMap::new()),
        })
    }

    /// Issue 1335: from now on the plain heartbeats of this recorder's flusher carry the open turn's usage so far, with `outside` as the
    /// modules' part. Called once by the direct module when the stage sends the figure; a recorder never told answers none.
    pub fn send_live_usage(&self, outside: LiveOutside) {
        self.live.lock().unwrap_or_else(|p| p.into_inner()).outside = Some(outside);
    }

    /// Issue 1335: the turn has ended: the source is let go, and the recorder answers no figure from now on, as one never told.
    pub fn stop_live_usage(&self) {
        let gone = self
            .live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .outside
            .take();
        drop(gone);
    }

    /// Issue 1335: the driver's tally of the answered prompts changed (`UsageTally::total`).
    pub fn note_tally(&self, tally: Option<Usage>) {
        self.live.lock().unwrap_or_else(|p| p.into_inner()).tally = tally;
    }

    /// Issue 1541: a turn failed that used `usage`: the tally holds it before the next answer comes.
    pub fn note_failed_turn(&self, usage: Usage) {
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        let so_far = live.tally.or(live.streamed).unwrap_or_default();
        live.tally = Some(so_far.plus(usage));
    }

    /// Issue 1335: the engine streamed a usage figure (the collector's latest).
    pub fn note_streamed(&self, usage: Usage) {
        self.live.lock().unwrap_or_else(|p| p.into_inner()).streamed = Some(usage);
    }

    /// Issue 1335: the engine streamed its session figure (`update._meta.harness.sessionUsage`) while the collector was in engine session
    /// `session`. A figure of another session than the recorder's current one is ignored (a late update of a replaced session), and so is
    /// one lower in any of the four counts than the figure held for the session; an equal one is kept.
    pub fn note_session_usage(&self, session: u32, usage: Usage) {
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        if session != live.session_gen || live.session.is_some_and(|held| !no_lower(usage, held)) {
            return;
        }
        // The engine sends a figure after each model call: what it adds to the one before is that call.
        let call = usage.less(live.session.unwrap_or_default());
        live.count(call, true);
        live.session = Some(usage);
    }

    /// The engine is on `model` from now on: the start of the run, a new or a loaded session. A round of the session before is not waited for.
    pub fn note_model(&self, model: &str) {
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        live.look();
        if let Some(log) = &mut live.rounds {
            log.leave_round();
        }
        live.next_model = None;
        live.model = model.to_string();
    }

    /// The engine writes a log of its runs to `log` ([`crate::direct::goal::rounds`]).
    pub fn note_rounds(&self, log: PathBuf) {
        self.live.lock().unwrap_or_else(|p| p.into_inner()).rounds = Some(RoundsReader::new(log));
    }

    /// The engine is asked to switch its model.
    pub fn note_switch_asked(&self) {
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        live.look();
        live.rounds_at_switch = live.rounds.as_ref().map(RoundsReader::rounds_begun);
    }

    /// The engine confirmed a switch to `model`. It builds the model of a run at the run's start, so a round that is open stays on the model
    /// it has and the switch counts from the next round; with no round open it counts at once. A round begun since the switch was asked for
    /// counts as that next round (issue 1541): the log does not say on which side of the engine's own change it began.
    pub fn note_switch(&self, model: &str) {
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        let open = live.look();
        let asked = live.rounds_at_switch.take();
        let log = live.rounds.as_ref();
        let begun = log.is_some_and(|l| asked.is_some_and(|n| l.rounds_begun() > n));
        if (open || live.next_model.is_some()) && !begun {
            live.next_model = Some(model.to_string());
        } else {
            live.next_model = None;
            live.model = model.to_string();
        }
    }

    /// A prompt was answered with `usage`. A session that sent figures has counted its calls already; without them the answer is one total.
    pub fn note_answered(&self, usage: Usage) {
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        if live.session.is_none() {
            live.count(usage, false);
        }
        drop(live);
        // A prompt the engine took behind an open round is answered with no tokens.
        if usage != Usage::default() {
            self.note_run_over();
        }
    }

    /// A prompt is about to be sent: the next round that begins is its run.
    pub fn note_prompt(&self) {
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        live.look();
        let log = live.rounds.as_ref();
        (live.rounds_at_prompt, live.runs_at_prompt) =
            log.map_or((0, 0), |l| (l.rounds_begun(), l.runs_begun()));
    }

    /// The engine answered a prompt, so the run of that prompt is over, whatever the log of the runs lacks. A later round can have begun before
    /// the answer was read: that one stays open. So does the round a prompt waits behind while no run began since: its answer can hold tokens of
    /// that round, the difference of two session totals.
    pub fn note_run_over(&self) {
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        live.look();
        let log = live.rounds.as_ref();
        if log.is_some_and(|l| l.runs_begun() == live.runs_at_prompt) {
            return;
        }
        if let Some(model) = live.next_model.take() {
            live.model = model;
        }
        let its_run = live.rounds_at_prompt + 1;
        if let Some(log) = live.rounds.as_mut().filter(|l| l.rounds_begun() <= its_run) {
            log.leave_round();
        }
    }

    /// The plain heartbeat of this moment: the open turn's usage so far, whole and by model.
    fn plain_beat(&self, turn: u32) -> HeartbeatRequest {
        let usage = self.live_usage();
        HeartbeatRequest {
            run_id: self.run_id.clone(),
            agent_id: self.agent_id.clone(),
            turn,
            ending: None,
            usage,
            usage_by_model: usage.map(|_| self.usage_by_model()).unwrap_or_default(),
        }
    }

    /// The tokens so far by model and size of request (`usageByModel`).
    pub fn usage_by_model(&self) -> Vec<ModelUsage> {
        let live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        let sums = live.by_model.iter();
        sums.map(|((model_id, size), usage)| ModelUsage {
            model_id: model_id.clone(),
            size: *size,
            usage: *usage,
        })
        .collect()
    }

    /// Issue 1335: engine session `session` begins (called once per new session, before its number is the collector's). The figure of this
    /// moment becomes the base the new session's figures are added to, and no figure of the session before counts from now on.
    pub fn note_session_start(&self, session: u32) {
        let (before, held) = {
            let live = self.live.lock().unwrap_or_else(|p| p.into_inner());
            // A start whose number is the recorder's and whose session figure is held would count that figure twice: it keeps the base it
            // has. With no figure held (a start that failed before its session began and is tried again), the base is taken again at
            // this moment.
            if session == live.session_gen && live.session.is_some() {
                return;
            }
            (live.session_gen, live.session.is_some())
        };
        // The figure of the moment, as the heartbeats would send it; no lock is held while the modules answer.
        let now = self.figure_now();
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        if live.session_gen != before {
            return;
        }
        // A seal with no session figure held (a start tried again under the same number, or a start after a loaded session that sent no
        // figure) takes today's figure alone, which can lie below the base sealed before (what the earlier session spent beyond the tally):
        // the base is the larger whole figure of the two, the base before when neither is the larger in every count, so the figure never
        // drops below what the earlier session spent.
        live.session_base = match (live.session_base, now) {
            (Some(old), Some(today)) if !held && !no_lower(today, old) => Some(old),
            (Some(old), None) if !held => Some(old),
            _ => now,
        };
        live.session = None;
        live.session_gen = session;
    }

    /// Issue 1335: the restarted engine loaded the saved session, which goes on as engine session `session` (the collector's number,
    /// which the load keeps). The base sealed by the start before the load stays, and the loaded session's figures, counted from 0 in the
    /// new engine process, are added to it from now on.
    pub fn note_session_loaded(&self, session: u32) {
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        live.session = None;
        live.session_gen = session;
    }

    /// Issue 1335: the open turn's usage so far, as the turn's end will count it from what is known now: the tally of the answered prompts,
    /// else the latest streamed figure, plus what the modules saw outside the answered prompts. `None` while nothing is known and on a
    /// recorder that sends no figure. In memory: no file is read and no request is made, and no lock is held while the modules answer.
    ///
    /// When the engine streamed a session figure, the answer is the base of its session plus that figure when each of its four counts is at
    /// least the figure above (or when that one is `None`), else the figure above: one whole figure or the other, never a mix of the two.
    /// An engine that streams no session figure gets the figure above, as before.
    pub fn live_usage(&self) -> Option<Usage> {
        self.figure_now()
    }

    fn figure_now(&self) -> Option<Usage> {
        let (prompts, outside, session) = {
            let live = self.live.lock().unwrap_or_else(|p| p.into_inner());
            let session = live.session.map(|s| match live.session_base {
                Some(base) => base.plus(s),
                None => s,
            });
            (live.tally.or(live.streamed), live.outside.clone()?, session)
        };
        let today = match (prompts, outside()) {
            (Some(a), Some(b)) => Some(a.plus(b)),
            (a, b) => a.or(b),
        };
        match (session, today) {
            (Some(candidate), Some(l)) if no_lower(candidate, l) => Some(candidate),
            (Some(candidate), None) => Some(candidate),
            (_, l) => l,
        }
    }

    /// A flusher started after this call records a beat when this recorder's newest event is `every` old: a `turn.progress` with
    /// the member `alive` and no `kind`, which a client that does not know the member shows nothing for. Two events of a live session
    /// are then never further apart than `every` (and the flusher's tick), so a reader of the events can tell a session that stopped
    /// answering from one that runs a long command. `turn.started` names the interval in whole seconds (`beatS`, rounded up).
    pub fn beat_when_quiet(&self, every: Duration) {
        let ms = u64::try_from(every.as_millis()).unwrap_or(u64::MAX).max(1);
        self.beat_ms.store(ms, Ordering::SeqCst);
    }

    /// The seconds between two beats of a quiet session, as `turn.started` names them; `None` for a recorder that writes none.
    pub fn beat_s(&self) -> Option<u64> {
        self.beat_every().map(|every| {
            u64::try_from(every.as_millis().div_ceil(1000))
                .unwrap_or(u64::MAX)
                .max(1)
        })
    }

    /// The time between two beats of a quiet session; `None` for a recorder that writes none.
    pub fn beat_every(&self) -> Option<Duration> {
        Some(self.beat_ms.load(Ordering::SeqCst))
            .filter(|ms| *ms > 0)
            .map(Duration::from_millis)
    }

    /// Issue 308: raises the generator of this recorder's ids to `id`, inside the lock of the append, so every id it makes after the call
    /// sorts after `id`. `true` when the generator moved; an id at or below its newest one and a text that is no ULID change nothing.
    pub fn seed(&self, id: &str) -> bool {
        let _buf = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        (self.seed)(id)
    }

    /// The milliseconds since this recorder was made.
    fn age_ms(&self) -> u64 {
        u64::try_from(self.born.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// When the next beat is due: one beat interval after the newest event this recorder took (after its making, until the
    /// first). `None` for a recorder that writes no beat.
    fn beat_due(&self) -> Option<tokio::time::Instant> {
        let every = self.beat_every()?;
        let last = Duration::from_millis(self.last_event_ms.load(Ordering::SeqCst));
        Some(self.born + last + every)
    }

    /// The session waits for the user's answer to a blocking question. It writes no beat then: the run list finds an open
    /// question in the newest events of the agent (`control-api`, the tail read of `needsInput`), the wait may last 30 days, and a beat
    /// a minute would push the question out of that tail after a few hours. The client calls no waiting session silent.
    fn waits_for_answer(&self) -> bool {
        self.question_open.load(Ordering::SeqCst)
    }

    /// Starts the time to the next beat again without an event (a beat that was due while a question is open).
    fn rest(&self) {
        self.last_event_ms.store(self.age_ms(), Ordering::SeqCst);
    }

    /// Records an event under an id made inside the append: the ids of one recorder grow in the order of the appends, so the order
    /// of the event log (sorted by id) is the order the events happened in.
    pub fn record(&self, event_type: EventType, value: Value) {
        self.push(event_type, None, |_| value);
    }

    /// [`record`](Self::record) for an event whose payload names its own id (a question: its event id IS the request id). The id is
    /// made inside the append and handed to `build`, which makes the payload, so no event can take a place between the id and the
    /// event. Flushed at once, like [`record_urgent`](Self::record_urgent). Returns the id.
    pub fn record_urgent_minted(
        &self,
        event_type: EventType,
        build: impl FnOnce(&str) -> Value,
    ) -> String {
        let id = self.push(event_type, None, build);
        self.nudge.notify_one();
        id
    }

    /// Appends one event and returns its id: `id` when the caller made it, else one made here, inside the lock.
    fn push(
        &self,
        event_type: EventType,
        id: Option<&str>,
        build: impl FnOnce(&str) -> Value,
    ) -> String {
        let mut buf = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        let event_id = id.map_or_else(|| (self.mint)(), str::to_string);
        if id.is_none() {
            debug_assert!(
                buf.minted_tail.is_empty() || event_id > buf.minted_tail,
                "event id {event_id} does not sort after the newest id this recorder made ({})",
                buf.minted_tail
            );
            buf.minted_tail.clone_from(&event_id);
        }
        let mut value = build(&event_id);
        // Issue 309: the driver names a question by the id it made it with, and the stored question names the id it was re-minted to. The
        // events that say the question was answered, ignored or closed name the stored id too, or the run's fold keeps it open.
        if matches!(event_type, EventType::TurnProgress)
            && matches!(
                value.get("kind").and_then(Value::as_str),
                Some(PROGRESS_INPUT_RECEIVED | PROGRESS_INPUT_CLOSED | PROGRESS_INPUT_IGNORED)
            )
            && let Some(asked) = value.get("requestId").and_then(Value::as_str)
            && let Some(stored) = self.stored_id_of(asked)
        {
            value["requestId"] = Value::String(stored);
        }
        // A blocking question opens the wait for the user's answer; its acknowledgement, its closing and the end of the turn
        // end it (`waits_for_answer`).
        match (event_type, value.get("kind").and_then(Value::as_str)) {
            (EventType::TurnProgress, Some(PROGRESS_NEEDS_INPUT))
                if value.get("blocking").and_then(Value::as_bool) == Some(true) =>
            {
                self.question_open.store(true, Ordering::SeqCst);
                if let Some(id) = value.get("requestId").and_then(Value::as_str) {
                    self.asked
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .insert(id.to_string());
                }
            }
            (EventType::TurnProgress, Some(PROGRESS_INPUT_RECEIVED | PROGRESS_INPUT_CLOSED))
            | (EventType::TurnEnded, _) => self.question_open.store(false, Ordering::SeqCst),
            _ => {}
        }
        let bytes = serde_json::to_vec(&value).map_or(0, |v| v.len());
        let value = if bytes > MAX_INLINE_PAYLOAD_BYTES {
            json!({ "truncated": true, "bytes": bytes })
        } else {
            value
        };
        buf.seq += 1;
        let e = Envelope {
            schema_version: SCHEMA_VERSION,
            event_id: event_id.clone(),
            run_id: self.run_id.clone(),
            task_id: None,
            agent_id: Some(self.agent_id.clone()),
            seq: buf.seq,
            ts: format_rfc3339(now_unix()),
            event_type,
            authority: Authority::Agent,
            payload: Payload::Inline { value },
        };
        buf.events.push(e);
        self.last_event_ms.store(self.age_ms(), Ordering::SeqCst);
        let excess = buf.events.len().saturating_sub(MAX_BUFFERED);
        buf.events.drain(..excess);
        event_id
    }

    /// [`record`](Self::record), then asks the flusher to post what is buffered at once instead of at its
    /// next tick. For the one event a lost microVM must not take with it: `turn.started` carries the turn's
    /// rules digest, and a turn that never completes posts nothing after it.
    pub fn record_urgent(&self, event_type: EventType, value: Value) {
        self.record(event_type, value);
        self.nudge.notify_one();
    }

    /// [`record_urgent`](Self::record_urgent) with the event id given instead of made: the id of a `needs-input` event IS the id
    /// of the question the user answers, so agentd has to know it before the event exists. `event_id` is a ULID the
    /// caller made (`crate::time::new_ulid`).
    pub fn record_urgent_with_id(&self, event_type: EventType, event_id: &str, value: Value) {
        self.push(event_type, Some(event_id), |_| value);
        self.nudge.notify_one();
    }

    pub fn drain(&self) -> Vec<Envelope> {
        std::mem::take(&mut self.buf.lock().unwrap_or_else(|p| p.into_inner()).events)
    }

    /// Issue 309: gives each of `events` a new id from this recorder's generator, in their order, inside the lock of the append: after a
    /// seed from the shard's tail every new id sorts above every stored one. Payloads stay as they were (a question's `requestId` too).
    ///
    /// A payload whose `requestId` is the event's own old id (a question: its event id IS its request id) names the new id, so the stored
    /// question can be answered; the recorder keeps each new id with the old one ([`reminted_from`](Self::reminted_from)), so an answer
    /// to the new id reaches the window that opened with the old one ([`TurnControls::follow_reminted`]).
    fn remint(&self, events: &mut [Envelope]) {
        let mut buf = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        let mut moved = self.reminted.lock().unwrap_or_else(|p| p.into_inner());
        for e in events {
            let id = (self.mint)();
            debug_assert!(buf.minted_tail.is_empty() || id > buf.minted_tail);
            buf.minted_tail.clone_from(&id);
            if let Payload::Inline { value } = &mut e.payload
                && value.get("requestId").and_then(Value::as_str) == Some(e.event_id.as_str())
            {
                value["requestId"] = Value::String(id.clone());
            }
            // The id a caller first knew: a second re-mint of the same event still maps to the id it was made with.
            let first = moved
                .remove(&e.event_id)
                .unwrap_or_else(|| e.event_id.clone());
            moved.insert(id.clone(), first);
            e.event_id = id;
        }
    }

    /// The id an event was first made with, when `id` is the new id of a re-minted event.
    pub fn reminted_from(&self, id: &str) -> Option<String> {
        self.reminted
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
    }

    /// Issue 1519: whether this session asked the question first made with the id `first`.
    fn asked(&self, first: &str) -> bool {
        self.asked
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(first)
    }

    /// Issue 309: the id the event first made with `first` is stored under now, when it was re-minted (by agentd or by worker-api).
    fn stored_id_of(&self, first: &str) -> Option<String> {
        self.reminted
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|(_, f)| f.as_str() == first)
            .map(|(stored, _)| stored.clone())
    }

    /// Issue 309: notes that worker-api stored the event this recorder gave the id `given` under the id `stored` (it re-minted the event on
    /// its success path and named it in its answer), the same way [`remint`](Self::remint) notes a re-mint of its own: an answer to `stored`
    /// then reaches the window that opened with the id the event was first made with ([`TurnControls::follow_reminted`]).
    ///
    /// The map keeps one entry per first id, the id the event is stored under: when `given` is itself a re-mint of this recorder (the
    /// chain case: agentd re-minted the event after a refusal, then worker-api re-minted it again), its entry moves to `stored`, as
    /// [`remint`](Self::remint) moves one, so [`stored_id_of`](Self::stored_id_of) finds the one stored id.
    pub fn note_reminted(&self, given: &str, stored: &str) {
        if given == stored {
            return;
        }
        let mut moved = self.reminted.lock().unwrap_or_else(|p| p.into_inner());
        if moved.contains_key(stored) {
            // Noted before (a later answer that names the pair again): the entry is in place.
            return;
        }
        let first = moved.remove(given).unwrap_or_else(|| given.to_string());
        moved.insert(stored.to_string(), first);
    }

    fn requeue(&self, mut events: Vec<Envelope>) {
        let mut buf = self.buf.lock().unwrap_or_else(|p| p.into_inner());
        events.append(&mut buf.events);
        let excess = events.len().saturating_sub(MAX_BUFFERED);
        events.drain(..excess);
        buf.events = events;
    }
}

/// The events not yet posted and the counters that follow their order.
#[derive(Debug, Default)]
struct Buffer {
    events: Vec<Envelope>,
    /// The `seq` of the newest event.
    seq: u64,
    /// The id of the newest event whose id this recorder made (an id a caller gave is not tracked).
    minted_tail: String,
}

#[derive(Debug)]
pub struct Flusher {
    stop: oneshot::Sender<()>,
    asked: mpsc::Sender<oneshot::Sender<()>>,
    handle: JoinHandle<Vec<PendingControl>>,
}

impl Flusher {
    /// Issue 1527: posts what is recorded now and goes on. An event the service did not take stays for a later post.
    pub async fn flush(&self) {
        let (done, posted) = oneshot::channel();
        if self.asked.send(done).await.is_ok() {
            let _ = posted.await;
        }
    }

    /// Posts what is left and returns every pending control the internal API sent.
    pub async fn stop(self) -> Vec<PendingControl> {
        let _ = self.stop.send(());
        self.handle.await.unwrap_or_default()
    }
}

/// How many unread instructions a run holds for its driver; a fuller channel drops the surplus (the flusher logs it).
pub const INSTRUCTION_CHANNEL_CAPACITY: usize = 16;

/// One answer from the user (later also the analyzer) to a `needs-input` question, as the driver receives it: the internal API's
/// `Instruct` control. The driver checks it against the open window (id, expiry, action offered, model among
/// the run's routes, text rules, session caps) and acknowledges it with `input-received` or `input-ignored`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instruct {
    /// The question this answers; also the control's id, so a repeated answer is a no-op.
    pub request_id: String,
    pub action: InstructAction,
    pub text: Option<String>,
    /// `try_model` only.
    pub model: Option<String>,
    pub origin: InstructOrigin,
    /// A `Cancel` came in the same batch: the driver does not act on this and acknowledges it `input-ignored` (`window-closed`);
    /// the run ends `stopped_by_user`.
    pub cancelled_in_batch: bool,
}

/// The first read of the user's cancel, as [`TurnControls::deliver`] made it: the read that raised the cancel signal.
/// The service tells the cancel again on every later answer while it is recorded; those reads change nothing and are
/// not noted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CancelRead {
    /// What the driver held the run for when the cancel signal was raised.
    pub held: HeldFor,
    /// The worker's clock at the read: milliseconds since the epoch.
    pub at_ms: u64,
}

impl CancelRead {
    /// The worker's log line of this read. It holds one of the three fixed words of [`HeldFor::word`] and the time: no text of
    /// the run, no path and no value of the session.
    pub fn line(&self) -> String {
        format!(
            "direct turn cancel read: the run was held for {}, at {} ms",
            self.held.word(),
            self.at_ms
        )
    }
}

/// What [`TurnControls::deliver`] did with one batch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeliverReport {
    /// The batch held a `Cancel`, so the cancel flag is up.
    pub cancel: bool,
    /// Instructions handed to the driver's channel.
    pub instructions: usize,
    /// Instructions dropped: the channel was full or its receiver was gone.
    pub dropped: usize,
    /// Answers to a question this session did not ask (issue 1519): told as not used, and not handed to the driver.
    pub not_asked: usize,
}

/// Controls delivered while a run goes on. A `Cancel` raises the cancel signal that stops the running prompt (`ham stop`); an
/// `Instruct` goes to the instruction channel the driver takes with [`take_instructions`](Self::take_instructions).
#[derive(Debug)]
pub struct TurnControls {
    cancel: watch::Sender<bool>,
    instructions: mpsc::Sender<Instruct>,
    /// The receiving end until the driver takes it.
    instructions_rx: Mutex<Option<mpsc::Receiver<Instruct>>>,
    /// The modules of the run (`crate::direct::hooks`): every batch of controls is also shown to them. Set once, before the flusher starts.
    /// Held weakly (issue 1335): the modules hold these controls through their `HookEnv`, so a strong hold would keep a finished turn's
    /// modules, and the tasks they own, alive.
    hooks: std::sync::OnceLock<crate::direct::hooks::WeakHooks>,
    /// Where the driver says what it holds the run for. Set once, when the engine is about to start; until then a
    /// read cancel finds the run held for nothing.
    activity: OnceLock<Arc<Activity>>,
    /// The first read of the user's cancel.
    cancel_read: OnceLock<CancelRead>,
    /// Issue 309: the recorder whose re-minted ids an answer may name ([`follow_reminted`](Self::follow_reminted)).
    reminted: OnceLock<Arc<EventRecorder>>,
}

impl TurnControls {
    /// Controls plus the receiver that cancels the running `session/prompt`.
    pub fn new() -> (Arc<Self>, watch::Receiver<bool>) {
        let (tx, rx) = watch::channel(false);
        (Arc::new(Self::from_sender(tx)), rx)
    }

    pub fn from_sender(cancel: watch::Sender<bool>) -> Self {
        let (instructions, rx) = mpsc::channel(INSTRUCTION_CHANNEL_CAPACITY);
        Self {
            cancel,
            instructions,
            instructions_rx: Mutex::new(Some(rx)),
            hooks: std::sync::OnceLock::new(),
            activity: OnceLock::new(),
            cancel_read: OnceLock::new(),
            reminted: OnceLock::new(),
        }
    }

    /// The run's [`Activity`], where its driver says what it holds the run for. A cancel read from then on is noted
    /// with that. Once: a second call changes nothing.
    pub fn install_activity(&self, activity: &Arc<Activity>) {
        let _ = self.activity.set(activity.clone());
    }

    /// The first read of the user's cancel, when one was read: what the driver held the run for at that read, and
    /// when. The run writes its log line once, at its end.
    pub fn cancel_read(&self) -> Option<CancelRead> {
        self.cancel_read.get().copied()
    }

    /// Issue 309: an answer that names the new id of a question this recorder re-minted is delivered under the id the question was made
    /// with, the id the driver's open window waits on. Once: a second call changes nothing.
    pub fn follow_reminted(&self, rec: &Arc<EventRecorder>) {
        let _ = self.reminted.set(rec.clone());
    }

    /// Shows every later batch of controls to these modules, whatever the kind, while the turn holds them. Once: a second call changes nothing.
    pub fn install_hooks(&self, hooks: &crate::direct::hooks::Hooks) {
        if !hooks.is_empty() {
            let _ = self.hooks.set(hooks.downgrade());
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<bool> {
        self.cancel.subscribe()
    }

    /// The instruction receiver, once: the driver that waits for a person owns it. `None` the second time.
    pub fn take_instructions(&self) -> Option<mpsc::Receiver<Instruct>> {
        self.instructions_rx
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }

    /// Acts on what the internal API sent back. A `Cancel` raises the cancel signal FIRST. An `Instruct` goes to the instruction
    /// channel in order, marked `cancelled_in_batch` when the same batch held a `Cancel`; a full channel or a gone receiver drops
    /// it and the report counts it. Any other control is ignored (a direct run takes no steer and asks for no approval).
    ///
    /// Issue 1375: an answer the driver is handed is taken: the recorder of [`follow_reminted`](Self::follow_reminted) writes one event that
    /// says so (`answerTaken`), before the driver can act on it. A dropped answer was not taken and writes nothing.
    ///
    /// Issue 1519: an answer that waited in the queue when its session ended goes to the next session, which did not ask. It is not taken: the
    /// recorder writes `input-ignored` with `unknown-request` at once, and the driver never sees it.
    pub fn deliver(&self, controls: &[PendingControl]) -> DeliverReport {
        // send_replace: a control can arrive before the turn subscribes, and `send` drops the
        // value when no receiver exists yet.
        let cancel = controls.iter().any(|c| matches!(c, PendingControl::Cancel));
        if cancel {
            // What the driver holds the run for is read as the signal is raised, under the lock the driver's changes of
            // it take: the note names the state in which the signal went up. Only the first read is kept: the service tells
            // the cancel again on every later answer, and such a read finds the signal up and changes nothing.
            let raise = || {
                self.cancel.send_replace(true);
            };
            let held = match self.activity.get() {
                Some(activity) => activity.held_for_while(raise),
                None => {
                    raise();
                    HeldFor::Nothing
                }
            };
            let _ = self.cancel_read.set(CancelRead {
                held,
                at_ms: now_millis(),
            });
        }
        let mut report = DeliverReport {
            cancel,
            ..DeliverReport::default()
        };
        for control in controls {
            let PendingControl::Instruct {
                request_id,
                action,
                text,
                model,
                origin,
            } = control
            else {
                continue;
            };
            let rec = self.reminted.get();
            // The control names the id the question is stored under, which is the id every reader of the events knows.
            let stored_id = request_id;
            let first_id = rec
                .and_then(|rec| rec.reminted_from(stored_id))
                .unwrap_or_else(|| stored_id.clone());
            if let Some(rec) = rec.filter(|rec| !rec.asked(&first_id)) {
                rec.record_urgent(
                    EventType::TurnProgress,
                    crate::direct::waiting::not_asked_event(stored_id),
                );
                report.not_asked += 1;
                continue;
            }
            let instruct = Instruct {
                request_id: first_id,
                action: *action,
                text: text.clone(),
                model: model.clone(),
                origin: *origin,
                cancelled_in_batch: cancel,
            };
            match self.instructions.try_reserve() {
                Ok(place) => {
                    if let Some(rec) = rec {
                        rec.record_urgent(
                            EventType::TurnProgress,
                            answer_taken_event(stored_id, *action),
                        );
                    }
                    place.send(instruct);
                    report.instructions += 1;
                }
                Err(_) => report.dropped += 1,
            }
        }
        if !controls.is_empty()
            && let Some(h) = self
                .hooks
                .get()
                .and_then(crate::direct::hooks::WeakHooks::upgrade)
        {
            h.controls(controls);
        }
        report
    }
}

/// Issue 1375: the event of an answer taken from the queue: the question's request id, which kind of answer it is and the time. Never its text.
fn answer_taken_event(request_id: &str, action: InstructAction) -> Value {
    serde_json::to_value(AnswerTakenPayload {
        turn: harness_protocol::direct::DIRECT_TURN,
        answer_taken: AnswerTaken {
            request_id: request_id.to_string(),
            action: action.as_str().to_string(),
            taken_at: format_rfc3339(now_unix()),
        },
    })
    .unwrap_or(Value::Null)
}

async fn flush(
    rec: &EventRecorder,
    sink: &dyn EventSink,
    log: &dyn LogSink,
    pending: &mut Vec<PendingControl>,
    final_flush: bool,
    controls: &TurnControls,
    turn: u32,
) {
    let events = rec.drain();
    // An idle turn still polls, so controls arrive during long tool calls; the final
    // flush posts only recorded events, so it never takes a control meant for the next turn.
    if events.is_empty() && final_flush {
        return;
    }
    // A backlog goes out in posts of at most MAX_POST_BYTES, in order, so that no number of large events makes one post too big for the
    // internal API (a Lambda function takes 6 MB). With nothing recorded there is still one post, empty: it is how a turn polls for controls.
    let mut rest = events;
    let mut remints = 0u32;
    loop {
        let take = post_len(&rest);
        let tail = rest.split_off(take);
        let mut sent = std::mem::replace(&mut rest, tail);
        let n = sent.len();
        let batch = EventsBatchRequest {
            run_id: rec.run_id.clone(),
            agent_id: rec.agent_id.clone(),
            events: sent.clone(),
            take_controls: final_flush.then_some(false),
        };
        let answer = sink.post_events(batch).await;
        // Issue 309: worker-api stored nothing of a refused batch. The generator is raised above the shard's tail and the batch and the
        // rest of the drain get new ids in their order, so each event is posted once more under an id above every stored one.
        if let Err(e) = &answer
            && e == BEHIND_SHARD_POST_ERROR
            && remints < BEHIND_SHARD_REMINTS_MAX
        {
            remints += 1;
            log.line(&format!(
                "events post refused ({n} events): {EVENT_BEHIND_SHARD}; the ids are made again above the shard's newest stored id"
            ));
            seed_from_shard_tail(rec, sink, turn, SHARD_TAIL_WAIT, log).await;
            sent.append(&mut rest);
            rec.remint(&mut sent);
            rest = sent;
            continue;
        }
        match answer {
            Ok(resp) => {
                // Issue 309: the events worker-api re-minted on its success path (the answer's member `reminted`) are noted before the
                // answer's controls are delivered, so an answer to a stored id that comes in this very answer reaches the window too. Only
                // ids this post gave are taken, and a pair whose stored id is empty or the id given is no re-mint.
                for (given, stored) in &resp.reminted {
                    if !stored.is_empty()
                        && stored != given
                        && sent.iter().any(|e| &e.event_id == given)
                    {
                        rec.note_reminted(given, stored);
                    }
                }
                let report = controls.deliver(&resp.pending);
                if report.dropped > 0 {
                    log.line(&format!(
                        "dropped {} instruction{}: the driver's channel is full or closed",
                        report.dropped,
                        if report.dropped == 1 { "" } else { "s" }
                    ));
                }
                if report.not_asked > 0 {
                    log.line(&format!(
                        "{} answer(s) to a question this session did not ask: not used",
                        report.not_asked
                    ));
                }
                pending.extend(resp.pending);
            }
            Err(e) => {
                log.line(&format!("events post failed ({n} events): {e}"));
                if !final_flush {
                    let mut unsent = sent;
                    unsent.append(&mut rest);
                    rec.requeue(unsent);
                }
                return;
            }
        }
        if rest.is_empty() {
            return;
        }
    }
}

/// The most bytes of events in one post.
const MAX_POST_BYTES: usize = 4 * 1024 * 1024;

/// How many of the first `events` go in one post: as many as fit [`MAX_POST_BYTES`], at least one.
fn post_len(events: &[Envelope]) -> usize {
    let mut bytes = 0;
    for (i, e) in events.iter().enumerate() {
        bytes += serde_json::to_vec(e).map_or(0, |v| v.len());
        if bytes > MAX_POST_BYTES {
            return i.max(1);
        }
    }
    events.len()
}

/// How often the notice of an end is sent at the most.
pub const ENDING_NOTICE_TRIES: u32 = 5;
/// The pause between two tries of the notice of an end.
pub const ENDING_NOTICE_PAUSE: Duration = Duration::from_secs(1);

/// Sends the notice of an end, one heartbeat with `ending: true`, until the service took it: at most [`ENDING_NOTICE_TRIES`]
/// times, [`ENDING_NOTICE_PAUSE`] apart. An answer 409 ends the tries too: the service has fenced this session, so it knows. When every
/// try fails nothing else happens: the service calls the session lost after its own wait, as it did before there was a notice.
async fn send_ending(sink: Arc<dyn EventSink>, log: Arc<dyn LogSink>, req: HeartbeatRequest) {
    for attempt in 1..=ENDING_NOTICE_TRIES {
        match sink.heartbeat(req.clone()).await {
            Ok(()) => return,
            Err(e) if e.ends_with(" returned 409") => return,
            Err(e) => log.line(&format!(
                "ending notice failed (try {attempt} of {ENDING_NOTICE_TRIES}): {e}"
            )),
        }
        if attempt < ENDING_NOTICE_TRIES {
            tokio::time::sleep(ENDING_NOTICE_PAUSE).await;
        }
    }
}

/// Issue 308: how long a new session waits for the answer of its first heartbeat before it names its first event. A slower answer leaves
/// the generator unseeded, as before the member existed, so the session's start never waits on the internal API for longer.
pub const SHARD_TAIL_WAIT: Duration = Duration::from_secs(5);

/// Issue 308: the session's first heartbeat, sent and awaited before the first event of the session is named: its answer's `shardTail` is
/// the newest stored event id of this agent's shard, and the recorder's generator is raised above it ([`EventRecorder::seed`]), so a session
/// whose clock is behind the one before it (a restart after a clock step back) makes no id below a stored one. Returns the tail it was
/// given. An answer without the member (a worker-api of an earlier release), a failed heartbeat and one slower than `wait` leave the
/// generator as it was; the flusher's own heartbeats go on as before. A failed or late heartbeat logs one line that names no id; an
/// answer without the member logs nothing. An answer with the member logs one line, never an id, that compares the tail with the
/// recorder's clock: seeded and the tail ahead of the clock, seeded and the clock not behind it (its millisecond takes over at the next
/// id), the tail is no event id, or the generator is already after the tail.
pub async fn seed_from_shard_tail(
    rec: &EventRecorder,
    sink: &dyn EventSink,
    turn: u32,
    wait: Duration,
    log: &dyn LogSink,
) -> Option<String> {
    let req = HeartbeatRequest {
        run_id: rec.run_id.clone(),
        agent_id: rec.agent_id.clone(),
        turn,
        ending: None,
        usage: None,
        usage_by_model: Vec::new(),
    };
    match tokio::time::timeout(wait, sink.heartbeat_tail(req)).await {
        Ok(Ok(Some(tail))) => {
            let line = match ulid_millis(&tail) {
                None => "event ids not seeded: the shard tail is no event id",
                Some(tail_ms) if rec.seed(&tail) => {
                    if tail_ms >= (rec.clock)() {
                        "event ids seeded from the shard tail: the newest stored id is ahead of this session's clock"
                    } else {
                        "event ids seeded from the shard tail: this session's clock is not behind it"
                    }
                }
                Some(_) => {
                    "event ids not seeded: this session's generator is already after the shard tail"
                }
            };
            log.line(line);
            Some(tail)
        }
        Ok(Ok(None)) => None,
        Ok(Err(e)) => {
            log.line(&format!(
                "event ids not seeded: first heartbeat failed: {e}"
            ));
            None
        }
        Err(_) => {
            log.line(&format!(
                "event ids not seeded: no heartbeat answer within {} s",
                wait.as_secs()
            ));
            None
        }
    }
}

/// [`spawn_flusher_with`] for a bare cancel signal.
pub fn spawn_flusher(
    rec: Arc<EventRecorder>,
    sink: Arc<dyn EventSink>,
    every: Duration,
    heartbeat_every: Duration,
    turn: u32,
    log: Arc<dyn LogSink>,
    cancel: watch::Sender<bool>,
) -> Flusher {
    let controls = Arc::new(TurnControls::from_sender(cancel));
    spawn_flusher_with(rec, sink, every, heartbeat_every, turn, log, controls)
}

/// Posts events every `every` (an empty poll when idle) and heartbeats every `heartbeat_every`,
/// feeding each response's controls to `controls`.
pub fn spawn_flusher_with(
    rec: Arc<EventRecorder>,
    sink: Arc<dyn EventSink>,
    every: Duration,
    heartbeat_every: Duration,
    turn: u32,
    log: Arc<dyn LogSink>,
    controls: Arc<TurnControls>,
) -> Flusher {
    spawn_flusher_ending(rec, sink, every, heartbeat_every, turn, log, controls, None)
}

/// A beat, when the newest event is one beat interval old. Behind an open question there is none, and the time to the next one starts again.
fn beat_if_due(rec: &EventRecorder, turn: u32) {
    if rec
        .beat_due()
        .is_none_or(|due| due > tokio::time::Instant::now())
    {
        return;
    }
    if rec.waits_for_answer() {
        rec.rest();
    } else {
        rec.record(
            EventType::TurnProgress,
            json!({"turn": harness_protocol::direct::DIRECT_TURN, "alive": {"session": turn}}),
        );
    }
}

/// [`spawn_flusher_with`] that also gives the service notice of an end. When agentd is asked to end (`ending`) while the engine
/// works, the flusher posts what is buffered and then sends one heartbeat with `ending: true` and the run's completion key
/// ([`send_ending`]), once for the session. The service then ends its wait for the session at once instead of after its own limit. A
/// turn that is in its end sequence sends no notice: its turn-complete is near. A request that comes before the engine works (the
/// session is starting) is told at the first pass at which it works. The flusher only reads the request to end (`Ending::requests`,
/// `Ending::requested`); it is no copy task and does not count as one that watches.
#[allow(clippy::too_many_arguments)]
pub fn spawn_flusher_ending(
    rec: Arc<EventRecorder>,
    sink: Arc<dyn EventSink>,
    every: Duration,
    heartbeat_every: Duration,
    turn: u32,
    log: Arc<dyn LogSink>,
    controls: Arc<TurnControls>,
    ending: Option<Arc<crate::server::Ending>>,
) -> Flusher {
    let (stop, mut stopped) = oneshot::channel();
    let (asked, mut flushes) = mpsc::channel::<oneshot::Sender<()>>(1);
    let handle = tokio::spawn(async move {
        let mut pending = Vec::new();
        let mut tick = tokio::time::interval(every);
        let mut beat = tokio::time::interval(heartbeat_every);
        // The requests to end, until the notice of this session is on its way.
        let mut end_asked = ending.as_ref().map(|e| e.requests());
        // Agentd was asked to end and the notice is still to send. A request that comes while no copy task watches (the session is
        // starting) waits here: the notice goes out at the first pass at which the engine works. A request that came before this
        // flusher began counts too.
        let mut end_waits = ending.as_ref().is_some_and(|e| e.requested());
        loop {
            if end_waits && end_asked.is_some() && ending.as_ref().is_some_and(|e| e.watched()) {
                // Once, after what is buffered, on a task of its own, so the tries do not hold the events back.
                end_asked = None;
                end_waits = false;
                flush(
                    &rec,
                    sink.as_ref(),
                    log.as_ref(),
                    &mut pending,
                    false,
                    &controls,
                    turn,
                )
                .await;
                let req = HeartbeatRequest {
                    run_id: rec.run_id.clone(),
                    agent_id: rec.agent_id.clone(),
                    turn,
                    ending: Some(true),
                    usage: None,
                    usage_by_model: Vec::new(),
                };
                tokio::spawn(send_ending(sink.clone(), log.clone(), req));
            }
            let asked = async {
                match end_asked.as_mut() {
                    Some(requests) => {
                        if requests.changed().await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    }
                    None => std::future::pending().await,
                }
            };
            // The beat of a quiet session is due one beat interval after the recorder's newest event. The time is read at each
            // pass of the loop (the tick makes one every `every` at least), so an event taken in between moves it. A recorder that
            // writes no beat never wakes this.
            let quiet = async {
                match rec.beat_due() {
                    Some(due) => tokio::time::sleep_until(due).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = &mut stopped => {
                    flush(&rec, sink.as_ref(), log.as_ref(), &mut pending, true, &controls, turn).await;
                    return pending;
                }
                Some(done) = flushes.recv() => {
                    flush(&rec, sink.as_ref(), log.as_ref(), &mut pending, false, &controls, turn).await;
                    let _ = done.send(());
                }
                _ = tick.tick() => flush(&rec, sink.as_ref(), log.as_ref(), &mut pending, false, &controls, turn).await,
                _ = rec.nudge.notified() => flush(&rec, sink.as_ref(), log.as_ref(), &mut pending, false, &controls, turn).await,
                _ = beat.tick() => {
                    let req = rec.plain_beat(turn);
                    if let Err(e) = sink.heartbeat(req).await {
                        log.line(&format!("heartbeat failed: {e}"));
                    }
                }
                // Agentd was asked to end. The next pass tells the service when the engine works (a copy task watches), and every
                // pass after it looks again until it does or the turn ends.
                () = asked => end_waits = true,
                // The newest event is one beat interval old: a beat (`beat_when_quiet`). The time is read again, because an
                // event may have been taken while this pass waited.
                () = quiet => {
                    beat_if_due(&rec, turn);
                }
            }
        }
    });
    Flusher {
        stop,
        asked,
        handle,
    }
}
