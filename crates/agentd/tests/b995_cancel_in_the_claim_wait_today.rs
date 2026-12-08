//! The user's cancel after the engine has ended its work keeps the engine's outcome. The engine of these tests ended its
//! first turn with a message and changed files and never claimed the goal: it is not at work in any of the instants below.
//!
//! The goal module finds no sign that the engine claimed the goal and waits for one: its claim wait (`claim_wait`, 3 s by
//! default). While it waits it votes `WaitIdle`, a wait of its own that does not say that the engine works. The driver holds
//! the run open and does not take the engine to be at work (`driver::Held`). Before this item the claim wait was a `Wait` like
//! the goal loop's, and the run read as the user's stop in four of these instants. The table is what the tests show.
//!
//! | The cancel is read | Outcome | `session/cancel` | The goal module's note | Before this item |
//! | --- | --- | --- | --- | --- |
//! | after the answer, before the first ask of the modules | the engine's (`reported_done`) | not written | none | the same |
//! | in the first ask, where the goal module first votes to wait | the engine's | not written | none | the user's stop, written once |
//! | at a later ask, while the driver holds the run for the claim wait | the engine's | not written | none | the user's stop, written once |
//! | in the ask in which the claim wait ends and the goal module goes off | the engine's | not written | off | the user's stop, written once |
//! | at the last question before the run ends, after the claim wait | the engine's | not written | off | the same |
//! | right after the answer of a second prompt (the review round's, or a module's), at the answer or in the first ask after it, when the first stop was held for the claim wait | the engine's | not written | off | the user's stop, written once |
//!
//! The tests whose names carry "today" are the ones this item did not change: they read as they did before it.
//!
//! One exception stands: when a module says that a round of the engine's own is open, the engine is at work after all,
//! and the cancel is the user's stop with `session/cancel` written once. The driver puts that question whenever the cancel
//! meets the claim wait or the stop after it; two tests hold it with a module of the test that answers yes.
//!
//! The other ends that the same hold used to read as an engine at work follow the same rule. The run's time limit that passes
//! in the claim wait keeps the outcome of the prompt the engine answered in time. The silence limit is not applied there: an
//! engine that has ended its work says nothing. A user's message that waits at the first turn end goes out once, as a prompt
//! to an idle engine, and the stop after its answer inherits nothing from the hold.
//!
//! The label carries the name of the engine that ran. The claim wait belongs to the goal loop that an engine's own plugin runs
//! (Cline). The loop the harness drives itself (OpenCode) has no claim wait, so these instants do not arise there. Each test
//! states the sentence its outcome reads under each name all the same.
//!
//! How a test holds the worker at its instant: a module of the test delivers the cancel from inside the driver's own call (the
//! event of an answer, a turn-end question, the last question). The driver stands in that call meanwhile, so no clock decides
//! the instant, and a slow machine changes nothing. The test learns that the goal module waits from the module's own vote: the
//! real module runs inside a spy that notes each of its votes at the first stop (`Spy`). `TurnEnd::engine_working` does not say
//! so any more: a `WaitIdle` does not set it. Each test asserts that its instant was met before it asserts what the run reads.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::config::Config;
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::hooks::{
    DirectHook, Event, Finalize, Report, RestoreCtx, Shutdown, StartupCtx, SummaryCtx, TurnEnd,
    TurnVote, Wire,
};
use agentd::direct::messages::{MemoryStore, MessagesHook, Mode};
use common::plugin_folder;
use direct_messages_world::*;
use direct_support::{CfgEdit, Direct, Opts, RUN, checkout_of_copy};
use harness_protocol::api::internal::PendingControl;
use harness_protocol::common::{Engine, Usage};
use harness_protocol::direct::{DirectOutcome, s3 as keys};
use harness_protocol::envelope::EventType;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

/// A claim wait no run of a test reaches: the longest the setting takes.
const LONG_CLAIM_WAIT_MS: &str = "60000";
/// A claim wait that ends inside a run of a test.
const SHORT_CLAIM_WAIT_MS: &str = "300";
/// The engine's last message in the scenario.
const MESSAGE: &str = "Added percent_change with tests.";
/// The engine's answer to the second prompt in the scenario `nudge_done`.
const SECOND_MESSAGE: &str = "DONE: everything is finished.";
/// How the prompt of the review round begins.
const REVIEW_PROMPT: &str = "Review this delivery as the maintainer who must merge it";
/// The user's message of the tests in which one waits when the run starts.
const USERS_MESSAGE: &str = "Please also add a README line.";
/// A claim wait that outlasts the silence limit of the test that sets one, and ends inside that test.
const MIDDLE_CLAIM_WAIT_MS: &str = "8000";
/// The silence limit of that test, in seconds.
const SILENCE_S: u32 = 6;
/// The engine's answer in the scenario `end_turn_done`.
const NO_CHANGE_MESSAGE: &str = "Nothing needed changing; the function already exists.";
/// The engine's first answer in the scenario `nudge_done`.
const FIRST_MESSAGE: &str = "I made a start.";
/// The prompt a module of the test votes at the last question.
const ONE_MORE_THING: &str = "one more thing";
/// The run's time limit in the test of the time limit, and about the length of that test. The session has to start and the first
/// prompt has to be answered inside it, also on a crowded host: when they are not, the test says that it proves nothing.
const TIME_LIMIT_S: u32 = 20;

