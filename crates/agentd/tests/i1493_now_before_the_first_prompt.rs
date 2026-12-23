//! Issue 1493: a `ham say --now` message sent while a run starts was claimed before the first prompt and then waited for the end of the
//! first turn (with the goal loop on, hours), while `ham say --status` read `dispatching`. Now the first prompt carries a waiting message of
//! either mode (one at most, under the words of issue 1257, delivered in turn 1, with no notice), and a `now` message that still waits when
//! a prompt opens interrupts that prompt: a job that `Event::PromptSent` posts looks, under the gate of the interrupt flow, at the messages
//! in `ready` and in the queue once the prompt is open, and the interrupt sends that very message.
//!
//! Whole runs of the REAL message module in the real driver against the fake engine with the measured behaviour of the pinned engine
//! (`FAKE_ACP_CLINE=1`, `direct_messages_world`). A module of the test acts at one moment of the run (the question of the first prompt,
//! the seal before the review round), and a store in front of the server model holds one claim at a door the test opens, so the order of
//! a claim and a prompt is set by the test, never by a pause.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Event, FirstPromptAsk, Hooks, TurnEnd, TurnVote};
use agentd::direct::messages::{
    ClaimOutcome, FailReason, Held, History, HistoryError, MemoryStore, Message, MessageStore,
    MessagesHook, Mode, RejectReason, SealMode, SealOutcome, State, StoreError, first_prompt_words,
};
use agentd::logging::MemoryLog;
use direct_messages_world::*;
use direct_support::{Direct, Opts};
use harness_protocol::envelope::EventType;
use harness_protocol::runtime::InvocationResponse;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// The user's words; none carries a script of the fake engine, so its prompt works for the engine's default 40 ms.
const FIRST: &str = "Stop: use the second fixture, not the first.";
const SECOND: &str = "Also keep the red record of the failing test.";
/// A `now` message whose own prompt works for three seconds: a prompt that a further message could interrupt.
const LONG_REDIRECT: &str = r#"Redirect: start with the parser @fake{"work_ms": 3000}"#;
const NOTICE: &str = "could not interrupt; delivered after this turn";
const REVIEW_START: &str = "Review this delivery as the maintainer";

/// The task: it works for `ms` and writes a file, so the run reads "Cline reported done".
fn task(ms: u64) -> String {
    directive(&format!(r#"{{"work_ms": {ms}}}"#))
}

/// A task long enough that only an interrupt ends its turn soon.
fn long_task() -> String {
    task(20_000)
}

fn message(id: &str, text: &str, mode: Mode, epoch: &str) -> Message {
    Message {
        id: id.into(),
        text: text.into(),
        mode,
        epoch: epoch.into(),
        seq: 0,
    }
}

/// The first prompt that carries `text` (the words of issue 1257).
fn carrying(task: &str, text: &str) -> String {
    format!("{task}\n\n{}", first_prompt_words(text))
}

/// How often the user was told that `id` could not interrupt.
fn notices(d: &Direct, id: &str) -> usize {
    d.events_of(EventType::TurnProgress)
        .iter()
        .filter(|v| v["kind"] == "notify" && v["detail"] == NOTICE && v["messageId"] == id)
        .count()
}

/// The `session/cancel` lines the fake engine read.
fn cancels(engine_log: &str) -> usize {
    engine_log.matches("\ncancel ").count()
}

/// The store calls that start with `prefix`.
fn calls_of(store: &MemoryStore, prefix: &str) -> usize {
    store
        .calls()
        .iter()
        .filter(|c| c.starts_with(prefix))
        .count()
}

/// Waits (bounded) until `f` holds: a condition, never a pause that orders anything.
async fn until(what: &str, secs: u64, f: impl Fn() -> bool, why: impl Fn() -> String) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < end, "waiting for {what}\n{}", why());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// ---- a module of the test that acts at one moment of the run --------------------------------------------------------------------

type Act = Arc<dyn Fn(String) -> BoxFuture<'static, ()> + Send + Sync>;

/// Acts at the question of the first prompt (`on_first_prompt`) or at the seal before the review round, with the session's id; it answers
/// no question and votes `Done`.
#[derive(Default)]
struct At {
    first_prompt: Option<Act>,
    before_round: Option<Act>,
    session: Mutex<Option<String>>,
    /// The act of the seal before the round runs once, also when that seal is asked again.
    fired: AtomicBool,
    /// The first prompt's answer reached agentd (`Event::PromptReplied`): the prompt is no longer open for a cancel. The fake engine's log
    /// says `prompt-end` before that.
    replied: AtomicBool,
}

impl At {
    fn first_prompt(act: Act) -> Arc<Self> {
        Arc::new(Self {
            first_prompt: Some(act),
            ..Self::default()
        })
    }

    fn before_round(act: Act) -> Arc<Self> {
        Arc::new(Self {
            before_round: Some(act),
            ..Self::default()
        })
    }

    fn session(&self) -> String {
        self.session.lock().unwrap().clone().unwrap_or_default()
    }
}

impl DirectHook for At {
    fn name(&self) -> &'static str {
        "i1493-at"
    }

    fn on_event(&self, event: &Event<'_>) {
        match event {
            Event::SessionStarted(s) => {
                *self.session.lock().unwrap() = Some(s.session_id.to_string());
            }
            Event::PromptReplied(_) => self.replied.store(true, Ordering::SeqCst),
            _ => {}
        }
    }

    fn on_first_prompt<'a>(
        &'a self,
        _ask: &'a FirstPromptAsk<'a>,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            if let Some(act) = &self.first_prompt {
                act(self.session()).await;
            }
            None
        })
    }

    fn on_seal_before_round<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if let Some(act) = &self.before_round
                && !self.fired.swap(true, Ordering::SeqCst)
            {
                act(self.session()).await;
            }
            TurnVote::Done
        })
    }
}

