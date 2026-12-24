//! The review of issue 1493. A `now` message that the first prompt's question claims without an id (`MessageStore::held`), or that a
//! `reconcile` takes over, leaves in a prompt; an events answer read before that claim still names it, and its late hand-out must never
//! interrupt the prompt that already carries it (H1). The job of an opened prompt takes the first usable `now` message in rank order (L1)
//! and logs its decision after it is made. A question of the first prompt whose answer was lost after the store applied the claim is
//! asked again by the job of the first opened prompt. A message the question adopts before its model switch arrived waits for that
//! switch (the model question).
//!
//! Whole runs of the REAL message module in the real driver against the fake engine (`FAKE_ACP_CLINE=1`, `direct_messages_world`). A store
//! in front of the server model holds the acknowledgement of a message (`submitted`) or a claim without an id (`held`) at a door the test
//! opens, so the order of a hand-out, a claim and a prompt is set by the test, never by a pause.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Event, FirstPromptAsk, Hooks, TurnEnd, TurnVote, Wire};
use agentd::direct::messages::{
    ClaimOutcome, FailReason, Held, History, HistoryError, MemoryStore, Message, MessageStore,
    MessagesHook, Mode, Notice, Op, RejectReason, SealMode, SealOutcome, Settings, State,
    StoreError, first_prompt_words,
};
use direct_messages_world::*;
use direct_support::{Direct, MODEL, Opts};
use harness_protocol::api::internal::PendingControl;
use harness_protocol::direct::DirectModelSpec;
use harness_protocol::envelope::EventType;
use harness_protocol::messages::{FetchStageState, MessageFetchStage};
use harness_protocol::model_choice::REQUESTED_CLASS;
use harness_protocol::runtime::InvocationResponse;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// The user's words; none carries a script of the fake engine.
pub(crate) const FIRST: &str = "Stop: use the second fixture, not the first.";
const SECOND: &str = "Also keep the red record of the failing test.";
/// A `now` message whose own prompt works for three seconds, so a hand-out can come while it is open.
pub(crate) const LONG: &str = r#"Redirect: start with the parser @fake{"work_ms": 3000}"#;
/// What a module of the test votes at the first turn end: the goal loop's continuation, so no seal follows that turn end.
const CONTINUE: &str = "Go on with the task.";
const NOTICE: &str = "could not interrupt; delivered after this turn";
pub(crate) const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
pub(crate) const OPUS_GLOBAL: &str = "global.anthropic.claude-opus-5-5";

/// The task: it works for `ms` and writes a file.
pub(crate) fn task(ms: u64) -> String {
    directive(&format!(r#"{{"work_ms": {ms}}}"#))
}

pub(crate) fn message(id: &str, text: &str, mode: Mode, epoch: &str) -> Message {
    Message {
        id: id.into(),
        text: text.into(),
        mode,
        epoch: epoch.into(),
        seq: 0,
    }
}

/// The first prompt that carries `text` (the words of issue 1257).
pub(crate) fn carrying(task: &str, text: &str) -> String {
    format!("{task}\n\n{}", first_prompt_words(text))
}

/// How often the user was told that `id` could not interrupt.
pub(crate) fn notices(d: &Direct, id: &str) -> usize {
    d.events_of(EventType::TurnProgress)
        .iter()
        .filter(|v| v["kind"] == "notify" && v["detail"] == NOTICE && v["messageId"] == id)
        .count()
}

/// The `session/cancel` lines the fake engine read.
pub(crate) fn cancels(engine_log: &str) -> usize {
    engine_log.matches("\ncancel ").count()
}

/// The lines of the fake engine's log that start with `prefix`.
pub(crate) fn count(engine_log: &str, prefix: &str) -> usize {
    engine_log.lines().filter(|l| l.starts_with(prefix)).count()
}

/// The store calls that start with `prefix`.
pub(crate) fn calls_of(store: &MemoryStore, prefix: &str) -> usize {
    store
        .calls()
        .iter()
        .filter(|c| c.starts_with(prefix))
        .count()
}

/// Waits (bounded) until `f` holds: a condition, never a pause that orders anything.
pub(crate) async fn until(what: &str, secs: u64, f: impl Fn() -> bool, why: impl Fn() -> String) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < end, "waiting for {what}\n{}", why());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

// ---- a module of the test that acts at one moment of the run --------------------------------------------------------------------

pub(crate) type Act = Arc<dyn Fn(String) -> BoxFuture<'static, ()> + Send + Sync>;
pub(crate) type OnSent = Arc<dyn Fn(u32) + Send + Sync>;
pub(crate) type Vote = Arc<dyn Fn() -> TurnVote + Send + Sync>;
pub(crate) type OnWire = Arc<dyn Fn(&Wire<'_>) + Send + Sync>;
type Arrange = Arc<dyn Fn(Arc<MemoryStore>, String) -> BoxFuture<'static, ()> + Send + Sync>;

/// Acts at the question of the first prompt (with the session's id), at each `PromptSent` (with its number) and at each message of the
/// engine's connection, and votes at the turn ends and the seals; it answers no question.
#[derive(Default)]
pub(crate) struct Probe {
    pub(crate) first_prompt: Option<Act>,
    pub(crate) sent: Option<OnSent>,
    pub(crate) wire: Option<OnWire>,
    pub(crate) turn_end: Option<Vote>,
    pub(crate) seal: Option<Vote>,
    pub(crate) session: Mutex<Option<String>>,
}

impl DirectHook for Probe {
    fn name(&self) -> &'static str {
        "i1493fix-probe"
    }

    fn on_wire(&self, wire: &Wire<'_>) {
        if let Some(f) = &self.wire {
            f(wire);
        }
    }

    fn on_event(&self, event: &Event<'_>) {
        match event {
            Event::SessionStarted(s) => {
                *self.session.lock().unwrap() = Some(s.session_id.to_string());
            }
            Event::PromptSent(p) => {
                if let Some(f) = &self.sent {
                    f(p.no);
                }
            }
            _ => {}
        }
    }

    fn on_first_prompt<'a>(
        &'a self,
        _ask: &'a FirstPromptAsk<'a>,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            if let Some(act) = &self.first_prompt {
                let session = self.session.lock().unwrap().clone().unwrap_or_default();
                act(session).await;
            }
            None
        })
    }

    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move { self.turn_end.as_ref().map_or(TurnVote::Done, |f| f()) })
    }

    fn on_seal<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move { self.seal.as_ref().map_or(TurnVote::Done, |f| f()) })
    }
}