/// The goal module's settings of `b988_cancel_before_the_first_ask.rs`, with the claim wait a test names.
fn goal_settings(claim_wait_ms: &str) -> GoalSettings {
    let m: BTreeMap<String, String> = [
        (
            "AGENTD_GOAL_PLUGIN_DIR",
            plugin_folder().display().to_string(),
        ),
        ("AGENTD_GOAL_POLL_MS", "20".to_string()),
        ("AGENTD_GOAL_SETTLE_MS", "150".to_string()),
        ("AGENTD_GOAL_DEAD_GRACE_MS", "150".to_string()),
        ("AGENTD_GOAL_KICK_AFTER_S", "1".to_string()),
        ("AGENTD_GOAL_DRAIN_S", "3".to_string()),
        ("AGENTD_GOAL_CLEARED_CONFIRM_MS", "200".to_string()),
        ("AGENTD_GOAL_FALLBACK_QUIET_S", "1".to_string()),
        ("AGENTD_GOAL_CLAIM_WAIT_MS", claim_wait_ms.to_string()),
        ("AGENTD_GOAL_EVENTS_EVERY_S", "0".to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

/// One of the two ends a user reads today.
struct Today {
    outcome: DirectOutcome,
    /// The sentence of the outcome under each engine's name.
    cline: &'static str,
    opencode: &'static str,
    detail: Option<&'static str>,
    /// How often `session/cancel` is written to the engine.
    cancels_written: usize,
    /// The last event of the turn as a client reads it: the outcome's word, the label, the turn's outcome, the engine's stop reason.
    turn_ended: &'static str,
}

/// The run keeps the outcome of the prompt the engine answered, and nothing is written to the engine.
const THE_ENGINES_OUTCOME: Today = Today {
    outcome: DirectOutcome::ReportedDone,
    cline: "Cline reported done",
    opencode: "OpenCode reported done",
    detail: None,
    cancels_written: 0,
    turn_ended: "turn ended: reported_done | Cline reported done | completed | end_turn",
};

/// The run ends as the user's stop, and the engine is told once. The driver writes the cancel where no prompt is open and waits
/// for no answer, and the detail says so (issue 1026; before, it named a cancel the engine had not answered within the grace).
const THE_USERS_STOP: Today = Today {
    outcome: DirectOutcome::StoppedByUser,
    cline: "Cline stopped: you stopped the run",
    opencode: "OpenCode stopped: you stopped the run",
    detail: Some(
        "the user's cancel ended the run while no prompt was open: session/cancel was written to the engine and no answer was waited for",
    ),
    cancels_written: 1,
    turn_ended: "turn ended: stopped_by_user | Cline stopped: you stopped the run | cancelled | no stop reason",
};

/// The instant at which the test delivers the user's cancel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
    /// The answer of the first prompt has been read. The modules have not been asked.
    Answer,
    /// The first ask of the first stop: the goal module has just voted to wait, for the first time.
    FirstAsk,
    /// The second ask of the first stop: the driver has held the run once for the claim wait.
    Hold,
    /// The ask of the first stop in which the goal module no longer waits: its claim wait has ended and it has gone off.
    ClaimWaitsEnd,
    /// The last question before the run ends, after the claim wait.
    LastQuestion,
    /// The answer of the second prompt, the review round's, has been read. The modules have not been asked at that stop.
    SecondAnswer,
    /// The first ask of the second stop: the votes of that ask come back with the cancel up.
    SecondStopAsk,
    /// No cancel is delivered.
    Never,
}

/// What a run of a test is made of, beside the instant of the cancel and the claim wait.
#[derive(Clone, Copy)]
struct Setup {
    scenario: &'static str,
    /// The review round is on, as it is by default in the product (the shared test world switches it off).
    review_round: bool,
    timeout_s: u32,
    /// The request's silence limit in seconds; `None` is the product's default.
    silence_s: Option<u32>,
    /// A user's message waits when the run starts and is handed to the message module at this ask of the first stop (0: no
    /// message).
    feed_at_ask: u32,
    /// A module of the test says that a round of the engine's own is open, whenever the driver asks.
    says_a_round_is_open: bool,
    /// A module of the test votes one prompt at the last question of the run: a second prompt with no review round.
    prompt_at_the_seal: bool,
    /// A module of the test writes a new file into the work tree inside the first ask of the first stop, after the driver has
    /// measured the tree for that stop.
    late_file: bool,
}

impl Setup {
    /// The engine that never claims the goal and answers one prompt.
    const PLAIN: Setup = Setup {
        scenario: "goal_not_claimed",
        review_round: false,
        timeout_s: 120,
        silence_s: None,
        feed_at_ask: 0,
        says_a_round_is_open: false,
        prompt_at_the_seal: false,
        late_file: false,
    };
    /// The engine of `nudge_done` never claims the goal either, and it answers a second prompt: the review round's, with the least
    /// guard the setting allows, as `direct_review_run.rs` sets it.
    const REVIEW_ROUND: Setup = Setup {
        scenario: "nudge_done",
        review_round: true,
        timeout_s: 900,
        silence_s: None,
        feed_at_ask: 0,
        says_a_round_is_open: false,
        prompt_at_the_seal: false,
        late_file: false,
    };
    /// An engine that ends its first turn with a message and changes no file; it never claims the goal either.
    const NO_CHANGE: Setup = Setup {
        scenario: "end_turn_done",
        review_round: false,
        timeout_s: 120,
        silence_s: None,
        feed_at_ask: 0,
        says_a_round_is_open: false,
        prompt_at_the_seal: false,
        late_file: false,
    };
    /// The same engine with no review round: a second prompt is a user's message, or the harness's own.
    const TWO_ANSWERS: Setup = Setup {
        scenario: "nudge_done",
        review_round: false,
        timeout_s: 120,
        silence_s: None,
        feed_at_ask: 0,
        says_a_round_is_open: false,
        prompt_at_the_seal: false,
        late_file: false,
    };
}

/// Answers the driver's question about an open round with yes, and counts the questions.
#[derive(Default)]
struct SaysARoundIsOpen {
    questions: AtomicU32,
}

impl DirectHook for SaysARoundIsOpen {
    fn name(&self) -> &'static str {
        "says-a-round-is-open"
    }

    fn round_open(&self, _prompts_begun: u32) -> bool {
        self.questions.fetch_add(1, Ordering::SeqCst);
        true
    }
}

/// The real goal module, with a note of each vote it gives at a turn end of the first stop: a wait that says the engine works
/// (`Wait`), a wait of its own (`WaitIdle`), or neither. Every call goes to the module unchanged.
struct Spy {
    goal: Arc<GoalHook>,
    votes: Mutex<Vec<Option<bool>>>,
}

impl Spy {
    fn around(goal: Arc<GoalHook>) -> Arc<Self> {
        Arc::new(Self {
            goal,
            votes: Mutex::new(Vec::new()),
        })
    }

    /// Whether the goal module voted to wait, in either way, at the ask `ask` of the first stop (counted from 1).
    fn waited_in_ask(&self, ask: u32) -> bool {
        self.votes
            .lock()
            .unwrap()
            .get(ask as usize - 1)
            .is_some_and(Option::is_some)
    }

    /// How many of its waits at the first stop said that the engine works by itself.
    fn work_waits(&self) -> u32 {
        let votes = self.votes.lock().unwrap();
        u32::try_from(votes.iter().filter(|v| **v == Some(true)).count()).unwrap()
    }
}

impl DirectHook for Spy {
    fn name(&self) -> &'static str {
        self.goal.name()
    }

    fn on_restore<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut RestoreCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        self.goal.on_restore(ctx)
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        self.goal.on_startup(ctx)
    }

    fn on_wire(&self, wire: &Wire<'_>) {
        self.goal.on_wire(wire);
    }

    fn on_event(&self, event: &Event<'_>) {
        self.goal.on_event(event);
    }

    fn on_controls(&self, controls: &[PendingControl]) {
        self.goal.on_controls(controls);
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            let vote = self.goal.on_turn_end(end).await;
            if end.n == 1 {
                self.votes.lock().unwrap().push(match &vote {
                    TurnVote::Wait { .. } => Some(true),
                    TurnVote::WaitIdle { .. } => Some(false),
                    _ => None,
                });
            }
            vote
        })
    }

    fn on_seal<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        self.goal.on_seal(end)
    }

    fn round_open(&self, prompts_begun: u32) -> bool {
        self.goal.round_open(prompts_begun)
    }

    fn usage_outside_prompts(&self) -> Option<Usage> {
        self.goal.usage_outside_prompts()
    }

    fn on_shutdown<'a>(&'a self, end: &'a Shutdown<'a>) -> BoxFuture<'a, ()> {
        self.goal.on_shutdown(end)
    }

    fn on_summary<'a>(&'a self, ctx: SummaryCtx<'a>) -> BoxFuture<'a, ()> {
        self.goal.on_summary(ctx)
    }

    fn on_report<'a>(&'a self, report: &'a Report<'a>) -> BoxFuture<'a, ()> {
        self.goal.on_report(report)
    }

    fn on_finalize<'a>(&'a self, fin: Finalize<'a>) -> BoxFuture<'a, ()> {
        self.goal.on_finalize(fin)
    }

    fn report_time(&self) -> Option<Duration> {
        self.goal.report_time()
    }
}

/// Writes one new file into the work tree inside the first ask of the first stop: the tree changes after the driver measured it
/// for that stop, while the run is about to be held.
struct WritesAFile {
    path: PathBuf,
    written: AtomicBool,
    /// The count of changed files each turn-end question of the first stop carried, in order.
    files_at_asks: Mutex<Vec<Option<u32>>>,
    /// The count the last question of the run carried.
    files_at_the_seal: Mutex<Option<Option<u32>>>,
}

impl DirectHook for WritesAFile {
    fn name(&self) -> &'static str {
        "writes-a-file"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if end.n == 1 {
                self.files_at_asks.lock().unwrap().push(end.files_changed);
                if !self.written.swap(true, Ordering::SeqCst) {
                    std::fs::write(&self.path, "written while the run was held\n").unwrap();
                }
            }
            TurnVote::Done
        })
    }

    fn on_seal<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            *self.files_at_the_seal.lock().unwrap() = Some(end.files_changed);
            TurnVote::Done
        })
    }
}

/// Votes one prompt at the last question, once: a second prompt that is not the review round's.
#[derive(Default)]
struct PromptAtTheSeal {
    done: AtomicBool,
}

impl DirectHook for PromptAtTheSeal {
    fn name(&self) -> &'static str {
        "prompt-at-the-seal"
    }

    fn on_seal<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if self.done.swap(true, Ordering::SeqCst) {
                TurnVote::Done
            } else {
                TurnVote::Prompt(ONE_MORE_THING.into())
            }
        })
    }
}

/// Hands the user's message that waits in the store to the message module at one ask of the first stop, as the control plane's
/// notice would (the `Feeder` of `b980_stops_beside_the_first_poll.rs`). It is asked before the message module, so the message
/// module claims the message and votes it as the next prompt in the same ask.
struct Feeder {
    hook: Arc<MessagesHook>,
    store: Arc<MemoryStore>,
    /// The ask of the first stop at which the message is handed out.
    at_ask: u32,
    asks: AtomicU32,
    fed_at_ask: AtomicU32,
}

impl DirectHook for Feeder {
    fn name(&self) -> &'static str {
        "feeder"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if end.n != 1 || self.fed_at_ask.load(Ordering::SeqCst) != 0 {
                return TurnVote::Done;
            }
            let ask = self.asks.fetch_add(1, Ordering::SeqCst) + 1;
            // The control plane accepts the message as soon as the session exists; the ask waits for it (a moment).
            let until = std::time::Instant::now() + Duration::from_secs(5);
            while ask == self.at_ask
                && self.store.handout().is_empty()
                && std::time::Instant::now() < until
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            if ask == self.at_ask && !self.store.handout().is_empty() {
                self.fed_at_ask.store(ask, Ordering::SeqCst);
                self.hook
                    .on_controls(&notice_controls(&self.store.handout()));
            }
            TurnVote::Done
        })
    }
}