/// The act that writes `msgs` to the store against the current session and hands them to the module, as an events response does, while
/// no prompt is open; `queued` keeps the ids the module's queue then holds.
fn hand_out(
    hook: &Arc<MessagesHook>,
    store: &Arc<MemoryStore>,
    msgs: &[(&'static str, &'static str, Mode)],
    queued: Arc<Mutex<Vec<String>>>,
) -> Act {
    let (hook, store) = (hook.clone(), store.clone());
    let msgs = msgs.to_vec();
    Arc::new(move |_session| {
        let (hook, store, msgs, queued) =
            (hook.clone(), store.clone(), msgs.clone(), queued.clone());
        Box::pin(async move {
            let epoch = store.current_epoch().unwrap_or_default();
            for (id, text, mode) in msgs {
                store.accept(message(id, text, mode, &epoch)).unwrap();
            }
            hook.offer(store.handout());
            *queued.lock().unwrap() = hook.queued();
        })
    })
}

/// The act that writes a `now` message `id` and hands it out while the module is told a prompt is open, so its interrupt flow claims it.
fn claim_by_the_flow(
    hook: &Arc<MessagesHook>,
    store: &Arc<MemoryStore>,
    id: &'static str,
) -> impl Fn() + Send + Sync + 'static {
    let (hook, store) = (hook.clone(), store.clone());
    move || {
        let epoch = store.current_epoch().unwrap_or_default();
        store.accept(message(id, FIRST, Mode::Now, &epoch)).unwrap();
        hook.pretend_prompt_open(true);
        hook.offer(store.handout());
    }
}

// ---- a store that holds one claim at a door ---------------------------------------------------------------------------------------

/// The server model behind a door: the claim of message `id` waits until the test opens the door ([`Door::open`]) and says it arrived.
struct Door {
    inner: Arc<MemoryStore>,
    id: String,
    arrived: watch::Sender<bool>,
    open: watch::Sender<bool>,
}

impl Door {
    fn new(inner: Arc<MemoryStore>, id: &str) -> Arc<Self> {
        Arc::new(Self {
            inner,
            id: id.to_string(),
            arrived: watch::channel(false).0,
            open: watch::channel(false).0,
        })
    }

