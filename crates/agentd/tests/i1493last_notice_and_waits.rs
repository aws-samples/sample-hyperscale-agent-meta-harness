//! The last points of the review of issue 1493. The notice of a `now` message that could not interrupt is never lost to a turn end that
//! takes the message at the same moment. A question that failed all its tries is asked again by the job of the next prompt. A `next`
//! message the second question takes stays claimed and goes out once, also when a turn end claims it at the same moment. The user's cancel
//! during the wait for a model switch stops the message, and that wait has a maximum and says when no switch came. The rules that keep a
//! message with the path that took it have tests of their own: `Queue::adopt` before a hand-out, and the three looks at what another path
//! carries (a claim that comes back, a claim that failed, and the take-over of a claim whose answer was lost).
//!
//! The rig of `i1493fix_late_hand_out.rs` (whole runs of the real module in the real driver, a store with doors), and for the notice the
//! module as a hook with a log that holds the writer of one line: the order of two steps is set by a door, never by a pause.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;
use crate::i1493fix_late_hand_out::{
    Doors, FIRST, LONG, Probe, Rig, calls_of, cancels, capture_before_the_question, carrying,
    count, message, notices, one_delivery_nothing_cut, task, until,
};

use agentd::acp::Watched;
use agentd::direct::classify::{PromptDone, RawEnd, classify};
use agentd::direct::hooks::{
    DirectHook, DriverCtl, Event, PromptReplied, PromptSent, SessionStarted, TurnEnd, TurnVote,
};
use agentd::direct::messages::{
    ClaimOutcome, FailReason, MemoryStore, MessageStore, MessagesHook, Mode, Notice, Op, Queue,
    Settings, State, Wiring, WithdrawRefused,
};
use agentd::direct::retry::RESUME_PROMPT;
use agentd::logging::{LogSink, MemoryLog};
use direct_messages_world::*;
use direct_support::Opts;
use harness_protocol::api::internal::PendingControl;
use harness_protocol::common::Usage;
use harness_protocol::runtime::InvocationResponse;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// The goal loop's continuation, at work for three seconds: a prompt that a waiting message can interrupt.
const CONTINUE_LONG: &str = r#"Go on with the task. @fake{"work_ms": 3000}"#;
const NO_SWITCH: &str = "no model switch came";

// ---- the notice of a message that could not interrupt --------------------------------------------------------------------------------

/// A log that holds the writer of the first line with `at` until the test opens it (bounded, so a failed test ends). The interrupt flow
/// writes that line between the step that puts its message in `ready` and whatever it does after it.
#[derive(Debug)]
struct DoorLog {
    lines: Arc<MemoryLog>,
    at: &'static str,
    arrived: AtomicBool,
    open: Mutex<bool>,
    opened: Condvar,
}

impl DoorLog {
    fn new(at: &'static str) -> Arc<Self> {
        Arc::new(Self {
            lines: MemoryLog::new(),
            at,
            arrived: AtomicBool::new(false),
            open: Mutex::new(false),
            opened: Condvar::new(),
        })
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }
}

impl LogSink for DoorLog {
    fn line(&self, s: &str) {
        self.lines.line(s);
        if s.contains(self.at) && !self.arrived.swap(true, Ordering::SeqCst) {
            let open = self.open.lock().unwrap();
            let _ = self
                .opened
                .wait_timeout_while(open, Duration::from_secs(30), |o| !*o)
                .unwrap();
        }
    }
}

/// The module as a hook, with no driver: session `s1`, the store behind doors, the log with its door.
struct Hooked {
    hook: Arc<MessagesHook>,
    store: Arc<MemoryStore>,
    doors: Arc<Doors>,
    log: Arc<DoorLog>,
    _cancel: watch::Sender<bool>,
}

impl Hooked {
    async fn start() -> Self {
        let store = MemoryStore::new();
        let doors = Doors::new(store.clone());
        let hook = MessagesHook::new(doors.clone(), Settings::for_tests());
        let log = DoorLog::new("message m1 claimed; ");
        let (cancel, rx) = watch::channel(false);
        hook.bind(Wiring::new(DriverCtl::new(), rx, log.clone()));
        hook.on_event(&Event::SessionStarted(SessionStarted {
            session_id: "s1",
            number: 1,
            response: &serde_json::json!({}),
            cwd: "/w",
            trigger: None,
        }));
        hook.flush().await;
        Self {
            hook,
            store,
            doors,
            log,
            _cancel: cancel,
        }
    }

