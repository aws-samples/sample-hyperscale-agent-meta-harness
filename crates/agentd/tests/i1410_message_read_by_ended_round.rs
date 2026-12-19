//! Issue 1410: a message the engine took behind a round is read only when the run that carried it has ended (the review of the
//! queued-runs count: by identity, an end line of the observer that names the message). Start lines alone prove nothing: a run that got
//! two `next` messages while a round of the goal loop ran had start lines for six later rounds at once, the open round ended with the
//! goal-complete tool, none of the later rounds ended, and both messages counted as read. The cases from before the identity read keep
//! their arrangement of start and end lines; where one of their runs stands for a message's run, its lines name the message, as the
//! observer writes them.
//!
//! The REAL message module, asked through the REAL vote of the modules (`Hooks`) after a stand-in for the goal module that votes what
//! the goal loop votes (`Wait` while the engine works through its rounds, `Done` once its round ended with the goal-complete tool),
//! against the server model (`MemoryStore`), with the observer's log of the engine's runs in a scratch file (`Wiring::rounds`). The
//! observer numbers its start lines and its end lines with two counters of its own (`engine/plugins/harness-rounds/index.js`), so the
//! end line of the round that ran after eleven others is numbered 12 whatever start lines came before it.
#![allow(clippy::unwrap_used)]

use agentd::acp::Watched;
use agentd::direct::classify::{PromptDone, RawEnd, classify};
use agentd::direct::hooks::{
    DirectHook, DriverCtl, Event, Hooks, PromptReplied, PromptSent, SessionStarted, TurnEnd,
    TurnVote,
};
use agentd::direct::messages::{MemoryStore, Message, MessagesHook, Mode, Settings, State, Wiring};
use agentd::events::EventRecorder;
use agentd::logging::MemoryLog;
use harness_protocol::common::Usage;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::watch;

const A: &str = "Message A: please also add a README line.";
const B: &str = "Message B: and name the function in the README line.";
const NOT_READ: &str = "not read; the run ended before this message was reached";
/// The words of the log line for a message a run of the engine that carried it by its id ended completed (the identity rule).
const READ: &str = "a run of the engine that carried this message by its id ended completed; no count of rounds decides it, and nothing is sent again";
/// What the message module's lines in the run's log begin with.
const LOG: &str = "direct messages: ";
/// The engine's time of the start lines the observer wrote at once for the runs the engine queued.
const QUEUED_AT: u64 = 1_797_448_680_449;

/// What the goal module votes: `Wait` while the engine works through the goal loop's rounds, `Done` once a round ended with the
/// goal-complete tool (the goal loop's done).
struct GoalLoop {
    working: AtomicBool,
    /// The goal module's wait for a sign that the engine claimed the goal (its claim wait, `crates/agentd/src/direct/goal/mod.rs`):
    /// `WaitIdle`, which does not say the engine works. It goes before `working`.
    claim_wait: AtomicBool,
}

impl DirectHook for GoalLoop {
    fn name(&self) -> &'static str {
        "goal"
    }

    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> agentd::BoxFuture<'a, TurnVote> {
        let vote = if self.claim_wait.load(Ordering::SeqCst) {
            TurnVote::WaitIdle {
                until: Duration::from_millis(20),
            }
        } else if self.working.load(Ordering::SeqCst) {
            TurnVote::Wait {
                until: Duration::from_millis(20),
            }
        } else {
            TurnVote::Done
        };
        Box::pin(std::future::ready(vote))
    }
}