    fn arrived(&self) -> bool {
        *self.arrived.borrow()
    }

    fn open(&self) {
        self.open.send_replace(true);
    }

    async fn until_arrived(&self) {
        let mut arrived = self.arrived.subscribe();
        let _ = tokio::time::timeout(Duration::from_secs(10), arrived.wait_for(|a| *a)).await;
    }
}

impl MessageStore for Door {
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
            if id == self.id {
                self.arrived.send_replace(true);
                let mut open = self.open.subscribe();
                let _ = open.wait_for(|o| *o).await;
            }
            self.inner.claim(id, epoch).await
        })
    }

    fn held<'a>(&'a self, epoch: &'a str) -> BoxFuture<'a, Result<Vec<Held>, StoreError>> {
        self.inner.held(epoch)
    }

    fn submitted<'a>(&'a self, id: &'a str, turn: u32) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.submitted(id, turn)
    }

    fn failed<'a>(
        &'a self,
        id: &'a str,
        reason: FailReason,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.failed(id, reason)
    }

    fn release<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.release(id)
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
        state: harness_protocol::messages::FetchStageState,
        detail: Option<String>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.fetch_staged(id, state, detail)
    }

    fn fetch_stage(&self, id: &str) -> Option<harness_protocol::messages::MessageFetchStage> {
        self.inner.fetch_stage(id)
    }
}

/// A whole run whose message module talks to the server model through a [`Door`] for message `id`.
struct Gated {
    d: Direct,
    store: Arc<MemoryStore>,
    door: Arc<Door>,
    hook: Arc<MessagesHook>,
}

impl Gated {
    async fn start(prompt: &str, id: &str) -> Self {
        let d = Direct::start(Opts {
            prompt: prompt.to_string(),
            engine_env: env(&[]),
            edit_cfg: cfg(),
            timeout_s: 120,
            ..Opts::default()
        })
        .await;
        let store = MemoryStore::new();
        let door = Door::new(store.clone(), id);
        let hook = MessagesHook::new(door.clone(), quick());
        Self {
            d,
            store,
            door,
            hook,
        }
    }

    /// The run, with the message module first and the test's module after it.
    fn run(&self, last: Arc<At>) -> JoinHandle<InvocationResponse> {
        let deps = Deps {
            hooks: Some(Hooks::new(vec![
                self.hook.clone() as Arc<dyn DirectHook>,
                last as Arc<dyn DirectHook>,
            ])),
            ..Deps::default()
        };
        let (app, req) = (self.d.app.clone(), self.d.req.clone());
        tokio::spawn(async move { agentd::direct::run_with(&app, req, &deps).await })
    }

    /// At the question of the first prompt: the interrupt flow claims a `now` message `m1`; the act returns when that claim is at the door
    /// (the flow holds the gate of the interrupts while it waits there).
    fn claim_at_the_door(&self) -> Arc<At> {
        let claim = Arc::new(claim_by_the_flow(&self.hook, &self.store, "m1"));
        let door = self.door.clone();
        At::first_prompt(Arc::new(move |_session| {
            let (claim, door) = (claim.clone(), door.clone());
            Box::pin(async move {
                claim();
                door.until_arrived().await;
            })
        }))
    }
}