    /// A `now` message is handed out while the module is told a prompt is open: its interrupt flow claims it.
    fn hand_out_now(&self) {
        self.store
            .accept(message("m1", FIRST, Mode::Now, "s1"))
            .unwrap();
        self.hook.pretend_prompt_open(true);
        self.hook.offer(self.store.handout());
    }

    fn sent(&self, no: u32) {
        self.hook.on_event(&Event::PromptSent(PromptSent {
            no,
            session_id: "s1",
            text: "the task",
            origin: None,
        }));
    }

    fn replied(&self, no: u32) {
        self.hook.on_event(&Event::PromptReplied(PromptReplied {
            no,
            session_id: "s1",
            stop_reason: Some("end_turn"),
            usage: Some(Usage {
                input_tokens: 10,
                output_tokens: 5,
                ..Usage::default()
            }),
            error: None,
        }));
    }

    async fn turn_end(&self) -> TurnVote {
        let raw = RawEnd {
            watched: Watched::Done(Ok(PromptDone {
                stop_reason: "end_turn".into(),
                usage: None,
            })),
            cancel_sent: false,
            message: "I made the change.".into(),
            setup_error: None,
        };
        let classified = classify(&raw);
        self.hook
            .on_turn_end(&TurnEnd {
                n: 1,
                session_id: Some("s1"),
                session: 1,
                raw: &raw,
                classified: &classified,
                files_changed: Some(1),
                interrupted: false,
                engine_working: false,
                time_left: Duration::from_secs(10_000),
                tool_calls: 2,
            })
            .await
    }

    /// The flow stands between the message in `ready` and its next step; a turn end takes the message now, and the flow goes on after it.
    async fn turn_end_between_the_two_steps(&self) {
        until(
            "the flow to stand at the line it writes once the message is in `ready`",
            20,
            || self.log.arrived.load(Ordering::SeqCst),
            || format!("{:#?}", self.log.lines.lines()),
        )
        .await;
        let vote = self.turn_end().await;
        self.log.open();
        assert_eq!(
            vote,
            TurnVote::Prompt(FIRST.to_string()),
            "TRIGGER PRESENT: the turn end took the message while the flow stood at the door"
        );
        let told = self
            .log
            .lines
            .lines()
            .iter()
            .filter(|l| l.contains("message m1: could not interrupt; delivered after this turn"))
            .count();
        assert_eq!(
            told,
            1,
            "told once that it did not interrupt: {:#?}",
            self.log.lines.lines()
        );
    }
}

/// No prompt is open any more when the claim of the interrupt comes back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn i1493last_a_turn_end_between_ready_and_the_notice_tells_the_user_when_no_prompt_is_open() {
    let h = Hooked::start().await;
    h.hand_out_now();
    h.turn_end_between_the_two_steps().await;
}

/// Another prompt than the one the interrupt was aimed at is the latest when the claim comes back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn i1493last_a_turn_end_between_ready_and_the_notice_tells_the_user_when_a_later_prompt_came()
{
    let h = Hooked::start().await;
    h.doors.hold_claim("m1", false);
    h.sent(1);
    h.hand_out_now();
    until(
        "the claim of the interrupt to be out",
        20,
        || h.doors.claim.arrived(),
        || format!("{:#?}", h.log.lines.lines()),
    )
    .await;
    h.replied(1);
    h.sent(2);
    h.replied(2);
    h.doors.claim.open();
    h.turn_end_between_the_two_steps().await;
    assert!(
        h.log
            .lines
            .lines()
            .iter()
            .any(|l| l.contains("message m1 claimed; a later prompt is open")),
        "TRIGGER PRESENT: {:#?}",
        h.log.lines.lines()
    );
}

// ---- the question that failed all its tries --------------------------------------------------------------------------------------------