struct Rig {
    hooks: Hooks,
    goal: Arc<GoalLoop>,
    hook: Arc<MessagesHook>,
    store: Arc<MemoryStore>,
    log: Arc<MemoryLog>,
    events: Arc<EventRecorder>,
    file: std::path::PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

/// The goal stand-in first and the message module last (its place in the product), bound to a run whose engine has an observer's log.
async fn rig(name: &str) -> Rig {
    rig_with(name, Settings::for_tests()).await
}

/// [`rig`] with the message module's own settings.
async fn rig_with(name: &str, settings: Settings) -> Rig {
    let file = std::env::temp_dir().join(format!(
        "i1410-rounds-{name}-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = MemoryStore::new();
    let hook = MessagesHook::new(store.clone(), settings);
    let log = MemoryLog::new();
    let events = EventRecorder::new("01M9P0R1B2C3D4E5F6G7H8J9KM", "direct");
    let (_cancel, rx) = watch::channel(false);
    hook.bind(
        Wiring::new(DriverCtl::new(), rx, log.clone())
            .with_events(events.clone())
            .with_rounds(file.clone()),
    );
    hook.on_event(&Event::SessionStarted(SessionStarted {
        session_id: "s1",
        number: 1,
        response: &json!({}),
        cwd: "/w",
        trigger: None,
    }));
    hook.flush().await;
    let goal = Arc::new(GoalLoop {
        working: AtomicBool::new(true),
        claim_wait: AtomicBool::new(false),
    });
    let hooks = Hooks::new(vec![
        goal.clone() as Arc<dyn DirectHook>,
        hook.clone() as Arc<dyn DirectHook>,
    ]);
    Rig {
        hooks,
        goal,
        hook,
        store,
        log,
        events,
        file,
    }
}

/// The observer writes a start line numbered `n` with the engine's time `t`.
fn start(r: &Rig, n: u64, t: u64) {
    line(r, &json!({"ev": "start", "n": n, "t": t}));
}

/// The observer writes an end line numbered `n`.
fn end(r: &Rig, n: u64) {
    line(
        r,
        &json!({"ev": "end", "n": n, "t": QUEUED_AT + 1_000 * n, "status": "completed", "iterations": 1, "text": "ok"}),
    );
}

/// The observer's start and end line of the run that carried the messages `ids` (the identity read: the observer names the ids of the
/// harness's marks in a run's input on both lines of that run), numbered `start_n` and `end_n`; its run completes with a model call.
fn run_naming(r: &Rig, start_n: u64, end_n: u64, ids: &[&str]) {
    let run = format!("run-of-{}", ids.join("-"));
    start_of(r, start_n, &run, ids);
    end_of(r, end_n, &run, ids, "completed", 1);
}

fn line(r: &Rig, v: &Value) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&r.file)
        .unwrap();
    writeln!(f, "{v}").unwrap();
}

/// The vote of the modules at a turn end (`seal` false) or at the seal before the review round, with `left_s` seconds of the run left.
async fn ask(r: &Rig, seal: bool, left_s: u64) -> TurnVote {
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
    let end = TurnEnd {
        n: 1,
        session_id: Some("s1"),
        session: 1,
        raw: &raw,
        classified: &classified,
        files_changed: Some(1),
        interrupted: false,
        engine_working: false,
        time_left: Duration::from_secs(left_s),
        tool_calls: 2,
    };
    if seal {
        r.hooks.seal_before_round(&end).await
    } else {
        r.hooks.turn_end(&end).await
    }
}

fn sent(r: &Rig, no: u32, text: &str) {
    r.hook.on_event(&Event::PromptSent(PromptSent {
        no,
        session_id: "s1",
        text,
        origin: None,
    }));
}

/// The engine answers prompt `no`: at once with no work (it put the prompt in its own queue), or after a run of its own.
fn replied(r: &Rig, no: u32, ran: bool) {
    r.hook.on_event(&Event::PromptReplied(PromptReplied {
        no,
        session_id: "s1",
        stop_reason: Some("end_turn"),
        usage: ran.then_some(Usage {
            input_tokens: 100,
            output_tokens: 10,
            cache_read_input_tokens: 0,
            cache_write_input_tokens: 0,
        }),
        error: None,
    }));
}

/// Message `id` is accepted and voted at a turn end while the goal module says the engine works by itself; the engine takes it behind
/// the round it is working on and answers prompt `no` at once.
async fn taken_behind_the_round(r: &Rig, id: &str, text: &str, no: u32) {
    r.store
        .accept(Message {
            id: id.into(),
            text: text.into(),
            mode: Mode::Next,
            epoch: "s1".into(),
            seq: 0,
        })
        .unwrap();
    r.hook.offer(r.store.handout());
    assert_eq!(
        ask(r, false, 10_000).await,
        TurnVote::Prompt(text.to_string()),
        "{:?}",
        r.log.lines()
    );
    sent(r, no, text);
    replied(r, no, false);
    r.hook.flush().await;
    assert_eq!(r.store.state(id), Some(State::Delivered { turn: no }));
}

/// The case of the issue up to the goal loop's done: ten rounds ran in turn and round 11 is open; messages A and B go out while the
/// engine works by itself and it takes both behind round 11; the observer writes start lines for rounds 12 to 17 at once, with one
/// engine time; round 11 ends with the goal-complete tool (end line 11) and no later round ends.
async fn queued_behind_the_round_that_ends_the_loop(r: &Rig) {
    sent(r, 1, "the task");
    replied(r, 1, true);
    for n in 1..=10 {
        start(r, n, QUEUED_AT - 100_000 + n);
        end(r, n);
    }
    start(r, 11, QUEUED_AT - 1_000);
    taken_behind_the_round(r, "mA", A, 2).await;
    taken_behind_the_round(r, "mB", B, 3).await;
    for n in 12..=17 {
        start(r, n, QUEUED_AT);
    }
    end(r, 11);
    // The goal loop's done: its round ended with the goal-complete tool, and the goal module votes `Done`.
    r.goal.working.store(false, Ordering::SeqCst);
    // TRIGGER PRESENT: both were taken behind round 11.
    for id in ["mA", "mB"] {
        assert!(
            r.log.lines().iter().any(|l| *l
                == format!(
                    "{LOG}message {id} went out while the engine worked by itself; the engine took it behind its round and is kept"
                )),
            "{:?}",
            r.log.lines()
        );
    }
}

/// The log lines that say a message was read.
fn settled(r: &Rig, id: &str) -> usize {
    r.log
        .lines()
        .iter()
        .filter(|l| {
            l.starts_with(&format!("{LOG}message {id}: ")) && l.ends_with("nothing is sent again")
        })
        .count()
}

/// The notices the user receives about a message the engine never reached (`turn.progress`, kind `notify`, reason `message-not-read`).
fn not_read(r: &Rig) -> Vec<Value> {
    r.events
        .drain()
        .into_iter()
        .filter_map(|e| match e.payload {
            harness_protocol::envelope::Payload::Inline { value } => Some(value),
            _ => None,
        })
        .filter(|v| v["kind"] == "notify" && v["reason"] == "message-not-read")
        .collect()
}

/// The module posted the outcome not-read for `id` (`MessageStore::not_read`).
fn posted_not_read(r: &Rig, id: &str) -> bool {
    r.store
        .calls()
        .iter()
        .any(|c| *c == format!("not-read {id}"))
}

/// The run of the issue: both messages are unread after the goal loop's done. The goal module's `Done` lets the message module's vote
/// through: A goes out again as an ordinary prompt to the idle engine, B waits behind it and goes out after it, each once, before the
/// review round; neither is logged as read, and the control plane's record holds each delivered in the turn of its first send, never
/// marked not read.
#[tokio::test]
async fn i1410_messages_queued_behind_the_round_that_ended_the_loop_go_out_again_in_order_once_each()
 {
    let r = rig("again").await;
    queued_behind_the_round_that_ends_the_loop(&r).await;
    let mut again = Vec::new();
    // The turn end after the goal loop's done: A goes out again to the idle engine, which runs it.
    let vote = ask(&r, false, 10_000).await;
    assert_eq!(vote, TurnVote::Prompt(A.to_string()), "{:?}", r.log.lines());
    again.push(vote);
    sent(&r, 4, A);
    replied(&r, 4, true);
    // B waited behind A in the engine's queue; it goes out next, here at the seal before the review round.
    let vote = ask(&r, true, 10_000).await;
    assert_eq!(vote, TurnVote::Prompt(B.to_string()), "{:?}", r.log.lines());
    again.push(vote);
    sent(&r, 5, B);
    replied(&r, 5, true);
    // Once each: the next turn end and the seal before the review round have nothing more to send.
    assert_eq!(ask(&r, false, 10_000).await, TurnVote::Done);
    assert_eq!(ask(&r, true, 10_000).await, TurnVote::Done);
    assert!(
        r.log.lines().iter().any(|l| l.contains(
            "nothing is pending before the review round; admission stays open until the seal after it"
        )),
        "{:?}",
        r.log.lines()
    );
    assert_eq!(
        again,
        [
            TurnVote::Prompt(A.to_string()),
            TurnVote::Prompt(B.to_string())
        ],
        "A before B, each once"
    );
    for id in ["mA", "mB"] {
        assert_eq!(
            settled(&r, id),
            0,
            "{id} logged as read: {:?}",
            r.log.lines()
        );
        assert!(!posted_not_read(&r, id), "{id}: {:?}", r.store.calls());
    }
    r.hook.flush().await;
    // The second send of each is the same delivery: no second claim, the record keeps the turn of the first send, and no tripwire.
    let stats = r.hook.stats();
    assert_eq!((stats.claims, stats.delivered, stats.tripwires), (2, 2, 0));
    assert_eq!(r.store.state("mA"), Some(State::Delivered { turn: 2 }));
    assert_eq!(r.store.state("mB"), Some(State::Delivered { turn: 3 }));
    assert!(not_read(&r).is_empty());
}

/// The same run where a later round ends after the take: the engine ran one round behind round 11, so A is read and not sent again
/// (what the base did for a message the engine ran). B needs a round of its own behind A's, and none ended: B goes out again.
#[tokio::test]
async fn i1410_a_later_round_that_ended_marks_the_first_message_read() {
    let r = rig("later").await;
    queued_behind_the_round_that_ends_the_loop(&r).await;
    // The round after round 11 is A's: its end line names A.
    end_of(&r, 12, "run-12", &["mA"], "completed", 1);
    let vote = ask(&r, false, 10_000).await;
    assert_eq!(vote, TurnVote::Prompt(B.to_string()), "{:?}", r.log.lines());
    assert!(
        r.log
            .lines()
            .iter()
            .any(|l| *l == format!("{LOG}message mA: {READ}")),
        "{:?}",
        r.log.lines()
    );
    assert_eq!(settled(&r, "mA"), 1, "{:?}", r.log.lines());
    assert_eq!(settled(&r, "mB"), 0, "{:?}", r.log.lines());
    sent(&r, 4, B);
    replied(&r, 4, true);
    assert_eq!(ask(&r, true, 10_000).await, TurnVote::Done);
    assert_eq!(settled(&r, "mA"), 1, "{:?}", r.log.lines());
    assert!(not_read(&r).is_empty());
}

/// The same run when the run's time is spent at the seal: neither message can go out again, and each is named not read once, oldest
/// first, with the outcome `not-read` owed and posted.
#[tokio::test]
async fn i1410_with_no_time_left_both_messages_are_named_not_read_once() {
    let r = rig("late").await;
    queued_behind_the_round_that_ends_the_loop(&r).await;
    // Less than the 300 s a message turn needs are left of the run.
    let vote = ask(&r, true, 100).await;
    assert!(!matches!(vote, TurnVote::Prompt(_)), "{vote:?}");
    r.hook.close().await;
    let told = not_read(&r);
    let words: Vec<(&str, &str)> = told
        .iter()
        .map(|v| {
            (
                v["messageId"].as_str().unwrap(),
                v["detail"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        words,
        [("mA", NOT_READ), ("mB", NOT_READ)],
        "{told:?}\n{:?}",
        r.log.lines()
    );
    for id in ["mA", "mB"] {
        assert!(posted_not_read(&r, id), "{id}: {:?}", r.store.calls());
        assert_eq!(settled(&r, id), 0, "{:?}", r.log.lines());
    }
    // Once: a second close names nothing again.
    r.hook.close().await;
    assert!(not_read(&r).is_empty());
}

/// A run whose observer writes the start and the end line of every round in turn (one prompt, one run) reads as on the base: two
/// messages taken behind round 2, and rounds 3 and 4 run one after the other: both are read and nothing is sent again.
#[tokio::test]
async fn i1410_one_round_after_another_reads_as_on_the_base() {
    let r = rig("in-turn").await;
    sent(&r, 1, "the task");
    replied(&r, 1, true);
    start(&r, 1, 1);
    end(&r, 1);
    start(&r, 2, 2);
    taken_behind_the_round(&r, "mA", A, 2).await;
    taken_behind_the_round(&r, "mB", B, 3).await;
    end(&r, 2);
    // Rounds 3 and 4 are the runs of A and B: the observer names each on the lines of its run.
    run_naming(&r, 3, 3, &["mA"]);
    run_naming(&r, 4, 4, &["mB"]);
    r.goal.working.store(false, Ordering::SeqCst);
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Done,
        "{:?}",
        r.log.lines()
    );
    for id in ["mA", "mB"] {
        assert!(
            r.log
                .lines()
                .iter()
                .any(|l| *l == format!("{LOG}message {id}: {READ}")),
            "{:?}",
            r.log.lines()
        );
    }
    assert_eq!(ask(&r, true, 10_000).await, TurnVote::Done);
    assert!(not_read(&r).is_empty());
    assert_eq!(r.hook.stats().delivered, 2);
}

/// The number rules of the rounds reader (`crates/agentd/src/direct/goal/rounds.rs`): each engine process numbers its start and end lines
/// from 1 (a start numbered 1 opens the next process, and so does an end numbered 1 after other end lines when its start line was lost).
/// The identity rule reads no number: the lines of a later process that do not name the message read nothing, whatever their numbers,
/// and a line that names it reads it in any process (`d1410id_a_message_a_later_engine_process_ran_is_read_once`).
#[tokio::test]
async fn i1410_rounds_of_a_later_engine_process_do_not_read_a_message() {
    // A start numbered 1 opens the next process: its rounds 1 to 3 start and end, and the message stays unread.
    let r = rig("restart").await;
    sent(&r, 1, "the task");
    replied(&r, 1, true);
    start(&r, 1, 1);
    end(&r, 1);
    start(&r, 2, 2);
    taken_behind_the_round(&r, "mA", A, 2).await;
    end(&r, 2);
    for n in 1..=3 {
        start(&r, n, 10 + n);
        end(&r, n);
    }
    r.goal.working.store(false, Ordering::SeqCst);
    let vote = ask(&r, false, 10_000).await;
    assert_eq!(vote, TurnVote::Prompt(A.to_string()), "{:?}", r.log.lines());
    assert_eq!(settled(&r, "mA"), 0, "{:?}", r.log.lines());

    // An end numbered 1 after other end lines opens the next process too (its start line was lost): ends 1 to 3 of it do not read the
    // message, which needed end 3 of the process it was taken in.
    let r = rig("lost-start").await;
    sent(&r, 1, "the task");
    replied(&r, 1, true);
    start(&r, 1, 1);
    end(&r, 1);
    start(&r, 2, 2);
    taken_behind_the_round(&r, "mA", A, 2).await;
    end(&r, 2);
    for n in 1..=3 {
        end(&r, n);
    }
    r.goal.working.store(false, Ordering::SeqCst);
    let vote = ask(&r, false, 10_000).await;
    assert_eq!(vote, TurnVote::Prompt(A.to_string()), "{:?}", r.log.lines());
    assert_eq!(settled(&r, "mA"), 0, "{:?}", r.log.lines());

    // A start numbered 1 opens the next process also when the process before wrote no end line: the message was taken while round 1
    // of the first process was open, and rounds 1 and 2 of the next process end; they are no round of the message's.
    let r = rig("restart-no-end").await;
    sent(&r, 1, "the task");
    replied(&r, 1, true);
    start(&r, 1, 1);
    taken_behind_the_round(&r, "mA", A, 2).await;
    for n in 1..=2 {
        start(&r, n, 10 + n);
        end(&r, n);
    }
    r.goal.working.store(false, Ordering::SeqCst);
    let vote = ask(&r, false, 10_000).await;
    assert_eq!(vote, TurnVote::Prompt(A.to_string()), "{:?}", r.log.lines());
    assert_eq!(settled(&r, "mA"), 0, "{:?}", r.log.lines());
}

/// The ended rounds are counted again when the engine answers, when nothing counted them as the prompt went out (the observer's log did
/// not exist yet): the round in flight then is the message's, so the end of the round after it reads the message, and nothing is sent
/// again.
#[tokio::test]
async fn i1410_the_round_open_at_the_answer_counts_when_nothing_counted_it_at_the_send() {
    let r = rig("at-answer").await;
    sent(&r, 1, "the task");
    replied(&r, 1, true);
    r.store
        .accept(Message {
            id: "mA".into(),
            text: A.into(),
            mode: Mode::Next,
            epoch: "s1".into(),
            seq: 0,
        })
        .unwrap();
    r.hook.offer(r.store.handout());
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Prompt(A.to_string())
    );
    // TRIGGER PRESENT: no log of the engine's runs when the prompt goes out.
    assert!(!r.file.exists());
    sent(&r, 2, A);
    start(&r, 1, 1);
    replied(&r, 2, false);
    r.hook.flush().await;
    end(&r, 1);
    // The run after the one open at the answer is A's: the observer names A on its lines.
    run_naming(&r, 2, 2, &["mA"]);
    r.goal.working.store(false, Ordering::SeqCst);
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Done,
        "{:?}",
        r.log.lines()
    );
    assert_eq!(settled(&r, "mA"), 1, "{:?}", r.log.lines());
}

/// A message voted again whose prompt has not gone out when the run ends is named not read at the close, also when a round of the
/// engine ended in between: that round is not the message's, which waited for its second send.
#[tokio::test]
async fn i1410_a_message_voted_again_is_named_not_read_at_the_close_whatever_ended_since() {
    let r = rig("again-close").await;
    queued_behind_the_round_that_ends_the_loop(&r).await;
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Prompt(A.to_string())
    );
    end(&r, 12);
    end(&r, 13);
    r.hook.close().await;
    let ids: Vec<String> = not_read(&r)
        .iter()
        .filter_map(|v| v["messageId"].as_str().map(String::from))
        .collect();
    assert_eq!(ids, ["mA", "mB"], "{:?}", r.log.lines());
    assert_eq!(settled(&r, "mA"), 0, "{:?}", r.log.lines());
}