// ---- ruling 1: the first prompt carries a waiting message of either mode ---------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_lone_now_message_stored_before_the_first_session_goes_out_in_the_first_prompt_once()
 {
    let w = World::start(&long_task(), &[], quick(), &pid_dir()).await;
    w.store.accept(message("m1", FIRST, Mode::Now, "")).unwrap();
    let run = w.run();
    w.pump();
    let resp = run.await.unwrap();
    w.assert_serial();
    let log = w.log();
    assert_eq!(
        w.d.prompts_received(),
        [carrying(&long_task(), FIRST)],
        "the first prompt carries the message, once: {resp:?}\n{:?}\n{log}",
        w.store.calls()
    );
    assert_eq!(
        w.store.state("m1"),
        Some(State::Delivered { turn: 1 }),
        "{:?}",
        w.store.history("m1")
    );
    assert_eq!(
        calls_of(&w.store, "submitted m1"),
        1,
        "{:?}",
        w.store.calls()
    );
    assert_eq!(w.hook.stats().interrupts, 0, "no interrupt: {log}");
    assert_eq!(cancels(&log), 0, "no session/cancel: {log}");
    assert_eq!(
        notices(&w.d, "m1"),
        0,
        "no notice: the message was not held back"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_now_message_whose_notice_is_queued_before_the_question_goes_out_in_the_first_prompt_once()
 {
    let w = World::start(&long_task(), &[], quick(), &pid_dir()).await;
    w.store.accept(message("m1", FIRST, Mode::Now, "")).unwrap();
    // Before the message module is asked: the session is reported and the notice handed out, as an events response does.
    let queued = Arc::new(Mutex::new(Vec::new()));
    let (hook, store, seen) = (w.hook.clone(), w.store.clone(), queued.clone());
    let at = At::first_prompt(Arc::new(move |session| {
        let (hook, store, seen) = (hook.clone(), store.clone(), seen.clone());
        Box::pin(async move {
            store.report_epoch(&session, 1).await.unwrap();
            hook.on_controls(&notice_controls(&store.handout()));
            *seen.lock().unwrap() = hook.queued();
        })
    }));
    let run = w.run_around(vec![at], Vec::new());
    let resp = run.await.unwrap();
    w.assert_serial();
    assert_eq!(
        *queued.lock().unwrap(),
        ["m1"],
        "TRIGGER PRESENT: the notice is in the module's queue before the question"
    );
    let log = w.log();
    assert_eq!(
        w.d.prompts_received(),
        [carrying(&long_task(), FIRST)],
        "{resp:?}\n{:?}\n{log}",
        w.store.calls()
    );
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 1 }));
    assert_eq!(w.hook.stats().interrupts, 0);
    assert_eq!(cancels(&log), 0, "{log}");
    assert_eq!(notices(&w.d, "m1"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1493_two_now_messages_before_the_start_go_out_in_the_first_prompt_and_by_an_interrupt_of_it()
 {
    let w = World::start(&long_task(), &[], quick(), &pid_dir()).await;
    w.store.accept(message("m1", FIRST, Mode::Now, "")).unwrap();
    w.store
        .accept(message("m2", SECOND, Mode::Now, ""))
        .unwrap();
    let run = w.run();
    w.pump();
    let resp = run.await.unwrap();
    w.assert_serial();
    let log = w.log();
    assert_eq!(
        w.d.prompts_received(),
        [carrying(&long_task(), FIRST), SECOND.to_string()],
        "the first in the first prompt, the second by an interrupt of it: {resp:?}\n{:?}\n{log}",
        w.store.calls()
    );
    assert!(log.contains("stop=cancelled"), "{log}");
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 1 }));
    assert_eq!(w.store.state("m2"), Some(State::Delivered { turn: 2 }));
    assert_eq!(w.hook.stats().interrupts, 1, "{log}");
    assert_eq!(cancels(&log), 1, "{log}");
    assert_eq!(notices(&w.d, "m1") + notices(&w.d, "m2"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_now_and_a_next_before_the_start_the_now_goes_first_and_the_next_at_the_turn_end() {
    let w = World::start(&task(1_500), &[], quick(), &pid_dir()).await;
    w.store.accept(message("m1", FIRST, Mode::Now, "")).unwrap();
    w.store
        .accept(message("m2", SECOND, Mode::Next, ""))
        .unwrap();
    let run = w.run();
    w.pump();
    let resp = run.await.unwrap();
    w.assert_serial();
    let log = w.log();
    assert_eq!(
        w.d.prompts_received(),
        [carrying(&task(1_500), FIRST), SECOND.to_string()],
        "{resp:?}\n{:?}\n{log}",
        w.store.calls()
    );
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 1 }));
    assert_eq!(w.store.state("m2"), Some(State::Delivered { turn: 2 }));
    assert_eq!(cancels(&log), 0, "a next message interrupts nothing: {log}");
}