/// The question before the first prompt claims the message and its answer is lost; the job of the first prompt asks and every try fails; a
/// module continues the run at the first turn end, as the goal loop does. The job of the second prompt asks again and the message
/// interrupts that prompt. Before, only the seal asked, after the whole second turn.
#[tokio::test(flavor = "multi_thread")]
async fn i1493last_a_question_that_failed_all_its_tries_is_asked_again_by_the_next_prompts_job() {
    let s = quick();
    let tries = usize::try_from(s.retries).unwrap();
    let r = Rig::start(&task(1_500), s).await;
    r.store.accept(message("m1", FIRST, Mode::Now, "")).unwrap();
    r.store.lose_response(Op::Claim, 1);
    r.doors.refuse_helds_to(1 + tries);
    let first_end = Arc::new(AtomicBool::new(false));
    let continuing = Arc::new(Probe {
        turn_end: Some(Arc::new(move || {
            if first_end.swap(true, Ordering::SeqCst) {
                TurnVote::Done
            } else {
                TurnVote::Prompt(CONTINUE_LONG.to_string())
            }
        })),
        ..Probe::default()
    });
    let run = r.run(vec![continuing], Vec::new());
    let resp = run.await.unwrap();
    assert!(
        r.lines()
            .iter()
            .any(|l| l.contains("asking what the agent holds failed")),
        "TRIGGER PRESENT: the job of the first prompt got no answer: {}",
        r.why()
    );
    assert_eq!(
        r.d.prompts_received(),
        [task(1_500), CONTINUE_LONG.to_string(), FIRST.to_string()],
        "{resp:?}\n{}",
        r.why()
    );
    assert_eq!(
        cancels(&r.engine_log()),
        1,
        "the message interrupts the second prompt: {}",
        r.why()
    );
    assert_eq!(r.hook.stats().interrupts, 1);
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 3 }));
    assert_eq!(calls_of(&r.store, "submitted m1 "), 1, "{}", r.why());
    assert_eq!(
        calls_of(&r.store, "release m1"),
        0,
        "a now message stays claimed for the interrupt: {}",
        r.why()
    );
}

// ---- a `next` message the second question took stays claimed --------------------------------------------------------------------------

/// The user's words of a `next` message whose own prompt works for a second.
const WORKING: &str = r#"Also keep the red record @fake{"work_ms": 1000}"#;
const TAKEN_OVER: &str = "message m1 was claimed and its answer lost; it is taken over";

/// Which of the two claims of the same message is answered first.
#[derive(Clone, Copy, PartialEq, Eq)]
enum First {
    Question,
    TurnEnd,
}