/// Delivers the user's cancel at one instant, from inside the driver's own call, and notes what the driver asked.
struct CancelAt {
    at: At,
    canceller: Arc<Canceller>,
    /// The goal module's own votes.
    spy: Arc<Spy>,
    delivered: AtomicBool,
    /// The stop reason of the first prompt's answer.
    answered: Mutex<Option<String>>,
    /// Turn-end questions of the first stop, up to the cancel.
    asks: AtomicU32,
    /// Of those, the ones in which the goal module voted to wait.
    waits: AtomicU32,
    /// Last questions, up to the cancel.
    seals: AtomicU32,
    /// The turn-end question at which the cancel was delivered (0: not at one).
    at_ask: AtomicU32,
    /// What that question said about a module that waits.
    waiting_at_cancel: Mutex<Option<bool>>,
    /// Questions of either kind that came after the cancel was delivered.
    asked_after: AtomicU32,
}

impl CancelAt {
    fn new(at: At, canceller: Arc<Canceller>, spy: Arc<Spy>) -> Arc<Self> {
        Arc::new(Self {
            at,
            canceller,
            spy,
            delivered: AtomicBool::new(false),
            answered: Mutex::new(None),
            asks: AtomicU32::new(0),
            waits: AtomicU32::new(0),
            seals: AtomicU32::new(0),
            at_ask: AtomicU32::new(0),
            waiting_at_cancel: Mutex::new(None),
            asked_after: AtomicU32::new(0),
        })
    }

    fn deliver(&self, ask: u32, waiting: Option<bool>) {
        if !self.delivered.swap(true, Ordering::SeqCst) {
            self.at_ask.store(ask, Ordering::SeqCst);
            *self.waiting_at_cancel.lock().unwrap() = waiting;
            self.canceller.cancel();
        }
    }
}

impl DirectHook for CancelAt {
    fn name(&self) -> &'static str {
        "cancel-at"
    }

    fn on_event(&self, event: &Event<'_>) {
        if let Event::PromptReplied(r) = event
            && r.no == 1
        {
            *self.answered.lock().unwrap() = r.stop_reason.map(str::to_string);
            if self.at == At::Answer {
                self.deliver(0, None);
            }
        }
        if let Event::PromptReplied(r) = event
            && r.no == 2
            && self.at == At::SecondAnswer
        {
            self.deliver(0, None);
        }
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if self.delivered.load(Ordering::SeqCst) {
                self.asked_after.fetch_add(1, Ordering::SeqCst);
                return TurnVote::Done;
            }
            if end.n != 1 {
                if end.n == 2 && self.at == At::SecondStopAsk {
                    self.deliver(0, None);
                }
                return TurnVote::Done;
            }
            let ask = self.asks.fetch_add(1, Ordering::SeqCst) + 1;
            let waited_before = self.waits.load(Ordering::SeqCst);
            // The goal module is asked before this module in the same ask: its vote of this ask is noted already.
            let waiting = self.spy.waited_in_ask(ask);
            if waiting {
                self.waits.fetch_add(1, Ordering::SeqCst);
            }
            let now = match self.at {
                At::FirstAsk => ask == 1,
                At::Hold => ask == 2,
                At::ClaimWaitsEnd => waited_before >= 1 && !waiting,
                At::Answer
                | At::LastQuestion
                | At::SecondAnswer
                | At::SecondStopAsk
                | At::Never => false,
            };
            if now {
                self.deliver(ask, Some(waiting));
            }
            TurnVote::Done
        })
    }

    fn on_seal<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if self.delivered.load(Ordering::SeqCst) {
                self.asked_after.fetch_add(1, Ordering::SeqCst);
                return TurnVote::Done;
            }
            self.seals.fetch_add(1, Ordering::SeqCst);
            if self.at == At::LastQuestion {
                self.deliver(0, None);
            }
            TurnVote::Done
        })
    }
}

/// What one run showed.
struct Seen {
    /// The run's result as `summary.json` holds it.
    outcome: DirectOutcome,
    label: String,
    detail: Option<String>,
    message: Option<String>,
    files_changed: u32,
    /// How often the engine received `session/cancel`.
    cancels_written: usize,
    /// How many prompts the engine received.
    prompts: usize,
    /// The second prompt, when the engine received one.
    second_prompt: Option<String>,
    /// How often the driver asked whether a round of the engine's own is open (counted by the test's module, when it is there).
    round_questions: u32,
    /// The ask of the first stop at which the user's message was handed to the message module (0: never).
    fed_at_ask: u32,
    /// How many messages the message module claimed.
    claims: u32,
    /// Of the goal module's waits at the first stop, how many said that the engine works by itself.
    work_waits: u32,
    /// The count of changed files that each turn-end question of the first stop carried (noted by the test's module that writes a
    /// file, when it is there).
    files_at_asks: Vec<Option<u32>>,
    /// The count of changed files the last question of the run carried (noted by the same module).
    files_at_the_seal: Option<Option<u32>>,
    /// The record of the review round as `summary.json` holds it.
    review: String,
    /// The engine started a round of its own.
    a_round_started: bool,
    /// What the test's module noted (see [`CancelAt`]).
    delivered: bool,
    answered: Option<String>,
    asks: u32,
    waits: u32,
    seals: u32,
    at_ask: u32,
    waiting_at_cancel: Option<bool>,
    asked_after: u32,
    /// The text of the goal module's note that it went off, when it wrote one.
    goal_off: Option<String>,
    /// The events a client reads after the engine's last message, in order. A copy of the work that is not the final one is left
    /// out: whether the timer saves one while the run is held depends on the clock.
    after_the_message: Vec<String>,
    /// Every event a client reads, in the words of [`in_words`] (the same filter as `after_the_message`).
    events: Vec<String>,
    /// The copy of the end is stored as the final one, and it holds the engine's work.
    copy_is_final: bool,
    copy_holds_the_work: bool,
    engine_log: String,
    agentd_log: Vec<String>,
}

/// One event as a client reads it, in a few words.
fn in_words(t: EventType, v: &serde_json::Value) -> Option<String> {
    let text = |k: &str| v[k].as_str().unwrap_or("-").to_string();
    Some(match t {
        EventType::TurnStarted => "turn started".to_string(),
        EventType::ToolSummary => format!("tool: {}", text("title")),
        EventType::TurnEnded => format!(
            "turn ended: {} | {} | {} | {}",
            text("directOutcome"),
            text("label"),
            text("outcome"),
            v["stopReason"].as_str().unwrap_or("no stop reason")
        ),
        EventType::TurnProgress => match v["kind"].as_str() {
            Some("message") => format!("message: {}", text("text")),
            Some("goal-loop") => format!("goal loop: {}", text("phase")),
            Some(other) => format!("progress: {other}"),
            None if v.get("savedCopy").is_some() => {
                if v["savedCopy"]["final"] == true {
                    "saved copy (final)".to_string()
                } else {
                    return None;
                }
            }
            None if v.get("toolCallId").is_some() => format!("tool {}", text("status")),
            None => format!("progress: {v}"),
        },
        other => format!("{other:?}"),
    })
}

/// One run of the engine that never claims the goal, with the real goal and message modules, and the cancel delivered at `at`.
async fn run_with_the_cancel(at: At, claim_wait_ms: &str, name: &str) -> Seen {
    let setup = if at == At::SecondAnswer {
        Setup::REVIEW_ROUND
    } else {
        Setup::PLAIN
    };
    run_of(setup, at, claim_wait_ms, name).await
}