/// A message voted again whose prompt the driver did not send is voted again at the next ask, also when a round of the engine ended in
/// between: that round is not the message's. The log says why it goes out again, in the words of issue 1410.
#[tokio::test]
async fn i1410_a_vote_the_driver_did_not_send_is_made_again_whatever_ended_since() {
    let r = rig("again-vote").await;
    queued_behind_the_round_that_ends_the_loop(&r).await;
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Prompt(A.to_string())
    );
    assert!(
        r.log
            .lines()
            .iter()
            .any(|l| *l == format!("{LOG}message mA: {AGAIN}")),
        "{:?}",
        r.log.lines()
    );
    end(&r, 12);
    assert_eq!(
        ask(&r, true, 10_000).await,
        TurnVote::Prompt(A.to_string()),
        "{:?}",
        r.log.lines()
    );
    assert_eq!(settled(&r, "mA"), 0, "{:?}", r.log.lines());
}

/// When the observer's log was never written, a message taken behind a round goes out again, and
/// the log line says that the observer's log could not be read.
#[tokio::test]
async fn i1410_with_no_log_of_rounds_the_message_goes_out_again_and_the_log_says_why() {
    let r = rig("no-log").await;
    sent(&r, 1, "the task");
    replied(&r, 1, true);
    taken_behind_the_round(&r, "mA", A, 2).await;
    // TRIGGER PRESENT: no log of the engine's runs.
    assert!(!r.file.exists());
    r.goal.working.store(false, Ordering::SeqCst);
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Prompt(A.to_string())
    );
    assert!(
        r.log
            .lines()
            .iter()
            .any(|l| *l == format!("{LOG}message mA: {AGAIN_NO_LOG}")),
        "{:?}",
        r.log.lines()
    );
}