/// The question before the first prompt never reaches the store, so the job of the first prompt asks again, and that claim without an id
/// takes the waiting `next` message `m1`; its answer waits at a door. A hand-out read before queues `m1`, the first turn ends, and the turn
/// end claims `m1` by its id: the store answers `Claimed` again, and that answer waits at a door too. The doors open in the order `first`
/// says. The acknowledgement of the prompt that carries `m1` waits at a door until that prompt is open. The message goes out once, is
/// reported delivered, never waits again, and the run closes with one normal seal.
async fn the_question_and_the_turn_end_claim_the_same_message(first: First) {
    let mut s = quick();
    // The two claims stand at their doors for longer than the first turn lasts.
    s.store_timeout = Duration::from_secs(20);
    let r = Rig::start(&task(1_000), s).await;
    r.store
        .accept(message("m1", WORKING, Mode::Next, ""))
        .unwrap();
    r.store.fail(Op::Claim, 1);
    r.doors.hold_answers();
    r.doors.hold_held_from(2);
    r.doors.hold_claim("m1", false);
    r.doors.hold_submitted("m1");
    let kept = Arc::new(Mutex::new(Vec::new()));
    let before = Arc::new(capture_before_the_question(&r.store, kept.clone()));
    let run = r.run(vec![before], Vec::new());
    until(
        "the first prompt to be open and the answer of its job's question to be out",
        30,
        || count(&r.engine_log(), "prompt-open") >= 1 && r.doors.held.arrived(),
        || r.why(),
    )
    .await;
    r.hook.offer(kept.lock().unwrap().clone());
    until(
        "the answer of the turn end's claim to be out",
        30,
        || r.doors.claim.arrived(),
        || r.why(),
    )
    .await;
    assert_eq!(
        (
            calls_of(&r.store, "held "),
            calls_of(&r.store, "claim m1 "),
            r.store.state("m1")
        ),
        (2, 1, Some(State::Dispatching)),
        "TRIGGER PRESENT: the question and the turn end hold the same claim: {}",
        r.why()
    );
    if first == First::Question {
        r.doors.held.open();
        until(
            "the job to take the message over",
            30,
            || r.lines().iter().any(|l| l.contains(TAKEN_OVER)),
            || r.why(),
        )
        .await;
    }
    r.doors.claim.open();
    until(
        "the prompt of the message to be open",
        30,
        || count(&r.engine_log(), "prompt-open") >= 2,
        || r.why(),
    )
    .await;
    r.doors.held.open();
    r.doors.submitted.open();
    let resp = run.await.unwrap();
    one_delivery_nothing_cut(&r, &resp, &[task(1_000), WORKING.to_string()], 2);
    assert_eq!(
        r.lines().iter().any(|l| l.contains(TAKEN_OVER)),
        first == First::Question,
        "the question takes the message only when it is answered first: {}",
        r.why()
    );
    assert_eq!(
        r.store.history("m1"),
        [
            State::Accepted,
            State::Pending,
            State::Dispatching,
            State::Delivered { turn: 2 }
        ],
        "a message that was sent never waits again: {}",
        r.why()
    );
    let seals: Vec<String> = r
        .store
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("seal "))
        .collect();
    assert!(
        seals.len() == 1 && seals[0].ends_with(" normal") && !r.store.admission_open(),
        "one normal seal closes the run: {seals:?}\n{}",
        r.why()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1493drop_a_next_message_the_question_and_the_turn_end_claim_is_delivered_once_when_the_question_is_answered_first()
 {
    the_question_and_the_turn_end_claim_the_same_message(First::Question).await;
}

/// Pins what stays: with the turn end answered first, the question finds a message that is on its way.
#[tokio::test(flavor = "multi_thread")]
async fn i1493drop_a_next_message_the_question_and_the_turn_end_claim_is_delivered_once_when_the_turn_end_is_answered_first()
 {
    the_question_and_the_turn_end_claim_the_same_message(First::TurnEnd).await;
}

/// The limit of the second question, and the order of the messages: the `next` message it took waits in `ready` and cannot be withdrawn
/// while the first turn runs; at the end of that turn it goes out before a message that waits in the queue.
#[tokio::test(flavor = "multi_thread")]
async fn i1493drop_a_next_message_in_ready_stays_claimed_and_goes_out_before_a_queued_one() {
    let r = Rig::start(&task(2_000), quick()).await;
    r.store
        .accept(message("m1", FIRST, Mode::Next, ""))
        .unwrap();
    r.store.fail(Op::Claim, 1);
    // At the first turn end, before the message module is asked: `m2` is sent and handed out.
    let handed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    // The user withdraws `m1` at that moment, the last one of the first turn.
    let withdrawn = Arc::new(Mutex::new(None));
    let (store, hook, named, asked) = (
        r.store.clone(),
        r.hook.clone(),
        handed.clone(),
        withdrawn.clone(),
    );
    let log = r.d.log.clone();
    let once = AtomicBool::new(false);
    let at_turn_end = Arc::new(Probe {
        turn_end: Some(Arc::new(move || {
            if !once.swap(true, Ordering::SeqCst) {
                // The turn end waits (bounded) for the take-over, so the order does not rest on how long the first turn works.
                tokio::task::block_in_place(|| {
                    let end = Instant::now() + Duration::from_secs(30);
                    while Instant::now() < end
                        && !log.lines().iter().any(|l| l.contains(TAKEN_OVER))
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                });
                let session = store.current_epoch().unwrap();
                store
                    .accept(message("m2", WORKING, Mode::Next, &session))
                    .unwrap();
                let notices = store.handout();
                *named.lock().unwrap() = notices.iter().map(|n| n.id.clone()).collect();
                hook.offer(notices);
                *asked.lock().unwrap() = Some(store.withdraw("m1"));
            }
            TurnVote::Done
        })),
        ..Probe::default()
    });
    let resp = r.run(vec![at_turn_end], Vec::new()).await.unwrap();
    assert!(
        r.lines().iter().any(|l| l.contains(TAKEN_OVER)),
        "TRIGGER PRESENT: the job of the first prompt took the message over: {}",
        r.why()
    );
    assert_eq!(
        *withdrawn.lock().unwrap(),
        Some(Err(WithdrawRefused::AlreadyDispatching)),
        "it cannot be withdrawn before the first turn has ended"
    );
    assert_eq!(
        r.d.prompts_received(),
        [task(2_000), FIRST.to_string(), WORKING.to_string()],
        "the message in `ready` goes first: {resp:?}\n{}",
        r.why()
    );
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 2 }));
    assert_eq!(r.store.state("m2"), Some(State::Delivered { turn: 3 }));
    assert_eq!(
        *handed.lock().unwrap(),
        ["m2"],
        "`m1` stays claimed for the whole first turn: {}",
        r.why()
    );
}