/// One run of an engine that never claims the goal, as `setup` says, with the real goal and message modules, and the cancel
/// delivered at `at`.
async fn run_of(setup: Setup, at: At, claim_wait_ms: &str, name: &str) -> Seen {
    let edit_cfg: Option<CfgEdit> = if setup.review_round {
        Some(Box::new(|cfg: &mut Config| {
            cfg.direct.review_round = true;
            cfg.direct.review_guard = Duration::from_secs(60);
        }))
    } else {
        None
    };
    let d = Direct::start(Opts {
        scenario: setup.scenario,
        timeout_s: setup.timeout_s,
        provider_silence_s: setup.silence_s,
        edit_cfg,
        ..Opts::default()
    })
    .await;
    let w = World::around(d, MemoryStore::new(), quick(), &pid_dir());
    let goal = Spy::around(
        GoalHook::for_engine("cline", goal_settings(claim_wait_ms))
            .expect("the plugin folder is in the repository"),
    );
    let cancel = CancelAt::new(at, w.canceller.clone(), goal.clone());
    let rounds = Arc::new(SaysARoundIsOpen::default());
    let feeder = Arc::new(Feeder {
        hook: w.hook.clone(),
        store: w.store.clone(),
        at_ask: setup.feed_at_ask,
        asks: AtomicU32::new(0),
        fed_at_ask: AtomicU32::new(0),
    });
    // The goal module first, the test's module after the message module: it reads what the others voted in the same ask.
    let mut first = vec![goal.clone() as Arc<dyn DirectHook>];
    if setup.feed_at_ask > 0 {
        first.push(feeder.clone() as Arc<dyn DirectHook>);
    }
    if setup.prompt_at_the_seal {
        first.push(Arc::new(PromptAtTheSeal::default()) as Arc<dyn DirectHook>);
    }
    let mut last = vec![cancel.clone() as Arc<dyn DirectHook>];
    if setup.says_a_round_is_open {
        last.push(rounds.clone() as Arc<dyn DirectHook>);
    }
    let late = Arc::new(WritesAFile {
        path: w.d.worktree().join("late.txt"),
        written: AtomicBool::new(false),
        files_at_asks: Mutex::new(Vec::new()),
        files_at_the_seal: Mutex::new(None),
    });
    if setup.late_file {
        last.push(late.clone() as Arc<dyn DirectHook>);
    }
    let run = w.run_around(first, last);
    if setup.feed_at_ask > 0 {
        w.send("m1", USERS_MESSAGE, Mode::Now).await;
    }
    let _ = run.await.unwrap();
    let s = w.d.summary();
    let events: Vec<String> =
        w.d.aws
            .events()
            .iter()
            .filter_map(|(t, v)| in_words(*t, v))
            .collect();
    let message_at = events
        .iter()
        .rposition(|e| e.starts_with("message: "))
        .map_or(0, |i| i + 1);
    let copy: Option<serde_json::Value> =
        w.d.aws
            .get(&keys::snapshot_json_key(RUN))
            .map(|b| serde_json::from_slice(&b).unwrap());
    let copy_is_final = copy.as_ref().is_some_and(|c| c["final"] == true);
    let copy_holds_the_work = copy_is_final && {
        let clone = checkout_of_copy(&w.d.aws, &w.d.dir, &keys::snapshot_bundle_key(RUN), name);
        std::fs::read_to_string(clone.join("src/calc.py"))
            .unwrap_or_default()
            .contains("percent_change")
    };
    let log = w.log();
    let seen = Seen {
        outcome: s.outcome,
        label: s.label.clone(),
        detail: s.detail.clone(),
        message: s.cline_message.clone(),
        files_changed: s.git.files_changed,
        cancels_written: log
            .lines()
            .filter(|l| *l == "notification session/cancel")
            .count(),
        prompts: w.d.prompts_received().len(),
        second_prompt: w.d.prompts_received().get(1).cloned(),
        round_questions: rounds.questions.load(Ordering::SeqCst),
        fed_at_ask: feeder.fed_at_ask.load(Ordering::SeqCst),
        claims: w.hook.stats().claims,
        work_waits: goal.work_waits(),
        files_at_asks: late.files_at_asks.lock().unwrap().clone(),
        files_at_the_seal: *late.files_at_the_seal.lock().unwrap(),
        review: format!("{:?}", s.review),
        a_round_started: log
            .lines()
            .any(|l| l.starts_with("round ") && l.ends_with(" starts")),
        delivered: cancel.delivered.load(Ordering::SeqCst),
        answered: cancel.answered.lock().unwrap().clone(),
        asks: cancel.asks.load(Ordering::SeqCst),
        waits: cancel.waits.load(Ordering::SeqCst),
        seals: cancel.seals.load(Ordering::SeqCst),
        at_ask: cancel.at_ask.load(Ordering::SeqCst),
        waiting_at_cancel: *cancel.waiting_at_cancel.lock().unwrap(),
        asked_after: cancel.asked_after.load(Ordering::SeqCst),
        goal_off: w
            .d
            .aws
            .progress("goal-loop")
            .into_iter()
            .find(|(_, v)| v["phase"] == "off")
            .map(|(_, v)| v["text"].as_str().unwrap_or_default().to_string()),
        after_the_message: events[message_at..].to_vec(),
        events: events.clone(),
        copy_is_final,
        copy_holds_the_work,
        engine_log: log,
        agentd_log: w.d.log.lines(),
    };
    println!(
        "the cancel at {at:?}: outcome {:?}, label {:?}, detail {:?}, session/cancel written {} time(s), files changed {}, turn-end questions up to the cancel {} (a module waited in {}), last questions {}, delivered at question {} (a module waited there: {:?}), questions after the cancel {}, the goal module went off: {:?}",
        seen.outcome,
        seen.label,
        seen.detail,
        seen.cancels_written,
        seen.files_changed,
        seen.asks,
        seen.waits,
        seen.seals,
        seen.at_ask,
        seen.waiting_at_cancel,
        seen.asked_after,
        seen.goal_off
    );
    println!(
        "what a client reads after the engine's message: {:?}",
        seen.after_the_message
    );
    println!("what a client reads: {:?}", seen.events);
    println!(
        "prompts {}, the second prompt begins {:?}, the review round's record {}, questions about an open round {}, the user's message handed out at ask {}, messages claimed {}, the goal module's waits that said the engine works {}",
        seen.prompts,
        seen.second_prompt
            .as_deref()
            .map(|p| p.chars().take(56).collect::<String>()),
        seen.review,
        seen.round_questions,
        seen.fed_at_ask,
        seen.claims,
        seen.work_waits
    );
    seen
}

/// TRIGGER PRESENT for every instant: the engine answered the first prompt with its own end of turn, a message and changed files,
/// got no other prompt and started no round of its own; the cancel was delivered; and the copy of the end holds the engine's work
/// whatever the run reads (root invariant 9).
fn the_engine_had_ended_its_work(s: &Seen) {
    assert_eq!(
        s.answered.as_deref(),
        Some("end_turn"),
        "the engine did not end its first turn itself: the test proves nothing\n{:?}",
        s.agentd_log
    );
    assert_eq!(s.message.as_deref(), Some(MESSAGE), "{:?}", s.agentd_log);
    assert!(
        s.files_changed >= 1,
        "the engine changed no file: the test proves nothing"
    );
    assert_eq!(
        s.prompts, 1,
        "the engine got another prompt: {:?}",
        s.agentd_log
    );
    assert!(
        !s.a_round_started,
        "the engine went on by itself: the test proves nothing\n{}",
        s.engine_log
    );
    assert!(
        s.delivered,
        "the cancel was never delivered: the test proves nothing\n{:?}",
        s.agentd_log
    );
    assert!(
        s.copy_is_final && s.copy_holds_the_work,
        "the copy of the end is missing or does not hold the engine's work: {:?}",
        s.agentd_log
    );
}

/// What the run reads today: the outcome, its sentence under each engine's name, the detail, whether the engine was told, and
/// the last event of the turn.
fn reads_today(s: &Seen, today: &Today) {
    assert_eq!(
        s.outcome, today.outcome,
        "label {:?}\n{:?}",
        s.label, s.agentd_log
    );
    assert_eq!(s.label, today.cline);
    assert_eq!(
        s.outcome
            .label_for_engine(Engine::CLINE, s.detail.as_deref()),
        today.cline
    );
    assert_eq!(
        s.outcome
            .label_for_engine(Engine::OPENCODE, s.detail.as_deref()),
        today.opencode
    );
    assert_eq!(s.detail.as_deref(), today.detail);
    assert_eq!(
        s.cancels_written, today.cancels_written,
        "how often session/cancel was written to the engine\n{}",
        s.engine_log
    );
    assert_eq!(
        s.after_the_message.last().map(String::as_str),
        Some(today.turn_ended)
    );
}