// ---- a store with doors ------------------------------------------------------------------------------------------------------------

/// A door a call waits at until the test opens it.
pub(crate) struct Door {
    arrived: watch::Sender<bool>,
    open: watch::Sender<bool>,
}

impl Door {
    fn new() -> Self {
        Self {
            arrived: watch::channel(false).0,
            open: watch::channel(false).0,
        }
    }

    pub(crate) fn open(&self) {
        self.open.send_replace(true);
    }

    pub(crate) fn arrived(&self) -> bool {
        *self.arrived.borrow()
    }

    async fn pass(&self) {
        self.arrived.send_replace(true);
        let mut open = self.open.subscribe();
        let _ = open.wait_for(|o| *o).await;
    }
}

/// The server model behind two doors: the acknowledgement (`submitted`) of the message the test names waits at `submitted`, and every
/// claim without an id from the `held_from`-th on (1 is the first) waits at `held`, once the test set them. For the last points of the review
/// (`i1493last_notice_and_waits.rs`): the claim of one message waits at `claim` and may then fail, the give-back of one message waits at
/// `release`, and the claims without an id after the first, up to the `helds_refused`-th, get no answer. With `answers` the doors `held` and
/// `claim` stand behind the store: it applies the claim at once and the answer waits.
pub(crate) struct Doors {
    inner: Arc<MemoryStore>,
    submitted_id: Mutex<Option<String>>,
    pub(crate) submitted: Door,
    held_from: AtomicUsize,
    helds: AtomicUsize,
    pub(crate) held: Door,
    helds_refused: AtomicUsize,
    claim_id: Mutex<Option<String>>,
    pub(crate) claim: Door,
    claim_fails: AtomicBool,
    answers: AtomicBool,
    release_id: Mutex<Option<String>>,
    pub(crate) release: Door,
}

impl Doors {
    pub(crate) fn new(inner: Arc<MemoryStore>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            submitted_id: Mutex::new(None),
            submitted: Door::new(),
            held_from: AtomicUsize::new(0),
            helds: AtomicUsize::new(0),
            held: Door::new(),
            helds_refused: AtomicUsize::new(0),
            claim_id: Mutex::new(None),
            claim: Door::new(),
            claim_fails: AtomicBool::new(false),
            answers: AtomicBool::new(false),
            release_id: Mutex::new(None),
            release: Door::new(),
        })
    }

    pub(crate) fn hold_submitted(&self, id: &str) {
        *self.submitted_id.lock().unwrap() = Some(id.to_string());
    }

    pub(crate) fn hold_held_from(&self, n: usize) {
        self.held_from.store(n, Ordering::SeqCst);
    }

    /// The claims without an id after the first, up to the `n`-th, change nothing and get no answer.
    pub(crate) fn refuse_helds_to(&self, n: usize) {
        self.helds_refused.store(n, Ordering::SeqCst);
    }

    /// The claims of message `id` wait at `claim`; with `fails` they change nothing and get no answer once the door is open.
    pub(crate) fn hold_claim(&self, id: &str, fails: bool) {
        *self.claim_id.lock().unwrap() = Some(id.to_string());
        self.claim_fails.store(fails, Ordering::SeqCst);
    }

    /// The doors `held` and `claim` hold the answer of a claim the store has applied, not the claim.
    pub(crate) fn hold_answers(&self) {
        self.answers.store(true, Ordering::SeqCst);
    }

    pub(crate) fn hold_release(&self, id: &str) {
        *self.release_id.lock().unwrap() = Some(id.to_string());
    }
}