/// The other end of that limit: a `now` message that interrupts the first turn goes out first, so the `next` message the
/// second question took waits for the end of the turn after it and cannot be withdrawn before that either.
#[tokio::test(flavor = "multi_thread")]
async fn i1493drop_a_now_message_that_interrupts_the_first_turn_goes_before_the_next_message_in_ready()
 {
    let r = Rig::start(&task(15_000), quick()).await;
    r.store
        .accept(message("m1", FIRST, Mode::Next, ""))
        .unwrap();
    r.store.fail(Op::Claim, 1);
    let run = r.run(Vec::new(), Vec::new());
    until(
        "the first prompt to be open and its job to take the message over",
        15,
        || {
            count(&r.engine_log(), "prompt-open") >= 1
                && r.lines().iter().any(|l| l.contains(TAKEN_OVER))
        },
        || r.why(),
    )
    .await;
    let session = r.store.current_epoch().unwrap();
    r.store
        .accept(message("m2", LONG, Mode::Now, &session))
        .unwrap();
    r.hook.offer(r.store.handout());
    until(
        "the prompt of the now message to be open",
        30,
        || count(&r.engine_log(), "prompt-open") >= 2,
        || r.why(),
    )
    .await;
    assert_eq!(
        r.store.withdraw("m1"),
        Err(WithdrawRefused::AlreadyDispatching),
        "it stays claimed after the first turn: {}",
        r.why()
    );
    let resp = run.await.unwrap();
    assert_eq!(
        r.d.prompts_received(),
        [task(15_000), LONG.to_string(), FIRST.to_string()],
        "the now message goes first: {resp:?}\n{}",
        r.why()
    );
    assert_eq!(cancels(&r.engine_log()), 1, "{}", r.why());
    assert_eq!(r.store.state("m2"), Some(State::Delivered { turn: 2 }));
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 3 }));
}

// ---- a `now` message in the wait for a retry ----------------------------------------------------------------------------------------------

/// Pins what stays, for the user guide: a `now` message that arrives while the service waits to try a model call again is not added to that
/// try; it cancels the try once its prompt is open and goes out as a turn of its own.
#[tokio::test(flavor = "multi_thread")]
async fn i1493drop_a_now_message_in_the_wait_for_a_retry_cancels_that_try_and_goes_out_alone() {
    let prompt = directive(r#"{"fail_times": 1, "work_ms": 15000}"#);
    let r = Rig::with(
        Opts {
            prompt: prompt.clone(),
            // The retry's own prompt works long enough for the message to find it open on a busy machine.
            engine_env: env(&[("FAKE_ACP_CLINE_WORK_MS", "3000")]),
            edit_cfg: Some(Box::new(|c: &mut agentd::config::Config| {
                c.direct.provider_retries = 3;
                c.direct.engine_stop_resumes = 1;
                // Room for the hand-out before the retry is due.
                c.direct.provider_retry_pause = Duration::from_secs(4);
                c.direct.input_margin = Duration::ZERO;
                c.direct.input_min_window = Duration::from_secs(1);
            })),
            timeout_s: 120,
            ..Opts::default()
        },
        quick(),
    )
    .await;
    let run = r.run(Vec::new(), Vec::new());
    until(
        "agentd to wait for the retry",
        30,
        // The line agentd writes when it has read the failure: the engine logs its end before the answer leaves, so at the engine's line the
        // first prompt may still be open to an interrupt.
        || {
            r.lines()
                .iter()
                .any(|l| l.contains("provider failure: try 2 of 4 follows"))
        },
        || r.why(),
    )
    .await;
    let session = r.store.current_epoch().unwrap();
    r.store
        .accept(message("m1", FIRST, Mode::Now, &session))
        .unwrap();
    r.hook.offer(r.store.handout());
    assert_eq!(
        count(&r.engine_log(), "prompt-open"),
        1,
        "TRIGGER PRESENT: the message was handed out before the retry: {}",
        r.why()
    );
    let resp = run.await.unwrap();
    assert_eq!(
        r.d.prompts_received(),
        [prompt, RESUME_PROMPT.to_string(), FIRST.to_string()],
        "the retry goes out without the message: {resp:?}\n{}",
        r.why()
    );
    assert_eq!(
        cancels(&r.engine_log()),
        1,
        "the message cancels that try: {}",
        r.why()
    );
    assert_eq!(notices(&r.d, "m1"), 0, "{:#?}", r.lines());
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 3 }));
}