/// The cancel is read after the engine's first answer and before the driver's first ask of its modules. Today the run keeps the
/// engine's outcome, nothing is written to the engine, and no module is asked: the goal module never looks for a claim and
/// writes no note.
///
/// The hold of the test: the cancel is delivered inside the event of the first answer, which the driver raises before it can
/// measure the tree and ask. A slow machine only makes the time before the ask longer; the cancel is up for all of it.
#[tokio::test(flavor = "multi_thread")]
async fn b995_today_a_cancel_read_before_the_first_ask_keeps_the_engines_outcome_and_the_engine_is_not_told()
 {
    let s = run_with_the_cancel(At::Answer, LONG_CLAIM_WAIT_MS, "b995-answer").await;
    the_engine_had_ended_its_work(&s);
    // TRIGGER PRESENT: no module was asked anything after the answer.
    assert_eq!(
        (s.asks, s.seals, s.asked_after),
        (0, 0, 0),
        "a module was asked: the cancel was not up before the first ask\n{:?}",
        s.agentd_log
    );
    reads_today(&s, &THE_ENGINES_OUTCOME);
    assert_eq!(s.goal_off, None);
    assert_eq!(
        s.after_the_message,
        ["saved copy (final)", THE_ENGINES_OUTCOME.turn_ended]
    );
}

/// The goal module's waits at the first stop were waits of its own: none of them said that the engine works by itself.
fn the_goal_module_never_said_that_the_engine_works(s: &Seen) {
    assert_eq!(
        s.work_waits, 0,
        "the goal module said that the engine works by itself: {:?}",
        s.agentd_log
    );
}

/// The cancel is read one step later: in the first ask of the first stop, right after the goal module voted to wait for a claim.
/// The run keeps the engine's outcome and nothing is written to the engine: the vote that comes back with the cancel up is a
/// wait that is not work and is dropped, and no round of the engine's own is open. Before this item the run ended as the user's
/// stop and the engine was told once.
///
/// The hold of the test: the cancel is delivered inside the first turn-end question, after the goal module's vote in the same
/// ask. The goal module's first look always waits (its claim wait counts from that look), so a slow machine cannot make the
/// first ask come after the claim wait.
#[tokio::test(flavor = "multi_thread")]
async fn b995_a_cancel_read_in_the_first_ask_of_the_claim_wait_keeps_the_engines_outcome_and_the_engine_is_not_told()
 {
    let s = run_with_the_cancel(At::FirstAsk, LONG_CLAIM_WAIT_MS, "b995-first-ask").await;
    the_engine_had_ended_its_work(&s);
    // TRIGGER PRESENT: the cancel came up in the first ask, in which the goal module had voted to wait, and nothing was asked
    // after it.
    assert_eq!((s.at_ask, s.asks, s.waits), (1, 1, 1), "{:?}", s.agentd_log);
    assert_eq!(
        s.waiting_at_cancel,
        Some(true),
        "the goal module did not wait in the first ask: the test proves nothing\n{:?}",
        s.agentd_log
    );
    assert_eq!((s.seals, s.asked_after), (0, 0), "{:?}", s.agentd_log);
    reads_today(&s, &THE_ENGINES_OUTCOME);
    the_goal_module_never_said_that_the_engine_works(&s);
    assert_eq!(s.goal_off, None);
    assert_eq!(
        s.after_the_message,
        ["saved copy (final)", THE_ENGINES_OUTCOME.turn_ended]
    );
}

/// The cancel is read while the driver holds the run open for the goal module's claim wait. The run keeps the engine's outcome
/// and nothing is written to the engine. Before this item the run ended as the user's stop and the engine was told once.
///
/// The hold of the test: the cancel is delivered inside the second turn-end question of the stop. The driver asks a second time
/// only after it held the run once, and the claim wait of this test is 60 s, so the goal module still waits. A machine that
/// stood still for 60 s between the two asks would find the module gone off: the test then fails at its trigger and does not
/// pass for another reason. (A cancel that wakes the hold from its sleep is held on a stopped clock in `direct_hold.rs`: a run in
/// real time cannot stand still at that instant.)
#[tokio::test(flavor = "multi_thread")]
async fn b995_a_cancel_read_while_the_run_is_held_for_the_claim_wait_keeps_the_engines_outcome_and_the_engine_is_not_told()
 {
    let s = run_with_the_cancel(At::Hold, LONG_CLAIM_WAIT_MS, "b995-hold").await;
    the_engine_had_ended_its_work(&s);
    // TRIGGER PRESENT: the cancel came up in the second ask of the stop, after one hold, and the goal module waited in both asks.
    assert_eq!((s.at_ask, s.asks, s.waits), (2, 2, 2), "{:?}", s.agentd_log);
    assert_eq!(
        s.waiting_at_cancel,
        Some(true),
        "the goal module no longer waited at the second ask: the test proves nothing\n{:?}",
        s.agentd_log
    );
    assert_eq!((s.seals, s.asked_after), (0, 0), "{:?}", s.agentd_log);
    reads_today(&s, &THE_ENGINES_OUTCOME);
    the_goal_module_never_said_that_the_engine_works(&s);
    assert_eq!(s.goal_off, None);
    assert_eq!(
        s.after_the_message,
        ["saved copy (final)", THE_ENGINES_OUTCOME.turn_ended]
    );
}

/// The cancel is read in the ask in which the claim wait ends: the goal module has just written that the engine did not claim
/// the goal and that the run goes on as a plain run, and votes to wait no more. The run keeps the engine's outcome and nothing
/// is written to the engine: the driver held the run at this stop, but not for an engine at work. Before this item the run
/// ended as the user's stop and the engine was told once.
///
/// The hold of the test: the cancel is delivered inside the first turn-end question in which the goal module does not wait,
/// after at least one in which it did. That is a state, not a time: however slow the machine, the goal module waits at its
/// first look and goes off at the first look after its claim wait.
#[tokio::test(flavor = "multi_thread")]
async fn b995_a_cancel_read_in_the_ask_that_ends_the_claim_wait_keeps_the_engines_outcome_and_the_engine_is_not_told()
 {
    let s = run_with_the_cancel(At::ClaimWaitsEnd, SHORT_CLAIM_WAIT_MS, "b995-wait-ends").await;
    the_engine_had_ended_its_work(&s);
    // TRIGGER PRESENT: the driver held the run for the claim wait, the cancel came up in the first ask in which the goal module
    // did not wait, and the goal module had gone off by then.
    assert!(s.waits >= 1, "the run was never held: {:?}", s.agentd_log);
    assert_eq!((s.at_ask, s.asks), (s.waits + 1, s.waits + 1));
    assert_eq!(s.waiting_at_cancel, Some(false), "{:?}", s.agentd_log);
    assert_eq!((s.seals, s.asked_after), (0, 0), "{:?}", s.agentd_log);
    let off = s.goal_off.as_deref().unwrap_or_default();
    assert!(
        off.contains("did not claim the goal") && off.contains("goes on as a plain run"),
        "the goal module did not say that it gave up the wait: {off:?}"
    );
    reads_today(&s, &THE_ENGINES_OUTCOME);
    the_goal_module_never_said_that_the_engine_works(&s);
    assert_eq!(
        s.after_the_message,
        [
            "goal loop: off",
            "saved copy (final)",
            THE_ENGINES_OUTCOME.turn_ended
        ]
    );
}

/// The cancel is read after the claim wait has ended and before the run's end: at the last question the driver asks its modules.
/// Today the run keeps the engine's outcome again and nothing is written to the engine, as before the first ask.
///
/// The hold of the test: the cancel is delivered inside the last question, which the driver asks once the turn-end questions of
/// the stop ended with no module waiting. That is a state, not a time.
#[tokio::test(flavor = "multi_thread")]
async fn b995_today_a_cancel_read_at_the_last_question_after_the_claim_wait_keeps_the_engines_outcome_and_the_engine_is_not_told()
 {
    let s = run_with_the_cancel(At::LastQuestion, SHORT_CLAIM_WAIT_MS, "b995-last-question").await;
    the_engine_had_ended_its_work(&s);
    // TRIGGER PRESENT: the driver held the run for the claim wait, the wait ended with the goal module's note, the cancel came up
    // in the one last question, and nothing was asked after it.
    assert!(s.waits >= 1, "the run was never held: {:?}", s.agentd_log);
    assert_eq!(
        s.asks,
        s.waits + 1,
        "the turn-end questions did not end with one in which no module waited: {:?}",
        s.agentd_log
    );
    assert_eq!(
        (s.seals, s.at_ask, s.asked_after),
        (1, 0, 0),
        "{:?}",
        s.agentd_log
    );
    let off = s.goal_off.as_deref().unwrap_or_default();
    assert!(
        off.contains("did not claim the goal") && off.contains("goes on as a plain run"),
        "the goal module did not say that it gave up the wait: {off:?}"
    );
    reads_today(&s, &THE_ENGINES_OUTCOME);
    assert_eq!(
        s.after_the_message,
        [
            "goal loop: off",
            "saved copy (final)",
            THE_ENGINES_OUTCOME.turn_ended
        ]
    );
}