/// Review of issue 1410: the run of the issue up to the end of its second send. The loop of the issue left start lines 12 to 17
/// without an end; A and B go out again to the idle engine and each runs one round (start lines 18 and 19, end lines 12 and 13).
/// The engine works by itself again afterwards: round 20 is open (end line 13 is the newest).
async fn orphan_starts_then_a_new_loop(r: &Rig) {
    queued_behind_the_round_that_ends_the_loop(r).await;
    assert_eq!(ask(r, false, 10_000).await, TurnVote::Prompt(A.to_string()));
    sent(r, 4, A);
    start(r, 18, QUEUED_AT + 18_000);
    end(r, 12);
    replied(r, 4, true);
    assert_eq!(ask(r, true, 10_000).await, TurnVote::Prompt(B.to_string()));
    sent(r, 5, B);
    start(r, 19, QUEUED_AT + 19_000);
    end(r, 13);
    replied(r, 5, true);
    r.hook.flush().await;
    // The goal loop runs again: round 20 starts while the engine works by itself.
    r.goal.working.store(true, Ordering::SeqCst);
    start(r, 20, QUEUED_AT + 20_000);
}

/// Review of issue 1410: start lines without an end, left by a loop that queued runs it never ran, do not shift the count for a message
/// taken in a later loop of the same engine process. Message C is taken while round 20 runs; round 20 ends (end line 14), C's own round
/// runs and ends (start line 21, end line 15) and the loop ends: C was read once and is not sent again.
#[tokio::test]
async fn d1410fix_orphan_start_lines_do_not_send_a_message_the_engine_ran_again() {
    const C: &str = "Message C: and add a usage line.";
    let r = rig("orphans").await;
    orphan_starts_then_a_new_loop(&r).await;
    taken_behind_the_round(&r, "mC", C, 6).await;
    // TRIGGER PRESENT: six start lines of the log have no end, so the start lines run six above the end lines.
    end(&r, 14);
    // C's own round: the observer names C on its start line 21 and its end line 15.
    run_naming(&r, 21, 15, &["mC"]);
    r.goal.working.store(false, Ordering::SeqCst);
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Done,
        "{:?}",
        r.log.lines()
    );
    assert_eq!(ask(&r, true, 10_000).await, TurnVote::Done);
    assert_eq!(settled(&r, "mC"), 1, "{:?}", r.log.lines());
    assert!(
        r.log
            .lines()
            .iter()
            .any(|l| *l == format!("{LOG}message mC: {READ}")),
        "{:?}",
        r.log.lines()
    );
    assert!(
        !r.log
            .lines()
            .iter()
            .any(|l| l.contains("message mC: ") && l.contains("the message goes out again")),
        "{:?}",
        r.log.lines()
    );
    assert!(not_read(&r).is_empty());
}

/// Review of issue 1410: the order rule on the axis of ended rounds, after start lines without an end. C and D are taken while round 20
/// runs: C needs the end of round 20 and of its own round, D one more. When only C's round has ended, C is read and D goes out again;
/// when D's round has ended too, both are read and nothing goes out again.
#[tokio::test]
async fn d1410fix_after_orphan_start_lines_each_message_needs_one_ended_round_of_its_own() {
    const C: &str = "Message C: and add a usage line.";
    const D: &str = "Message D: and a line on errors.";
    // Only C's round ended after round 20: C is read, D goes out again.
    let r = rig("orphans-two-short").await;
    orphan_starts_then_a_new_loop(&r).await;
    taken_behind_the_round(&r, "mC", C, 6).await;
    taken_behind_the_round(&r, "mD", D, 7).await;
    // The runs of C and D begin (start lines 21 and 22 name them), round 20 ends, and C's run ends (end line 15 names C).
    start_of(&r, 21, "run-of-mC", &["mC"]);
    start_of(&r, 22, "run-of-mD", &["mD"]);
    end(&r, 14);
    end_of(&r, 15, "run-of-mC", &["mC"], "completed", 1);
    r.goal.working.store(false, Ordering::SeqCst);
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Prompt(D.to_string()),
        "{:?}",
        r.log.lines()
    );
    assert_eq!(settled(&r, "mC"), 1, "{:?}", r.log.lines());
    assert_eq!(settled(&r, "mD"), 0, "{:?}", r.log.lines());

    // Both rounds ended: both are read and nothing goes out again.
    let r = rig("orphans-two").await;
    orphan_starts_then_a_new_loop(&r).await;
    taken_behind_the_round(&r, "mC", C, 6).await;
    taken_behind_the_round(&r, "mD", D, 7).await;
    start_of(&r, 21, "run-of-mC", &["mC"]);
    start_of(&r, 22, "run-of-mD", &["mD"]);
    end(&r, 14);
    end_of(&r, 15, "run-of-mC", &["mC"], "completed", 1);
    end_of(&r, 16, "run-of-mD", &["mD"], "completed", 1);
    r.goal.working.store(false, Ordering::SeqCst);
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Done,
        "{:?}",
        r.log.lines()
    );
    assert_eq!(ask(&r, true, 10_000).await, TurnVote::Done);
    for id in ["mC", "mD"] {
        assert_eq!(settled(&r, id), 1, "{id}: {:?}", r.log.lines());
    }
    assert!(
        !r.log
            .lines()
            .iter()
            .any(|l| l.contains("the message goes out again")
                && (l.contains("message mC: ") || l.contains("message mD: "))),
        "{:?}",
        r.log.lines()
    );
    assert!(not_read(&r).is_empty());
}

/// The message of the two sequences of the review of the ended-round count.
const M: &str = "Message M: and keep the old flag working.";

/// The review of the ended-round count, sequence S1, as the review read the observer: start lines for several runs at once, and the end
/// lines one by one, so a round can run while the newest line is an end line. Round 1 starts and ends, the engine queues runs 2 to 5 at one
/// engine time, and run 2 ends; M is taken now (the newest line is end 2, and runs 3, 4 and 5 wait ahead of M in the engine's queue); M's
/// own start line 6 is written, and round 3 ends with the goal-complete tool, so runs 4, 5 and M's run never run.
async fn s1_runs_queued_ahead_of_the_take(r: &Rig) {
    sent(r, 1, "the task");
    replied(r, 1, true);
    start(r, 1, QUEUED_AT - 10_000);
    end(r, 1);
    for n in 2..=5 {
        start(r, n, QUEUED_AT);
    }
    end(r, 2);
    taken_behind_the_round(r, "mM", M, 2).await;
    start(r, 6, QUEUED_AT + 6_000);
    end(r, 3);
    // The goal loop's done: round 3 ended with the goal-complete tool.
    r.goal.working.store(false, Ordering::SeqCst);
}