// ---- ruling 2: a `now` message that waits when a prompt opens interrupts that prompt ----------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_now_message_after_the_question_and_before_the_first_prompt_interrupts_it_once() {
    let w = World::start(&long_task(), &[], quick(), &pid_dir()).await;
    let queued = Arc::new(Mutex::new(Vec::new()));
    let at = At::first_prompt(hand_out(
        &w.hook,
        &w.store,
        &[("m1", FIRST, Mode::Now)],
        queued.clone(),
    ));
    let run = w.run_around(Vec::new(), vec![at]);
    let resp = run.await.unwrap();
    w.assert_serial();
    assert_eq!(
        *queued.lock().unwrap(),
        ["m1"],
        "TRIGGER PRESENT: the message waits in the queue after the question and before the prompt"
    );
    one_interrupt_one_delivery(&w.d, &w.store, &w.hook, &long_task(), &resp);
}

/// The order of a claim and the prompt, one: the interrupt flow's claim of a `now` message is published to `ready` just before the first
/// prompt's `PromptSent` (the flow found no prompt open and left the message in `ready`).
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_claim_published_to_ready_just_before_the_prompt_sent_interrupts_once() {
    let w = World::start(&long_task(), &[], quick(), &pid_dir()).await;
    let claim = Arc::new(claim_by_the_flow(&w.hook, &w.store, "m1"));
    let log = w.d.log.clone();
    let at = At::first_prompt(Arc::new(move |_session| {
        let (claim, log) = (claim.clone(), log.clone());
        Box::pin(async move {
            claim();
            published(&log, "m1").await;
        })
    }));
    let run = w.run_around(Vec::new(), vec![at]);
    let resp = run.await.unwrap();
    w.assert_serial();
    assert!(
        w.d.log
            .lines()
            .iter()
            .any(|l| l.contains("message m1 claimed; no prompt was open")),
        "TRIGGER PRESENT: the claim was published before the prompt went out: {:#?}",
        w.d.log.lines()
    );
    one_interrupt_one_delivery(&w.d, &w.store, &w.hook, &long_task(), &resp);
}

/// Waits (bounded) for the line the interrupt flow writes once its claim is in `ready`.
async fn published(log: &Arc<MemoryLog>, id: &str) {
    let want = format!("message {id} claimed;");
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end && !log.lines().iter().any(|l| l.contains(&want)) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The order of a claim and the prompt, two: the claim waits at the door until the first prompt is open, so it is published to `ready`
/// after the prompt's `PromptSent`.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_claim_published_to_ready_just_after_the_prompt_sent_interrupts_once() {
    let g = Gated::start(&long_task(), "m1").await;
    let run = g.run(g.claim_at_the_door());
    until(
        "the claim at the door and the first prompt open",
        30,
        || g.door.arrived() && g.d.fake_engine_log().matches("prompt-open").count() == 1,
        || g.d.fake_engine_log(),
    )
    .await;
    // TRIGGER PRESENT: the first prompt is open and the claim is still out.
    assert_eq!(g.store.state("m1"), Some(State::Pending));
    g.door.open();
    let resp = run.await.unwrap();
    one_interrupt_one_delivery(&g.d, &g.store, &g.hook, &long_task(), &resp);
}

fn one_interrupt_one_delivery(
    d: &Direct,
    store: &MemoryStore,
    hook: &MessagesHook,
    task: &str,
    resp: &InvocationResponse,
) {
    let log = d.fake_engine_log();
    assert_eq!(
        d.prompts_received(),
        [task.to_string(), FIRST.to_string()],
        "the first prompt opens, is interrupted, and the message is the next prompt: {resp:?}\n{:?}\n{log}\n{:#?}",
        store.calls(),
        d.log.lines()
    );
    assert!(log.contains("stop=cancelled"), "{log}");
    assert_eq!(cancels(&log), 1, "one interrupt: {log}");
    assert_eq!(hook.stats().interrupts, 1);
    assert_eq!(store.state("m1"), Some(State::Delivered { turn: 2 }));
    assert_eq!(
        calls_of(store, "claim m1 "),
        1,
        "claimed once: {:?}",
        store.calls()
    );
    assert_eq!(
        calls_of(store, "submitted m1 "),
        1,
        "delivered once: {:?}",
        store.calls()
    );
    assert_eq!(
        notices(d, "m1"),
        0,
        "the message did interrupt: the user is told nothing else"
    );
}