/// TRIGGER PRESENT for the instant after the review round: the engine ended its first turn itself with changed files, never
/// started a round of its own, got the review round as its second prompt and answered it; the cancel was delivered inside the
/// event of that answer, and no module was asked anything after it; the copy of the end holds the engine's work.
/// What a client reads from the engine's first message on, when the cancel came right after the review round's answer. Issue 846:
/// the answer of the review round is written as a message of its own when the prompt is answered, so the client's last words are
/// that answer (before, it came inside 5 s of the first message and no progress line carried it).
fn the_review_rounds_answer_is_the_last_message(s: &Seen) {
    let first = s
        .events
        .iter()
        .position(|e| e.starts_with("message: "))
        .unwrap_or(s.events.len());
    assert_eq!(
        s.events[first..],
        [
            format!("message: {FIRST_MESSAGE}"),
            "goal loop: off".into(),
            "progress: review-round".into(),
            format!("message: {SECOND_MESSAGE}"),
            "progress: review-round".into(),
            "saved copy (final)".into(),
            THE_ENGINES_OUTCOME.turn_ended.into(),
        ]
    );
    assert_eq!(
        s.after_the_message,
        [
            "progress: review-round",
            "saved copy (final)",
            THE_ENGINES_OUTCOME.turn_ended
        ]
    );
}

fn the_cancel_came_right_after_the_review_rounds_answer(s: &Seen) {
    assert_eq!(
        s.answered.as_deref(),
        Some("end_turn"),
        "the engine did not end its first turn itself: the test proves nothing\n{:?}",
        s.agentd_log
    );
    assert!(
        s.files_changed >= 1,
        "the engine changed no file: the test proves nothing"
    );
    assert_eq!(
        s.prompts, 2,
        "the review round did not go out as the second prompt: {} {:?}",
        s.review, s.agentd_log
    );
    assert!(
        s.second_prompt
            .as_deref()
            .is_some_and(|p| p.starts_with(REVIEW_PROMPT)),
        "the second prompt is not the review round's: {:?}",
        s.second_prompt
    );
    assert_eq!(
        s.message.as_deref(),
        Some(SECOND_MESSAGE),
        "the engine did not answer the review round: {:?}",
        s.agentd_log
    );
    assert!(
        !s.a_round_started,
        "the engine went on by itself: the test proves nothing\n{}",
        s.engine_log
    );
    assert!(
        s.delivered,
        "the cancel was never delivered: the test proves nothing\n{:?}",
        s.agentd_log
    );
    assert!(
        s.review.contains("status: \"ran\"") && s.review.contains("result: Some(\"completed\")"),
        "the review round did not run to its end: {}",
        s.review
    );
    assert_eq!(
        (s.seals, s.asked_after),
        (1, 0),
        "one last question before the review round, and no module asked after the cancel: {:?}",
        s.agentd_log
    );
    assert!(
        s.copy_is_final && s.copy_holds_the_work,
        "the copy of the end is missing or does not hold the engine's work: {:?}",
        s.agentd_log
    );
}

/// THE FOURTH INSTANT. The first stop was held for the claim wait, the goal module went off, and the review round, which a run
/// has by default, went out and was answered. The cancel is read right after that answer, before the modules are asked at the
/// second stop. The run keeps the engine's outcome and nothing is written to the engine: a stop that was held only for a wait
/// that is not work hands no work to the next. Before this item the run ended as the user's stop and the engine was told once,
/// because the driver had held the run at the stop before.
///
/// The hold of the test: the cancel is delivered inside the event of the second answer, which the driver raises before it can
/// measure the tree and ask. A slow machine only makes the time before the ask longer; the cancel is up for all of it. That the
/// first stop was held is a state: the goal module waits at its first look, whatever the clock says.
#[tokio::test(flavor = "multi_thread")]
async fn b995_a_cancel_read_right_after_the_review_rounds_answer_keeps_the_engines_outcome_when_the_first_stop_was_held()
 {
    let s = run_with_the_cancel(At::SecondAnswer, SHORT_CLAIM_WAIT_MS, "b995-review-held").await;
    the_cancel_came_right_after_the_review_rounds_answer(&s);
    // TRIGGER PRESENT: the driver held the run at the first stop for the claim wait, and the wait ended with the module's note.
    assert!(
        s.waits >= 1,
        "the first stop was never held: {:?}",
        s.agentd_log
    );
    assert_eq!(s.asks, s.waits + 1, "{:?}", s.agentd_log);
    let off = s.goal_off.as_deref().unwrap_or_default();
    assert!(
        off.contains("did not claim the goal") && off.contains("goes on as a plain run"),
        "the goal module did not say that it gave up the wait: {off:?}"
    );
    reads_today(&s, &THE_ENGINES_OUTCOME);
    the_goal_module_never_said_that_the_engine_works(&s);
    the_review_rounds_answer_is_the_last_message(&s);
}

/// The control of the fourth instant: the same run and the same cancel with a claim wait of 0, so the goal module goes off at
/// its first look and the driver never holds the run. Today the run keeps the engine's outcome and nothing is written to the
/// engine. The two runs differ in nothing but the hold of the first stop.
#[tokio::test(flavor = "multi_thread")]
async fn b995_today_the_same_cancel_keeps_the_engines_outcome_when_the_first_stop_was_never_held() {
    let s = run_with_the_cancel(At::SecondAnswer, "0", "b995-review-not-held").await;
    the_cancel_came_right_after_the_review_rounds_answer(&s);
    // TRIGGER PRESENT: one turn-end question at the first stop, in which no module waited, and the goal module's note.
    assert_eq!(
        (s.asks, s.waits),
        (1, 0),
        "the first stop was held: {:?}",
        s.agentd_log
    );
    let off = s.goal_off.as_deref().unwrap_or_default();
    assert!(
        off.contains("did not claim the goal") && off.contains("goes on as a plain run"),
        "the goal module did not say that it gave up the wait: {off:?}"
    );
    reads_today(&s, &THE_ENGINES_OUTCOME);
    the_review_rounds_answer_is_the_last_message(&s);
}

/// A ROUND OPEN AT THE STOP AFTER THE HELD STOP. The run of the fourth instant, and a module that says
/// a round of the engine's own is open whenever the driver asks. The driver asks at that stop, because the stop before was held
/// only for a wait that is not work: the engine is at work after all, the run ends as the user's stop and the engine is told
/// once. Before this item the run was the user's stop for the hold of the stop before alone, and the question was never put.
#[tokio::test(flavor = "multi_thread")]
async fn b995_a_round_open_at_the_stop_after_the_held_stop_is_asked_about_and_the_run_is_the_users_stop()
 {
    let setup = Setup {
        says_a_round_is_open: true,
        ..Setup::REVIEW_ROUND
    };
    let s = run_of(
        setup,
        At::SecondAnswer,
        SHORT_CLAIM_WAIT_MS,
        "b995-round-open-later",
    )
    .await;
    the_cancel_came_right_after_the_review_rounds_answer(&s);
    // TRIGGER PRESENT: the driver held the run at the first stop for the claim wait.
    assert!(
        s.waits >= 1,
        "the first stop was never held: {:?}",
        s.agentd_log
    );
    reads_today(&s, &THE_USERS_STOP);
    assert_eq!(
        s.round_questions, 1,
        "how often the driver asked whether a round is open: {:?}",
        s.agentd_log
    );
    the_goal_module_never_said_that_the_engine_works(&s);
}

/// TRIGGER PRESENT for a run with no cancel: the engine answered the first prompt with its own end of turn, a message and
/// changed files, got no other prompt and started no round of its own; no cancel was delivered; the copy of the end holds the
/// engine's work (root invariant 9).
fn the_engine_had_ended_its_work_and_nobody_cancelled(s: &Seen) {
    assert_eq!(
        s.answered.as_deref(),
        Some("end_turn"),
        "the engine did not end its first turn itself: the test proves nothing\n{:?}",
        s.agentd_log
    );
    assert_eq!(s.message.as_deref(), Some(MESSAGE), "{:?}", s.agentd_log);
    assert!(
        s.files_changed >= 1,
        "the engine changed no file: the test proves nothing"
    );
    assert_eq!(
        s.prompts, 1,
        "the engine got another prompt: {:?}",
        s.agentd_log
    );
    assert!(
        !s.a_round_started,
        "the engine went on by itself: the test proves nothing\n{}",
        s.engine_log
    );
    assert!(!s.delivered, "a cancel was delivered: {:?}", s.agentd_log);
    assert!(
        s.copy_is_final && s.copy_holds_the_work,
        "the copy of the end is missing or does not hold the engine's work: {:?}",
        s.agentd_log
    );
}