/// The review of the ended-round count, sequence S2: start lines 1, 2 and 3 are written at once, M is taken (round 1 is in flight and runs
/// 2 and 3 wait ahead of M), round 1 ends and round 2 ends with the goal-complete tool: run 3 and M's run never run.
async fn s2_runs_queued_with_a_round_in_flight(r: &Rig) {
    sent(r, 1, "the task");
    replied(r, 1, true);
    for n in 1..=3 {
        start(r, n, QUEUED_AT);
    }
    taken_behind_the_round(r, "mM", M, 2).await;
    end(r, 1);
    end(r, 2);
    r.goal.working.store(false, Ordering::SeqCst);
}

/// The run goes on after the goal loop's done with time left: M was never read, so it goes out again as an ordinary prompt to the idle
/// engine, once, and is never logged as read or named not read; its record keeps the turn of its first send.
async fn goes_out_again_once(r: &Rig) {
    let vote = ask(r, false, 10_000).await;
    assert_eq!(vote, TurnVote::Prompt(M.to_string()), "{:?}", r.log.lines());
    assert!(
        r.log
            .lines()
            .iter()
            .any(|l| *l == format!("{LOG}message mM: {AGAIN}")),
        "{:?}",
        r.log.lines()
    );
    sent(r, 3, M);
    replied(r, 3, true);
    assert_eq!(ask(r, false, 10_000).await, TurnVote::Done);
    assert_eq!(ask(r, true, 10_000).await, TurnVote::Done);
    assert_eq!(settled(r, "mM"), 0, "{:?}", r.log.lines());
    r.hook.flush().await;
    let stats = r.hook.stats();
    assert_eq!((stats.claims, stats.delivered, stats.tripwires), (1, 1, 0));
    assert_eq!(r.store.state("mM"), Some(State::Delivered { turn: 2 }));
    assert!(!posted_not_read(r, "mM"), "{:?}", r.store.calls());
    assert!(not_read(r).is_empty());
}