/// Pins what stays: the turn ends by itself while the job of its prompt waits for the gate (the interrupt flow's claim is at the door).
/// The message goes out once, at the turn end, and nothing is cancelled afterwards, not even the prompt that carries it.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_turn_that_ends_while_the_job_waits_for_the_gate_sends_the_message_once_at_the_turn_end()
 {
    let g = Gated::start(&task(300), "m1").await;
    let at = g.claim_at_the_door();
    let run = g.run(at.clone());
    // The message module hears the answer first (it stands before the test's module), so no cancel can hit this prompt any more.
    until(
        "agentd to read the answer of the first prompt while the claim is at the door",
        30,
        || g.door.arrived() && at.replied.load(Ordering::SeqCst),
        || g.d.fake_engine_log(),
    )
    .await;
    assert_eq!(g.store.state("m1"), Some(State::Pending));
    g.door.open();
    let resp = run.await.unwrap();
    let log = g.d.fake_engine_log();
    assert_eq!(
        g.d.prompts_received(),
        [task(300), FIRST.to_string()],
        "{resp:?}\n{:?}\n{log}",
        g.store.calls()
    );
    assert_eq!(cancels(&log), 0, "nothing is cancelled: {log}");
    assert_eq!(g.hook.stats().interrupts, 0);
    assert_eq!(g.store.state("m1"), Some(State::Delivered { turn: 2 }));
    assert_eq!(
        calls_of(&g.store, "submitted m1 "),
        1,
        "{:?}",
        g.store.calls()
    );
    assert_eq!(
        notices(&g.d, "m1"),
        1,
        "told once that it did not interrupt"
    );
}

// ---- the caps, the review round, the user's cancel, another session ---------------------------------------------------------------

/// With no interrupt allowed the message cuts nothing: it goes out at the turn end and the user is told once.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_with_no_interrupt_allowed_the_message_goes_out_at_the_turn_end_told_once() {
    let mut s = quick();
    s.interrupts = 0;
    let w = World::start(&task(3_000), &[], s, &pid_dir()).await;
    let queued = Arc::new(Mutex::new(Vec::new()));
    let at = At::first_prompt(hand_out(
        &w.hook,
        &w.store,
        &[("m1", FIRST, Mode::Now)],
        queued,
    ));
    let run = w.run_around(Vec::new(), vec![at]);
    let resp = run.await.unwrap();
    w.assert_serial();
    let log = w.log();
    assert_eq!(
        w.d.prompts_received(),
        [task(3_000), FIRST.to_string()],
        "{resp:?}\n{log}"
    );
    assert_eq!(cancels(&log), 0, "{log}");
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 2 }));
    assert_eq!(notices(&w.d, "m1"), 1, "told once: {:#?}", w.d.log.lines());
    assert!(
        w.d.log
            .lines()
            .iter()
            .any(|l| l
                .contains("message m1 cannot interrupt (the 0 interrupts of the run are spent)")),
        "the job looked and said why: {:#?}",
        w.d.log.lines()
    );
}