/// THE RUN'S TIME LIMIT IN THE CLAIM WAIT. The engine answered its prompt in time and does nothing
/// more; the run's time limit passes while the driver holds the run for the claim wait. The run keeps the outcome of the prompt
/// that was answered in time, and nothing is written to the engine. Before this item the hold ended the run as one that reached
/// its time limit and `session/cancel` was written once.
///
/// The hold of the test: the claim wait is 60 s and the run has 20 s, so the time limit passes inside the hold whatever the
/// machine's speed; a machine too slow to answer the first prompt in 20 s fails the trigger. The test lasts about 20 s.
#[tokio::test(flavor = "multi_thread")]
async fn b995_the_time_limit_in_the_claim_wait_keeps_the_outcome_of_the_prompt_answered_in_time_and_the_engine_is_not_told()
 {
    let setup = Setup {
        timeout_s: TIME_LIMIT_S,
        ..Setup::PLAIN
    };
    let s = run_of(setup, At::Never, LONG_CLAIM_WAIT_MS, "b995-time-limit").await;
    the_engine_had_ended_its_work_and_nobody_cancelled(&s);
    // TRIGGER PRESENT: the goal module waited in every turn-end question of the stop and never gave up its wait, so the run
    // was held until its time limit.
    assert!(s.waits >= 1, "the run was never held: {:?}", s.agentd_log);
    assert_eq!(s.asks, s.waits, "{:?}", s.agentd_log);
    assert_eq!(s.goal_off, None);
    reads_today(&s, &THE_ENGINES_OUTCOME);
    the_goal_module_never_said_that_the_engine_works(&s);
}

/// THE SILENCE LIMIT IN THE CLAIM WAIT. The engine answered its prompt and says nothing more, as an engine that has ended its
/// work does. The request's silence limit (6 s) is shorter than the claim wait (8 s). The silence limit is not applied while
/// the run is held for a wait that is not work: the engine gets no `session/cancel` and no second prompt, the claim wait ends
/// by itself, and the run keeps the engine's outcome. Before this item the hold ended for the silence: `session/cancel` was
/// written once, and the harness then sent the engine a prompt to go on with work it called interrupted.
///
/// The hold of the test: silence counts from the engine's last line, the claim wait from the goal module's first look, which
/// comes later; so the silence limit passes inside the claim wait on any machine. The test lasts about 8 s.
#[tokio::test(flavor = "multi_thread")]
async fn b995_the_silence_limit_in_the_claim_wait_does_not_stop_an_engine_that_has_ended_its_work()
{
    let setup = Setup {
        silence_s: Some(SILENCE_S),
        ..Setup::TWO_ANSWERS
    };
    let s = run_of(setup, At::Never, MIDDLE_CLAIM_WAIT_MS, "b995-silence").await;
    // TRIGGER PRESENT: the engine ended its first turn itself with changed files and started no round; nobody cancelled; the
    // driver held the run for the whole claim wait, which is longer than the silence limit, until the goal module gave it up.
    assert_eq!(
        s.answered.as_deref(),
        Some("end_turn"),
        "the engine did not end its first turn itself: the test proves nothing\n{:?}",
        s.agentd_log
    );
    assert!(
        s.files_changed >= 1,
        "the engine changed no file: the test proves nothing"
    );
    assert!(
        !s.a_round_started,
        "the engine went on by itself: the test proves nothing\n{}",
        s.engine_log
    );
    assert!(!s.delivered, "a cancel was delivered: {:?}", s.agentd_log);
    assert!(s.waits >= 1, "the run was never held: {:?}", s.agentd_log);
    let off = s.goal_off.as_deref().unwrap_or_default();
    assert!(
        off.contains("did not claim the goal") && off.contains("goes on as a plain run"),
        "the goal module did not give up the wait by itself: {off:?}"
    );
    assert_eq!(
        s.prompts, 1,
        "the engine got another prompt: {:?}",
        s.second_prompt
    );
    assert_eq!(s.message.as_deref(), Some(FIRST_MESSAGE));
    reads_today(&s, &THE_ENGINES_OUTCOME);
    the_goal_module_never_said_that_the_engine_works(&s);
    assert!(
        s.copy_is_final && s.copy_holds_the_work,
        "the copy of the end is missing or does not hold the engine's work: {:?}",
        s.agentd_log
    );
}

/// TRIGGER PRESENT for the runs with a user's message: the engine ended its first turn itself with changed files and started
/// no round of its own; the message was handed out and claimed at the ask `at_ask` of the first stop; it went out as the second
/// prompt and the engine answered it.
fn the_users_message_went_out_in_the_claim_wait(s: &Seen, at_ask: u32) {
    assert_eq!(
        s.answered.as_deref(),
        Some("end_turn"),
        "the engine did not end its first turn itself: the test proves nothing\n{:?}",
        s.agentd_log
    );
    assert!(
        s.files_changed >= 1,
        "the engine changed no file: the test proves nothing"
    );
    assert!(
        !s.a_round_started,
        "the engine went on by itself: the test proves nothing\n{}",
        s.engine_log
    );
    assert_eq!(
        (s.fed_at_ask, s.claims),
        (at_ask, 1),
        "the message was not handed out and claimed at that ask: the test proves nothing\n{:?}",
        s.agentd_log
    );
    assert!(
        s.second_prompt
            .as_deref()
            .is_some_and(|p| p.contains(USERS_MESSAGE)),
        "the second prompt is not the user's message: {:?}",
        s.second_prompt
    );
    assert_eq!(
        s.message.as_deref(),
        Some(SECOND_MESSAGE),
        "the engine did not answer the user's message: {:?}",
        s.agentd_log
    );
    assert!(
        s.copy_is_final && s.copy_holds_the_work,
        "the copy of the end is missing or does not hold the engine's work: {:?}",
        s.agentd_log
    );
}

/// THE STOP AFTER A USER'S MESSAGE THAT WENT OUT WHILE THE RUN WAS HELD FOR THE CLAIM WAIT. The driver held the run once; at
/// the second ask the message replaced the goal module's wait and went out as a prompt; the engine answered it with its own
/// end of turn. The cancel is read right after that answer. The run keeps the outcome of that prompt and nothing is written to
/// the engine: the hold was not work, so the driver does not hand on that the engine may still work by itself. Before this item
/// the run ended as the user's stop and the engine was told once.
///
/// The hold of the test: the message is handed out inside the second turn-end question of the first stop, which exists only
/// after one hold, with a claim wait of 60 s; the cancel is delivered inside the event of the second answer.
#[tokio::test(flavor = "multi_thread")]
async fn b995_a_cancel_read_right_after_the_answer_of_a_users_message_sent_in_the_claim_wait_keeps_the_engines_outcome()
 {
    let setup = Setup {
        feed_at_ask: 2,
        ..Setup::TWO_ANSWERS
    };
    let s = run_of(
        setup,
        At::SecondAnswer,
        LONG_CLAIM_WAIT_MS,
        "b995-message-then-cancel",
    )
    .await;
    the_users_message_went_out_in_the_claim_wait(&s, 2);
    // TRIGGER PRESENT: the goal module waited in both asks of the first stop, so the driver held the run before the message
    // went out; two prompts; the cancel came at the second answer and no module was asked after it.
    assert_eq!((s.asks, s.waits), (2, 2), "{:?}", s.agentd_log);
    assert_eq!(s.goal_off, None);
    assert_eq!(s.prompts, 2, "{:?}", s.agentd_log);
    assert!(
        s.delivered,
        "the cancel was never delivered: {:?}",
        s.agentd_log
    );
    assert_eq!(s.asked_after, 0, "{:?}", s.agentd_log);
    reads_today(&s, &THE_ENGINES_OUTCOME);
    the_goal_module_never_said_that_the_engine_works(&s);
}