/// The run's time is spent at the seal: M cannot go out again and is named not read once, with the outcome `not-read` owed and posted.
async fn named_not_read_once(r: &Rig) {
    let vote = ask(r, true, 100).await;
    assert!(!matches!(vote, TurnVote::Prompt(_)), "{vote:?}");
    r.hook.close().await;
    let told = not_read(r);
    let words: Vec<(&str, &str)> = told
        .iter()
        .map(|v| {
            (
                v["messageId"].as_str().unwrap(),
                v["detail"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(words, [("mM", NOT_READ)], "{told:?}\n{:?}", r.log.lines());
    assert!(posted_not_read(r, "mM"), "{:?}", r.store.calls());
    assert_eq!(settled(r, "mM"), 0, "{:?}", r.log.lines());
    r.hook.close().await;
    assert!(not_read(r).is_empty());
}

/// The review of the ended-round count, S1: the runs the engine queued ahead of M at the take are counted, so the end of round 3 does not
/// read M, which still waited in the engine's queue when the loop ended: M goes out again to the idle engine.
#[tokio::test]
async fn d1410fixfix_s1_runs_queued_ahead_of_the_take_keep_the_message_unread_and_it_goes_out_again()
 {
    let r = rig("s1-again").await;
    s1_runs_queued_ahead_of_the_take(&r).await;
    goes_out_again_once(&r).await;
}

/// The review of the ended-round count, S1 with no time left at the seal: M is named not read once.
#[tokio::test]
async fn d1410fixfix_s1_with_no_time_left_the_message_is_named_not_read_once() {
    let r = rig("s1-late").await;
    s1_runs_queued_ahead_of_the_take(&r).await;
    named_not_read_once(&r).await;
}

/// The review of the ended-round count, S2: with a round in flight and two more runs queued ahead of M at the take, the end of rounds 1 and
/// 2 does not read M: M goes out again to the idle engine.
#[tokio::test]
async fn d1410fixfix_s2_runs_queued_behind_the_round_in_flight_keep_the_message_unread_and_it_goes_out_again()
 {
    let r = rig("s2-again").await;
    s2_runs_queued_with_a_round_in_flight(&r).await;
    goes_out_again_once(&r).await;
}

/// The review of the ended-round count, S2 with no time left at the seal: M is named not read once.
#[tokio::test]
async fn d1410fixfix_s2_with_no_time_left_the_message_is_named_not_read_once() {
    let r = rig("s2-late").await;
    s2_runs_queued_with_a_round_in_flight(&r).await;
    named_not_read_once(&r).await;
}

/// The review of the ended-round count, the guard on the other side: in S1, when the runs queued ahead of M and M's own run all end (rounds
/// 3 to 6), M is read once and not sent again.
#[tokio::test]
async fn d1410fixfix_s1_when_the_runs_ahead_and_the_messages_own_run_end_it_is_read_once() {
    let r = rig("s1-ran").await;
    sent(&r, 1, "the task");
    replied(&r, 1, true);
    start(&r, 1, QUEUED_AT - 10_000);
    end(&r, 1);
    for n in 2..=5 {
        start(&r, n, QUEUED_AT);
    }
    end(&r, 2);
    taken_behind_the_round(&r, "mM", M, 2).await;
    // M's run is run 6: the observer names M on its start line 6 and on its end line.
    start_of(&r, 6, "run-of-mM", &["mM"]);
    for n in 3..=5 {
        end(&r, n);
    }
    end_of(&r, 6, "run-of-mM", &["mM"], "completed", 1);
    r.goal.working.store(false, Ordering::SeqCst);
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Done,
        "{:?}",
        r.log.lines()
    );
    assert_eq!(ask(&r, true, 10_000).await, TurnVote::Done);
    assert_eq!(settled(&r, "mM"), 1, "{:?}", r.log.lines());
    assert!(not_read(&r).is_empty());
}

// ---- the identity read (review of the queued-runs count): a message is read when an end line names it ---------------------------

/// The words of the notice the close gives a message whose round began and had not finished as a completed round when the run ended.
const MAYBE_AT_END: &str = "may not have been read; the run ended before the engine finished the round that carried this message";
/// The words of that notice when too little of the run's time is left to send the message again (the run has not ended yet).
const MAYBE_TIME: &str =
    "may not have been read; time ran out before the round that carried this message completed";
/// The words of that notice when the run's allowance of message turns is spent (the run has not ended yet).
const MAYBE_ALLOWANCE: &str = "may not have been read; the run's allowance of message turns was spent before the round that carried this message completed";
/// The log line of a message voted again to the idle engine, by the identity rule.
const AGAIN: &str =
    "the engine is idle and no completed round named the message; the message goes out again";
/// The same line when the observer's log could not be read.
const AGAIN_NO_LOG: &str = "the engine is idle and no completed round named the message (the observer's log could not be read); the message goes out again";

/// The observer's start line of the run `run`, numbered `n`, whose input held the marks of `ids` (none: a run of the goal loop).
fn start_of(r: &Rig, n: u64, run: &str, ids: &[&str]) {
    let mut v = json!({"ev": "start", "n": n, "t": QUEUED_AT + 1_000 * n, "runId": run});
    if !ids.is_empty() {
        v["messageIds"] = json!(ids);
    }
    line(r, &v);
}

/// The observer's end line of the run `run`, numbered `n`, with its status and its model calls, naming `ids` as the start line did.
fn end_of(r: &Rig, n: u64, run: &str, ids: &[&str], status: &str, iterations: u32) {
    let mut v = json!({"ev": "end", "n": n, "t": QUEUED_AT + 1_000 * n + 500, "runId": run, "status": status,
        "iterations": iterations, "text": "ok"});
    if !ids.is_empty() {
        v["messageIds"] = json!(ids);
    }
    line(r, &v);
}

/// The first prompt's run starts and ends, and the goal loop's round 2 is under way when M is taken behind it (prompt 2).
async fn m_taken_behind_round_two(r: &Rig) {
    sent(r, 1, "the task");
    replied(r, 1, true);
    start_of(r, 1, "run-1", &[]);
    end_of(r, 1, "run-1", &[], "completed", 3);
    start_of(r, 2, "run-2", &[]);
    taken_behind_the_round(r, "mM", M, 2).await;
}

/// The review of the queued-runs count, finding 2 and sequence C1: the goal module's wait for the claim (`WaitIdle`, which does not say the
/// engine works) holds the first turn end while the plugin's rounds 2 and 3 have begun. M is taken in the loop that follows, round 2 ends
/// and round 3 ends with the goal-complete tool; M's run never begins. No line names M, so M goes out again to the idle engine.
#[tokio::test]
async fn d1410id_c1_a_claim_wait_turn_end_with_rounds_under_way_leaves_a_later_message_unread() {
    let r = rig("c1").await;
    sent(&r, 1, "the task");
    replied(&r, 1, true);
    start_of(&r, 1, "run-1", &[]);
    end_of(&r, 1, "run-1", &[], "completed", 3);
    // The first turn end: the goal module waits for a sign of the claim; the plugin's rounds 2 and 3 have begun meanwhile.
    start_of(&r, 2, "run-2", &[]);
    start_of(&r, 3, "run-3", &[]);
    r.goal.claim_wait.store(true, Ordering::SeqCst);
    let vote = ask(&r, false, 10_000).await;
    // TRIGGER PRESENT: a turn end held by the claim wait, at which no module said the engine works.
    assert!(matches!(vote, TurnVote::WaitIdle { .. }), "{vote:?}");
    r.goal.claim_wait.store(false, Ordering::SeqCst);
    taken_behind_the_round(&r, "mM", M, 2).await;
    end_of(&r, 2, "run-2", &[], "completed", 2);
    end_of(&r, 3, "run-3", &[], "completed", 2);
    r.goal.working.store(false, Ordering::SeqCst);
    goes_out_again_once(&r).await;
}

/// The review of the queued-runs count: two messages that one run carried (the engine took both into the input of one run) are both read
/// when that run ends, and neither goes out again.
#[tokio::test]
async fn d1410id_two_messages_one_run_carried_are_both_read_once() {
    let r = rig("two-in-one").await;
    sent(&r, 1, "the task");
    replied(&r, 1, true);
    start_of(&r, 1, "run-1", &[]);
    end_of(&r, 1, "run-1", &[], "completed", 3);
    start_of(&r, 2, "run-2", &[]);
    taken_behind_the_round(&r, "mA", A, 2).await;
    taken_behind_the_round(&r, "mB", B, 3).await;
    end_of(&r, 2, "run-2", &[], "completed", 2);
    start_of(&r, 3, "run-3", &["mA", "mB"]);
    end_of(&r, 3, "run-3", &["mA", "mB"], "completed", 4);
    r.goal.working.store(false, Ordering::SeqCst);
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Done,
        "{:?}",
        r.log.lines()
    );
    assert_eq!(ask(&r, true, 10_000).await, TurnVote::Done);
    for id in ["mA", "mB"] {
        assert_eq!(settled(&r, id), 1, "{id}: {:?}", r.log.lines());
    }
    assert!(not_read(&r).is_empty());
    assert_eq!(r.hook.stats().delivered, 2);
}

/// The review of the queued-runs count: a run that carried M and was dropped does not read M: one the engine cancelled (`aborted`), one
/// that ended with no model call, and one that failed. M goes out again to the idle engine each time.
#[tokio::test]
async fn d1410id_a_run_that_carried_the_message_and_was_dropped_does_not_read_it() {
    for (label, status, iterations) in [
        ("aborted", "aborted", 2),
        ("no-call", "completed", 0),
        ("failed", "failed", 1),
    ] {
        let r = rig(&format!("dropped-{label}")).await;
        m_taken_behind_round_two(&r).await;
        end_of(&r, 2, "run-2", &[], "completed", 2);
        start_of(&r, 3, "run-3", &["mM"]);
        end_of(&r, 3, "run-3", &["mM"], status, iterations);
        r.goal.working.store(false, Ordering::SeqCst);
        goes_out_again_once(&r).await;
    }
}

/// The review of the queued-runs count: the run that carries M has begun and has not ended when the run's time is spent: M cannot go out
/// again, and the user is told it may not have been read (`read: unknown`); its record stays delivered.
#[tokio::test]
async fn d1410id_a_message_whose_run_is_in_flight_when_time_runs_out_may_not_have_been_read() {
    let r = rig("in-flight").await;
    m_taken_behind_round_two(&r).await;
    end_of(&r, 2, "run-2", &[], "completed", 2);
    start_of(&r, 3, "run-3", &["mM"]);
    r.goal.working.store(false, Ordering::SeqCst);
    let vote = ask(&r, true, 100).await;
    assert!(!matches!(vote, TurnVote::Prompt(_)), "{vote:?}");
    r.hook.close().await;
    let told = not_read(&r);
    assert_eq!(told.len(), 1, "{told:?}\n{:?}", r.log.lines());
    assert_eq!(told[0]["messageId"], "mM", "{told:?}");
    assert_eq!(told[0]["detail"], MAYBE_TIME, "{told:?}");
    assert_eq!(told[0]["read"], "unknown", "{told:?}");
    assert!(!posted_not_read(&r, "mM"), "{:?}", r.store.calls());
    assert_eq!(r.store.state("mM"), Some(State::Delivered { turn: 2 }));
    assert_eq!(settled(&r, "mM"), 0, "{:?}", r.log.lines());
    r.hook.close().await;
    assert!(not_read(&r).is_empty());
}

/// The review of the queued-runs count: the engine process is replaced after M was taken (its lines are numbered from 1 again) and the run
/// of the new process that carries M ends completed: M is read once, whatever the numbers of the lines.
#[tokio::test]
async fn d1410id_a_message_a_later_engine_process_ran_is_read_once() {
    let r = rig("later-process").await;
    m_taken_behind_round_two(&r).await;
    end_of(&r, 2, "run-2", &[], "completed", 2);
    start_of(&r, 1, "run-p2-1", &["mM"]);
    end_of(&r, 1, "run-p2-1", &["mM"], "completed", 2);
    r.goal.working.store(false, Ordering::SeqCst);
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Done,
        "{:?}",
        r.log.lines()
    );
    assert_eq!(ask(&r, true, 10_000).await, TurnVote::Done);
    assert_eq!(settled(&r, "mM"), 1, "{:?}", r.log.lines());
    assert!(not_read(&r).is_empty());
}

/// The review of the queued-runs count: an end line that names another message, or the start line of M's run alone, reads nothing; the end
/// line of M's own run reads it, also when it comes before the runs the engine queued ahead of M (the count of ended rounds plays no part).
#[tokio::test]
async fn d1410id_only_the_end_line_that_names_the_message_reads_it() {
    let r = rig("names").await;
    m_taken_behind_round_two(&r).await;
    for n in 3..=5 {
        start_of(&r, n, &format!("run-{n}"), &[]);
    }
    end_of(&r, 2, "run-2", &["mOther"], "completed", 2);
    start_of(&r, 6, "run-6", &["mM"]);
    r.goal.working.store(false, Ordering::SeqCst);
    let vote = ask(&r, false, 10_000).await;
    assert_eq!(vote, TurnVote::Prompt(M.to_string()), "{:?}", r.log.lines());
    // The vote was not sent; M's run ends meanwhile, before the runs ahead of it: the end line that names M reads it.
    end_of(&r, 3, "run-6", &["mM"], "completed", 3);
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Done,
        "{:?}",
        r.log.lines()
    );
    assert_eq!(settled(&r, "mM"), 1, "{:?}", r.log.lines());
    assert!(not_read(&r).is_empty());
    let r2 = rig("names-ahead").await;
    m_taken_behind_round_two(&r2).await;
    for n in 3..=5 {
        start_of(&r2, n, &format!("run-{n}"), &[]);
    }
    end_of(&r2, 2, "run-2", &[], "completed", 2);
    start_of(&r2, 6, "run-6", &["mM"]);
    end_of(&r2, 3, "run-6", &["mM"], "completed", 3);
    r2.goal.working.store(false, Ordering::SeqCst);
    assert_eq!(
        ask(&r2, false, 10_000).await,
        TurnVote::Done,
        "{:?}",
        r2.log.lines()
    );
    assert_eq!(settled(&r2, "mM"), 1, "{:?}", r2.log.lines());
    assert!(not_read(&r2).is_empty());
}