// ---- the wait for a model switch -------------------------------------------------------------------------------------------------------

/// A run with this events interval and a `now` message stored before its first session, which the question before the first prompt claims
/// with no hand-out, so it waits for the switch it may ask for.
async fn waiting_for_a_switch(events_every: Duration) -> Rig {
    let r = Rig::with(
        Opts {
            prompt: task(300),
            engine_env: env(&[]),
            edit_cfg: Some(Box::new(move |c: &mut agentd::config::Config| {
                if let Some(edit) = cfg() {
                    edit(c);
                }
                c.direct.events_every = events_every;
            })),
            timeout_s: 120,
            ..Opts::default()
        },
        quick(),
    )
    .await;
    r.store.accept(message("m1", FIRST, Mode::Now, "")).unwrap();
    r
}

fn wait_line(r: &Rig) -> Option<String> {
    r.lines()
        .into_iter()
        .find(|l| l.contains("message m1 waits for the model it may ask for"))
}

/// The run, up to the moment its message waits for a switch.
async fn run_to_the_wait(r: &Rig) -> JoinHandle<InvocationResponse> {
    let run = r.run(Vec::new(), Vec::new());
    until(
        "the message to wait for its switch",
        30,
        || wait_line(r).is_some(),
        || r.why(),
    )
    .await;
    run
}

/// The user cancels while the message waits for its switch: no prompt carries it and the close settles it as not sent.
#[tokio::test(flavor = "multi_thread")]
async fn i1493last_a_cancel_during_the_wait_for_a_switch_sends_no_message() {
    let r = waiting_for_a_switch(Duration::from_secs(4)).await;
    let run = run_to_the_wait(&r).await;
    r.canceller.deliver(&[PendingControl::Cancel]);
    let resp = run.await.unwrap();
    assert!(
        !r.store
            .history("m1")
            .iter()
            .any(|s| matches!(s, State::Delivered { .. })),
        "the message is not delivered after the cancel: {:?}\n{resp:?}\n{}",
        r.store.history("m1"),
        r.why()
    );
    assert!(
        r.d.prompts_received().iter().all(|p| !p.contains(FIRST)),
        "{:?}",
        r.d.prompts_received()
    );
    assert_eq!(
        r.store.state("m1"),
        Some(State::Failed(FailReason::NotSent)),
        "{}",
        r.why()
    );
    assert!(
        !r.lines()
            .iter()
            .any(|l| l.contains(NO_SWITCH) || l.contains("it goes out with the first prompt")),
        "no line says that it goes out: {}",
        r.why()
    );
}

/// The events interval has no maximum of its own; the wait has one. The cancel ends the wait, so the test is shorter than the maximum.
#[tokio::test(flavor = "multi_thread")]
async fn i1493last_the_wait_for_a_switch_is_at_most_ten_seconds() {
    let r = waiting_for_a_switch(Duration::from_secs(60)).await;
    let run = run_to_the_wait(&r).await;
    r.canceller.deliver(&[PendingControl::Cancel]);
    run.await.unwrap();
    let line = wait_line(&r).unwrap();
    assert!(line.contains("(at most 10000 ms)"), "{line}");
}