/// A USER'S MESSAGE IN THE CLAIM WAIT. A message of the user waits at the first turn end of an engine that never claims the
/// goal. It goes out as a prompt while the goal module still waits for a claim, once, and the engine answers it; with no cancel
/// the run ends with the engine's outcome. The message module is not told that the engine works, so it does not take the
/// answer for one the engine gave from its queue. Before this item it was told so, and in this test world, where the engine's
/// answer names no tokens, it sent the message a second time.
///
/// The hold of the test: the message is handed out inside the first turn-end question, in which the goal module always waits.
#[tokio::test(flavor = "multi_thread")]
async fn b995_a_users_message_in_the_claim_wait_goes_out_once_as_a_prompt_is_answered_and_the_run_keeps_the_engines_outcome()
 {
    let setup = Setup {
        feed_at_ask: 1,
        ..Setup::TWO_ANSWERS
    };
    let s = run_of(setup, At::Never, SHORT_CLAIM_WAIT_MS, "b995-message").await;
    the_users_message_went_out_in_the_claim_wait(&s, 1);
    // TRIGGER PRESENT: the goal module waited in the ask in which the message went out; nobody cancelled.
    assert!(s.waits >= 1, "{:?}", s.agentd_log);
    assert!(!s.delivered, "a cancel was delivered: {:?}", s.agentd_log);
    assert_eq!(
        s.prompts, 2,
        "the message went out more than once, or not at all: {:?}",
        s.agentd_log
    );
    reads_today(&s, &THE_ENGINES_OUTCOME);
    the_goal_module_never_said_that_the_engine_works(&s);
}

/// A ROUND OF THE ENGINE'S OWN OPEN IN THE CLAIM WAIT. The cancel is read while the driver holds the
/// run for the claim wait, and a module says that a round of the engine's own is open. The engine is at work after all: the
/// run ends as the user's stop and the engine is told once, by the driver's question. Before this item the hold itself ended
/// the run as the user's stop and the question was never put.
#[tokio::test(flavor = "multi_thread")]
async fn b995_a_round_of_the_engines_own_open_in_the_claim_wait_makes_the_cancel_the_users_stop_and_the_engine_is_told_once()
 {
    let setup = Setup {
        says_a_round_is_open: true,
        ..Setup::PLAIN
    };
    let s = run_of(setup, At::Hold, LONG_CLAIM_WAIT_MS, "b995-round-open").await;
    the_engine_had_ended_its_work(&s);
    // TRIGGER PRESENT: the cancel came up in the second ask of the stop, after one hold, and the goal module waited in both asks.
    assert_eq!((s.at_ask, s.asks, s.waits), (2, 2, 2), "{:?}", s.agentd_log);
    reads_today(&s, &THE_USERS_STOP);
    assert_eq!(
        s.round_questions, 1,
        "how often the driver asked whether a round is open: {:?}",
        s.agentd_log
    );
    the_goal_module_never_said_that_the_engine_works(&s);
}

/// THE FOURTH INSTANT, INSIDE THE STOP'S ASK. As the test of the cancel right after the review round's answer, with the cancel
/// delivered inside the first turn-end question of the second stop: the votes of that ask come back with the cancel up and are
/// dropped. The run keeps the engine's outcome and nothing is written to the engine.
#[tokio::test(flavor = "multi_thread")]
async fn b995_a_cancel_read_in_the_first_ask_after_the_review_rounds_answer_keeps_the_engines_outcome_when_the_first_stop_was_held()
 {
    let s = run_of(
        Setup::REVIEW_ROUND,
        At::SecondStopAsk,
        SHORT_CLAIM_WAIT_MS,
        "b995-review-held-in-ask",
    )
    .await;
    the_cancel_came_right_after_the_review_rounds_answer(&s);
    // TRIGGER PRESENT: the driver held the run at the first stop for the claim wait, and the wait ended with the module's note.
    assert!(
        s.waits >= 1,
        "the first stop was never held: {:?}",
        s.agentd_log
    );
    assert_eq!(s.asks, s.waits + 1, "{:?}", s.agentd_log);
    reads_today(&s, &THE_ENGINES_OUTCOME);
    the_goal_module_never_said_that_the_engine_works(&s);
}

/// THE FOURTH INSTANT WITH A MODULE'S PROMPT AS THE SECOND PROMPT. No review round: a module votes one prompt at the last
/// question of the run, after the claim wait has ended, and the engine answers it. The cancel is read right after that answer.
/// The run keeps the engine's outcome and nothing is written to the engine.
#[tokio::test(flavor = "multi_thread")]
async fn b995_a_cancel_read_right_after_the_answer_of_a_prompt_of_the_last_question_keeps_the_engines_outcome_when_the_first_stop_was_held()
 {
    let setup = Setup {
        prompt_at_the_seal: true,
        ..Setup::TWO_ANSWERS
    };
    let s = run_of(
        setup,
        At::SecondAnswer,
        SHORT_CLAIM_WAIT_MS,
        "b995-seal-prompt-held",
    )
    .await;
    // TRIGGER PRESENT: the engine ended its first turn itself with changed files and started no round; the driver held the run
    // at the first stop for the claim wait, which ended with the module's note; the module's prompt went out as the second
    // prompt and was answered; the cancel came at that answer and no module was asked after it.
    assert_eq!(
        s.answered.as_deref(),
        Some("end_turn"),
        "{:?}",
        s.agentd_log
    );
    assert!(s.files_changed >= 1);
    assert!(!s.a_round_started, "{}", s.engine_log);
    assert!(
        s.waits >= 1,
        "the first stop was never held: {:?}",
        s.agentd_log
    );
    assert_eq!(s.asks, s.waits + 1, "{:?}", s.agentd_log);
    assert!(s.goal_off.is_some(), "{:?}", s.agentd_log);
    assert_eq!(s.prompts, 2, "{:?}", s.agentd_log);
    assert_eq!(s.second_prompt.as_deref(), Some(ONE_MORE_THING));
    assert_eq!(s.message.as_deref(), Some(SECOND_MESSAGE));
    assert!(
        s.delivered,
        "the cancel was never delivered: {:?}",
        s.agentd_log
    );
    assert_eq!(s.asked_after, 0, "{:?}", s.agentd_log);
    assert!(
        s.copy_is_final && s.copy_holds_the_work,
        "the copy of the end is missing or does not hold the engine's work: {:?}",
        s.agentd_log
    );
    reads_today(&s, &THE_ENGINES_OUTCOME);
    the_goal_module_never_said_that_the_engine_works(&s);
}

/// THE WORK TREE IS MEASURED AGAIN AFTER A HOLD THAT IS NOT WORK. The engine ends its turn with a message and no changed file. A
/// file appears in the work tree after the driver measured the tree for the stop, while the run is about to be held for the claim
/// wait (an engine the harness cannot see at work may write one). The driver measures the tree again after the hold, as it does
/// after a hold for an engine at work. The turn-end questions of the stop carry the count that was made before the hold (no
/// changed file); the last question of the run, which comes after the hold, carries the new count (one). The run reads as one
/// that changed a file.
///
/// The hold of the test: a module of the test writes the file inside the first turn-end question, after the count of that
/// question was made, and notes the count each question carries. That is a state, not a time.
#[tokio::test(flavor = "multi_thread")]
async fn b995_the_work_tree_is_measured_again_after_the_run_was_held_for_the_claim_wait() {
    let setup = Setup {
        late_file: true,
        ..Setup::NO_CHANGE
    };
    let s = run_of(setup, At::Never, SHORT_CLAIM_WAIT_MS, "b995-late-file").await;
    // TRIGGER PRESENT: the engine ended its first turn itself with its message and got no other prompt; nobody cancelled; the
    // driver held the run for the claim wait, which ended with the goal module's note.
    assert_eq!(
        s.answered.as_deref(),
        Some("end_turn"),
        "the engine did not end its first turn itself: the test proves nothing\n{:?}",
        s.agentd_log
    );
    assert_eq!(
        s.message.as_deref(),
        Some(NO_CHANGE_MESSAGE),
        "{:?}",
        s.agentd_log
    );
    assert_eq!(s.prompts, 1, "{:?}", s.agentd_log);
    assert!(!s.delivered, "a cancel was delivered: {:?}", s.agentd_log);
    assert!(s.waits >= 1, "the run was never held: {:?}", s.agentd_log);
    assert!(s.goal_off.is_some(), "{:?}", s.agentd_log);
    the_goal_module_never_said_that_the_engine_works(&s);
    assert!(
        s.files_at_asks.len() >= 2,
        "the stop had one question only: {:?}",
        s.files_at_asks
    );
    assert!(
        s.files_at_asks.iter().all(|f| *f == Some(0)),
        "a turn-end question of the stop did not carry the count made before the hold: {:?}",
        s.files_at_asks
    );
    assert_eq!(
        s.files_at_the_seal,
        Some(Some(1)),
        "the tree was not measured again after the hold: the last question carried {:?}",
        s.files_at_the_seal
    );
    assert_eq!(
        s.outcome,
        DirectOutcome::ReportedDone,
        "label {:?}\n{:?}",
        s.label,
        s.agentd_log
    );
    assert_eq!(s.files_changed, 1);
}