impl MessageStore for Doors {
    fn report_epoch<'a>(
        &'a self,
        epoch: &'a str,
        number: u32,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.report_epoch(epoch, number)
    }

    fn claim<'a>(
        &'a self,
        id: &'a str,
        epoch: &'a str,
    ) -> BoxFuture<'a, Result<ClaimOutcome, StoreError>> {
        Box::pin(async move {
            let held = self.claim_id.lock().unwrap().as_deref() == Some(id);
            if held && self.answers.load(Ordering::SeqCst) {
                let answer = self.inner.claim(id, epoch).await;
                self.claim.pass().await;
                return answer;
            }
            if held {
                self.claim.pass().await;
                if self.claim_fails.load(Ordering::SeqCst) {
                    return Err(StoreError::retryable("the claim got no answer"));
                }
            }
            self.inner.claim(id, epoch).await
        })
    }

    fn held<'a>(&'a self, epoch: &'a str) -> BoxFuture<'a, Result<Vec<Held>, StoreError>> {
        Box::pin(async move {
            let n = self.helds.fetch_add(1, Ordering::SeqCst) + 1;
            if n > 1 && n <= self.helds_refused.load(Ordering::SeqCst) {
                return Err(StoreError::retryable("the question got no answer"));
            }
            let from = self.held_from.load(Ordering::SeqCst);
            if from > 0 && n >= from {
                if self.answers.load(Ordering::SeqCst) {
                    let answer = self.inner.held(epoch).await;
                    self.held.pass().await;
                    return answer;
                }
                self.held.pass().await;
            }
            self.inner.held(epoch).await
        })
    }

    fn submitted<'a>(&'a self, id: &'a str, turn: u32) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            let held = self.submitted_id.lock().unwrap().as_deref() == Some(id);
            if held {
                self.submitted.pass().await;
            }
            self.inner.submitted(id, turn).await
        })
    }

    fn failed<'a>(
        &'a self,
        id: &'a str,
        reason: FailReason,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.failed(id, reason)
    }

    fn release<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            let held = self.release_id.lock().unwrap().as_deref() == Some(id);
            if held {
                self.release.pass().await;
            }
            self.inner.release(id).await
        })
    }

    fn not_read<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), StoreError>> {
        MessageStore::not_read(self.inner.as_ref(), id)
    }

    fn reject<'a>(
        &'a self,
        id: &'a str,
        reason: RejectReason,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.reject(id, reason)
    }

    fn seal<'a>(
        &'a self,
        epoch: &'a str,
        mode: SealMode,
    ) -> BoxFuture<'a, Result<SealOutcome, StoreError>> {
        self.inner.seal(epoch, mode)
    }

    fn seal_counted<'a>(
        &'a self,
        epoch: &'a str,
        mode: SealMode,
    ) -> BoxFuture<'a, Result<(SealOutcome, Option<u32>), StoreError>> {
        self.inner.seal_counted(epoch, mode)
    }

    fn check_of(&self, id: &str) -> Option<harness_protocol::messages::CheckResult> {
        self.inner.check_of(id)
    }

    fn check_taken<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.check_taken(id)
    }

    fn unavailable(&self) -> bool {
        self.inner.unavailable()
    }

    fn delivered<'a>(&'a self) -> BoxFuture<'a, Result<History, HistoryError>> {
        self.inner.delivered()
    }

    fn staged_branch(&self, id: &str) -> Option<harness_protocol::messages::StagedMessageBranch> {
        self.inner.staged_branch(id)
    }

    fn fetch_staged<'a>(
        &'a self,
        id: &'a str,
        state: FetchStageState,
        detail: Option<String>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.fetch_staged(id, state, detail)
    }

    fn fetch_stage(&self, id: &str) -> Option<MessageFetchStage> {
        self.inner.fetch_stage(id)
    }
}

/// A whole run whose message module talks to the server model through [`Doors`].
pub(crate) struct Rig {
    pub(crate) d: Direct,
    pub(crate) store: Arc<MemoryStore>,
    pub(crate) doors: Arc<Doors>,
    pub(crate) hook: Arc<MessagesHook>,
    pub(crate) canceller: Arc<Canceller>,
}