/// With the run's one interrupt spent on the first message, the second cannot interrupt the prompt of the first: it goes out after it,
/// told once.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_with_the_interrupts_spent_the_message_goes_out_at_the_turn_end_told_once() {
    let mut s = quick();
    s.interrupts = 1;
    let w = World::start(&long_task(), &[], s, &pid_dir()).await;
    let queued = Arc::new(Mutex::new(Vec::new()));
    let at = At::first_prompt(hand_out(
        &w.hook,
        &w.store,
        &[("m1", LONG_REDIRECT, Mode::Now), ("m2", SECOND, Mode::Now)],
        queued,
    ));
    let run = w.run_around(Vec::new(), vec![at]);
    let resp = run.await.unwrap();
    w.assert_serial();
    let log = w.log();
    assert_eq!(
        w.d.prompts_received(),
        [long_task(), LONG_REDIRECT.to_string(), SECOND.to_string()],
        "m1 interrupts the first prompt; m2 goes out after m1's prompt: {resp:?}\n{log}"
    );
    assert_eq!(
        cancels(&log),
        1,
        "the one interrupt the run may make: {log}"
    );
    assert_eq!(w.hook.stats().interrupts, 1);
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 2 }));
    assert_eq!(w.store.state("m2"), Some(State::Delivered { turn: 3 }));
    assert_eq!(notices(&w.d, "m1"), 0);
    assert_eq!(notices(&w.d, "m2"), 1, "{:#?}", w.d.log.lines());
}

/// Pins what stays: a `now` message that waits when the review round's prompt opens does not cut the round; it goes out after it.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_the_review_rounds_prompt_is_not_interrupted() {
    let w = World::start_scenario_opts(
        Opts {
            prompt: directive(r#"{"work_ms": 200, "say": "DONE: the work is finished."}"#),
            engine_env: env(&[("FAKE_ACP_CLINE_WORK_MS", "1500")]),
            edit_cfg: Some(Box::new(|c: &mut agentd::config::Config| {
                if let Some(edit) = cfg() {
                    edit(c);
                }
                c.direct.review_round = true;
                c.direct.review_guard = Duration::from_secs(60);
            })),
            timeout_s: 900,
            ..Opts::default()
        },
        quick(),
        &pid_dir(),
    )
    .await;
    let queued = Arc::new(Mutex::new(Vec::new()));
    let at = At::before_round(hand_out(
        &w.hook,
        &w.store,
        &[("m1", FIRST, Mode::Now)],
        queued.clone(),
    ));
    let run = w.run_around(Vec::new(), vec![at]);
    let resp = run.await.unwrap();
    w.assert_serial();
    assert_eq!(
        *queued.lock().unwrap(),
        ["m1"],
        "TRIGGER PRESENT: the message waits when the round's prompt opens"
    );
    let log = w.log();
    let p = w.d.prompts_received();
    assert_eq!(
        p.len(),
        3,
        "the task, the round and the message: {p:#?}\n{resp:?}"
    );
    assert!(p[1].starts_with(REVIEW_START), "{p:#?}");
    assert_eq!(p[2], FIRST);
    assert_eq!(cancels(&log), 0, "the round is not cut: {log}");
    assert_eq!(w.hook.stats().interrupts, 0);
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 3 }));
}

/// Pins what stays: after the user's cancel a `now` message that waits when the prompt opens is neither claimed nor sent, and nothing
/// is interrupted for it.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_nothing_is_claimed_or_interrupted_after_the_users_cancel() {
    let w = World::start(&long_task(), &[], quick(), &pid_dir()).await;
    let (hook, store, canceller) = (w.hook.clone(), w.store.clone(), w.canceller.clone());
    let at = At::first_prompt(Arc::new(move |_session| {
        let (hook, store, canceller) = (hook.clone(), store.clone(), canceller.clone());
        Box::pin(async move {
            let epoch = store.current_epoch().unwrap_or_default();
            store
                .accept(message("m1", FIRST, Mode::Now, &epoch))
                .unwrap();
            hook.offer(store.handout());
            canceller.cancel();
        })
    }));
    let run = w.run_around(Vec::new(), vec![at]);
    let resp = run.await.unwrap();
    assert_eq!(
        calls_of(&w.store, "claim m1"),
        0,
        "{:?}\n{resp:?}",
        w.store.calls()
    );
    assert_eq!(w.hook.stats().interrupts, 0);
    assert!(
        !w.store
            .history("m1")
            .iter()
            .any(|s| matches!(s, State::Delivered { .. } | State::Dispatching)),
        "{:?}",
        w.store.history("m1")
    );
    assert!(
        w.d.prompts_received().iter().all(|p| !p.contains(FIRST)),
        "{:?}",
        w.d.prompts_received()
    );
}