/// No switch comes: the message goes out with the first prompt, and one line says that it runs on the run's model.
#[tokio::test(flavor = "multi_thread")]
async fn i1493last_a_wait_that_ends_without_the_switch_says_so_in_one_line() {
    let r = waiting_for_a_switch(Duration::from_millis(100)).await;
    let run = run_to_the_wait(&r).await;
    let resp = run.await.unwrap();
    assert_eq!(
        r.d.prompts_received(),
        [carrying(&task(300), FIRST)],
        "{resp:?}\n{}",
        r.why()
    );
    let said: Vec<String> = r
        .lines()
        .into_iter()
        .filter(|l| l.contains(NO_SWITCH))
        .collect();
    assert_eq!(
        said,
        [
            "direct messages: message m1 waited 200 ms and no model switch came; it goes out on the run's model"
        ],
        "{}",
        r.why()
    );
}

// ---- a message stays with the path that took it ----------------------------------------------------------------------------------------

/// Pins what stays: an adopted message is a repeat for every later hand-out, whether a notice of it was queued or none had come.
#[test]
fn i1493last_a_hand_out_after_an_adoption_is_a_repeat() {
    let notice = |id: &str| Notice {
        id: id.into(),
        seq: 0,
        mode: Mode::Now,
        epoch: "s1".into(),
        bytes: 4,
    };
    let mut q = Queue::new(20);
    assert!(!q.adopt("m1"), "no notice of it was queued");
    let r = q.offer(vec![notice("m1")]);
    assert_eq!((r.added, r.duplicate, r.overflow), (0, 1, 0));
    q.offer(vec![notice("m2")]);
    assert!(q.adopt("m2"), "its notice was queued and leaves the queue");
    let r = q.offer(vec![notice("m2"), notice("m3")]);
    assert_eq!((r.added, r.duplicate, r.overflow), (1, 1, 0));
    assert_eq!(q.ids(), ["m3"], "only the message no path took is queued");
}

/// The claim of an interrupt is out while another path takes the message. The question before the first prompt claims `m1` and its answer is
/// lost. The hand-out read before that claim comes while the first prompt is open, and the claim of its interrupt waits at a door. The job
/// of the first prompt takes `m1` over into `ready`; the first turn ends by itself and `m1` is prompt 2. Then the claim comes back:
/// `Claimed` again, since the acknowledgement has not reached the store, or, with `fails`, with no answer. Neither cuts prompt 2.
async fn a_claim_that_comes_back_late(fails: bool) -> Rig {
    let mut s = quick();
    // The claim and the question stand at their doors for about as long as the first turn lasts, on a busy machine longer.
    s.store_timeout = Duration::from_secs(20);
    let r = Rig::start(&task(2_000), s).await;
    r.store.accept(message("m1", LONG, Mode::Now, "")).unwrap();
    r.store.lose_response(Op::Claim, 1);
    r.doors.hold_held_from(2);
    r.doors.hold_submitted("m1");
    r.doors.hold_claim("m1", fails);
    let kept = Arc::new(Mutex::new(Vec::new()));
    let before = Arc::new(capture_before_the_question(&r.store, kept.clone()));
    let run = r.run(vec![before], Vec::new());
    until(
        "the first prompt to be open and its job to ask",
        30,
        || count(&r.engine_log(), "prompt-open") >= 1 && r.doors.held.arrived(),
        || r.why(),
    )
    .await;
    r.hook.offer(kept.lock().unwrap().clone());
    until(
        "the claim of the interrupt to be out",
        30,
        || r.doors.claim.arrived(),
        || r.why(),
    )
    .await;
    r.doors.held.open();
    until(
        "the prompt of the message to be open",
        30,
        || count(&r.engine_log(), "prompt-open") >= 2,
        || r.why(),
    )
    .await;
    r.doors.claim.open();
    until(
        "the prompt of the message to end",
        30,
        || count(&r.engine_log(), "prompt-end") >= 2,
        || r.why(),
    )
    .await;
    r.doors.submitted.open();
    let resp = run.await.unwrap();
    assert!(
        r.lines()
            .iter()
            .any(|l| l.contains("message m1 was claimed and its answer lost; it is taken over")),
        "TRIGGER PRESENT: another path took the message: {}",
        r.why()
    );
    one_delivery_nothing_cut(&r, &resp, &[task(2_000), LONG.to_string()], 2);
    r
}

/// Pins what stays (`place_interrupt`): a claim answered `Claimed` again for a message in a prompt is dropped.
#[tokio::test(flavor = "multi_thread")]
async fn i1493last_a_claim_that_comes_back_for_a_message_in_a_prompt_cuts_nothing() {
    let r = a_claim_that_comes_back_late(false).await;
    assert!(
        r.lines().iter().any(|l| l.contains(
            "message m1 was claimed again while another path holds it; it interrupts nothing"
        )),
        "{}",
        r.why()
    );
}