impl Rig {
    pub(crate) async fn start(prompt: &str, settings: Settings) -> Self {
        Self::with(
            Opts {
                prompt: prompt.to_string(),
                engine_env: env(&[]),
                edit_cfg: cfg(),
                timeout_s: 120,
                ..Opts::default()
            },
            settings,
        )
        .await
    }

    pub(crate) async fn with(opts: Opts, settings: Settings) -> Self {
        let d = Direct::start(opts).await;
        let store = MemoryStore::new();
        let doors = Doors::new(store.clone());
        let hook = MessagesHook::new(doors.clone(), settings);
        Self {
            d,
            store,
            doors,
            hook,
            canceller: Arc::new(Canceller::default()),
        }
    }

    /// The run: the modules of `first`, the canceller, the message module, then the modules of `last`.
    pub(crate) fn run(
        &self,
        first: Vec<Arc<Probe>>,
        last: Vec<Arc<Probe>>,
    ) -> JoinHandle<InvocationResponse> {
        let mut modules: Vec<Arc<dyn DirectHook>> = first
            .into_iter()
            .map(|p| p as Arc<dyn DirectHook>)
            .collect();
        modules.push(self.canceller.clone() as Arc<dyn DirectHook>);
        modules.push(self.hook.clone() as Arc<dyn DirectHook>);
        modules.extend(last.into_iter().map(|p| p as Arc<dyn DirectHook>));
        let deps = Deps {
            hooks: Some(Hooks::new(modules)),
            ..Deps::default()
        };
        let (app, req) = (self.d.app.clone(), self.d.req.clone());
        tokio::spawn(async move { agentd::direct::run_with(&app, req, &deps).await })
    }

    pub(crate) fn engine_log(&self) -> String {
        self.d.fake_engine_log()
    }

    pub(crate) fn lines(&self) -> Vec<String> {
        self.d.log.lines()
    }

    pub(crate) fn why(&self) -> String {
        format!(
            "{}\n{:?}\n{:#?}",
            self.engine_log(),
            self.store.calls(),
            self.lines()
        )
    }
}

/// The module of the test that reads the hand-out of an events answer before the message module asks its question: the session is
/// reported first (as the module does before it claims), so the answer names the message as pending. The notices are kept, not given.
pub(crate) fn capture_before_the_question(
    store: &Arc<MemoryStore>,
    kept: Arc<Mutex<Vec<Notice>>>,
) -> Probe {
    let store = store.clone();
    Probe {
        first_prompt: Some(Arc::new(move |session| {
            let (store, kept) = (store.clone(), kept.clone());
            Box::pin(async move {
                store.report_epoch(&session, 1).await.unwrap();
                *kept.lock().unwrap() = store.handout();
            })
        })),
        ..Probe::default()
    }
}

/// When the late hand-out reaches the module: before the prompt that carries its message opens (at its `PromptSent`, or at the seal that
/// voted it), or once that prompt is open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Late {
    BeforeOpen,
    AfterOpen,
}

/// The message went out once, in turn `turn`, as the `prompts` show, and nothing was cut for it: no `session/cancel`, no notice, no
/// interrupt spent.
pub(crate) fn one_delivery_nothing_cut(
    r: &Rig,
    resp: &InvocationResponse,
    prompts: &[String],
    turn: u32,
) {
    let log = r.engine_log();
    assert_eq!(
        r.d.prompts_received(),
        prompts,
        "one delivery and no prompt cut for it: {resp:?}\n{}",
        r.why()
    );
    assert_eq!(cancels(&log), 0, "no session/cancel: {log}");
    assert_eq!(notices(&r.d, "m1"), 0, "no notice: {:#?}", r.lines());
    assert_eq!(r.hook.stats().interrupts, 0, "the cap is unspent");
    assert_eq!(
        r.store.state("m1"),
        Some(State::Delivered { turn }),
        "{:?}",
        r.store.history("m1")
    );
    assert_eq!(
        calls_of(&r.store, "submitted m1 "),
        1,
        "delivered once: {:?}",
        r.store.calls()
    );
}

// ---- H1: the first prompt's question adopted the message ---------------------------------------------------------------------------