/// The review of the ended-round count, sequence S1 as an identity case: round 1 ran, rounds 2 to 5 began (the engine numbers a start line
/// when a run begins), round 2 ended, M is taken; round 3 ends with the goal-complete tool and the rest of the engine's queue, M's run with
/// it, never begins. No line names M: it goes out again, or is named not read when no time is left.
async fn s1_identity(r: &Rig) {
    sent(r, 1, "the task");
    replied(r, 1, true);
    start_of(r, 1, "run-1", &[]);
    end_of(r, 1, "run-1", &[], "completed", 3);
    for n in 2..=5 {
        start_of(r, n, &format!("run-{n}"), &[]);
    }
    end_of(r, 2, "run-2", &[], "completed", 2);
    taken_behind_the_round(r, "mM", M, 2).await;
    end_of(r, 3, "run-3", &[], "completed", 2);
    r.goal.working.store(false, Ordering::SeqCst);
}

/// The review of the ended-round count, sequence S2 as an identity case: rounds 1, 2 and 3 began, M is taken, round 1 ends and round 2 ends
/// with the goal-complete tool; run 3 and M's run never run.
async fn s2_identity(r: &Rig) {
    sent(r, 1, "the task");
    replied(r, 1, true);
    for n in 1..=3 {
        start_of(r, n, &format!("run-{n}"), &[]);
    }
    taken_behind_the_round(r, "mM", M, 2).await;
    end_of(r, 1, "run-1", &[], "completed", 3);
    end_of(r, 2, "run-2", &[], "completed", 2);
    r.goal.working.store(false, Ordering::SeqCst);
}

#[tokio::test]
async fn d1410id_s1_no_line_names_the_message_and_it_goes_out_again() {
    let r = rig("id-s1").await;
    s1_identity(&r).await;
    goes_out_again_once(&r).await;
}

#[tokio::test]
async fn d1410id_s1_with_no_time_left_the_message_is_named_not_read_once() {
    let r = rig("id-s1-late").await;
    s1_identity(&r).await;
    named_not_read_once(&r).await;
}

#[tokio::test]
async fn d1410id_s2_no_line_names_the_message_and_it_goes_out_again() {
    let r = rig("id-s2").await;
    s2_identity(&r).await;
    goes_out_again_once(&r).await;
}

#[tokio::test]
async fn d1410id_s2_with_no_time_left_the_message_is_named_not_read_once() {
    let r = rig("id-s2-late").await;
    s2_identity(&r).await;
    named_not_read_once(&r).await;
}

/// The review of the queued-runs count: the mark of a message goes out only with its first send to an engine that works by itself. A
/// message voted while the engine is idle gets none (its answer comes after its run), a send of the same text again by the retry ladder
/// (judged as a prompt to an idle engine) gets none, and the second send of a message the engine did not read gets none.
#[tokio::test]
async fn d1410id_the_mark_goes_out_only_with_the_first_send_to_a_busy_engine() {
    let r = rig("marks").await;
    sent(&r, 1, "the task");
    replied(&r, 1, true);
    start_of(&r, 1, "run-1", &[]);
    // A message voted while the engine is idle: no mark.
    r.goal.working.store(false, Ordering::SeqCst);
    r.store
        .accept(Message {
            id: "mIdle".into(),
            text: A.into(),
            mode: Mode::Next,
            epoch: "s1".into(),
            seq: 0,
        })
        .unwrap();
    r.hook.offer(r.store.handout());
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Prompt(A.to_string())
    );
    sent(&r, 2, A);
    assert_eq!(r.hook.prompt_mark(A), None, "{:?}", r.log.lines());
    replied(&r, 2, true);
    // A message voted while the engine works by itself: its mark, for its own text only.
    r.goal.working.store(true, Ordering::SeqCst);
    r.store
        .accept(Message {
            id: "mBusy".into(),
            text: B.into(),
            mode: Mode::Next,
            epoch: "s1".into(),
            seq: 0,
        })
        .unwrap();
    r.hook.offer(r.store.handout());
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Prompt(B.to_string())
    );
    sent(&r, 3, B);
    assert_eq!(
        r.hook.prompt_mark(B).as_deref(),
        Some("[harness message mBusy]")
    );
    assert_eq!(r.hook.prompt_mark(A), None);
    // The engine took it behind its round and did not read it: the second send, to the idle engine, has no mark.
    replied(&r, 3, false);
    end_of(&r, 1, "run-1", &[], "completed", 2);
    r.goal.working.store(false, Ordering::SeqCst);
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Prompt(B.to_string())
    );
    sent(&r, 4, B);
    assert_eq!(r.hook.prompt_mark(B), None, "{:?}", r.log.lines());

    // The retry ladder sends the text of a message to a busy engine again: no mark on that send.
    let r = rig("marks-ladder").await;
    sent(&r, 1, "the task");
    replied(&r, 1, true);
    start_of(&r, 1, "run-1", &[]);
    r.store
        .accept(Message {
            id: "mBusy".into(),
            text: B.into(),
            mode: Mode::Next,
            epoch: "s1".into(),
            seq: 0,
        })
        .unwrap();
    r.hook.offer(r.store.handout());
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Prompt(B.to_string())
    );
    sent(&r, 2, B);
    assert!(r.hook.prompt_mark(B).is_some());
    sent(&r, 3, B);
    assert_eq!(r.hook.prompt_mark(B), None, "{:?}", r.log.lines());
}

/// The review of the queued-runs count: a start line reads nothing, also one that carries an end's fields (`status` completed and model
/// calls): the engine's user can write the log, and only an end line says that a run ended.
#[tokio::test]
async fn d1410id_a_start_line_with_an_ends_fields_reads_nothing() {
    let r = rig("start-fields").await;
    m_taken_behind_round_two(&r).await;
    end_of(&r, 2, "run-2", &[], "completed", 2);
    line(
        &r,
        &json!({"ev": "start", "n": 3, "t": QUEUED_AT + 3_000, "runId": "run-3", "messageIds": ["mM"],
            "status": "completed", "iterations": 3}),
    );
    r.goal.working.store(false, Ordering::SeqCst);
    goes_out_again_once(&r).await;
}