/// Pins what stays (`interrupt_for`, after a claim that failed): the notice of a message in a prompt does not go back into the queue, so the
/// job of that prompt finds nothing that waits.
#[tokio::test(flavor = "multi_thread")]
async fn i1493last_a_failed_claim_of_a_message_in_a_prompt_does_not_queue_it_again() {
    let r = a_claim_that_comes_back_late(true).await;
    assert!(
        r.lines().iter().any(|l| l.contains("claim of m1 failed")),
        "TRIGGER PRESENT: {}",
        r.why()
    );
    assert!(
        !r.lines()
            .iter()
            .any(|l| l.contains("message m1 waited as prompt 2 opened")
                || l.contains("message m1 was handed out again")),
        "no notice of it was queued when the job of prompt 2 looked: {}",
        r.why()
    );
}

/// Pins what stays (`reconcile`): the job of the first prompt learns that this agentd holds `m0` of an earlier session and `m1`. While it
/// gives `m0` back, a late hand-out of `m1` interrupts the first prompt, and `m1` is prompt 2. The take-over then leaves `m1` alone.
#[tokio::test(flavor = "multi_thread")]
async fn i1493last_a_take_over_leaves_a_message_another_path_took_meanwhile() {
    let mut s = quick();
    s.store_timeout = Duration::from_secs(20);
    let r = Rig::start(&task(15_000), s).await;
    r.store.report_epoch("s-old", 1).await.unwrap();
    r.store
        .accept(message("m0", "An older word.", Mode::Next, "s-old"))
        .unwrap();
    assert!(matches!(
        r.store.claim("m0", "s-old").await.unwrap(),
        ClaimOutcome::Claimed(_)
    ));
    r.doors.hold_release("m0");
    let kept: Arc<Mutex<Vec<Notice>>> = Arc::new(Mutex::new(Vec::new()));
    let (store, notes) = (r.store.clone(), kept.clone());
    let before = Arc::new(Probe {
        first_prompt: Some(Arc::new(move |session| {
            let (store, notes) = (store.clone(), notes.clone());
            Box::pin(async move {
                store.report_epoch(&session, 1).await.unwrap();
                store
                    .accept(message("m1", LONG, Mode::Now, &session))
                    .unwrap();
                *notes.lock().unwrap() = store.handout();
                // `m1` is claimed for this agentd, which does not know it, and the answer of the question that follows is lost.
                assert!(matches!(
                    store.claim("m1", &session).await.unwrap(),
                    ClaimOutcome::Claimed(_)
                ));
                store.lose_response(Op::Claim, 1);
            })
        })),
        ..Probe::default()
    });
    let run = r.run(vec![before], Vec::new());
    until(
        "the first prompt to be open and the give-back of m0 to be out",
        30,
        || count(&r.engine_log(), "prompt-open") >= 1 && r.doors.release.arrived(),
        || r.why(),
    )
    .await;
    r.hook.offer(kept.lock().unwrap().clone());
    until(
        "the prompt of the message to be open",
        30,
        || count(&r.engine_log(), "prompt-open") >= 2,
        || r.why(),
    )
    .await;
    r.doors.release.open();
    let resp = run.await.unwrap();
    assert_eq!(
        r.d.prompts_received(),
        [task(15_000), LONG.to_string()],
        "{resp:?}\n{}",
        r.why()
    );
    assert_eq!(
        cancels(&r.engine_log()),
        1,
        "the first prompt is cut, the prompt of the message is not: {}",
        r.why()
    );
    assert!(
        r.store.history("m0").contains(&State::Held),
        "TRIGGER PRESENT: the claim of m0 went back: {}",
        r.why()
    );
    assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 2 }));
    assert_eq!(calls_of(&r.store, "submitted m1 "), 1, "{}", r.why());
    assert!(
        !r.lines().iter().any(|l| l
            .contains("message m1 was claimed and its answer lost; it is taken over")
            || l.contains("message m1 was claimed again; it is not sent twice")),
        "the take-over left the message to the path that took it: {}",
        r.why()
    );
}