/// A `now` message stored before the first session is adopted by the question of the first prompt and goes out in it. The hand-out an
/// events answer read before that claim reaches the module afterwards (`late`); the acknowledgement of the delivery waits at a door until
/// the first prompt has ended, so until then the store answers a claim of the message `Claimed`, as a redelivery.
async fn adopted_then_late(late: Late, interrupts: u32) {
    let mut s = quick();
    s.interrupts = interrupts;
    let r = Rig::start(&task(3_000), s).await;
    r.store.accept(message("m1", FIRST, Mode::Now, "")).unwrap();
    r.doors.hold_submitted("m1");
    let kept = Arc::new(Mutex::new(Vec::new()));
    let before = Arc::new(capture_before_the_question(&r.store, kept.clone()));
    let fired = Arc::new(AtomicBool::new(false));
    let (hook, handed, once) = (r.hook.clone(), kept.clone(), fired.clone());
    let at_sent = Arc::new(Probe {
        sent: (late == Late::BeforeOpen).then(|| -> OnSent {
            Arc::new(move |no| {
                if no == 1 && !once.swap(true, Ordering::SeqCst) {
                    hook.offer(handed.lock().unwrap().clone());
                }
            })
        }),
        ..Probe::default()
    });
    let run = r.run(vec![before], vec![at_sent]);
    if late == Late::AfterOpen {
        until(
            "the first prompt to be open",
            30,
            || count(&r.engine_log(), "prompt-open") >= 1,
            || r.why(),
        )
        .await;
        r.hook.offer(kept.lock().unwrap().clone());
        fired.store(true, Ordering::SeqCst);
    }
    until(
        "the first prompt to end",
        30,
        || count(&r.engine_log(), "prompt-end") >= 1,
        || r.why(),
    )
    .await;
    r.doors.submitted.open();
    let resp = run.await.unwrap();
    let ids: Vec<String> = kept.lock().unwrap().iter().map(|n| n.id.clone()).collect();
    assert_eq!(
        ids,
        ["m1"],
        "TRIGGER PRESENT: the hand-out read before the claim names the message"
    );
    assert!(
        fired.load(Ordering::SeqCst),
        "TRIGGER PRESENT: the late hand-out was offered"
    );
    assert!(
        r.lines()
            .iter()
            .any(|l| l.contains("message m1 (now) was claimed before the first prompt")),
        "TRIGGER PRESENT: the question adopted the message: {:#?}",
        r.lines()
    );
    one_delivery_nothing_cut(&r, &resp, &[carrying(&task(3_000), FIRST)], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1493fix_a_late_hand_out_before_the_first_prompt_opens_does_not_interrupt_the_prompt_that_carries_it()
 {
    adopted_then_late(Late::BeforeOpen, 5).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i1493fix_a_late_hand_out_after_the_first_prompt_opened_does_not_interrupt_the_prompt_that_carries_it()
 {
    adopted_then_late(Late::AfterOpen, 5).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i1493fix_with_no_interrupt_allowed_a_late_hand_out_before_the_prompt_opens_tells_nothing()
{
    adopted_then_late(Late::BeforeOpen, 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i1493fix_with_no_interrupt_allowed_a_late_hand_out_after_the_prompt_opened_tells_nothing()
{
    adopted_then_late(Late::AfterOpen, 0).await;
}

// ---- H1: a reconcile took the message over -----------------------------------------------------------------------------------------------

/// A `now` message stored before the first session; the question of the first prompt claims it and its answer is lost (the store applied
/// the claim). Every later claim without an id waits at a door that the first turn end opens (a module asked before the message module), so
/// the message is taken over (`reconcile`, into `ready`) after the first turn and goes out as prompt 2, its own text. The hand-out an events
/// answer read before the lost claim reaches the module afterwards (`late`); the acknowledgement waits at a door until prompt 2 has ended.
async fn reconciled_then_late(late: Late) {
    let r = Rig::start(&task(1_500), quick()).await;
    r.store.accept(message("m1", LONG, Mode::Now, "")).unwrap();
    r.store.lose_response(Op::Claim, 1);
    r.doors.hold_held_from(2);
    r.doors.hold_submitted("m1");
    let kept = Arc::new(Mutex::new(Vec::new()));
    let fired = Arc::new(AtomicBool::new(false));
    let (doors, hook, handed, once) =
        (r.doors.clone(), r.hook.clone(), kept.clone(), fired.clone());
    let mut before = capture_before_the_question(&r.store, kept.clone());
    before.turn_end = Some(Arc::new(move || {
        doors.held.open();
        TurnVote::Done
    }));
    // At the `PromptSent` of the message's prompt, before the message module hears it: the vote is out and the prompt is not open yet.
    before.sent = (late == Late::BeforeOpen).then(|| -> OnSent {
        Arc::new(move |no| {
            if no == 2 && !once.swap(true, Ordering::SeqCst) {
                hook.offer(handed.lock().unwrap().clone());
            }
        })
    });
    let run = r.run(vec![Arc::new(before)], Vec::new());
    if late == Late::AfterOpen {
        until(
            "the prompt of the message to be open",
            60,
            || count(&r.engine_log(), "prompt-open") >= 2,
            || r.why(),
        )
        .await;
        r.hook.offer(kept.lock().unwrap().clone());
        fired.store(true, Ordering::SeqCst);
    }
    until(
        "the prompt of the message to end",
        60,
        || count(&r.engine_log(), "prompt-end") >= 2,
        || r.why(),
    )
    .await;
    r.doors.submitted.open();
    let resp = run.await.unwrap();
    let ids: Vec<String> = kept.lock().unwrap().iter().map(|n| n.id.clone()).collect();
    assert_eq!(
        ids,
        ["m1"],
        "TRIGGER PRESENT: the hand-out names the message"
    );
    assert!(
        fired.load(Ordering::SeqCst),
        "TRIGGER PRESENT: the late hand-out was offered"
    );
    assert!(
        r.doors.held.arrived(),
        "TRIGGER PRESENT: a second claim without an id was asked"
    );
    assert!(
        r.lines()
            .iter()
            .any(|l| l.contains("message m1 was claimed and its answer lost; it is taken over")),
        "TRIGGER PRESENT: reconcile put the message into ready: {:#?}",
        r.lines()
    );
    one_delivery_nothing_cut(&r, &resp, &[task(1_500), LONG.to_string()], 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1493fix_a_late_hand_out_of_a_message_reconcile_took_over_before_its_prompt_opens_interrupts_nothing()
 {
    reconciled_then_late(Late::BeforeOpen).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i1493fix_a_late_hand_out_of_a_message_reconcile_took_over_after_its_prompt_opened_interrupts_nothing()
 {
    reconciled_then_late(Late::AfterOpen).await;
}

/// The module of the test that, at the question of the first prompt (after the message module asked its own), runs `arrange` against the
/// store and the session and hands the pending messages to the module, as an events response does, while no prompt is open.
fn hand_out_at_the_question(
    hook: &Arc<MessagesHook>,
    store: &Arc<MemoryStore>,
    arrange: Arrange,
    queued: Arc<Mutex<Vec<String>>>,
) -> Probe {
    let (hook, store) = (hook.clone(), store.clone());
    Probe {
        first_prompt: Some(Arc::new(move |_session| {
            let (hook, store, arrange, queued) =
                (hook.clone(), store.clone(), arrange.clone(), queued.clone());
            Box::pin(async move {
                let epoch = store.current_epoch().unwrap_or_default();
                arrange(store.clone(), epoch).await;
                hook.offer(store.handout());
                *queued.lock().unwrap() = hook.queued();
            })
        })),
        ..Probe::default()
    }
}

/// Two `now` messages wait when the first prompt opens; the first in rank order (`m1`) may not interrupt (`arrange` makes it so), the
/// second (`m2`) may. The job of the opened prompt interrupts that prompt for `m2`: one cancel, and `m2` is prompt 2, told nothing.
async fn the_second_now_message_interrupts(arrange: Arrange) -> Rig {
    let r = Rig::start(&task(3_000), quick()).await;
    let queued = Arc::new(Mutex::new(Vec::new()));
    let at = Arc::new(hand_out_at_the_question(
        &r.hook,
        &r.store,
        arrange,
        queued.clone(),
    ));
    let run = r.run(Vec::new(), vec![at]);
    let resp = run.await.unwrap();
    assert_eq!(
        *queued.lock().unwrap(),
        ["m1", "m2"],
        "TRIGGER PRESENT: both wait in the queue, m1 first"
    );
    let log = r.engine_log();
    let prompts = r.d.prompts_received();
    assert!(prompts.len() >= 2, "{prompts:#?}\n{resp:?}\n{}", r.why());
    assert_eq!(prompts[0], task(3_000));
    assert_eq!(
        cancels(&log),
        1,
        "the second now message interrupts the first prompt: {}",
        r.why()
    );
    assert_eq!(prompts[1], SECOND, "{}", r.why());
    assert_eq!(r.hook.stats().interrupts, 1);
    assert_eq!(r.store.state("m2"), Some(State::Delivered { turn: 2 }));
    assert_eq!(notices(&r.d, "m2"), 0, "m2 did interrupt");
    r
}

#[tokio::test(flavor = "multi_thread")]
async fn i1493fix_a_passed_check_result_first_in_rank_leaves_the_second_now_message_to_interrupt() {
    let arrange: Arrange = Arc::new(|store, epoch| {
        Box::pin(async move {
            let check: harness_protocol::messages::CheckResult =
                serde_json::from_value(serde_json::json!({
                    "roundId": "R-1", "headSha": "a".repeat(40), "outcome": "passed"
                }))
                .unwrap();
            store
                .accept_with_check(message("m1", FIRST, Mode::Now, &epoch), check)
                .unwrap();
            // Claimed once and given back, as across a session change: the store knows the result from that claim.
            assert!(matches!(
                store.claim("m1", &epoch).await.unwrap(),
                ClaimOutcome::Claimed(_)
            ));
            store.release("m1").await.unwrap();
            store
                .accept(message("m2", SECOND, Mode::Now, &epoch))
                .unwrap();
        })
    });
    let r = the_second_now_message_interrupts(arrange).await;
    assert!(
        r.store.check_of("m1").is_some(),
        "TRIGGER PRESENT: the module can read m1's passed result"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1493fix_a_message_waiting_for_its_branch_first_in_rank_leaves_the_second_now_message_to_interrupt()
 {
    let arrange: Arrange = Arc::new(|store, epoch| {
        Box::pin(async move {
            store
                .accept(message("m1", FIRST, Mode::Now, &epoch))
                .unwrap();
            // The stage is pending. Its key is not the message's own, so the turn end that claims it says why in one line and sends the
            // text at once: the run is not held for the branch.
            store.stage_pending(
                "m1",
                MessageFetchStage {
                    branch: "feature/login".into(),
                    key: "runs/elsewhere/input/fetch/m-m1.bundle".into(),
                    state: FetchStageState::Pending,
                    detail: None,
                },
            );
            store
                .accept(message("m2", SECOND, Mode::Now, &epoch))
                .unwrap();
        })
    });
    let r = the_second_now_message_interrupts(arrange).await;
    // The job's line names the decision it made, after it was made.
    let lines = r.lines();
    let at_interrupt = lines
        .iter()
        .position(|l| l.contains("interrupt for message m2"))
        .unwrap_or_else(|| panic!("{lines:#?}"));
    let at_job = lines
        .iter()
        .position(|l| {
            l.contains("message m2 waited as prompt 1 opened; it interrupted that prompt")
        })
        .unwrap_or_else(|| panic!("the job names its decision: {lines:#?}"));
    assert!(at_interrupt < at_job, "{lines:#?}");
}

/// With no interrupt allowed, no line says that the message interrupts the prompt; the line of the decision (it cannot) is written.
#[tokio::test(flavor = "multi_thread")]
async fn i1493fix_the_job_logs_no_interrupt_it_did_not_make() {
    let mut s = quick();
    s.interrupts = 0;
    let r = Rig::start(&task(1_500), s).await;
    let queued = Arc::new(Mutex::new(Vec::new()));
    let arrange: Arrange = Arc::new(|store, epoch| {
        Box::pin(async move {
            store
                .accept(message("m1", FIRST, Mode::Now, &epoch))
                .unwrap();
        })
    });
    let at = Arc::new(hand_out_at_the_question(
        &r.hook,
        &r.store,
        arrange,
        queued.clone(),
    ));
    let run = r.run(Vec::new(), vec![at]);
    let resp = run.await.unwrap();
    assert_eq!(*queued.lock().unwrap(), ["m1"], "TRIGGER PRESENT");
    let lines = r.lines();
    assert!(
        lines
            .iter()
            .any(|l| l
                .contains("message m1 cannot interrupt (the 0 interrupts of the run are spent)")),
        "the decision is logged: {lines:#?}\n{resp:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|l| l.contains("it interrupts that prompt")
                || l.contains("it interrupted that prompt")),
        "no line says it interrupts: {lines:#?}"
    );
    assert_eq!(cancels(&r.engine_log()), 0);
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 2 }));
}

/// The store applies the claim of the first prompt's question and its answer never arrives. A module of the test continues the run at the
/// first turn end (as the goal loop does), so no seal follows that turn. The message goes out once, by an interrupt of turn 1 or at its
/// end, not after the continuation.
#[tokio::test(flavor = "multi_thread")]
async fn i1493fix_a_question_whose_answer_was_lost_is_asked_again_when_the_first_prompt_opens() {
    let r = Rig::start(&task(3_000), quick()).await;
    r.store.accept(message("m1", FIRST, Mode::Now, "")).unwrap();
    r.store.lose_response(Op::Claim, 1);
    let first_end = Arc::new(AtomicBool::new(false));
    let continuing = Arc::new(Probe {
        turn_end: Some(Arc::new(move || {
            if first_end.swap(true, Ordering::SeqCst) {
                TurnVote::Done
            } else {
                TurnVote::Prompt(CONTINUE.to_string())
            }
        })),
        ..Probe::default()
    });
    let run = r.run(vec![continuing], Vec::new());
    let resp = run.await.unwrap();
    assert!(
        r.store.history("m1").contains(&State::Dispatching),
        "TRIGGER PRESENT: the lost question claimed the message: {:?}",
        r.store.history("m1")
    );
    assert!(
        r.lines()
            .iter()
            .any(|l| l.contains("asking for a message before the first prompt failed")),
        "TRIGGER PRESENT: the question ended without an answer: {:#?}",
        r.lines()
    );
    assert_eq!(
        r.d.prompts_received(),
        [task(3_000), FIRST.to_string()],
        "delivered by an interrupt of turn 1 or at its end: {resp:?}\n{}",
        r.why()
    );
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 2 }));
    assert_eq!(
        calls_of(&r.store, "submitted m1 "),
        1,
        "{:?}",
        r.store.calls()
    );
}

// ---- the model question: a message adopted before its switch arrived -----------------------------------------------------------------

pub(crate) fn spec(id: &str) -> DirectModelSpec {
    DirectModelSpec {
        id: id.into(),
        region: "us-east-1".into(),
        protocol: harness_protocol::common::Protocol::Converse,
        context_tokens: 1_000_000,
        max_output_tokens: 128_000,
        default_reasoning_effort: None,
    }
}

/// The model the engine was on when it got each prompt: `session/new` names the first, every `session/set_config_option` the next.
pub(crate) fn models_per_prompt(engine_log: &str) -> Vec<String> {
    let mut on = MODEL.to_string();
    let mut out = Vec::new();
    for l in engine_log.lines() {
        let Some(j) = l.strip_prefix("in ") else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(j) else {
            continue;
        };
        if v["method"] == "session/set_config_option" {
            on = v["params"]["value"].as_str().unwrap().to_string();
        } else if v["method"] == "session/prompt" {
            out.push(on.clone());
        }
    }
    out
}

/// A `--now --model` message stored before the first session is adopted by the question of the first prompt before its switch arrived.
/// The switch reaches agentd a moment later: while the module waits for it, or, when the module does not wait, as the first prompt goes
/// out. The first prompt, which carries the message, runs on the model the message asked for, and the switch is recorded once.
#[tokio::test(flavor = "multi_thread")]
async fn i1493fix_a_message_adopted_before_its_switch_waits_for_it_and_its_prompt_runs_on_that_model()
 {
    let r = Rig::with(
        Opts {
            prompt: task(300),
            engine_env: env(&[]),
            edit_cfg: Some(Box::new(|c: &mut agentd::config::Config| {
                c.direct.provider_retries = 3;
                c.direct.engine_stop_resumes = 1;
                c.direct.provider_retry_pause = Duration::from_millis(20);
                c.direct.failover_wait = Duration::from_millis(100);
                c.direct.failover_wait_cap = Duration::from_millis(200);
                c.direct.failover_probe = false;
                c.direct.input_margin = Duration::ZERO;
                c.direct.input_min_window = Duration::from_secs(1);
                // The module waits for a switch at most twice the events interval: room for the test to see that it waits.
                c.direct.events_every = Duration::from_millis(1_500);
            })),
            timeout_s: 120,
            failover: vec![spec(OPUS_GLOBAL), spec(SONNET)],
            ..Opts::default()
        },
        quick(),
    )
    .await;
    r.store.accept(message("m1", FIRST, Mode::Now, "")).unwrap();
    let switched = Arc::new(AtomicBool::new(false));
    let deliver: Arc<dyn Fn() + Send + Sync> = {
        let (canceller, switched) = (r.canceller.clone(), switched.clone());
        Arc::new(move || {
            if !switched.swap(true, Ordering::SeqCst) {
                canceller.deliver(&[PendingControl::SwitchModel {
                    message_id: "m1".into(),
                    model: SONNET.into(),
                }]);
            }
        })
    };
    // Without a wait, the switch comes as the first prompt goes out: too late for it.
    let late = deliver.clone();
    let at_sent = Arc::new(Probe {
        sent: Some(Arc::new(move |no| {
            if no == 1 {
                late();
            }
        })),
        ..Probe::default()
    });
    let run = r.run(Vec::new(), vec![at_sent]);
    // With a wait, the switch comes while the module waits for it.
    until(
        "the module to wait for the switch, or the first prompt",
        30,
        || {
            switched.load(Ordering::SeqCst)
                || r.lines()
                    .iter()
                    .any(|l| l.contains("message m1 waits for the model it may ask for"))
        },
        || r.why(),
    )
    .await;
    deliver();
    let resp = run.await.unwrap();
    assert!(
        r.lines()
            .iter()
            .any(|l| l.contains("message m1 (now) was claimed before the first prompt")),
        "TRIGGER PRESENT: the question adopted the message before its switch: {:#?}",
        r.lines()
    );
    let log = r.engine_log();
    assert_eq!(
        r.d.prompts_received(),
        [carrying(&task(300), FIRST)],
        "{resp:?}\n{}",
        r.why()
    );
    assert_eq!(
        models_per_prompt(&log),
        [SONNET],
        "the first prompt, which carries the message, runs on the model it asked for:\n{log}"
    );
    let s = r.d.summary();
    assert_eq!(s.switches.len(), 1, "{:?}", s.switches);
    assert_eq!(s.switches[0].class, REQUESTED_CLASS);
    assert_eq!(s.switches[0].to, SONNET);
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 1 }));
}