/// Review of the identity read: the end line that names M reads it also when M was voted again in between and that vote was not sent.
/// The second send carries no mark, so a line that names M is the line of the run of its first send: when that run completed with a model
/// call the engine read M, and M is settled once instead of going out a second time.
#[tokio::test]
async fn d1410id_an_end_line_that_names_a_message_voted_again_reads_it() {
    let r = rig("again-named").await;
    m_taken_behind_round_two(&r).await;
    end_of(&r, 2, "run-2", &[], "completed", 2);
    start_of(&r, 3, "run-3", &["mM"]);
    r.goal.working.store(false, Ordering::SeqCst);
    // TRIGGER PRESENT: M's run began and has not ended, so M is voted again; the driver does not send that vote.
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Prompt(M.to_string()),
        "{:?}",
        r.log.lines()
    );
    end_of(&r, 3, "run-3", &["mM"], "completed", 2);
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Done,
        "{:?}",
        r.log.lines()
    );
    assert_eq!(ask(&r, true, 10_000).await, TurnVote::Done);
    assert_eq!(settled(&r, "mM"), 1, "{:?}", r.log.lines());
    r.hook.close().await;
    assert!(not_read(&r).is_empty(), "{:?}", r.log.lines());
}

/// Review of the identity read: M was voted again and that vote was not sent, the run of its first send has begun (a start line names
/// M) and has not ended when the run's time is spent. M may have been read: the close says so (`read: unknown`) and does not mark its
/// record not read.
#[tokio::test]
async fn d1410id_a_message_voted_again_whose_run_began_may_not_have_been_read() {
    let r = rig("again-in-run").await;
    m_taken_behind_round_two(&r).await;
    end_of(&r, 2, "run-2", &[], "completed", 2);
    r.goal.working.store(false, Ordering::SeqCst);
    // TRIGGER PRESENT: no line names M yet, so M is voted again; the driver does not send that vote.
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Prompt(M.to_string()),
        "{:?}",
        r.log.lines()
    );
    start_of(&r, 3, "run-3", &["mM"]);
    r.hook.close().await;
    let told = not_read(&r);
    assert_eq!(told.len(), 1, "{told:?}\n{:?}", r.log.lines());
    assert_eq!(told[0]["detail"], MAYBE_AT_END, "{told:?}");
    assert_eq!(told[0]["read"], "unknown", "{told:?}");
    assert!(!posted_not_read(&r, "mM"), "{:?}", r.store.calls());
    assert_eq!(r.store.state("mM"), Some(State::Delivered { turn: 2 }));
}

// ---- the words of the identity read: the notice says round for the engine's run, and which end stopped the message ----------------

/// The notices that say a message may not have been read, as (message id, detail, read mark).
fn maybe_told(r: &Rig) -> Vec<(String, String, String)> {
    not_read(r)
        .iter()
        .map(|v| {
            (
                v["messageId"].as_str().unwrap_or_default().to_string(),
                v["detail"].as_str().unwrap_or_default().to_string(),
                v["read"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

/// The round that carries M has begun and has not finished when too little of the run's time is left to send M again. The run has not
/// ended yet: the notice says time ran out before the round that carried M completed, and calls the engine's run a round.
#[tokio::test]
async fn d1410idfix_a_round_under_way_when_time_runs_out_is_named_in_the_notice_before_the_run_ends()
 {
    let r = rig("fix-time").await;
    m_taken_behind_round_two(&r).await;
    end_of(&r, 2, "run-2", &[], "completed", 2);
    start_of(&r, 3, "run-3", &["mM"]);
    r.goal.working.store(false, Ordering::SeqCst);
    // TRIGGER PRESENT: a turn end with 100 s left, under the 300 s a message turn needs; the module is not closed.
    let vote = ask(&r, false, 100).await;
    assert!(!matches!(vote, TurnVote::Prompt(_)), "{vote:?}");
    assert_eq!(
        maybe_told(&r),
        [(
            "mM".to_string(),
            MAYBE_TIME.to_string(),
            "unknown".to_string()
        )],
        "{:?}",
        r.log.lines()
    );
    assert!(
        r.log
            .lines()
            .iter()
            .any(|l| *l == format!("{LOG}message mM: {MAYBE_TIME}")),
        "{:?}",
        r.log.lines()
    );
    r.hook.close().await;
    assert!(not_read(&r).is_empty(), "{:?}", r.log.lines());
    assert_eq!(r.store.state("mM"), Some(State::Delivered { turn: 2 }));
}

/// The same when the run's allowance of message turns is spent (a stage that sets one): the notice names the allowance, not the time.
#[tokio::test]
async fn d1410idfix_a_round_under_way_when_the_allowance_is_spent_is_named_in_the_notice() {
    let settings = Settings {
        max_turns: Some(1),
        ..Settings::for_tests()
    };
    let r = rig_with("fix-allowance", settings).await;
    m_taken_behind_round_two(&r).await;
    end_of(&r, 2, "run-2", &[], "completed", 2);
    start_of(&r, 3, "run-3", &["mM"]);
    r.goal.working.store(false, Ordering::SeqCst);
    let vote = ask(&r, false, 10_000).await;
    assert!(!matches!(vote, TurnVote::Prompt(_)), "{vote:?}");
    assert_eq!(
        maybe_told(&r),
        [(
            "mM".to_string(),
            MAYBE_ALLOWANCE.to_string(),
            "unknown".to_string()
        )],
        "{:?}",
        r.log.lines()
    );
}

/// The run ends (another module's stop, here the close with no turn end before it) while the round that carries M is under way: the
/// notice says the run ended before the engine finished the round that carried M.
#[tokio::test]
async fn d1410idfix_the_close_names_the_round_that_carried_the_message() {
    let r = rig("fix-close").await;
    m_taken_behind_round_two(&r).await;
    end_of(&r, 2, "run-2", &[], "completed", 2);
    start_of(&r, 3, "run-3", &["mM"]);
    r.hook.close().await;
    assert_eq!(
        maybe_told(&r),
        [(
            "mM".to_string(),
            MAYBE_AT_END.to_string(),
            "unknown".to_string()
        )],
        "{:?}",
        r.log.lines()
    );
}

/// The worker log line of a message voted again states the identity rule: no completed round named the message. Rounds of the engine
/// ended meanwhile (the end lines of rounds 2 and 3 name no message), so a line that said no round ended would be false.
#[tokio::test]
async fn d1410idfix_the_log_line_of_a_message_voted_again_states_the_identity_rule() {
    let r = rig("fix-again-line").await;
    m_taken_behind_round_two(&r).await;
    end_of(&r, 2, "run-2", &[], "completed", 2);
    start_of(&r, 3, "run-3", &[]);
    end_of(&r, 3, "run-3", &[], "completed", 2);
    r.goal.working.store(false, Ordering::SeqCst);
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Prompt(M.to_string())
    );
    assert!(
        r.log
            .lines()
            .iter()
            .any(|l| *l == format!("{LOG}message mM: {AGAIN}")),
        "{:?}",
        r.log.lines()
    );
}

/// With no observer's log to read, the line says the log could not be read, not that nothing counts the rounds.
#[tokio::test]
async fn d1410idfix_the_log_line_of_a_message_voted_again_says_when_the_log_could_not_be_read() {
    let r = rig("fix-again-no-log").await;
    sent(&r, 1, "the task");
    replied(&r, 1, true);
    taken_behind_the_round(&r, "mM", M, 2).await;
    assert!(!r.file.exists());
    r.goal.working.store(false, Ordering::SeqCst);
    assert_eq!(
        ask(&r, false, 10_000).await,
        TurnVote::Prompt(M.to_string())
    );
    assert!(
        r.log
            .lines()
            .iter()
            .any(|l| *l == format!("{LOG}message mM: {AGAIN_NO_LOG}")),
        "{:?}",
        r.log.lines()
    );
}