/// Pins what stays: a message this agentd holds from another session is given back at the question of the first prompt and never sent,
/// and the line of ruling 3 is not written for it.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_message_claimed_in_another_session_is_given_back_at_the_first_prompt() {
    let w = World::start(&task(100), &[], quick(), &pid_dir()).await;
    w.store.report_epoch("s-old", 1).await.unwrap();
    w.store
        .accept(message("m1", FIRST, Mode::Now, "s-old"))
        .unwrap();
    assert!(matches!(
        w.store.claim("m1", "s-old").await.unwrap(),
        ClaimOutcome::Claimed(_)
    ));
    let run = w.run();
    let resp = run.await.unwrap();
    assert_eq!(w.d.prompts_received(), [task(100)], "{resp:?}");
    let history = w.store.history("m1");
    assert!(
        history.contains(&State::Held),
        "given back and held: {history:?}"
    );
    assert!(
        !history.iter().any(|s| matches!(s, State::Delivered { .. })),
        "{history:?}"
    );
    assert_eq!(calls_of(&w.store, "release m1"), 1, "{:?}", w.store.calls());
    assert!(
        !w.d.log
            .lines()
            .iter()
            .any(|l| l.contains("claimed before the first prompt")),
        "{:#?}",
        w.d.log.lines()
    );
}

// ---- ruling 3: the line of a claim before the first prompt ------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1493_the_claim_before_the_first_prompt_is_logged_with_its_id_and_mode() {
    let w = World::start(&task(100), &[], quick(), &pid_dir()).await;
    w.store.accept(message("m1", FIRST, Mode::Now, "")).unwrap();
    let run = w.run();
    run.await.unwrap();
    let lines = w.d.log.lines();
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.as_str()
                == "direct messages: message m1 (now) was claimed before the first prompt")
            .count(),
        1,
        "{lines:#?}"
    );
}

/// Ruling 1: a `now` message the interrupt flow claimed and left in `ready` before the question of the first prompt (no prompt was open
/// to cut) goes out in the first prompt, once, with no interrupt and no notice: the first prompt takes `ready` first.
#[tokio::test(flavor = "multi_thread")]
async fn i1493_a_now_message_in_ready_before_the_question_goes_out_in_the_first_prompt() {
    let w = World::start(&long_task(), &[], quick(), &pid_dir()).await;
    let claim = Arc::new(claim_by_the_flow(&w.hook, &w.store, "m1"));
    let log = w.d.log.clone();
    let store = w.store.clone();
    let at = At::first_prompt(Arc::new(move |session| {
        let (claim, log, store) = (claim.clone(), log.clone(), store.clone());
        Box::pin(async move {
            // The session is reported first, as the module does before it claims, so the message is written to it.
            store.report_epoch(&session, 1).await.unwrap();
            claim();
            published(&log, "m1").await;
        })
    }));
    // The test's module is asked first: the claim is in `ready` before the message module's question.
    let run = w.run_around(vec![at], Vec::new());
    let resp = run.await.unwrap();
    w.assert_serial();
    assert!(
        w.d.log
            .lines()
            .iter()
            .any(|l| l.contains("message m1 claimed; no prompt was open")),
        "TRIGGER PRESENT: the claim is in `ready` before the question: {:#?}",
        w.d.log.lines()
    );
    let log = w.log();
    assert_eq!(
        w.d.prompts_received(),
        [carrying(&long_task(), FIRST)],
        "{resp:?}\n{:?}\n{log}",
        w.store.calls()
    );
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 1 }));
    assert_eq!(calls_of(&w.store, "claim m1 "), 1, "{:?}", w.store.calls());
    // The module knows a message is waiting, so it asks no claim without an id before the first prompt.
    assert_eq!(calls_of(&w.store, "held "), 0, "{:?}", w.store.calls());
    assert_eq!(w.hook.stats().interrupts, 0);
    assert_eq!(cancels(&log), 0, "{log}");
    assert_eq!(notices(&w.d, "m1"), 0);
}
