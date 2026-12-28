//! The hold of the module seam. A module votes `TurnVote::Wait { until }` at a turn end when the engine is
//! still working on its own (the engine's goal plugin queues follow-up prompts itself, so the engine goes on after the prompt's answer with
//! no request open). The driver keeps the run open: it reads the engine's pipe for `until`, feeds what it reads to the collector and the
//! wire tap, applies the deadline, the silence limit and the user's cancel as it does for a prompt, and asks again. Over in-memory streams
//! with a scripted engine and a paused clock.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::BoxFuture;
use agentd::acp::{AcpClient, Activity, Dir};
use agentd::direct::classify::classify;
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::{NoProbe, NoWait, OwnEnd, OwnStop, PromptPlan, run_direct_prompt};
use agentd::direct::goal::rounds::{follow_up_open, highest_run};
use agentd::direct::hooks::{DirectHook, Event, Hooks, TurnEnd, TurnVote, Wire};
use agentd::direct::retry::{RESUME_PROMPT, RetryPolicy};
use agentd::events::{EventRecorder, TurnControls};
use common::scratch;
use harness_protocol::api::internal::PendingControl;
use harness_protocol::direct::DirectOutcome;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const MODEL: &str = "us.anthropic.claude-opus-5-5";
const TOP: &str = "/mnt/workspace/run1/direct/repo";
const PROMPT: &str = "Add percent_change with tests";

#[derive(Clone, Debug)]
enum Step {
    Update(Value),
    Sleep(u64),
    Finish,
    /// The engine answers the prompt with this JSON-RPC error: a provider failure, which the retry ladder resumes.
    Fail(i64, &'static str),
    /// The engine waits for `session/cancel` and then answers the prompt with this stop reason.
    AtCancel(&'static str),
    /// The engine's output ends (the process died).
    Close,
    /// Nothing more, ever.
    Silent,
}

fn chunk(text: &str) -> Step {
    Step::Update(
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
    )
}

fn tool(id: &str, status: &str) -> Step {
    Step::Update(
        json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "run_commands: make test", "kind": "execute", "status": status}),
    )
}

fn frame(v: Value) -> String {
    format!("{v}\n")
}

type Client = AcpClient<tokio::io::DuplexStream, tokio::io::DuplexStream>;
type Received = Arc<Mutex<Vec<Value>>>;

/// A client wired to an in-process engine; `prompts` holds the steps after each `session/prompt`, in order. The steps after `Finish`
/// run with no request open: the engine going on by itself.
fn engine(prompts: Vec<Vec<Step>>) -> (Client, Received) {
    let (r, w, received) = pipes(prompts);
    (AcpClient::new(r, w), received)
}

/// The same engine as the client's two ends of its pipes: what a restart of the engine process hands to the driver.
fn pipes(prompts: Vec<Vec<Step>>) -> (tokio::io::DuplexStream, tokio::io::DuplexStream, Received) {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let received: Received = Arc::default();
    let seen = received.clone();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        while let Ok(Some(raw)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&raw).unwrap();
            seen.lock().unwrap().push(msg.clone());
            let _ = tx.send(msg);
        }
    });
    tokio::spawn(async move {
        let mut prompt_no = 0usize;
        while let Some(msg) = rx.recv().await {
            let id = msg.get("id").cloned();
            let reply = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
            match msg["method"].as_str().unwrap_or_default() {
                "initialize" => out
                    .write_all(frame(reply(json!({"protocolVersion": 1, "agentInfo": {"name": "scripted", "version": "9.9.9"}}))).as_bytes())
                    .await
                    .unwrap(),
                "session/new" => out
                    .write_all(frame(reply(json!({"sessionId": "s-1", "configOptions": [{"id": "model", "currentValue": MODEL, "options": []}]}))).as_bytes())
                    .await
                    .unwrap(),
                "session/prompt" => {
                    let steps = prompts.get(prompt_no).cloned().unwrap_or_default();
                    prompt_no += 1;
                    for step in steps {
                        match step {
                            Step::Update(u) => out
                                .write_all(frame(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s-1", "update": u}})).as_bytes())
                                .await
                                .unwrap(),
                            Step::Sleep(s) => tokio::time::sleep(Duration::from_secs(s)).await,
                            Step::Finish => out
                                .write_all(frame(reply(json!({"stopReason": "end_turn"}))).as_bytes())
                                .await
                                .unwrap(),
                            Step::Fail(code, message) => out
                                .write_all(frame(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})).as_bytes())
                                .await
                                .unwrap(),
                            Step::AtCancel(reason) => {
                                while let Some(next) = rx.recv().await {
                                    if next["method"] == "session/cancel" {
                                        break;
                                    }
                                }
                                out.write_all(frame(reply(json!({"stopReason": reason}))).as_bytes())
                                    .await
                                    .unwrap();
                            }
                            Step::Close => return,
                            Step::Silent => std::future::pending::<()>().await,
                        }
                        out.flush().await.unwrap();
                    }
                }
                _ => {}
            }
            out.flush().await.unwrap();
        }
    });
    (client_r, client_w, received)
}

fn plan(
    timeout_s: u64,
    silence_s: u64,
    cancel: Option<tokio::sync::watch::Receiver<bool>>,
) -> PromptPlan {
    PromptPlan {
        cwd: TOP.into(),
        engine: "cline".into(),
        model: MODEL.into(),
        prompt: PROMPT.into(),
        nudge: None,
        cancel,
        timeout: Duration::from_secs(timeout_s),
        silence: Duration::from_secs(silence_s),
        retry: RetryPolicy::off(),
        failover: None,
        engine_stop_resumes: 0,
    }
}

/// A module that asks for the hold until a mark shows on the wire, and writes down what it is shown.
struct Holder {
    name: &'static str,
    /// The wire text that ends the hold.
    mark: &'static str,
    saw_mark: AtomicBool,
    asks: Mutex<Vec<String>>,
    ask_times: Mutex<Vec<tokio::time::Instant>>,
    events: Mutex<Vec<String>>,
    replies: AtomicU32,
    /// Votes handed out first, in order; then the hold or `Done`.
    votes: Mutex<VecDeque<TurnVote>>,
    until: Duration,
}

impl Holder {
    fn new(name: &'static str, mark: &'static str) -> Arc<Self> {
        Arc::new(Self {
            name,
            mark,
            saw_mark: AtomicBool::new(false),
            asks: Mutex::new(Vec::new()),
            ask_times: Mutex::new(Vec::new()),
            events: Mutex::new(Vec::new()),
            replies: AtomicU32::new(0),
            votes: Mutex::new(VecDeque::new()),
            until: Duration::from_secs(1),
        })
    }

    fn with_votes(self: Arc<Self>, v: Vec<TurnVote>) -> Arc<Self> {
        *self.votes.lock().unwrap() = v.into();
        self
    }
}

impl DirectHook for Holder {
    fn name(&self) -> &'static str {
        self.name
    }

    fn on_wire(&self, w: &Wire<'_>) {
        if w.dir == Dir::FromEngine
            && !self.mark.is_empty()
            && w.msg.to_string().contains(self.mark)
        {
            self.saw_mark.store(true, Ordering::SeqCst);
        }
    }

    fn on_event(&self, e: &Event<'_>) {
        if let Event::PromptReplied(_) = e {
            self.replies.fetch_add(1, Ordering::SeqCst);
        }
        self.events.lock().unwrap().push(e.name().to_string());
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            self.asks.lock().unwrap().push(end.raw.message.clone());
            self.ask_times
                .lock()
                .unwrap()
                .push(tokio::time::Instant::now());
            if let Some(v) = self.votes.lock().unwrap().pop_front() {
                return v;
            }
            if self.saw_mark.load(Ordering::SeqCst) {
                TurnVote::Done
            } else {
                TurnVote::Wait { until: self.until }
            }
        })
    }

    fn on_seal<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move { TurnVote::Done })
    }
}

struct Run {
    end: agentd::direct::driver::DriverEnd,
    received: Received,
    collector: DirectCollector,
}

async fn drive(
    prompts: Vec<Vec<Step>>,
    plan: PromptPlan,
    modules: Vec<Arc<dyn DirectHook>>,
    controls: Option<Arc<TurnControls>>,
) -> Run {
    let (client, received) = engine(prompts);
    let activity = Activity::new();
    let hooks = Hooks::new(modules);
    let mut client = client
        .with_activity(activity.clone())
        .with_tap(hooks.tap().unwrap());
    if let Some(c) = &controls {
        client = client.with_cancel(c.subscribe(), Duration::from_secs(10));
    }
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec).with_hooks(hooks);
    let end = run_direct_prompt(&mut client, &mut collector, &activity, &plan, &NoProbe).await;
    // the engine's reader task records what was written; let it catch up before a test counts
    tokio::time::sleep(Duration::from_millis(50)).await;
    Run {
        end,
        received,
        collector,
    }
}

fn methods(received: &Received) -> Vec<String> {
    received
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| m["method"].as_str().map(str::to_string))
        .collect()
}

fn count(received: &Received, method: &str) -> usize {
    methods(received).iter().filter(|m| *m == method).count()
}

// ---- the hold ----------------------------------------------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_wait_vote_keeps_the_run_open_reads_the_pipe_and_ends_with_the_message_the_engine_said_last()
 {
    let holder = Holder::new("goal", "LOOP-END");
    let run = drive(
        vec![vec![
            chunk("first"),
            Step::Finish,
            Step::Sleep(2),
            tool("t1", "pending"),
            chunk("middle"),
            Step::Sleep(2),
            tool("t2", "pending"),
            chunk("LOOP-END final words"),
        ]],
        plan(1000, 900, None),
        vec![holder.clone()],
        None,
    )
    .await;
    // one prompt only: the engine went on by itself
    assert_eq!(
        methods(&run.received),
        ["initialize", "session/new", "session/prompt"]
    );
    let asks = holder.asks.lock().unwrap().clone();
    assert!(
        asks.len() >= 4,
        "asked again and again while the engine worked: {asks:?}"
    );
    assert_eq!(asks[0], "first");
    // what the pipe held after the answer reached the collector and the module
    assert_eq!(run.collector.tool_calls(), 2);
    assert!(asks.contains(&"middle".to_string()), "{asks:?}");
    assert_eq!(asks.last().unwrap(), "LOOP-END final words", "{asks:?}");
    assert_eq!(run.end.raw.message, "LOOP-END final words");
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert!(run.end.hook_stop.is_none());
}

#[tokio::test(start_paused = true)]
async fn the_deadline_ends_a_hold_like_it_ends_a_prompt_and_the_cancel_is_written() {
    let holder = Holder::new("goal", "NEVER");
    let steps = std::iter::once(chunk("first"))
        .chain(std::iter::once(Step::Finish))
        .chain((0..30).flat_map(|i| [Step::Sleep(3), chunk(&format!("line {i}"))]))
        .collect();
    let run = drive(vec![steps], plan(20, 900, None), vec![holder], None).await;
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedTimeout
    );
    assert_eq!(count(&run.received, "session/cancel"), 1);
}

// ---- the run's deadline at a stop where the engine works by itself and no vote comes back --------------------------------

/// The facts of a stop at which the driver held the run for an engine that works by itself, the engine had answered the stop's prompt,
/// and the question after the hold brought no vote.
fn no_vote_after_a_hold() -> NoWait {
    NoWait {
        no_vote: true,
        worked_alone: true,
        still_alone: true,
        answered: true,
        cancel_up: false,
        cancel_sent: false,
        deadline_passed: false,
    }
}

/// The rule: the question after a hold brought no vote because the run's deadline had passed (no time was left when the question
/// read the clock, so no module was asked; or the vote came back after the deadline and was dropped). The driver ends the run as its time
/// limit and writes `session/cancel` once, as a hold does. Before, nothing ended the run there: it kept the outcome of the last answered
/// prompt and nothing told the engine.
#[test]
fn b902_no_vote_after_a_hold_with_the_deadline_passed_is_the_time_limits_end_with_one_cancel() {
    let stop = NoWait {
        deadline_passed: true,
        ..no_vote_after_a_hold()
    };
    assert_eq!(
        stop.end(),
        Some(OwnEnd {
            stop: OwnStop::TimeLimit,
            write_cancel: true
        }),
        "{stop:?}"
    );
}

/// The user's cancel keeps its precedence over the deadline, and a cancel that was written to the prompt
/// already is not written a second time.
#[test]
fn b902_the_users_cancel_comes_before_the_deadline_and_is_never_written_twice() {
    for deadline_passed in [false, true] {
        let stop = NoWait {
            cancel_up: true,
            deadline_passed,
            ..no_vote_after_a_hold()
        };
        assert_eq!(
            stop.end(),
            Some(OwnEnd {
                stop: OwnStop::User,
                write_cancel: true
            }),
            "{stop:?}"
        );
        let written = NoWait {
            cancel_sent: true,
            ..stop
        };
        assert_eq!(
            written.end(),
            Some(OwnEnd {
                stop: OwnStop::User,
                write_cancel: false
            }),
            "{written:?}"
        );
    }
}

/// Where the driver makes no end of its own, as before. The deadline has not passed and no cancel is up; a vote came back; the
/// prompt was not answered; the engine was not working by itself when the driver last looked (a prompt that was answered just before
/// the limit at a stop with no hold: the engine ended its turn in time, and the run keeps that outcome). And the deadline alone at a
/// stage the driver started itself after a held stop that the modules ended with no prompt of theirs (the review round, a person's
/// answer): that prompt was answered in time too. The user's cancel ends the run there as before.
#[test]
fn b902_with_a_vote_an_unanswered_prompt_or_no_work_alone_the_driver_makes_no_end_of_its_own() {
    assert_eq!(no_vote_after_a_hold().end(), None);
    for deadline_passed in [false, true] {
        for cancel_up in [false, true] {
            let stop = NoWait {
                deadline_passed,
                cancel_up,
                ..no_vote_after_a_hold()
            };
            for other in [
                NoWait {
                    no_vote: false,
                    ..stop
                },
                NoWait {
                    answered: false,
                    ..stop
                },
                NoWait {
                    worked_alone: false,
                    still_alone: false,
                    ..stop
                },
            ] {
                assert_eq!(other.end(), None, "{other:?}");
            }
        }
    }
    let own_stage = NoWait {
        still_alone: false,
        deadline_passed: true,
        ..no_vote_after_a_hold()
    };
    assert_eq!(own_stage.end(), None, "{own_stage:?}");
    let cancelled = NoWait {
        cancel_up: true,
        ..own_stage
    };
    assert_eq!(
        cancelled.end(),
        Some(OwnEnd {
            stop: OwnStop::User,
            write_cancel: true
        }),
        "{cancelled:?}"
    );
}

/// A module that hands out its votes in order. In the poll after the last of them it stays until the run's deadline has passed and then
/// gives its late vote; in every later poll it has no opinion.
struct ThenLate {
    votes: Mutex<VecDeque<TurnVote>>,
    late: TurnVote,
    /// What was left of the run's time when the late poll was asked.
    left_when_asked: Mutex<Option<Duration>>,
}

impl ThenLate {
    fn new(votes: Vec<TurnVote>, late: TurnVote) -> Arc<Self> {
        Arc::new(Self {
            votes: Mutex::new(votes.into()),
            late,
            left_when_asked: Mutex::new(None),
        })
    }

    /// TRIGGER PRESENT: the late poll was asked while time was left of the run, so its vote came back after the deadline.
    fn left_when_asked(&self) -> Duration {
        let left = self
            .left_when_asked
            .lock()
            .unwrap()
            .expect("the late poll was never asked: the test proves nothing");
        assert!(!left.is_zero(), "the late poll was asked with no time left");
        left
    }
}

impl DirectHook for ThenLate {
    fn name(&self) -> &'static str {
        "then-late"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            let next = self.votes.lock().unwrap().pop_front();
            if let Some(vote) = next {
                return vote;
            }
            let first = self
                .left_when_asked
                .lock()
                .unwrap()
                .replace(end.time_left)
                .is_none();
            if first {
                tokio::time::sleep(end.time_left + Duration::from_secs(1)).await;
                return self.late.clone();
            }
            TurnVote::Done
        })
    }
}

/// Through the driver: the driver holds the run for an engine that works by itself and asks again while time is left; the answer
/// comes back after the run's deadline and is dropped, as every vote after the deadline is that is no `Wait` and no prompt beside a
/// `Wait`: no opinion, a stop, and a prompt of a poll in which no module said that the engine works. So the question after the
/// hold brings no vote and the deadline has passed. The run ends as its time limit, the engine is told once, and the late prompt is
/// not sent. Before, the run kept the outcome of the answered prompt (`reported_done` here) and nothing was written to the engine.
#[tokio::test(start_paused = true)]
async fn b902_no_vote_after_a_hold_past_the_deadline_ends_the_run_as_its_time_limit_and_tells_the_engine_once()
 {
    for late_vote in [
        TurnVote::Done,
        TurnVote::Stop {
            detail: "a stop that came back too late".into(),
        },
        TurnVote::Prompt("a prompt that came back too late".into()),
    ] {
        let late = ThenLate::new(
            vec![TurnVote::Wait {
                until: Duration::from_secs(1),
            }],
            late_vote.clone(),
        );
        let run = drive(
            vec![goes_on_by_itself()],
            plan(20, 900, None),
            vec![late.clone()],
            None,
        )
        .await;
        // the hold of 1 s came first: the late poll was the question after it
        assert_eq!(late.left_when_asked(), Duration::from_secs(19));
        assert_eq!(count(&run.received, "session/prompt"), 1, "{late_vote:?}");
        assert!(run.end.hook_stop.is_none(), "{late_vote:?}");
        assert_eq!(
            classify(&run.end.raw).outcome,
            DirectOutcome::StoppedTimeout,
            "the run kept the outcome of the answered prompt though its time ran out while the driver held it ({late_vote:?})"
        );
        assert_eq!(
            count(&run.received, "session/cancel"),
            1,
            "the engine is told once ({late_vote:?})"
        );
    }
}

/// The stop after a hold: the driver held the run, a module's prompt went out to the working engine and was answered (the engine
/// took it behind its round), and at that stop the modules' answer comes back after the run's deadline. The driver did not hold the run
/// at this stop, and the engine was working by itself when it last looked: the run ends as its time limit and the engine is told once,
/// as the user's cancel ends it there. Before, the run kept the outcome of that prompt and nothing told the engine.
#[tokio::test(start_paused = true)]
async fn b902_no_vote_at_the_stop_after_a_hold_past_the_deadline_ends_the_run_as_its_time_limit() {
    let late = ThenLate::new(
        vec![
            TurnVote::Wait {
                until: Duration::from_secs(1),
            },
            TurnVote::Prompt("go on".into()),
        ],
        TurnVote::Done,
    );
    let run = drive(
        vec![
            vec![
                chunk("first"),
                Step::Finish,
                Step::Sleep(2),
                chunk("still in the round"),
            ],
            vec![chunk("second"), Step::Finish],
        ],
        plan(20, 900, None),
        vec![late.clone()],
        None,
    )
    .await;
    // the prompt went out after the hold of 1 s and was answered when the engine's round of 2 s was over
    assert_eq!(late.left_when_asked(), Duration::from_secs(18));
    assert_eq!(count(&run.received, "session/prompt"), 2);
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedTimeout,
        "the run kept the outcome of the prompt the working engine answered though its time ran out"
    );
    assert_eq!(
        count(&run.received, "session/cancel"),
        1,
        "the engine is told once"
    );
}

/// Gives the deadline a second place to end a run that is held: the question after a hold. So the outcome alone no longer shows
/// a hold that misses the deadline, because the run would end as its time limit all the same, at the hold's own end. The clock shows it:
/// a hold that outlasts the time left is ended at the deadline.
#[tokio::test(start_paused = true)]
async fn b902_a_hold_that_outlasts_the_time_left_ends_at_the_deadline_and_not_at_its_own_end() {
    let long = ThenLate::new(
        vec![TurnVote::Wait {
            until: Duration::from_secs(600),
        }],
        TurnVote::Done,
    );
    let t0 = tokio::time::Instant::now();
    let run = drive(
        vec![goes_on_by_itself()],
        plan(20, 900, None),
        vec![long],
        None,
    )
    .await;
    let took = t0.elapsed();
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedTimeout
    );
    assert_eq!(count(&run.received, "session/cancel"), 1);
    assert!(
        took >= Duration::from_secs(20) && took < Duration::from_secs(25),
        "the hold of 600 s was not ended at the deadline of 20 s: the run took {took:?}"
    );
}

/// A module that says once that the engine works by itself. In its second poll (the question after the hold) it raises the user's
/// cancel and stays until the run's deadline has passed.
struct CancelThenLate {
    tx: tokio::sync::watch::Sender<bool>,
    polls: AtomicU32,
    left_at_second: Mutex<Option<Duration>>,
}

impl DirectHook for CancelThenLate {
    fn name(&self) -> &'static str {
        "cancel-then-late"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        let n = self.polls.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move {
            match n {
                1 => TurnVote::Wait {
                    until: Duration::from_secs(1),
                },
                2 => {
                    *self.left_at_second.lock().unwrap() = Some(end.time_left);
                    let _ = self.tx.send(true);
                    tokio::time::sleep(end.time_left + Duration::from_secs(1)).await;
                    TurnVote::Done
                }
                _ => TurnVote::Done,
            }
        })
    }
}

/// Beside, through the driver: at the question after a hold the user's cancel comes up and the run's deadline
/// passes before the vote is back, so both are up at one stop. The user's cancel comes first (`NoWait::end`): the run ends as the
/// user's stop and the engine is told once. With the deadline asked first the run would end as its time limit.
#[tokio::test(start_paused = true)]
async fn b902_the_cancel_and_the_deadline_both_up_after_a_hold_end_the_run_as_the_users_stop_with_one_cancel()
 {
    let (tx, rx) = tokio::sync::watch::channel(false);
    let both = Arc::new(CancelThenLate {
        tx,
        polls: AtomicU32::new(0),
        left_at_second: Mutex::new(None),
    });
    let run = drive(
        vec![goes_on_by_itself()],
        plan(20, 900, Some(rx)),
        vec![both.clone()],
        None,
    )
    .await;
    // TRIGGER PRESENT: the second poll was asked with time left, after the hold of 1 s
    assert_eq!(
        both.left_at_second
            .lock()
            .unwrap()
            .expect("the second poll was never asked"),
        Duration::from_secs(19)
    );
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::StoppedByUser);
    assert_eq!(count(&run.received, "session/cancel"), 1);
    assert_eq!(count(&run.received, "session/prompt"), 1);
}

#[tokio::test(start_paused = true)]
async fn silence_ends_a_hold_after_the_silence_limit_like_it_ends_a_prompt() {
    let holder = Holder::new("goal", "NEVER");
    let run = drive(
        vec![vec![chunk("first"), Step::Finish, Step::Silent]],
        plan(10_000, 30, None),
        vec![holder.clone()],
        None,
    )
    .await;
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedSilence
    );
    assert_eq!(count(&run.received, "session/cancel"), 1);
    assert!(
        holder.asks.lock().unwrap().len() >= 20,
        "asked every second for the 30 s of silence"
    );
}

#[tokio::test(start_paused = true)]
async fn a_tool_that_runs_keeps_the_silence_clock_stopped_during_a_hold() {
    let holder = Holder::new("goal", "NEVER");
    let run = drive(
        vec![vec![
            chunk("first"),
            Step::Finish,
            tool("long", "in_progress"),
            Step::Silent,
        ]],
        plan(100, 30, None),
        vec![holder],
        None,
    )
    .await;
    // the deadline, not the silence: a running tool is not the provider being quiet
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedTimeout
    );
}

#[tokio::test(start_paused = true)]
async fn the_users_cancel_during_a_hold_writes_one_cancel_and_the_stop_is_the_users() {
    let holder = Holder::new("goal", "NEVER");
    let (controls, _) = TurnControls::new();
    let c = controls.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    let t0 = tokio::time::Instant::now();
    let run = drive(
        vec![vec![chunk("first"), Step::Finish, Step::Silent]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![holder.clone()],
        Some(controls),
    )
    .await;
    assert!(
        t0.elapsed() < Duration::from_secs(8),
        "{:?}: no grace is waited for, no prompt is open",
        t0.elapsed()
    );
    let classified = classify(&run.end.raw);
    assert_eq!(classified.outcome, DirectOutcome::StoppedByUser);
    assert!(run.end.raw.cancel_sent);
    assert_eq!(count(&run.received, "session/cancel"), 1);
    // the module is told, so it can stop the engine's own loop
    assert!(
        holder
            .events
            .lock()
            .unwrap()
            .contains(&"cancel".to_string())
    );
}

#[tokio::test(start_paused = true)]
async fn an_engine_that_dies_during_a_hold_is_a_dead_engine() {
    let holder = Holder::new("goal", "NEVER");
    let run = drive(
        vec![vec![
            chunk("first"),
            Step::Finish,
            Step::Sleep(2),
            Step::Close,
        ]],
        plan(10_000, 900, None),
        vec![holder],
        None,
    )
    .await;
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedEngineDied
    );
}

// ---- who wins ---------------------------------------------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_prompt_from_a_later_module_goes_out_while_the_hold_goes_on_and_the_hold_asks_again_after_it()
 {
    let goal = Holder::new("goal", "second answer");
    let messages = Holder::new("messages", "").with_votes(vec![TurnVote::Prompt("hello".into())]);
    let run = drive(
        vec![
            vec![chunk("first"), Step::Finish],
            vec![chunk("second answer"), Step::Finish],
        ],
        plan(1000, 900, None),
        vec![goal.clone(), messages],
        None,
    )
    .await;
    assert_eq!(count(&run.received, "session/prompt"), 2);
    let prompts: Vec<String> = run
        .received
        .lock()
        .unwrap()
        .iter()
        .filter(|m| m["method"] == "session/prompt")
        .map(|m| {
            m["params"]["prompt"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(prompts, [PROMPT, "hello"]);
    assert_eq!(run.end.raw.message, "second answer");
    assert!(goal.asks.lock().unwrap().len() >= 2);
}

#[tokio::test(start_paused = true)]
async fn a_stop_from_any_module_beats_the_hold_and_ends_the_run_at_once() {
    let goal = Holder::new("goal", "NEVER");
    let brake = Holder::new("brake", "").with_votes(vec![TurnVote::Stop {
        detail: "The harness ended the run: test".into(),
    }]);
    let run = drive(
        vec![vec![chunk("first"), Step::Finish, Step::Silent]],
        plan(1000, 900, None),
        vec![goal, brake],
        None,
    )
    .await;
    assert_eq!(
        run.end.hook_stop.as_deref(),
        Some("The harness ended the run: test")
    );
}

#[tokio::test(start_paused = true)]
async fn a_wait_at_the_seal_counts_as_no_opinion() {
    struct SealWaiter;
    impl DirectHook for SealWaiter {
        fn name(&self) -> &'static str {
            "sealwaiter"
        }
        fn on_seal<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
            Box::pin(async {
                TurnVote::Wait {
                    until: Duration::from_secs(1),
                }
            })
        }
    }
    let run = drive(
        vec![vec![chunk("done"), Step::Finish]],
        plan(1000, 900, None),
        vec![Arc::new(SealWaiter)],
        None,
    )
    .await;
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert_eq!(count(&run.received, "session/prompt"), 1);
}

#[tokio::test(start_paused = true)]
async fn the_shortest_wait_of_several_modules_is_the_one_kept() {
    let a = Holder::new("a", "ENDMARK").with_votes(vec![TurnVote::Wait {
        until: Duration::from_secs(5),
    }]);
    let b = Holder::new("b", "ENDMARK").with_votes(vec![TurnVote::Wait {
        until: Duration::from_secs(1),
    }]);
    let run = drive(
        vec![vec![
            chunk("first"),
            Step::Finish,
            Step::Sleep(3),
            chunk("ENDMARK"),
        ]],
        plan(1000, 900, None),
        vec![a.clone(), b.clone()],
        None,
    )
    .await;
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    // a asked for 5 s and b for 1 s: the second ask came after about 1 s, not 5
    let times = b.ask_times.lock().unwrap().clone();
    assert!(times.len() >= 2, "{times:?}");
    let gap = times[1] - times[0];
    assert!(
        gap >= Duration::from_secs(1) && gap < Duration::from_secs(2),
        "{gap:?}"
    );
}

// ---- the run's deadline inside a poll -------------------------------------------------------------------------------------

/// A module that hands out its votes in order and then has no opinion.
struct Votes {
    name: &'static str,
    votes: Mutex<VecDeque<TurnVote>>,
}

impl Votes {
    fn new(name: &'static str, votes: Vec<TurnVote>) -> Arc<Self> {
        Arc::new(Self {
            name,
            votes: Mutex::new(votes.into()),
        })
    }
}

impl DirectHook for Votes {
    fn name(&self) -> &'static str {
        self.name
    }

    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            self.votes
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(TurnVote::Done)
        })
    }
}

/// A module that stays in the first poll until the run's deadline has passed, and notes what the poll told it about the engine.
struct PastTheDeadline {
    done: AtomicBool,
    engine_working: AtomicBool,
}

impl PastTheDeadline {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            done: AtomicBool::new(false),
            engine_working: AtomicBool::new(false),
        })
    }
}

impl DirectHook for PastTheDeadline {
    fn name(&self) -> &'static str {
        "past-the-deadline"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if !self.done.swap(true, Ordering::SeqCst) {
                self.engine_working
                    .store(end.engine_working, Ordering::SeqCst);
                tokio::time::sleep(end.time_left + Duration::from_secs(1)).await;
            }
            TurnVote::Done
        })
    }
}

/// An engine that answers the prompt and goes on by itself for a long time.
fn goes_on_by_itself() -> Vec<Step> {
    std::iter::once(chunk("first"))
        .chain(std::iter::once(Step::Finish))
        .chain((0..30).flat_map(|i| [Step::Sleep(3), chunk(&format!("line {i}"))]))
        .collect()
}

/// The run's deadline comes up while the modules are asked, in a poll in which one module says that the engine still works
/// by itself and a later one votes a prompt. The prompt is not sent. The run is held as for the wait the poll heard, and the hold
/// ends it for the deadline at once: the cancel is written to the engine once and the stop is the time limit's. Before, nothing
/// was kept of what the poll heard, nothing told the engine, and the run ended with the outcome of the answered prompt.
#[tokio::test(start_paused = true)]
async fn b980_the_deadline_in_a_poll_with_a_wait_and_a_prompt_ends_the_run_as_its_time_limit() {
    let goal = Votes::new(
        "goal",
        vec![TurnVote::Wait {
            until: Duration::from_secs(1),
        }],
    );
    let messages = Votes::new(
        "messages",
        vec![TurnVote::Prompt("a message of the user".into())],
    );
    let late = PastTheDeadline::new();
    let run = drive(
        vec![goes_on_by_itself()],
        plan(20, 900, None),
        vec![goal, messages, late.clone()],
        None,
    )
    .await;
    // TRIGGER PRESENT: the module that stayed past the deadline was told in that poll that the engine works by itself.
    assert!(
        late.engine_working.load(Ordering::SeqCst),
        "no module said in that poll that the engine works by itself: the test proves nothing"
    );
    assert_eq!(
        count(&run.received, "session/prompt"),
        1,
        "no prompt goes out after the deadline"
    );
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedTimeout,
        "the run kept the outcome of the answered prompt though the engine was working when the time ran out"
    );
    assert_eq!(
        count(&run.received, "session/cancel"),
        1,
        "the engine is told once"
    );
}

/// The other side: a prompt that comes back after the deadline from a poll in which no module said that the engine works
/// is dropped as before, and nothing is kept: the run ends with the outcome of the answered prompt and nothing is written to the
/// engine.
#[tokio::test(start_paused = true)]
async fn b980_a_prompt_after_the_deadline_from_a_poll_with_no_wait_is_dropped_and_nothing_is_kept()
{
    let messages = Votes::new(
        "messages",
        vec![TurnVote::Prompt("a message of the user".into())],
    );
    let late = PastTheDeadline::new();
    let run = drive(
        vec![vec![chunk("first"), Step::Finish]],
        plan(20, 900, None),
        vec![messages, late.clone()],
        None,
    )
    .await;
    assert!(late.done.load(Ordering::SeqCst), "the poll was not made");
    assert!(!late.engine_working.load(Ordering::SeqCst));
    assert_eq!(count(&run.received, "session/prompt"), 1);
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert_eq!(count(&run.received, "session/cancel"), 0);
}

// ---- the user's cancel is up before the modules are asked ------------------------------------------------------------------

/// Delivers the user's cancel when the answer of prompt `no` has been read: before the modules are asked at that stop.
struct CancelAtTheAnswer {
    controls: Arc<TurnControls>,
    no: u32,
    done: AtomicBool,
}

impl CancelAtTheAnswer {
    fn new(controls: &Arc<TurnControls>, no: u32) -> Arc<Self> {
        Arc::new(Self {
            controls: controls.clone(),
            no,
            done: AtomicBool::new(false),
        })
    }
}

impl DirectHook for CancelAtTheAnswer {
    fn name(&self) -> &'static str {
        "cancel-at-the-answer"
    }

    fn on_event(&self, e: &Event<'_>) {
        if let Event::PromptReplied(r) = e
            && r.no == self.no
            && !self.done.swap(true, Ordering::SeqCst)
        {
            self.controls.deliver(&[PendingControl::Cancel]);
        }
    }
}

/// A module that watches the engine's own rounds: it answers the driver's question about an open round and counts the questions.
struct Rounds {
    open: bool,
    questions: AtomicU32,
    events: Mutex<Vec<String>>,
}

impl Rounds {
    fn new(open: bool) -> Arc<Self> {
        Arc::new(Self {
            open,
            questions: AtomicU32::new(0),
            events: Mutex::new(Vec::new()),
        })
    }

    fn questions(&self) -> u32 {
        self.questions.load(Ordering::SeqCst)
    }
}

impl DirectHook for Rounds {
    fn name(&self) -> &'static str {
        "rounds"
    }

    fn on_event(&self, e: &Event<'_>) {
        self.events.lock().unwrap().push(e.name().to_string());
    }

    fn round_open(&self, _prompts_begun: u32) -> bool {
        self.questions.fetch_add(1, Ordering::SeqCst);
        self.open
    }
}

/// The user's cancel is up when the answer of the first prompt has been read, before the modules are asked at the first stop,
/// and a round of the engine's own loop is open. The driver has held the run at no stop yet. It asks for no vote once the cancel
/// is up; it asks whether a round is open, and ends the run for the cancel as it does after a hold: the cancel is written to the
/// engine once and the stop is the user's. Before, nothing was asked, nothing told the engine, and the run ended with the outcome
/// of the answered prompt.
#[tokio::test(start_paused = true)]
async fn b988_a_cancel_before_the_first_ask_is_the_users_stop_when_a_round_of_the_engine_is_open() {
    let goal = Holder::new("goal", "NEVER");
    let rounds = Rounds::new(true);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 1);
    let t0 = tokio::time::Instant::now();
    let run = drive(
        vec![goes_on_by_itself()],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![at.clone(), goal.clone(), rounds.clone()],
        Some(controls),
    )
    .await;
    // TRIGGER PRESENT: the cancel was delivered at the answer of the first prompt, and the engine got no second prompt.
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer: the test proves nothing"
    );
    assert_eq!(count(&run.received, "session/prompt"), 1);
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedByUser,
        "the run kept the outcome of the answered prompt though a round of the engine's own was open"
    );
    assert!(run.end.raw.cancel_sent);
    assert_eq!(
        count(&run.received, "session/cancel"),
        1,
        "the engine is told once"
    );
    assert_eq!(rounds.questions(), 1, "the question is asked once");
    assert_eq!(
        goal.asks.lock().unwrap().len(),
        0,
        "no vote is asked for once the user's cancel is up"
    );
    // The modules are told of the cancel, so the one that watches the loop can stop it.
    assert!(
        rounds
            .events
            .lock()
            .unwrap()
            .contains(&"cancel".to_string())
    );
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "{:?}: the run ends for the cancel at once",
        t0.elapsed()
    );
}

/// The other side: the same cancel, and no round of the engine's own is open (it ended its turn and does nothing more).
/// A module that would keep the run open if it were asked for a vote, and one that would vote a prompt, are not asked. The run
/// ends with the outcome of the answered prompt, as before, and nothing is written to the engine.
#[tokio::test(start_paused = true)]
async fn b988_a_cancel_before_the_first_ask_keeps_the_engines_outcome_when_no_round_is_open() {
    let goal = Holder::new("goal", "NEVER");
    let messages = Votes::new(
        "messages",
        vec![TurnVote::Prompt("a message of the user".into())],
    );
    let rounds = Rounds::new(false);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 1);
    let run = drive(
        vec![vec![chunk("first"), Step::Finish]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![at.clone(), goal.clone(), messages, rounds.clone()],
        Some(controls),
    )
    .await;
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer: the test proves nothing"
    );
    assert_eq!(
        count(&run.received, "session/prompt"),
        1,
        "no prompt goes out after the user's cancel"
    );
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert!(!run.end.raw.cancel_sent);
    assert_eq!(count(&run.received, "session/cancel"), 0);
    assert_eq!(rounds.questions(), 1, "the question is asked once");
    assert_eq!(
        goal.asks.lock().unwrap().len(),
        0,
        "no vote is asked for once the user's cancel is up"
    );
}

/// A prompt that the user's cancel itself ended is not such a stop. The cancel was written to the open prompt, and the engine
/// answered it as `cancelled`. Nothing is asked, and the cancel is not written a second time.
#[tokio::test(start_paused = true)]
async fn b988_a_prompt_the_users_cancel_ended_is_not_asked_about_and_gets_no_second_cancel() {
    let rounds = Rounds::new(true);
    let (controls, _) = TurnControls::new();
    let c = controls.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    let run = drive(
        vec![vec![
            chunk("first"),
            Step::AtCancel("cancelled"),
            chunk("on my own"),
            Step::Silent,
        ]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![rounds.clone()],
        Some(controls),
    )
    .await;
    // TRIGGER PRESENT: the engine answered the open prompt as cancelled.
    assert!(
        matches!(&run.end.raw.watched, agentd::acp::Watched::Done(Ok(done)) if done.stop_reason == "cancelled"),
        "the prompt was not answered as cancelled: the test proves nothing"
    );
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::StoppedByUser);
    assert!(run.end.raw.cancel_sent);
    assert_eq!(
        count(&run.received, "session/cancel"),
        1,
        "the cancel is written once"
    );
    assert_eq!(
        rounds.questions(),
        0,
        "nothing is asked about a prompt the user's cancel ended"
    );
}

/// A cancel that was written to the open first prompt, which the engine answered with its own end of turn all the same,
/// was read before the answer. That is not this case: nothing is asked, the cancel is not written a second time, and the run
/// reads as it did before.
#[tokio::test(start_paused = true)]
async fn b988_a_cancel_that_was_written_to_the_first_prompt_is_not_asked_about() {
    let rounds = Rounds::new(true);
    let (controls, _) = TurnControls::new();
    let c = controls.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    let run = drive(
        vec![vec![
            chunk("first"),
            Step::AtCancel("end_turn"),
            chunk("on my own"),
            Step::Silent,
        ]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![rounds.clone()],
        Some(controls),
    )
    .await;
    // TRIGGER PRESENT: the cancel went to the open prompt, and the engine answered that prompt with its own end of turn.
    assert!(run.end.raw.cancel_sent);
    assert!(
        matches!(&run.end.raw.watched, agentd::acp::Watched::Done(Ok(done)) if done.stop_reason == "end_turn"),
        "the prompt was not answered with the engine's own end of turn: the test proves nothing"
    );
    assert_eq!(
        count(&run.received, "session/cancel"),
        1,
        "the cancel is written once"
    );
    assert_eq!(rounds.questions(), 0, "nothing is asked");
    // As before this item: the engine ended its turn itself, and the run reads as that answer.
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
}

/// The question belongs to the first stop of a run. At a later stop the driver did not hold the run at, the answered
/// prompt may be the round the log shows open, so nothing is asked there and the run reads as it did before.
#[tokio::test(start_paused = true)]
async fn b988_at_a_later_stop_nothing_is_asked_and_the_run_keeps_the_engines_outcome() {
    let messages = Votes::new(
        "messages",
        vec![TurnVote::Prompt("a message of the user".into())],
    );
    let rounds = Rounds::new(true);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 2);
    let run = drive(
        vec![
            vec![chunk("first"), Step::Finish],
            vec![chunk("second"), Step::Finish],
        ],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![at.clone(), messages, rounds.clone()],
        Some(controls),
    )
    .await;
    // TRIGGER PRESENT: the second prompt went out, and the cancel was delivered at its answer.
    assert_eq!(count(&run.received, "session/prompt"), 2);
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer of the second prompt: the test proves nothing"
    );
    assert_eq!(rounds.questions(), 0, "nothing is asked at a later stop");
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert_eq!(count(&run.received, "session/cancel"), 0);
}

/// The answer of a prompt whose model call timed out, as the pinned engine words it: a provider failure the retry ladder resumes.
const TIMEOUT_TEXT: &str = "Internal error: The operation timed out.";

/// The texts of the `session/prompt`s the engine got, in order.
fn prompt_texts(received: &Received) -> Vec<String> {
    received
        .lock()
        .unwrap()
        .iter()
        .filter(|m| m["method"] == "session/prompt")
        .map(|m| {
            m["params"]["prompt"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

// ---- the count of begun prompts tells which start is the engine's own ------------------------------------------------------

/// The observer's lines, as the pinned engine writes them into the rounds log.
const START_1: &str = r#"{"ev":"start","n":1,"t":1}"#;
const END_1: &str =
    r#"{"ev":"end","n":1,"t":2,"status":"completed","iterations":2,"text":"first"}"#;
const END_1_FAILED: &str = r#"{"ev":"end","n":1,"t":2,"status":"failed","iterations":1,"error":"The operation timed out.","text":"partial"}"#;
const START_2: &str = r#"{"ev":"start","n":2,"t":3}"#;
const END_2: &str =
    r#"{"ev":"end","n":2,"t":4,"status":"completed","iterations":2,"text":"Done."}"#;
const START_3: &str = r#"{"ev":"start","n":3,"t":5}"#;

/// A module that watches the engine's own rounds as the goal module does: it answers the driver's question with the product's
/// look at a rounds log (`rounds::follow_up_open`) and the count of begun prompts the driver hands it, and keeps every count
/// it was handed. The log is written before the run, as the engine's observer would have left it at the cancel.
struct RoundsLog {
    path: std::path::PathBuf,
    counts: Mutex<Vec<u32>>,
}

impl RoundsLog {
    fn new(lines: &[&str]) -> Arc<Self> {
        let path = scratch("b988-hold").join("rounds.jsonl");
        let mut text = String::new();
        for line in lines {
            text.push_str(line);
            text.push('\n');
        }
        std::fs::write(&path, text).unwrap();
        Arc::new(Self {
            path,
            counts: Mutex::new(Vec::new()),
        })
    }

    fn counts(&self) -> Vec<u32> {
        self.counts.lock().unwrap().clone()
    }
}

impl DirectHook for RoundsLog {
    fn name(&self) -> &'static str {
        "rounds-log"
    }

    fn round_open(&self, prompts_begun: u32) -> bool {
        self.counts.lock().unwrap().push(prompts_begun);
        follow_up_open(&self.path, prompts_begun)
    }
}

/// A plan whose retry ladder resumes a provider failure, with the user's cancel wired.
fn resuming(controls: &Arc<TurnControls>) -> PromptPlan {
    let mut p = plan(10_000, 900, Some(controls.subscribe()));
    p.retry = RetryPolicy::new(3, Duration::from_secs(5));
    p
}

/// TRIGGER PRESENT: the first prompt was begun twice inside the first stop (the second is the ladder's resume sentence in the
/// same session of the same engine), and the cancel was delivered at the answer of the second.
fn assert_resumed_once(run: &Run, at: &CancelAtTheAnswer) {
    assert_eq!(
        prompt_texts(&run.received),
        [PROMPT.to_string(), RESUME_PROMPT.to_string()],
        "the first prompt was not resumed: the test proves nothing"
    );
    assert_eq!(count(&run.received, "session/new"), 1);
    assert_eq!(run.collector.prompts_begun(), 2);
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer of the resume: the test proves nothing"
    );
}

/// A first prompt that the retry ladder resumed, and the engine then works on by itself. The driver has begun two
/// prompts inside the first stop, so the engine's runs 1 and 2 may be theirs. The log's last line is the start of run 3, a run
/// no prompt started. The driver asks, hands the count of begun prompts to the question, and the look says yes: the engine is
/// told once and the stop is the user's. Before, nothing was asked about a first prompt that was begun more than once, and the
/// run kept the outcome of the answered resume while the engine worked on.
#[tokio::test(start_paused = true)]
async fn b988_after_a_resume_a_start_above_the_begun_prompts_is_the_users_stop_and_the_engine_is_told()
 {
    let rounds = RoundsLog::new(&[START_1, END_1_FAILED, START_2, END_2, START_3]);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 2);
    let run = drive(
        vec![
            vec![chunk("partial"), Step::Fail(-32603, TIMEOUT_TEXT)],
            goes_on_by_itself(),
        ],
        resuming(&controls),
        vec![at.clone(), rounds.clone()],
        Some(controls),
    )
    .await;
    assert_resumed_once(&run, &at);
    assert_eq!(
        rounds.counts(),
        [2],
        "the question is asked once, with the count of begun prompts"
    );
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedByUser,
        "the run kept the outcome of the answered resume though a round of the engine's own was open"
    );
    assert!(run.end.raw.cancel_sent);
    assert_eq!(
        count(&run.received, "session/cancel"),
        1,
        "the engine is told once"
    );
}

/// A first prompt that the retry ladder resumed, answered by an engine whose turn is over. The log's last line is the
/// start of run 2: the run of the resume itself, for an engine may write the end line of a run after it answers the prompt of
/// that run. With two begun prompts a start numbered 2 is no round the engine started by itself. The driver asks, the look says
/// no, nothing is written to the engine and the run keeps the outcome of the answered prompt.
#[tokio::test(start_paused = true)]
async fn b988_after_a_resume_the_start_of_the_resumes_own_run_keeps_the_engines_outcome() {
    let rounds = RoundsLog::new(&[START_1, END_1_FAILED, START_2]);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 2);
    let run = drive(
        vec![
            vec![chunk("partial"), Step::Fail(-32603, TIMEOUT_TEXT)],
            vec![chunk("Done."), Step::Finish],
        ],
        resuming(&controls),
        vec![at.clone(), rounds.clone()],
        Some(controls),
    )
    .await;
    assert_resumed_once(&run, &at);
    assert_eq!(
        rounds.counts(),
        [2],
        "the question is asked once, with the count of begun prompts"
    );
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::ReportedDone,
        "the start line of the run that answered the resume was taken for a round of the engine's own"
    );
    assert!(!run.end.raw.cancel_sent);
    assert_eq!(count(&run.received, "session/cancel"), 0);
}

/// With one begun prompt the count changes nothing. A last start numbered 2 is a round of the engine's own: the engine is
/// told once and the stop is the user's. A last start numbered 1 is the run of the prompt itself, whose end line is not in the
/// log yet: the run keeps the outcome of the answered prompt and nothing is written to the engine.
#[tokio::test(start_paused = true)]
async fn b988_with_one_begun_prompt_a_start_two_is_the_users_stop_and_a_start_one_is_not() {
    let rounds = RoundsLog::new(&[START_1, END_1, START_2]);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 1);
    let run = drive(
        vec![goes_on_by_itself()],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![at.clone(), rounds.clone()],
        Some(controls),
    )
    .await;
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer: the test proves nothing"
    );
    assert_eq!(count(&run.received, "session/prompt"), 1);
    assert_eq!(rounds.counts(), [1]);
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::StoppedByUser);
    assert!(run.end.raw.cancel_sent);
    assert_eq!(count(&run.received, "session/cancel"), 1);

    let rounds = RoundsLog::new(&[START_1]);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 1);
    let run = drive(
        vec![vec![chunk("first"), Step::Finish]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![at.clone(), rounds.clone()],
        Some(controls),
    )
    .await;
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer: the test proves nothing"
    );
    assert_eq!(count(&run.received, "session/prompt"), 1);
    assert_eq!(rounds.counts(), [1]);
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert!(!run.end.raw.cancel_sent);
    assert_eq!(count(&run.received, "session/cancel"), 0);
}

/// A module whose answer to the driver's question about an open round panics.
struct PanicsInTheQuestion {
    asked: AtomicU32,
}

impl DirectHook for PanicsInTheQuestion {
    fn name(&self) -> &'static str {
        "panics-in-the-question"
    }

    fn round_open(&self, _prompts_begun: u32) -> bool {
        self.asked.fetch_add(1, Ordering::SeqCst);
        panic!("the look at the rounds panicked");
    }
}

/// A module that panics in the question is switched off and counts as no. The modules after it are still asked. With no
/// open round seen the run keeps the outcome of the answered prompt and nothing is written to the engine: a panic never makes
/// a stop the user's and never fails the run.
#[tokio::test(start_paused = true)]
async fn b988_a_module_that_panics_in_the_question_counts_as_no() {
    let panics = Arc::new(PanicsInTheQuestion {
        asked: AtomicU32::new(0),
    });
    let rounds = Rounds::new(false);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 1);
    let run = drive(
        vec![goes_on_by_itself()],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![at.clone(), panics.clone(), rounds.clone()],
        Some(controls),
    )
    .await;
    // TRIGGER PRESENT: the cancel was delivered at the answer, and the module was asked and panicked.
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer: the test proves nothing"
    );
    assert_eq!(
        panics.asked.load(Ordering::SeqCst),
        1,
        "the module that panics was not asked: the test proves nothing"
    );
    assert_eq!(
        rounds.questions(),
        1,
        "the module after the one that panicked is still asked"
    );
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert!(!run.end.raw.cancel_sent);
    assert_eq!(count(&run.received, "session/cancel"), 0);
}

/// A module that raises the user's cancel in its first poll and stays in that poll until the run's deadline has passed. It has
/// no opinion, then and later.
struct CancelAndLate {
    controls: Arc<TurnControls>,
    polls: AtomicU32,
    left_at_first: Mutex<Option<Duration>>,
}

impl DirectHook for CancelAndLate {
    fn name(&self) -> &'static str {
        "cancel-and-late"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        let n = self.polls.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move {
            if n == 1 {
                *self.left_at_first.lock().unwrap() = Some(end.time_left);
                self.controls.deliver(&[PendingControl::Cancel]);
                tokio::time::sleep(end.time_left + Duration::from_secs(1)).await;
            }
            TurnVote::Done
        })
    }
}

/// Beside: the user's cancel and the run's time limit are both up at the first stop of a run, and a round of the
/// engine's own is open. The modules were asked; the cancel came up in that poll and the deadline passed before their votes
/// were back, so the votes are dropped and no vote comes back. The driver asks about an open round, and the user's cancel
/// comes first (`NoWait::end`): the run ends as the user's stop and the engine is told once. It does not read as the time
/// limit.
#[tokio::test(start_paused = true)]
async fn b988_the_cancel_and_the_time_limit_both_up_at_the_first_stop_end_the_run_as_the_users_stop()
 {
    let (controls, _) = TurnControls::new();
    let both = Arc::new(CancelAndLate {
        controls: controls.clone(),
        polls: AtomicU32::new(0),
        left_at_first: Mutex::new(None),
    });
    let rounds = Rounds::new(true);
    let t0 = tokio::time::Instant::now();
    let run = drive(
        vec![goes_on_by_itself()],
        plan(20, 900, Some(controls.subscribe())),
        vec![both.clone(), rounds.clone()],
        Some(controls),
    )
    .await;
    // TRIGGER PRESENT: the modules were asked once, at the first stop with the whole time left, and the deadline passed in
    // that poll.
    assert_eq!(
        both.left_at_first
            .lock()
            .unwrap()
            .expect("the first poll was never asked"),
        Duration::from_secs(20)
    );
    assert_eq!(both.polls.load(Ordering::SeqCst), 1);
    assert!(
        t0.elapsed() >= Duration::from_secs(20),
        "{:?}: the deadline had not passed",
        t0.elapsed()
    );
    assert_eq!(rounds.questions(), 1, "the question is asked once");
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedByUser,
        "the user's cancel comes before the time limit"
    );
    assert!(run.end.raw.cancel_sent);
    assert_eq!(
        count(&run.received, "session/cancel"),
        1,
        "the engine is told once"
    );
    assert_eq!(count(&run.received, "session/prompt"), 1);
}

// ---- a wait that is not the engine at work ------------------------------------------------------------------------------------

/// A module's wait for something of its own: the engine is not seen at work.
fn looks(ms: u64) -> TurnVote {
    TurnVote::WaitIdle {
        until: Duration::from_millis(ms),
    }
}

/// Delivers the user's cancel inside the turn-end question `at` of the first stop: the cancel comes up while the modules are asked.
struct CancelInTheAsk {
    controls: Arc<TurnControls>,
    at: u32,
    asks: AtomicU32,
}

impl CancelInTheAsk {
    fn new(controls: &Arc<TurnControls>, at: u32) -> Arc<Self> {
        Arc::new(Self {
            controls: controls.clone(),
            at,
            asks: AtomicU32::new(0),
        })
    }
}

impl DirectHook for CancelInTheAsk {
    fn name(&self) -> &'static str {
        "cancel-in-the-ask"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if end.n == 1 && self.asks.fetch_add(1, Ordering::SeqCst) + 1 == self.at {
                self.controls.deliver(&[PendingControl::Cancel]);
            }
            TurnVote::Done
        })
    }
}

/// Votes one prompt at the last question, once: a second prompt that no turn-end vote asked for.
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
                TurnVote::Prompt("one more thing".into())
            }
        })
    }
}

/// Stays in its first question at stop `stop` until the run's deadline has passed: the vote of that poll comes back too late.
struct LateAtStop {
    stop: u32,
    done: AtomicBool,
}

impl LateAtStop {
    fn new(stop: u32) -> Arc<Self> {
        Arc::new(Self {
            stop,
            done: AtomicBool::new(false),
        })
    }
}

impl DirectHook for LateAtStop {
    fn name(&self) -> &'static str {
        "late-at-stop"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if end.n == self.stop && !self.done.swap(true, Ordering::SeqCst) {
                tokio::time::sleep(end.time_left + Duration::from_secs(1)).await;
            }
            TurnVote::Done
        })
    }
}

/// An engine that answers one prompt with its own end of turn and does nothing more.
fn ended_its_work() -> Vec<Vec<Step>> {
    vec![vec![chunk("first"), Step::Finish]]
}

/// The same engine with a second answer.
fn answers_twice() -> Vec<Vec<Step>> {
    vec![
        vec![chunk("first"), Step::Finish],
        vec![chunk("second"), Step::Finish],
    ]
}

/// The run kept the outcome of the answered prompt, and nothing was written to the engine.
fn kept_the_engines_outcome(run: &Run) {
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::ReportedDone,
        "the run did not keep the outcome of the prompt the engine answered"
    );
    assert!(!run.end.raw.cancel_sent);
    assert_eq!(
        count(&run.received, "session/cancel"),
        0,
        "session/cancel was written to an engine that had ended its work"
    );
}

/// The run ended as the user's stop, and the engine was told once.
fn was_the_users_stop(run: &Run) {
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::StoppedByUser);
    assert!(run.end.raw.cancel_sent);
    assert_eq!(
        count(&run.received, "session/cancel"),
        1,
        "the engine is told once"
    );
}

/// The user's cancel wakes a hold that is not work from its sleep. Nothing is written, the driver asks whether a round of
/// the engine's own is open, and with none the run keeps the outcome of the answered prompt. The hold asked for 10 s and looks
/// at the clock once a second; the cancel comes after half a second and is the only thing that can end the run before that look.
#[tokio::test(start_paused = true)]
async fn b995_a_cancel_that_wakes_a_hold_that_is_not_work_keeps_the_engines_outcome_and_nothing_is_written()
 {
    let goal = Votes::new("goal", vec![looks(10_000)]);
    let rounds = Rounds::new(false);
    let (controls, _) = TurnControls::new();
    let c = controls.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    let t0 = tokio::time::Instant::now();
    let run = drive(
        ended_its_work(),
        plan(10_000, 900, Some(controls.subscribe())),
        vec![goal, rounds.clone()],
        Some(controls),
    )
    .await;
    // TRIGGER PRESENT: the run ended before the hold's own look at the clock, so the cancel woke it.
    assert!(
        t0.elapsed() >= Duration::from_millis(500) && t0.elapsed() < Duration::from_secs(1),
        "{:?}: the cancel did not wake the hold",
        t0.elapsed()
    );
    assert_eq!(count(&run.received, "session/prompt"), 1);
    kept_the_engines_outcome(&run);
    assert_eq!(rounds.questions(), 1, "the question is asked once");
}

/// With: the same cancel, and a round of the engine's own is open. The engine is at work after all: the run ends as
/// the user's stop and the engine is told once, as when the cancel is up before the first ask.
#[tokio::test(start_paused = true)]
async fn b995_a_cancel_that_meets_a_hold_that_is_not_work_is_the_users_stop_when_a_round_of_the_engine_is_open()
 {
    let goal = Votes::new("goal", vec![looks(10_000)]);
    let rounds = Rounds::new(true);
    let (controls, _) = TurnControls::new();
    let c = controls.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    let run = drive(
        ended_its_work(),
        plan(10_000, 900, Some(controls.subscribe())),
        vec![goal, rounds.clone()],
        Some(controls),
    )
    .await;
    assert_eq!(count(&run.received, "session/prompt"), 1);
    was_the_users_stop(&run);
    assert_eq!(
        rounds.questions(),
        1,
        "the run was the user's stop without the question"
    );
}

/// The cancel comes up while the modules are asked, in the poll in which a module votes a wait that is not work. That
/// vote is dropped as every vote after the cancel is (a `Wait` alone is kept), so the run is not held: the question is asked and
/// the run keeps the outcome of the answered prompt.
#[tokio::test(start_paused = true)]
async fn b995_a_wait_that_is_not_work_that_comes_back_after_the_cancel_is_dropped_and_the_run_keeps_the_engines_outcome()
 {
    let goal = Votes::new("goal", vec![looks(10_000)]);
    let rounds = Rounds::new(false);
    let (controls, _) = TurnControls::new();
    let at = CancelInTheAsk::new(&controls, 1);
    let t0 = tokio::time::Instant::now();
    let run = drive(
        ended_its_work(),
        plan(10_000, 900, Some(controls.subscribe())),
        vec![goal, at.clone(), rounds.clone()],
        Some(controls),
    )
    .await;
    assert_eq!(at.asks.load(Ordering::SeqCst), 1, "one ask, no hold");
    assert!(t0.elapsed() < Duration::from_secs(1), "{:?}", t0.elapsed());
    kept_the_engines_outcome(&run);
    assert_eq!(rounds.questions(), 1);
}

/// A prompt that replaced a wait that is not work comes back after the cancel. The poll heard no work, so nothing is kept
/// of it: the prompt is not sent, the run is not held, and the run keeps the
/// outcome of the answered prompt.
#[tokio::test(start_paused = true)]
async fn b995_a_prompt_that_replaced_a_wait_that_is_not_work_is_dropped_after_the_cancel_and_nothing_is_held()
 {
    let goal = Votes::new("goal", vec![looks(10_000)]);
    let messages = Votes::new(
        "messages",
        vec![TurnVote::Prompt("a message of the user".into())],
    );
    let rounds = Rounds::new(false);
    let (controls, _) = TurnControls::new();
    let at = CancelInTheAsk::new(&controls, 1);
    let run = drive(
        answers_twice(),
        plan(10_000, 900, Some(controls.subscribe())),
        vec![goal, messages, at, rounds.clone()],
        Some(controls),
    )
    .await;
    assert_eq!(
        count(&run.received, "session/prompt"),
        1,
        "the prompt went out after the cancel"
    );
    kept_the_engines_outcome(&run);
    assert_eq!(rounds.questions(), 1);
}

/// A work wait and a wait that is not work in the same poll are a work hold. The cancel ends the run as the user's stop
/// and the engine is told once, as before, and the question about an open round is not needed.
#[tokio::test(start_paused = true)]
async fn b995_a_work_wait_beside_a_wait_that_is_not_work_is_work_and_the_cancel_is_the_users_stop()
{
    let goal = Holder::new("goal", "NEVER");
    let claim = Votes::new("claim", std::iter::repeat_n(looks(500), 40).collect());
    let rounds = Rounds::new(false);
    let (controls, _) = TurnControls::new();
    let c = controls.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    let run = drive(
        vec![goes_on_by_itself()],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![goal, claim, rounds.clone()],
        Some(controls),
    )
    .await;
    was_the_users_stop(&run);
    assert_eq!(rounds.questions(), 0, "a work hold needs no question");
}

/// The fourth instant on a stopped clock: the first stop was held for a wait that is not work and ended with no prompt;
/// a second prompt followed (the last question's here, the review round's in a run) and was answered; the cancel is up before
/// the modules are asked at that second stop. The stop inherits nothing from the hold: the question is asked there, and with no
/// round open the run keeps the outcome of the answered prompt.
#[tokio::test(start_paused = true)]
async fn b995_the_stop_after_a_stop_held_for_a_wait_that_is_not_work_inherits_nothing_and_keeps_the_engines_outcome()
 {
    let goal = Votes::new("goal", vec![looks(1_000)]);
    let rounds = Rounds::new(false);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 2);
    let run = drive(
        answers_twice(),
        plan(10_000, 900, Some(controls.subscribe())),
        vec![
            at.clone(),
            goal,
            Arc::new(PromptAtTheSeal::default()),
            rounds.clone(),
        ],
        Some(controls),
    )
    .await;
    // TRIGGER PRESENT: the second prompt went out, and the cancel was delivered at its answer.
    assert_eq!(count(&run.received, "session/prompt"), 2);
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer of the second prompt: the test proves nothing"
    );
    assert_eq!(run.end.raw.message, "second");
    kept_the_engines_outcome(&run);
    assert_eq!(
        rounds.questions(),
        1,
        "the question is asked at the stop after such a hold"
    );
}

/// With: the same stop, and a round of the engine's own is open there. The run ends as the user's stop and the
/// engine is told once, by the question and not by the hold of the stop before.
#[tokio::test(start_paused = true)]
async fn b995_a_round_open_at_the_stop_after_such_a_hold_is_asked_about_and_the_run_is_the_users_stop()
 {
    let goal = Votes::new("goal", vec![looks(1_000)]);
    let rounds = Rounds::new(true);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 2);
    let run = drive(
        answers_twice(),
        plan(10_000, 900, Some(controls.subscribe())),
        vec![
            at.clone(),
            goal,
            Arc::new(PromptAtTheSeal::default()),
            rounds.clone(),
        ],
        Some(controls),
    )
    .await;
    assert_eq!(count(&run.received, "session/prompt"), 2);
    assert!(at.done.load(Ordering::SeqCst));
    was_the_users_stop(&run);
    assert_eq!(
        rounds.questions(),
        1,
        "the run was the user's stop without the question"
    );
}

/// A module's prompt replaced the wait that is not work after one hold (a user's message), went out and was answered. At
/// the stop after it the cancel is up before the modules are asked. The driver does not hand on that the engine may still work
/// by itself: the run keeps the outcome of that prompt.
#[tokio::test(start_paused = true)]
async fn b995_the_stop_after_a_prompt_voted_in_such_a_hold_keeps_the_outcome_of_that_prompt_at_the_cancel()
 {
    let goal = Votes::new("goal", vec![looks(1_000), looks(1_000)]);
    let messages = Votes::new(
        "messages",
        vec![
            TurnVote::Done,
            TurnVote::Prompt("a message of the user".into()),
        ],
    );
    let rounds = Rounds::new(false);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 2);
    let run = drive(
        answers_twice(),
        plan(10_000, 900, Some(controls.subscribe())),
        vec![at.clone(), goal, messages, rounds.clone()],
        Some(controls),
    )
    .await;
    assert_eq!(count(&run.received, "session/prompt"), 2);
    assert!(at.done.load(Ordering::SeqCst));
    assert_eq!(run.end.raw.message, "second");
    kept_the_engines_outcome(&run);
    assert_eq!(rounds.questions(), 1);
}

/// With: the same stop with the run's deadline where the test above has the cancel. The vote of the stop comes back
/// after the deadline and is dropped. The prompt was answered in time and the engine is not known to work by itself: the run
/// keeps the outcome of that prompt and nothing is written.
#[tokio::test(start_paused = true)]
async fn b995_the_stop_after_a_prompt_voted_in_such_a_hold_keeps_the_outcome_of_that_prompt_at_the_deadline()
 {
    let goal = Votes::new("goal", vec![looks(1_000), looks(1_000)]);
    let messages = Votes::new(
        "messages",
        vec![
            TurnVote::Done,
            TurnVote::Prompt("a message of the user".into()),
        ],
    );
    let late = LateAtStop::new(2);
    let run = drive(
        answers_twice(),
        plan(60, 900, None),
        vec![goal, messages, late.clone()],
        None,
    )
    .await;
    // TRIGGER PRESENT: the second prompt went out, and the vote of the second stop came back after the deadline.
    assert_eq!(count(&run.received, "session/prompt"), 2);
    assert!(
        late.done.load(Ordering::SeqCst),
        "no vote of the second stop was late: the test proves nothing"
    );
    assert_eq!(run.end.raw.message, "second");
    kept_the_engines_outcome(&run);
}

/// With: the run's deadline passes while the driver holds the run for a wait that is not work. The engine answered
/// its prompt in time: the run keeps that outcome, nothing is written, and the run ends at the deadline, not later.
#[tokio::test(start_paused = true)]
async fn b995_the_deadline_in_a_hold_that_is_not_work_keeps_the_outcome_of_the_prompt_answered_in_time()
 {
    let goal = Votes::new("goal", std::iter::repeat_n(looks(7_000), 20).collect());
    let t0 = tokio::time::Instant::now();
    let run = drive(ended_its_work(), plan(20, 900, None), vec![goal], None).await;
    assert!(
        t0.elapsed() >= Duration::from_secs(20) && t0.elapsed() < Duration::from_secs(21),
        "{:?}: the hold did not end at the deadline",
        t0.elapsed()
    );
    kept_the_engines_outcome(&run);
}

/// With: a stop that is held only for waits that are not work, after a stop that was held for an engine at work and
/// ended with no prompt of the modules' turn end. A second prompt (the last question's here) was answered in time, and the run's
/// deadline passes while the driver holds the run for the wait that is not work. Nothing says that the engine still works by
/// itself: the run keeps the outcome of that prompt, nothing is written, and the run ends at the deadline.
#[tokio::test(start_paused = true)]
async fn b995_the_deadline_in_a_hold_that_is_not_work_after_a_work_stop_that_ended_with_no_prompt_keeps_the_outcome()
 {
    let mut votes = vec![
        TurnVote::Wait {
            until: Duration::from_secs(1),
        },
        TurnVote::Done,
    ];
    votes.extend(std::iter::repeat_n(looks(7_000), 20));
    let goal = Votes::new("goal", votes);
    let t0 = tokio::time::Instant::now();
    let run = drive(
        answers_twice(),
        plan(20, 900, None),
        vec![goal, Arc::new(PromptAtTheSeal::default())],
        None,
    )
    .await;
    // TRIGGER PRESENT: two prompts, and the run ended at the deadline, inside a hold of the second stop.
    assert_eq!(count(&run.received, "session/prompt"), 2);
    assert!(
        t0.elapsed() >= Duration::from_secs(20) && t0.elapsed() < Duration::from_secs(21),
        "{:?}: the run did not end at the deadline",
        t0.elapsed()
    );
    assert_eq!(run.end.raw.message, "second");
    kept_the_engines_outcome(&run);
}

/// The silence limit is not applied in a hold that is not work. An engine that has ended its work says nothing, and the
/// wait is the harness's own. The module's own bound ends the wait (here after 40 s, past the silence limit of 30 s), and the run
/// keeps the outcome of the answered prompt.
#[tokio::test(start_paused = true)]
async fn b995_the_silence_limit_does_not_end_a_hold_that_is_not_work() {
    let goal = Votes::new("goal", std::iter::repeat_n(looks(1_000), 40).collect());
    let t0 = tokio::time::Instant::now();
    let run = drive(
        vec![vec![chunk("first"), Step::Finish, Step::Silent]],
        plan(10_000, 30, None),
        vec![goal],
        None,
    )
    .await;
    assert!(
        t0.elapsed() >= Duration::from_secs(40),
        "{:?}: the run ended before the module's wait did",
        t0.elapsed()
    );
    kept_the_engines_outcome(&run);
}

/// [`drive`] with the tool-idle limit set, as a run of an engine that has one.
async fn drive_with_a_tool_idle_limit(
    prompts: Vec<Vec<Step>>,
    plan: PromptPlan,
    modules: Vec<Arc<dyn DirectHook>>,
    tool_idle: Duration,
) -> Run {
    let (client, received) = engine(prompts);
    let activity = Activity::new();
    activity.set_tool_idle(Some(tool_idle));
    let hooks = Hooks::new(modules);
    let mut client = client
        .with_activity(activity.clone())
        .with_tap(hooks.tap().unwrap());
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec).with_hooks(hooks);
    let end = run_direct_prompt(&mut client, &mut collector, &activity, &plan, &NoProbe).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    Run {
        end,
        received,
        collector,
    }
}

/// The tool-idle limit is not applied in a hold that is not work either. A tool call that the engine starts after its
/// answer and an engine that says nothing for the limit (60 s) do not end the run while a module waits for something of its own;
/// the module's own bound ends the wait (here after 90 s). A module that sees the engine at work votes a `Wait`, and the limit
/// applies in that hold as before (`b790_watchdog.rs`).
#[tokio::test(start_paused = true)]
async fn b995_the_tool_idle_limit_does_not_end_a_hold_that_is_not_work() {
    let goal = Votes::new("goal", std::iter::repeat_n(looks(1_000), 90).collect());
    let t0 = tokio::time::Instant::now();
    let run = drive_with_a_tool_idle_limit(
        vec![vec![
            chunk("first"),
            Step::Finish,
            tool("long", "in_progress"),
            Step::Silent,
        ]],
        plan(10_000, 900, None),
        vec![goal],
        Duration::from_secs(60),
    )
    .await;
    assert!(
        t0.elapsed() >= Duration::from_secs(90),
        "{:?}: the run ended before the module's wait did",
        t0.elapsed()
    );
    assert!(
        !matches!(
            run.end.raw.watched,
            agentd::acp::Watched::Done(Err(agentd::acp::AcpError::ToolStuck { .. }))
        ),
        "the tool-idle limit ended a hold that is not work"
    );
    assert_eq!(count(&run.received, "session/cancel"), 0);
}

/// The two facts of a stop as functions. A stop that was held only for waits that are not work hands on no work; one work
/// hold makes the stop a work stop, and a later wait that is not work takes nothing back.
#[test]
fn b995_a_stop_held_only_for_waits_that_are_not_work_hands_on_no_work() {
    use agentd::direct::driver::{HandedOn, Held};
    let mut held = Held::default();
    assert_eq!(
        held.hand_on(true),
        HandedOn::default(),
        "a stop with no hold"
    );
    held.hold(false);
    assert_eq!(
        held,
        Held {
            at_all: true,
            working: false
        }
    );
    for prompted in [false, true] {
        assert_eq!(
            held.hand_on(prompted),
            HandedOn {
                worked_alone: false,
                prompted_alone: false,
                looked: true
            },
            "prompted: {prompted}"
        );
    }
    // The engine is seen at work later at the same stop (it claimed the goal after all).
    held.hold(true);
    assert_eq!(
        held.hand_on(false),
        HandedOn {
            worked_alone: true,
            prompted_alone: false,
            looked: false
        }
    );
    assert_eq!(
        held.hand_on(true),
        HandedOn {
            worked_alone: true,
            prompted_alone: true,
            looked: false
        }
    );
    held.hold(false);
    assert!(held.working, "a wait that is not work took the work back");
}

/// With: where the driver may ask whether a round of the engine's own is open, as far as its holds say. At the first
/// stop as before; at a later stop only beside a hold that was not work; never where a work hold says that the engine worked.
#[test]
fn b995_the_question_about_an_open_round_is_put_at_the_first_stop_and_beside_a_hold_that_was_not_work()
 {
    use agentd::direct::driver::{HandedOn, Held};
    let none = Held::default();
    let looked = Held {
        at_all: true,
        working: false,
    };
    let worked = Held {
        at_all: true,
        working: true,
    };
    let nothing = HandedOn::default();
    let after_work = HandedOn {
        worked_alone: true,
        prompted_alone: false,
        looked: false,
    };
    let after_a_look = HandedOn {
        worked_alone: false,
        prompted_alone: false,
        looked: true,
    };
    // The first stop of a run, which `ask_turn_end` gives as a look.
    let first = after_a_look;
    assert!(
        none.may_ask_about_a_round(first),
        "the first stop of a run, with no hold"
    );
    assert!(looked.may_ask_about_a_round(first));
    assert!(!worked.may_ask_about_a_round(first));
    // A later stop.
    assert!(
        !none.may_ask_about_a_round(nothing),
        "not at a later stop with no hold beside it"
    );
    assert!(looked.may_ask_about_a_round(nothing));
    assert!(none.may_ask_about_a_round(after_a_look));
    assert!(!none.may_ask_about_a_round(after_work));
    assert!(!looked.may_ask_about_a_round(after_work));
    assert!(!worked.may_ask_about_a_round(after_a_look));
}

// ---- a change of the session ------------------------------------------------------------------------------------------------

use agentd::direct::context::ContextDir;
use agentd::direct::driver::{InputWiring, Respawn, RespawnFuture, run_direct_stages};
use agentd::direct::input::{ChangedFiles, DigestSource, DigestSources, InputPolicy, TreeSource};
use std::future::Future;
use std::pin::Pin;

/// The work tree of a run with an answer window: one changed file. It counts how often the driver measured it.
#[derive(Default)]
struct OneFile {
    measured: AtomicU32,
}

impl TreeSource for OneFile {
    fn changed_files(
        &self,
        _limit: usize,
    ) -> Pin<Box<dyn Future<Output = Option<ChangedFiles>> + Send + '_>> {
        Box::pin(async {
            self.measured.fetch_add(1, Ordering::SeqCst);
            Some(ChangedFiles {
                paths: vec!["src/calc.py".into()],
                total: 1,
            })
        })
    }
}

/// The harness's own facts for the first prompt of a fresh session: the task.
struct TheTask;

impl DigestSource for TheTask {
    fn gather(&self) -> Pin<Box<dyn Future<Output = DigestSources> + Send + '_>> {
        Box::pin(async {
            DigestSources {
                task: PROMPT.to_string(),
                ..DigestSources::default()
            }
        })
    }
}

/// The host of a run whose engine can be started again: each restart is the next engine.
struct Restarts {
    next: VecDeque<Vec<Vec<Step>>>,
    started: Arc<Mutex<Vec<Received>>>,
}

impl Respawn for Restarts {
    type R = tokio::io::DuplexStream;
    type W = tokio::io::DuplexStream;

    fn respawn(&mut self) -> RespawnFuture<'_, Self::R, Self::W> {
        Box::pin(async move {
            let prompts = self.next.pop_front().ok_or("no engine left to start")?;
            let (r, w, received) = pipes(prompts);
            self.started.lock().unwrap().push(received);
            Ok((r, w))
        })
    }
}

struct Sessions {
    end: agentd::direct::driver::DriverEnd,
    /// What the first engine received.
    first: Received,
    tree: Arc<OneFile>,
    /// What each engine that was started after the first one received.
    later: Arc<Mutex<Vec<Received>>>,
}

impl Sessions {
    /// What the one engine of the fresh session received.
    fn second(&self) -> Received {
        let later = self.later.lock().unwrap();
        assert_eq!(later.len(), 1, "one restart of the engine");
        later[0].clone()
    }
}

/// A run with an answer window that may start one fresh session by itself: an engine that dies is started again, and the new
/// session gets its first prompt. `later` holds the engines of the restarts, in order.
async fn drive_sessions(
    first: Vec<Vec<Step>>,
    later: Vec<Vec<Vec<Step>>>,
    plan: PromptPlan,
    modules: Vec<Arc<dyn DirectHook>>,
    controls: Arc<TurnControls>,
) -> Sessions {
    let (r, w, received) = pipes(first);
    let tree = Arc::new(OneFile::default());
    let activity = Activity::new();
    let hooks = Hooks::new(modules);
    let mut client = AcpClient::new(r, w)
        .with_activity(activity.clone())
        .with_tap(hooks.tap().unwrap())
        .with_cancel(controls.subscribe(), Duration::from_secs(10));
    let rec = EventRecorder::new("run1", "direct");
    let (_tx, rx) = tokio::sync::mpsc::channel(16);
    let started: Arc<Mutex<Vec<Received>>> = Arc::default();
    let mut host = Restarts {
        next: later.into(),
        started: started.clone(),
    };
    let wiring = InputWiring {
        delivery: None,
        starter: None,
        pushed: None,
        policy: InputPolicy {
            wait: Duration::from_secs(1800),
            max_requests: 3,
            margin: Duration::from_secs(900),
            min_window: Duration::from_secs(300),
            max_auto_sessions: 1,
            max_user_sessions: 3,
        },
        instructions: rx,
        cancel: controls.subscribe(),
        tree: tree.clone(),
        sources: Arc::new(TheTask),
        context: ContextDir::create(&scratch("b995-sessions")).unwrap(),
        task: PROMPT.to_string(),
        engine_label: "Cline".to_string(),
        routes: Vec::new(),
        rec: rec.clone(),
        audit: None,
        log: None,
        review: None,
        check: None,
    };
    let mut collector = DirectCollector::new(rec).with_hooks(hooks);
    let end = run_direct_stages(
        &mut client,
        &mut collector,
        &activity,
        &plan,
        &NoProbe,
        Some(wiring),
        &mut host,
    )
    .await;
    // the engines' reader tasks record what was written; let them catch up before a test counts
    tokio::time::sleep(Duration::from_millis(50)).await;
    Sessions {
        end,
        first: received,
        tree,
        later: started,
    }
}

/// An engine that answers its prompt, goes on by itself and dies two seconds later.
fn dies_at_work() -> Vec<Vec<Step>> {
    vec![vec![
        chunk("first"),
        Step::Finish,
        Step::Sleep(2),
        Step::Close,
    ]]
}

/// The goal module of a run with two sessions, as the driver sees it. In the first session it says that the engine works by
/// itself. In a later session it is armed again and waits for a sign of its own, the claim wait: a wait that is not work.
#[derive(Default)]
struct ArmedAgain {
    idle_asks: AtomicU32,
}

impl DirectHook for ArmedAgain {
    fn name(&self) -> &'static str {
        "goal"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if end.session == 1 {
                TurnVote::Wait {
                    until: Duration::from_secs(1),
                }
            } else {
                self.idle_asks.fetch_add(1, Ordering::SeqCst);
                looks(10_000)
            }
        })
    }
}

/// Delivers the user's cancel half a second after the first turn-end question of stop `stop`: into the hold that the vote of that
/// question begins. Notes the session of that stop.
struct CancelIntoTheHold {
    controls: Arc<TurnControls>,
    stop: u32,
    session: AtomicU32,
}

impl CancelIntoTheHold {
    fn new(controls: &Arc<TurnControls>, stop: u32) -> Arc<Self> {
        Arc::new(Self {
            controls: controls.clone(),
            stop,
            session: AtomicU32::new(0),
        })
    }
}

impl DirectHook for CancelIntoTheHold {
    fn name(&self) -> &'static str {
        "cancel-into-the-hold"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if end.n == self.stop && self.session.swap(end.session, Ordering::SeqCst) == 0 {
                let c = self.controls.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    c.deliver(&[PendingControl::Cancel]);
                });
            }
            TurnVote::Done
        })
    }
}

/// The first stop of a new session, held for the claim wait, after a stop that was held for work: what the tests of it share.
/// The first stop of the run is held for an engine at work, and the engine dies in that hold. The harness starts it again in a
/// fresh session, whose first prompt the new engine answers. The goal module is armed again for the new session and waits for a
/// sign of a claim: the second stop is held for a wait that is not work, and the user's cancel wakes that hold.
async fn a_cancel_in_the_claim_wait_of_a_new_session(rounds: &Arc<Rounds>) -> (Sessions, Received) {
    let goal = Arc::new(ArmedAgain::default());
    let (controls, _) = TurnControls::new();
    let at = CancelIntoTheHold::new(&controls, 2);
    let run = drive_sessions(
        dies_at_work(),
        vec![vec![vec![chunk("second"), Step::Finish]]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![goal.clone(), at.clone(), rounds.clone()],
        controls,
    )
    .await;
    // TRIGGER PRESENT: one fresh session, its one prompt answered, and the cancel came while its first stop was held for the wait
    // that is not work (one question of that stop, then the hold).
    assert_eq!(run.end.fresh_sessions.len(), 1, "no fresh session began");
    let second = run.second();
    assert_eq!(count(&second, "session/prompt"), 1);
    assert_eq!(
        at.session.load(Ordering::SeqCst),
        2,
        "the cancel was not aimed at the first stop of the new session: the test proves nothing"
    );
    assert_eq!(goal.idle_asks.load(Ordering::SeqCst), 1);
    (run, second)
}

/// A fifth instant: a cancel in the claim wait of a new session, after a stop that was held for work. What a stop hands
/// on about an engine that worked by itself belongs to the engine of its session and does not cross a change of the session. The
/// new engine has ended its turn and nothing says that it works: the driver asks once whether a round of the engine's own is
/// open, and with none the run keeps the outcome of the prompt the new engine answered and nothing is written to it. Before, the
/// run ended as the user's stop with `session/cancel` written once, and nothing was asked.
#[tokio::test(start_paused = true)]
async fn b995_a_cancel_in_the_claim_wait_of_a_new_session_after_a_stop_held_for_work_keeps_the_engines_outcome()
 {
    let rounds = Rounds::new(false);
    let (run, second) = a_cancel_in_the_claim_wait_of_a_new_session(&rounds).await;
    assert_eq!(
        rounds.questions(),
        1,
        "the question is put once at the first stop of the new session"
    );
    assert_eq!(run.end.raw.message, "second");
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::ReportedDone,
        "the run did not keep the outcome of the prompt the new engine answered"
    );
    assert!(!run.end.raw.cancel_sent);
    assert_eq!(
        count(&second, "session/cancel"),
        0,
        "session/cancel was written to an engine that had ended its work"
    );
}

/// With: the same cancel, and a round of the new engine's own is open. The engine is at work after all: the run ends
/// as the user's stop and the engine is told once, by the question and not by what the stop before the session change handed on.
#[tokio::test(start_paused = true)]
async fn b995_a_round_open_in_the_claim_wait_of_a_new_session_makes_the_cancel_the_users_stop_and_the_engine_is_told_once()
 {
    let rounds = Rounds::new(true);
    let (run, second) = a_cancel_in_the_claim_wait_of_a_new_session(&rounds).await;
    assert_eq!(
        rounds.questions(),
        1,
        "the run was the user's stop without the question"
    );
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::StoppedByUser);
    assert!(run.end.raw.cancel_sent);
    assert_eq!(
        count(&second, "session/cancel"),
        1,
        "the engine is told once"
    );
}

/// With no change of the session what a stop hands on stands. The first stop is held for an engine at work and ends with
/// no prompt; a second prompt (the last question's) is answered in the same session; the cancel wakes the hold of the second stop,
/// which is held for a wait that is not work. The engine was at work when the driver last looked, in this session: the run ends
/// as the user's stop, the engine is told once, and nothing is asked.
#[tokio::test(start_paused = true)]
async fn b995_with_no_change_of_the_session_a_stop_held_for_work_makes_the_cancel_at_the_next_stop_the_users_stop()
 {
    let goal = Votes::new(
        "goal",
        vec![
            TurnVote::Wait {
                until: Duration::from_secs(1),
            },
            TurnVote::Done,
            looks(10_000),
        ],
    );
    let rounds = Rounds::new(false);
    let (controls, _) = TurnControls::new();
    let at = CancelIntoTheHold::new(&controls, 2);
    let run = drive(
        answers_twice(),
        plan(10_000, 900, Some(controls.subscribe())),
        vec![
            goal,
            at.clone(),
            Arc::new(PromptAtTheSeal::default()),
            rounds.clone(),
        ],
        Some(controls),
    )
    .await;
    // TRIGGER PRESENT: the second prompt went out in the first session, and the cancel was aimed at its stop.
    assert_eq!(count(&run.received, "session/prompt"), 2);
    assert_eq!(
        at.session.load(Ordering::SeqCst),
        1,
        "the cancel was not aimed at the second stop of the one session: the test proves nothing"
    );
    was_the_users_stop(&run);
    assert_eq!(
        rounds.questions(),
        0,
        "a work hold at the stop before needs no question"
    );
}

/// The cancel is up when the answer of the new session's first prompt has been read, before the modules are asked at that
/// stop. Nothing of the stop before the session change is handed on. The stop is a first stop for the question about
/// an open round, which is put once. With no round open the run keeps the outcome of the prompt the new engine answered and
/// nothing is written. Before, the work hold of the stop before the change made it the user's stop with `session/cancel`
/// written once to nothing was asked there.
#[tokio::test(start_paused = true)]
async fn b995_a_cancel_before_the_first_ask_of_a_new_session_keeps_the_engines_outcome_and_is_asked_about_once()
 {
    let goal = Arc::new(ArmedAgain::default());
    let rounds = Rounds::new(false);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 2);
    let run = drive_sessions(
        dies_at_work(),
        vec![vec![vec![chunk("second"), Step::Finish]]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![at.clone(), goal.clone(), rounds.clone()],
        controls,
    )
    .await;
    // TRIGGER PRESENT: one fresh session, its one prompt answered, the cancel delivered at that answer, and no ask of that stop.
    assert_eq!(run.end.fresh_sessions.len(), 1, "no fresh session began");
    let second = run.second();
    assert_eq!(count(&second, "session/prompt"), 1);
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer of the new session's prompt: the test proves nothing"
    );
    assert_eq!(goal.idle_asks.load(Ordering::SeqCst), 0);
    assert_eq!(run.end.raw.message, "second");
    assert_eq!(
        rounds.questions(),
        1,
        "the question is put once at the first stop of the new session"
    );
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert!(!run.end.raw.cancel_sent);
    assert_eq!(count(&second, "session/cancel"), 0);
}

/// The goal module of a run whose second session has a work stop: in session 1 the engine works by itself (and dies); in
/// session 2 the first stop is held for work once and then ends with no prompt, and every later ask is a wait that is not work.
#[derive(Default)]
struct WorksInTheNewSession {
    asks: AtomicU32,
}

impl DirectHook for WorksInTheNewSession {
    fn name(&self) -> &'static str {
        "goal"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if end.session == 1 {
                return TurnVote::Wait {
                    until: Duration::from_secs(1),
                };
            }
            match self.asks.fetch_add(1, Ordering::SeqCst) {
                0 => TurnVote::Wait {
                    until: Duration::from_secs(1),
                },
                1 => TurnVote::Done,
                _ => looks(10_000),
            }
        })
    }
}

/// Inside a new session what a stop hands on stands, as it does in the first session. The engine dies in a work hold and
/// is started again in a fresh session. The first stop of the new session is held for an engine at work and ends with no prompt;
/// a second prompt (the last question's) is answered in the same new session; the cancel wakes the hold of the next stop, which
/// is held for a wait that is not work. The engine was at work when the driver last looked, in this session: the run ends as the
/// user's stop, the engine is told once, and nothing is asked. The facts are dropped at the change of the session only: a driver
/// that dropped them at every stop of a later session would ask here and keep the outcome of the answered prompt.
#[tokio::test(start_paused = true)]
async fn b995_inside_a_new_session_a_stop_held_for_work_makes_the_cancel_at_the_next_stop_the_users_stop()
 {
    let goal = Arc::new(WorksInTheNewSession::default());
    let rounds = Rounds::new(false);
    let (controls, _) = TurnControls::new();
    let at = CancelIntoTheHold::new(&controls, 3);
    let run = drive_sessions(
        dies_at_work(),
        vec![vec![
            vec![chunk("second"), Step::Finish],
            vec![chunk("third"), Step::Finish],
        ]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![
            goal.clone(),
            at.clone(),
            Arc::new(PromptAtTheSeal::default()),
            rounds.clone(),
        ],
        controls,
    )
    .await;
    // TRIGGER PRESENT: one fresh session with two prompts, and the cancel was aimed at the second stop of the new session, in
    // the hold that the third ask of that session began.
    assert_eq!(run.end.fresh_sessions.len(), 1, "no fresh session began");
    let second = run.second();
    assert_eq!(count(&second, "session/prompt"), 2);
    assert_eq!(
        at.session.load(Ordering::SeqCst),
        2,
        "the cancel was not aimed at a stop of the new session: the test proves nothing"
    );
    assert_eq!(goal.asks.load(Ordering::SeqCst), 3);
    assert_eq!(run.end.raw.message, "third");
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::StoppedByUser);
    assert!(run.end.raw.cancel_sent);
    assert_eq!(
        count(&second, "session/cancel"),
        1,
        "the engine is told once"
    );
    assert_eq!(
        rounds.questions(),
        0,
        "a work hold at the stop before, in the same session, needs no question"
    );
}

// ---- the first stop of a fresh session is a first stop for the question ---------------------------------------------------

/// The goal module of a run whose engine never claims the goal: at every ask it waits for a sign of its own, the claim wait,
/// which is not work. It counts its asks in the first session and in the sessions after it.
#[derive(Default)]
struct WaitsForAClaim {
    first: AtomicU32,
    later: AtomicU32,
}

impl DirectHook for WaitsForAClaim {
    fn name(&self) -> &'static str {
        "goal"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            let asks = if end.session == 1 {
                &self.first
            } else {
                &self.later
            };
            asks.fetch_add(1, Ordering::SeqCst);
            looks(10_000)
        })
    }
}

/// What the first stop of the run was held for when its engine died.
#[derive(Clone, Copy, Debug)]
enum HeldFor {
    /// A module said that the engine works by itself.
    Work,
    /// The goal module's wait for a sign of a claim: not work.
    TheClaimWait,
}

/// The rounds log over a restart of the engine, as the observer leaves it: it appends to one file and numbers the runs of
/// each engine process from 1. First the lines of the engine that died: it answered one prompt and, if it was at work when it
/// died, it was in a round of its own that never ended. Then the lines of the new engine: the run of its one prompt and, with
/// `round_open`, a round of its own that is open. Without one the log's last line is the end of the new engine's run 1, and
/// the open start of the engine that died stands in front of it and says nothing.
fn log_over_a_restart(died_at_work: bool, round_open: bool) -> Vec<&'static str> {
    let mut log = vec![START_1, END_1];
    if died_at_work {
        log.push(START_2);
    }
    log.extend([START_1, END_1]);
    if round_open {
        log.push(START_2);
    }
    log
}

/// The run ended as the user's stop, and the engine was told once.
fn the_users_stop_and_one_cancel(run: &Sessions, engine: &Received) {
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::StoppedByUser);
    assert!(run.end.raw.cancel_sent);
    assert_eq!(
        count(engine, "session/cancel"),
        1,
        "the engine is told once"
    );
}

/// The run kept the outcome of the prompt the engine answered, and nothing was written to the engine.
fn the_engines_outcome_and_nothing_written(run: &Sessions, engine: &Received) {
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::ReportedDone,
        "the run did not keep the outcome of the prompt the engine answered"
    );
    assert!(!run.end.raw.cancel_sent);
    assert_eq!(
        count(engine, "session/cancel"),
        0,
        "session/cancel was written to an engine that had ended its work"
    );
}

/// The first stop of the run is held, for an engine at work or for the claim wait, and the engine dies in that hold. The
/// harness starts it again in a fresh session, whose first prompt the new engine answers. The user's cancel is delivered when
/// that answer has been read: it is up before the modules are asked at the first stop of the new session. `round_open`: a
/// round of the new engine's own is open at the cancel. The module that reads the rounds log answers with the product's look
/// and keeps the count it was handed.
async fn a_cancel_before_the_first_ask_of_a_new_session(
    held_for: HeldFor,
    round_open: bool,
) -> (Sessions, Received, Arc<RoundsLog>) {
    let rounds = RoundsLog::new(&log_over_a_restart(
        matches!(held_for, HeldFor::Work),
        round_open,
    ));
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 2);
    let work = Arc::new(ArmedAgain::default());
    let claim = Arc::new(WaitsForAClaim::default());
    let goal: Arc<dyn DirectHook> = match held_for {
        HeldFor::Work => work.clone(),
        HeldFor::TheClaimWait => claim.clone(),
    };
    let run = drive_sessions(
        // The engine answers its prompt and its output ends two seconds later: inside the hold that the goal module's vote began.
        dies_at_work(),
        vec![vec![vec![chunk("second"), Step::Finish]]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![at.clone(), goal, rounds.clone()],
        controls,
    )
    .await;
    // TRIGGER PRESENT: the engine died while the run was held (a run that was not held ends at its first answer and starts no
    // session), it was started again in one fresh session, the one prompt of that session was answered, the cancel was
    // delivered at that answer, and no module was asked for a vote at that stop.
    assert_eq!(run.end.fresh_sessions.len(), 1, "no fresh session began");
    assert_eq!(run.end.fresh_sessions[0].reason, "engine_died");
    assert!(
        run.end.fresh_sessions[0].restarted_process,
        "the engine process was not started again: the test proves nothing"
    );
    let second = run.second();
    assert_eq!(count(&second, "session/prompt"), 1);
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer of the new session's prompt: the test proves nothing"
    );
    match held_for {
        HeldFor::Work => assert_eq!(work.idle_asks.load(Ordering::SeqCst), 0),
        HeldFor::TheClaimWait => {
            assert_eq!(
                claim.first.load(Ordering::SeqCst),
                1,
                "the first stop was not held for the claim wait when the engine died: the test proves nothing"
            );
            assert_eq!(claim.later.load(Ordering::SeqCst), 0);
        }
    }
    assert_eq!(run.end.raw.message, "second");
    assert_eq!(
        count(&run.first, "session/cancel"),
        0,
        "session/cancel was written to the engine that died"
    );
    (run, second, rounds)
}

/// The first stop of a fresh session is a first stop for the question about an open round. The engine died in a hold
/// for an engine at work, and a round of the new engine's own is open when the cancel is read. The question is put once, with
/// the one prompt the driver has begun in the new engine process: the run ends as the user's stop and the new engine is told
/// once. Before, nothing was asked there and the run read as an engine that reported done.
#[tokio::test(start_paused = true)]
async fn b1011_a_round_open_at_the_first_stop_of_a_new_session_after_a_stop_held_for_work_is_the_users_stop()
 {
    let (run, second, rounds) =
        a_cancel_before_the_first_ask_of_a_new_session(HeldFor::Work, true).await;
    the_users_stop_and_one_cancel(&run, &second);
    assert_eq!(
        rounds.counts(),
        [1],
        "the question is put once, with the count of the prompts begun in the new engine process"
    );
}

/// The same instant with no round of the new engine's own open. The question is put once and changes nothing: the run
/// keeps the outcome of the prompt the new engine answered, and nothing is written to it.
#[tokio::test(start_paused = true)]
async fn b1011_no_round_open_at_the_first_stop_of_a_new_session_after_a_stop_held_for_work_keeps_the_engines_outcome()
 {
    let (run, second, rounds) =
        a_cancel_before_the_first_ask_of_a_new_session(HeldFor::Work, false).await;
    assert_eq!(
        rounds.counts(),
        [1],
        "the question is put once, with the count of the prompts begun in the new engine process"
    );
    the_engines_outcome_and_nothing_written(&run, &second);
}

/// The engine died in a hold for the claim wait, a wait that is not work, and a round of the new engine's own is open
/// when the cancel is read at the first stop of the fresh session: the user's stop, and the new engine is told once.
#[tokio::test(start_paused = true)]
async fn b1011_a_round_open_at_the_first_stop_of_a_new_session_after_a_stop_held_for_the_claim_wait_is_the_users_stop()
 {
    let (run, second, rounds) =
        a_cancel_before_the_first_ask_of_a_new_session(HeldFor::TheClaimWait, true).await;
    the_users_stop_and_one_cancel(&run, &second);
    assert_eq!(
        rounds.counts(),
        [1],
        "the question is put once, with the count of the prompts begun in the new engine process"
    );
}

/// The engine died in a hold for the claim wait, and no round of the new engine's own is open: the question is put
/// once, the run keeps the outcome of the prompt the new engine answered, and nothing is written to it.
#[tokio::test(start_paused = true)]
async fn b1011_no_round_open_at_the_first_stop_of_a_new_session_after_a_stop_held_for_the_claim_wait_keeps_the_engines_outcome()
 {
    let (run, second, rounds) =
        a_cancel_before_the_first_ask_of_a_new_session(HeldFor::TheClaimWait, false).await;
    assert_eq!(
        rounds.counts(),
        [1],
        "the question is put once, with the count of the prompts begun in the new engine process"
    );
    the_engines_outcome_and_nothing_written(&run, &second);
}

/// The count of begun prompts is taken per engine process, also where the question was put before. A cancel wakes the
/// claim wait's hold of a new session whose engine was started anew, and that engine has a round of its own open (its observer
/// numbers its runs from 1 again: the round is its run 2). The look is handed 1, the one prompt begun in the new process, and
/// says yes: the user's stop, and the engine is told once. Before, the look was handed the run's count of 2, a start numbered 2
/// was not above it, and the run read as an engine that reported done.
#[tokio::test(start_paused = true)]
async fn b1011_in_the_claim_wait_of_a_new_session_the_look_is_handed_the_prompts_of_the_new_engine_process()
 {
    let goal = Arc::new(ArmedAgain::default());
    let rounds = RoundsLog::new(&log_over_a_restart(true, true));
    let (controls, _) = TurnControls::new();
    let at = CancelIntoTheHold::new(&controls, 2);
    let run = drive_sessions(
        dies_at_work(),
        vec![vec![vec![chunk("second"), Step::Finish]]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![goal.clone(), at.clone(), rounds.clone()],
        controls,
    )
    .await;
    // TRIGGER PRESENT: one fresh session in an engine process that was started again, its one prompt answered, and the cancel
    // came while its first stop was held for the wait that is not work.
    assert_eq!(run.end.fresh_sessions.len(), 1, "no fresh session began");
    assert!(
        run.end.fresh_sessions[0].restarted_process,
        "the engine process was not started again: the test proves nothing"
    );
    let second = run.second();
    assert_eq!(count(&second, "session/prompt"), 1);
    assert_eq!(
        at.session.load(Ordering::SeqCst),
        2,
        "the cancel was not aimed at the first stop of the new session: the test proves nothing"
    );
    assert_eq!(goal.idle_asks.load(Ordering::SeqCst), 1);
    assert_eq!(
        rounds.counts(),
        [1],
        "the look was not handed the count of the prompts begun in the new engine process"
    );
    the_users_stop_and_one_cancel(&run, &second);
}

/// The provider's words for a conversation that no longer fits the model's context window.
const CONTEXT_FULL: &str = "Internal error: Input is too long for requested model.";

/// A fresh session that keeps the engine process. The first prompt ends with the provider's refusal of a conversation
/// that is too long. The harness starts a fresh session in the live process (`session/new`, no restart), whose first prompt the
/// engine answers, and the user's cancel is delivered at that answer. `log` is the rounds log as the observer of the one
/// engine process left it at the cancel: its run 1 is the refused prompt's and its run 2 the new session's first prompt's.
async fn a_cancel_before_the_first_ask_of_a_new_session_in_the_same_engine_process(
    log: &[&str],
) -> (Sessions, Arc<RoundsLog>) {
    let rounds = RoundsLog::new(log);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 2);
    let goal = Arc::new(WaitsForAClaim::default());
    let run = drive_sessions(
        vec![
            vec![Step::Fail(-32603, CONTEXT_FULL)],
            vec![chunk("second"), Step::Finish],
        ],
        Vec::new(),
        plan(10_000, 900, Some(controls.subscribe())),
        vec![at.clone(), goal.clone(), rounds.clone()],
        controls,
    )
    .await;
    // TRIGGER PRESENT: one fresh session for the full context, in the one engine process (no engine was started again, and
    // the one engine got both sessions and both prompts), the cancel delivered at the answer of the second prompt, and no
    // module asked for a vote.
    assert_eq!(run.end.fresh_sessions.len(), 1, "no fresh session began");
    assert_eq!(run.end.fresh_sessions[0].reason, "context_full");
    assert!(
        !run.end.fresh_sessions[0].restarted_process,
        "the engine process was started again: the test proves nothing"
    );
    assert!(run.later.lock().unwrap().is_empty());
    assert_eq!(count(&run.first, "initialize"), 1);
    assert_eq!(count(&run.first, "session/new"), 2);
    assert_eq!(count(&run.first, "session/prompt"), 2);
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer of the new session's prompt: the test proves nothing"
    );
    assert_eq!(goal.first.load(Ordering::SeqCst), 0);
    assert_eq!(goal.later.load(Ordering::SeqCst), 0);
    assert_eq!(run.end.raw.message, "second");
    (run, rounds)
}

/// In a fresh session that keeps the engine process the count goes on, because the observer's numbers go on in that
/// process. The log's last line is the start of run 2, the run of the new session's first prompt, whose end line is not
/// written yet. The look is handed 2, the prompts begun in that process over both sessions, and says no: the run keeps the
/// engine's outcome and nothing is written. A count that began again with the session would be 1 and would take the driver's
/// own run for a round of the engine's own.
#[tokio::test(start_paused = true)]
async fn b1011_a_fresh_session_that_keeps_the_engine_process_keeps_the_count_and_its_own_run_is_no_round()
 {
    let (run, rounds) =
        a_cancel_before_the_first_ask_of_a_new_session_in_the_same_engine_process(&[
            START_1,
            END_1_FAILED,
            START_2,
        ])
        .await;
    assert_eq!(
        rounds.counts(),
        [2],
        "the question is put once, with the count of the prompts begun in the one engine process"
    );
    the_engines_outcome_and_nothing_written(&run, &run.first);
}

/// The same fresh session in the same engine process, and a round of the engine's own is open (its run 3, after the
/// runs of the two prompts): the look is handed 2 and says yes, the run ends as the user's stop and the engine is told once.
#[tokio::test(start_paused = true)]
async fn b1011_a_round_open_at_the_first_stop_of_a_fresh_session_that_keeps_the_engine_process_is_the_users_stop()
 {
    let (run, rounds) =
        a_cancel_before_the_first_ask_of_a_new_session_in_the_same_engine_process(&[
            START_1,
            END_1_FAILED,
            START_2,
            END_2,
            START_3,
        ])
        .await;
    the_users_stop_and_one_cancel(&run, &run.first);
    assert_eq!(
        rounds.counts(),
        [2],
        "the question is put once, with the count of the prompts begun in the one engine process"
    );
}

/// A pin of what stays: one engine process and one session, after a round of the engine's own. The first stop is held
/// for a wait that is not work and ends with no prompt; the driver's second prompt is answered and the cancel is up before the
/// modules are asked at its stop, where the question is put. The log shows run 2, a round of the engine's own, ended
/// and run 3 open: run 3 is the run of the driver's second prompt, whose end line is not written yet. The look is handed 2,
/// the prompts begun in the one process, as before: the count cannot know of the engine's own round, the start numbered 3 is
/// above it, and the run reads as the user's stop until that end line is written. The count per engine process leaves this
/// case as it was.
#[tokio::test(start_paused = true)]
async fn b1011_in_one_engine_process_after_a_round_of_the_engines_own_the_count_and_the_answer_are_as_before()
 {
    let goal = Votes::new("goal", vec![looks(1_000)]);
    let rounds = RoundsLog::new(&[START_1, END_1, START_2, END_2, START_3]);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 2);
    let run = drive(
        answers_twice(),
        plan(10_000, 900, Some(controls.subscribe())),
        vec![
            at.clone(),
            goal,
            Arc::new(PromptAtTheSeal::default()),
            rounds.clone(),
        ],
        Some(controls),
    )
    .await;
    // TRIGGER PRESENT: the second prompt went out in the one session, and the cancel was delivered at its answer.
    assert_eq!(count(&run.received, "session/prompt"), 2);
    assert_eq!(count(&run.received, "session/new"), 1);
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer of the second prompt: the test proves nothing"
    );
    assert_eq!(
        rounds.counts(),
        [2],
        "the look was not handed the count of the prompts begun in the one engine process"
    );
    was_the_users_stop(&run);
}

/// The goal module of a run whose engine dies at work: in the first session it says that the engine works by itself; in a later
/// session it has no opinion, so no stop of that session is held. It counts its asks in the later sessions.
#[derive(Default)]
struct WorksThenHasNoOpinion {
    later: AtomicU32,
}

impl DirectHook for WorksThenHasNoOpinion {
    fn name(&self) -> &'static str {
        "goal"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if end.session == 1 {
                TurnVote::Wait {
                    until: Duration::from_secs(1),
                }
            } else {
                self.later.fetch_add(1, Ordering::SeqCst);
                TurnVote::Done
            }
        })
    }
}

/// A pin of what stays: only the FIRST stop of a fresh session is a first stop for the question. The engine dies in a
/// hold for an engine at work and is started again in a fresh session. The first stop of that session is asked and not held; a
/// prompt of the last question is answered in the same session, and the user's cancel is up before the modules are asked at
/// its stop. That stop is a later stop of its session with no wait beside it and nothing handed on: nothing is asked, also with
/// a round open, the run keeps the outcome of the answered prompt and nothing is written, as
/// `b988_at_a_later_stop_nothing_is_asked_and_the_run_keeps_the_engines_outcome` has it for the first session of a run.
#[tokio::test(start_paused = true)]
async fn b1011_at_a_later_stop_of_a_fresh_session_nothing_is_asked_and_the_run_keeps_the_engines_outcome()
 {
    let goal = Arc::new(WorksThenHasNoOpinion::default());
    let rounds = Rounds::new(true);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 3);
    let run = drive_sessions(
        dies_at_work(),
        vec![vec![
            vec![chunk("second"), Step::Finish],
            vec![chunk("third"), Step::Finish],
        ]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![
            at.clone(),
            goal.clone(),
            Arc::new(PromptAtTheSeal::default()),
            rounds.clone(),
        ],
        controls,
    )
    .await;
    // TRIGGER PRESENT: one fresh session in an engine that was started again, two prompts answered in it, the first stop of that
    // session asked once and not held, and the cancel delivered at the answer of its second prompt.
    assert_eq!(run.end.fresh_sessions.len(), 1, "no fresh session began");
    assert!(
        run.end.fresh_sessions[0].restarted_process,
        "the engine process was not started again: the test proves nothing"
    );
    let second = run.second();
    assert_eq!(
        count(&second, "session/prompt"),
        2,
        "no second prompt went out in the new session: the test proves nothing"
    );
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer of the new session's second prompt: the test proves nothing"
    );
    assert_eq!(goal.later.load(Ordering::SeqCst), 1);
    assert_eq!(run.end.raw.message, "third");
    assert_eq!(
        rounds.questions(),
        0,
        "nothing is asked at a later stop of a fresh session with no wait beside it"
    );
    the_engines_outcome_and_nothing_written(&run, &second);
}

/// The end line of a third run, as the pinned engine's observer writes it.
const END_3: &str =
    r#"{"ev":"end","n":3,"t":6,"status":"completed","iterations":2,"text":"Done."}"#;

/// The limit of the count in a fresh session that keeps the engine process after a round of the engine's own, for a
/// module that reads no highest run at the change of the session (issue 1035; the `i1035_` tests below hold the module that
/// does). The count counts prompts only, so the run of that session's first prompt is numbered above it. The log of
/// `b1011_a_round_open_at_the_first_stop_of_a_fresh_session_that_keeps_the_engine_process_is_the_users_stop` is also the log
/// of that history, and the look cannot tell the two apart: run 2 was a round of the engine's own and run 3 is the run of the
/// new session's first prompt, with no end line yet. That test pins what a cancel reads in that window: the look is handed 2
/// and says yes, the user's stop, and `session/cancel` is written once. Here the end line of run 3 is written: the look is
/// handed 2 and says no, the run keeps the engine's outcome and nothing is written.
#[tokio::test(start_paused = true)]
async fn b1011_in_a_kept_engine_process_after_a_round_of_the_engines_own_an_ended_first_run_of_a_fresh_session_is_no_round()
 {
    let (run, rounds) =
        a_cancel_before_the_first_ask_of_a_new_session_in_the_same_engine_process(&[
            START_1,
            END_1_FAILED,
            START_2,
            END_2,
            START_3,
            END_3,
        ])
        .await;
    assert_eq!(
        rounds.counts(),
        [2],
        "the question is put once, with the count of the prompts begun in the one engine process"
    );
    the_engines_outcome_and_nothing_written(&run, &run.first);
}

/// The goal module of a run whose engine dies at work and is started again. In the first session it says that the engine
/// works by itself. In a later session it waits once for a sign of a claim, the claim wait, which is not work, and has no
/// opinion after that. It counts its asks in the later sessions.
#[derive(Default)]
struct WaitsOnceForAClaimInALaterSession {
    later: AtomicU32,
}

impl DirectHook for WaitsOnceForAClaimInALaterSession {
    fn name(&self) -> &'static str {
        "goal"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if end.session == 1 {
                TurnVote::Wait {
                    until: Duration::from_secs(1),
                }
            } else if self.later.fetch_add(1, Ordering::SeqCst) == 0 {
                looks(1_000)
            } else {
                TurnVote::Done
            }
        })
    }
}

/// A later stop beside a claim wait in a new engine process. The engine dies in a hold for an engine at work and is
/// started again in a fresh session. The first stop of that session is held for the claim wait and ends with no prompt. A
/// prompt of the last question is answered in the same session, and the user's cancel is up before the modules are asked at
/// its stop. The stop before was held for nothing but a wait that is not work, so the question is put there.
/// `new_engine`: the lines of the new engine's observer at the cancel. They stand behind the lines of the engine that died:
/// its one prompt's run and the round of its own in which it died.
async fn a_cancel_at_a_later_stop_beside_a_claim_wait_in_a_new_engine_process(
    new_engine: &[&'static str],
) -> (Sessions, Received, Arc<RoundsLog>) {
    let mut log = vec![START_1, END_1, START_2];
    log.extend_from_slice(new_engine);
    let rounds = RoundsLog::new(&log);
    let goal = Arc::new(WaitsOnceForAClaimInALaterSession::default());
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 3);
    let run = drive_sessions(
        dies_at_work(),
        vec![vec![
            vec![chunk("second"), Step::Finish],
            vec![chunk("third"), Step::Finish],
        ]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![
            at.clone(),
            goal.clone(),
            Arc::new(PromptAtTheSeal::default()),
            rounds.clone(),
        ],
        controls,
    )
    .await;
    // TRIGGER PRESENT: one fresh session in an engine process that was started again; the goal module was asked twice at the
    // first stop of that session (the claim wait, then no opinion); a second prompt went out in that session, and the cancel
    // was delivered at its answer.
    assert_eq!(run.end.fresh_sessions.len(), 1, "no fresh session began");
    assert!(
        run.end.fresh_sessions[0].restarted_process,
        "the engine process was not started again: the test proves nothing"
    );
    let second = run.second();
    assert_eq!(
        count(&second, "session/prompt"),
        2,
        "no second prompt went out in the new session: the test proves nothing"
    );
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer of the new session's second prompt: the test proves nothing"
    );
    assert_eq!(
        goal.later.load(Ordering::SeqCst),
        2,
        "the first stop of the new session was not held for the claim wait and asked again: the test proves nothing"
    );
    assert_eq!(run.end.raw.message, "third");
    assert_eq!(
        count(&run.first, "session/cancel"),
        0,
        "session/cancel was written to the engine that died"
    );
    (run, second, rounds)
}

/// The same limit at a later stop beside a claim wait in a new engine process. After a round of the new engine's own
/// (its run 2) the run of the driver's second prompt in that process is run 3, numbered above the 2 prompts begun in that
/// process. Its end line is not written yet: the look is handed 2 and says yes, the cancel reads as the user's stop and the
/// new engine is told once. Before the count per engine process the look was handed the run's count of 3 there and said no.
#[tokio::test(start_paused = true)]
async fn b1011_beside_a_claim_wait_in_a_new_engine_process_the_drivers_open_run_after_a_round_of_the_engines_own_is_the_users_stop()
 {
    let (run, second, rounds) =
        a_cancel_at_a_later_stop_beside_a_claim_wait_in_a_new_engine_process(&[
            START_1, END_1, START_2, END_2, START_3,
        ])
        .await;
    assert_eq!(
        rounds.counts(),
        [2],
        "the look was not handed the count of the prompts begun in the new engine process"
    );
    the_users_stop_and_one_cancel(&run, &second);
}

/// The same stop with the end line of the driver's run written. The look is handed 2 and says no: the run keeps the
/// outcome of the answered prompt and nothing is written.
#[tokio::test(start_paused = true)]
async fn b1011_beside_a_claim_wait_in_a_new_engine_process_the_drivers_ended_run_after_a_round_of_the_engines_own_is_no_round()
 {
    let (run, second, rounds) =
        a_cancel_at_a_later_stop_beside_a_claim_wait_in_a_new_engine_process(&[
            START_1, END_1, START_2, END_2, START_3, END_3,
        ])
        .await;
    assert_eq!(
        rounds.counts(),
        [2],
        "the look was not handed the count of the prompts begun in the new engine process"
    );
    the_engines_outcome_and_nothing_written(&run, &second);
}

/// The limit of the look after a restart when the new engine's observer wrote no line. The engine died at work, so
/// the dead engine's open start, numbered 2, is the log's last round line. At the first stop of the fresh session the look is
/// handed 1, the one prompt begun in the new engine process, and says yes: the cancel reads as the user's stop and the new
/// engine is told once. With a working observer it cannot happen: the start line of a prompt's run stands in the log before
/// the prompt is answered.
#[tokio::test(start_paused = true)]
async fn b1011_the_open_start_of_the_engine_that_died_as_the_logs_last_round_line_is_the_users_stop()
 {
    let rounds = RoundsLog::new(&[START_1, END_1, START_2]);
    let goal = Arc::new(ArmedAgain::default());
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 2);
    let run = drive_sessions(
        dies_at_work(),
        vec![vec![vec![chunk("second"), Step::Finish]]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![at.clone(), goal.clone(), rounds.clone()],
        controls,
    )
    .await;
    // TRIGGER PRESENT: the engine died while the run was held for it at work, it was started again in one fresh session, the
    // one prompt of that session was answered, the cancel was delivered at that answer, and no module was asked for a vote at
    // that stop.
    assert_eq!(run.end.fresh_sessions.len(), 1, "no fresh session began");
    assert_eq!(run.end.fresh_sessions[0].reason, "engine_died");
    assert!(
        run.end.fresh_sessions[0].restarted_process,
        "the engine process was not started again: the test proves nothing"
    );
    let second = run.second();
    assert_eq!(count(&second, "session/prompt"), 1);
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer of the new session's prompt: the test proves nothing"
    );
    assert_eq!(goal.idle_asks.load(Ordering::SeqCst), 0);
    assert_eq!(run.end.raw.message, "second");
    assert_eq!(
        count(&run.first, "session/cancel"),
        0,
        "session/cancel was written to the engine that died"
    );
    assert_eq!(
        rounds.counts(),
        [1],
        "the question is put once, with the count of the prompts begun in the new engine process"
    );
    the_users_stop_and_one_cancel(&run, &second);
}

/// The code of the worker's source files under `dir`, each with its path below `root`: every line but a comment line.
fn code_of_the_worker(
    root: &std::path::Path,
    dir: &std::path::Path,
    out: &mut Vec<(String, String)>,
) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            code_of_the_worker(root, &path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let code = std::fs::read_to_string(&path)
                .unwrap()
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            let name = path.strip_prefix(root).unwrap().display().to_string();
            out.push((name, code));
        }
    }
}

/// The files whose code holds `text`, each with how often.
fn places(all: &[(String, String)], text: &str) -> Vec<(String, usize)> {
    all.iter()
        .map(|(name, code)| (name.clone(), code.matches(text).count()))
        .filter(|(_, times)| *times > 0)
        .collect()
}

/// The files whose code calls the function `name`, each with how often: every `name(` of the code less the declarations
/// `fn name(`. So a call written by its path (`Respawn::respawn(host)`, `AcpClient::replace_io(client, ..)`) is counted as a
/// method call is.
fn calls(all: &[(String, String)], name: &str) -> Vec<(String, usize)> {
    let call = format!("{name}(");
    let declared = format!("fn {name}(");
    all.iter()
        .map(|(file, code)| {
            (
                file.clone(),
                code.matches(&call).count() - code.matches(&declared).count(),
            )
        })
        .filter(|(_, times)| *times > 0)
        .collect()
}

/// The sources: ONE place of the worker starts an engine process again, `fresh::start`. It calls the host's
/// `respawn`, hands the new pipes to the client and sets the count the question about an open round is put against
/// (`Inner::process_began_at`), because the observer of a new engine process numbers its runs from 1. A second place that
/// started an engine process again would leave that count as it was: the look would be handed the prompts of the processes
/// before as well. Such a place sets the count as `fresh::start` does and is named here.
#[test]
fn b1011_one_place_of_the_worker_starts_an_engine_process_again() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut all = Vec::new();
    code_of_the_worker(&root, &root, &mut all);
    all.sort();
    assert!(all.len() >= 100, "the worker's sources were not found");
    let one_place = [("direct/fresh.rs".to_string(), 1)];
    assert_eq!(
        calls(&all, "respawn"),
        one_place,
        "a second place of the worker starts an engine process again: it sets the count as fresh::start does"
    );
    assert_eq!(
        calls(&all, "replace_io"),
        one_place,
        "a second place of the worker hands the pipes of a new engine process to the client"
    );
    assert_eq!(
        places(&all, "process_began_at = "),
        one_place,
        "the count at the start of the engine process is set in a second place"
    );
    let fresh = &all
        .iter()
        .find(|(name, _)| name == "direct/fresh.rs")
        .unwrap()
        .1;
    let at = |text: &str| fresh.find(text).unwrap();
    assert!(
        at(".respawn(") < at(".replace_io(") && at(".replace_io(") < at("process_began_at = "),
        "fresh::start does not set the count behind the restart"
    );
}

// ---- a wait that is not work that comes back late at a later stop ----------------------------------------------------------

/// Delivers the user's cancel inside the first turn-end question of stop `stop`: the cancel comes up while the modules are asked.
struct CancelInTheAskOfStop {
    controls: Arc<TurnControls>,
    stop: u32,
    done: AtomicBool,
}

impl CancelInTheAskOfStop {
    fn new(controls: &Arc<TurnControls>, stop: u32) -> Arc<Self> {
        Arc::new(Self {
            controls: controls.clone(),
            stop,
            done: AtomicBool::new(false),
        })
    }
}

impl DirectHook for CancelInTheAskOfStop {
    fn name(&self) -> &'static str {
        "cancel-in-the-ask-of-a-stop"
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            if end.n == self.stop && !self.done.swap(true, Ordering::SeqCst) {
                self.controls.deliver(&[PendingControl::Cancel]);
            }
            TurnVote::Done
        })
    }
}

/// A later stop with no hold beside it, and the user's cancel inside the ask in which a module votes a wait that is not work:
/// what the tests of it share. The first stop is not held and ends with no prompt; a second prompt (the last question's) is
/// answered; at the second stop the goal module votes a wait that is not work, and the cancel comes up in that same ask, so the
/// vote comes back after the cancel and is dropped.
async fn a_late_wait_that_is_not_work_at_a_later_stop(rounds: &Arc<Rounds>) -> Run {
    let goal = Votes::new("goal", vec![TurnVote::Done, looks(10_000)]);
    let (controls, _) = TurnControls::new();
    let at = CancelInTheAskOfStop::new(&controls, 2);
    let t0 = tokio::time::Instant::now();
    let run = drive(
        answers_twice(),
        plan(10_000, 900, Some(controls.subscribe())),
        vec![
            goal,
            at.clone(),
            Arc::new(PromptAtTheSeal::default()),
            rounds.clone(),
        ],
        Some(controls),
    )
    .await;
    // TRIGGER PRESENT: the second prompt went out, the cancel was delivered inside the ask of its stop, and the run was not held
    // (the wait asked for 10 s).
    assert_eq!(count(&run.received, "session/prompt"), 2);
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered in the ask of the second stop: the test proves nothing"
    );
    assert!(t0.elapsed() < Duration::from_secs(1), "{:?}", t0.elapsed());
    assert_eq!(run.end.raw.message, "second");
    run
}

/// With: a round of the engine's own is open at that stop. The late vote is dropped and the run is not held, but a
/// wait that is not work was voted at the stop: the driver asks once whether a round is open, and the run ends as the user's
/// stop with the engine told once. Before, nothing was asked and the run kept the outcome of the answered prompt.
#[tokio::test(start_paused = true)]
async fn b995_a_round_open_beside_a_late_wait_that_is_not_work_at_a_later_stop_is_asked_about_and_is_the_users_stop()
 {
    let rounds = Rounds::new(true);
    let run = a_late_wait_that_is_not_work_at_a_later_stop(&rounds).await;
    assert_eq!(
        rounds.questions(),
        1,
        "the run was the user's stop without the question"
    );
    was_the_users_stop(&run);
}

/// The same stop with no round open. The question is put once, and the run keeps the outcome of the answered prompt with
/// nothing written.
#[tokio::test(start_paused = true)]
async fn b995_a_late_wait_that_is_not_work_at_a_later_stop_is_asked_about_and_keeps_the_engines_outcome()
 {
    let rounds = Rounds::new(false);
    let run = a_late_wait_that_is_not_work_at_a_later_stop(&rounds).await;
    assert_eq!(rounds.questions(), 1, "the question is put once");
    kept_the_engines_outcome(&run);
}

/// The late vote counts for the question and is still dropped: the run is not held for it. A run with an answer window
/// measures its work tree once at every stop, and once more at a stop it was held at (for a wait of either kind). The same
/// history as above in such a run has two stops and two measurements. With the late vote kept the driver would hold the run at
/// the second stop and measure the tree a third time; the two tests above read the same either way.
#[tokio::test(start_paused = true)]
async fn b995_a_late_wait_that_is_not_work_is_dropped_and_the_run_is_not_held_for_it() {
    let goal = Votes::new("goal", vec![TurnVote::Done, looks(10_000)]);
    let rounds = Rounds::new(false);
    let (controls, _) = TurnControls::new();
    let at = CancelInTheAskOfStop::new(&controls, 2);
    let run = drive_sessions(
        answers_twice(),
        Vec::new(),
        plan(10_000, 900, Some(controls.subscribe())),
        vec![
            goal,
            at.clone(),
            Arc::new(PromptAtTheSeal::default()),
            rounds.clone(),
        ],
        controls,
    )
    .await;
    // TRIGGER PRESENT: one session with two prompts, and the cancel was delivered inside the ask of the second stop.
    assert!(run.end.fresh_sessions.is_empty());
    assert_eq!(count(&run.first, "session/prompt"), 2);
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered in the ask of the second stop: the test proves nothing"
    );
    assert_eq!(rounds.questions(), 1, "the question is put once");
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert!(!run.end.raw.cancel_sent);
    assert_eq!(count(&run.first, "session/cancel"), 0);
    assert_eq!(
        run.tree.measured.load(Ordering::SeqCst),
        2,
        "the work tree was measured again at the second stop: the run was held for a vote that came back after the cancel"
    );
}

// ---- the detail of the user's stop: what was waited for (issue 1026) ----------------------------------------------------------------

/// The detail of a user's stop in which `session/cancel` was written to an open prompt and the engine sent no answer for the grace.
const NO_ANSWER_IN_THE_GRACE: &str = "the engine did not answer session/cancel within the grace";

/// The detail of a user's stop that the driver made itself where no prompt was open: the cancel was written and nothing waited for
/// an answer.
const ENDED_WITH_NO_PROMPT_OPEN: &str = "the user's cancel ended the run while no prompt was open: session/cancel was written to the engine and no answer was waited for";

/// Issue 1026: the user's cancel ends a hold for an engine at work at once. No prompt is open, so nothing waits for an answer, and
/// the detail says so. Before, it read as a cancel the engine had not answered within the grace.
#[tokio::test(start_paused = true)]
async fn a_cancel_that_ends_a_hold_at_once_says_that_no_answer_was_waited_for() {
    let holder = Holder::new("goal", "NEVER");
    let (controls, _) = TurnControls::new();
    let c = controls.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    let t0 = tokio::time::Instant::now();
    let run = drive(
        vec![vec![chunk("first"), Step::Finish, Step::Silent]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![holder.clone()],
        Some(controls),
    )
    .await;
    // TRIGGER PRESENT: the run was held, and the cancel ended the hold before any grace could pass.
    assert!(
        !holder.asks.lock().unwrap().is_empty(),
        "the run was never held: the test proves nothing"
    );
    assert!(
        t0.elapsed() < Duration::from_secs(8),
        "{:?}: a grace was waited for",
        t0.elapsed()
    );
    was_the_users_stop(&run);
    assert_eq!(
        classify(&run.end.raw).detail.as_deref(),
        Some(ENDED_WITH_NO_PROMPT_OPEN)
    );
}

/// Issue 1026: the user's cancel is up at the first stop and a round of the engine's own is open. The driver writes the cancel and
/// ends the run at once (`NoWait::end`); nothing waits for an answer, and the detail says so.
#[tokio::test(start_paused = true)]
async fn a_cancel_at_the_first_stop_with_a_round_open_says_that_no_answer_was_waited_for() {
    let rounds = Rounds::new(true);
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 1);
    let t0 = tokio::time::Instant::now();
    let run = drive(
        vec![goes_on_by_itself()],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![at.clone(), rounds.clone()],
        Some(controls),
    )
    .await;
    // TRIGGER PRESENT: the cancel was delivered at the answer of the first prompt, and the question about an open round was put.
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer: the test proves nothing"
    );
    assert_eq!(rounds.questions(), 1);
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "{:?}: a grace was waited for",
        t0.elapsed()
    );
    was_the_users_stop(&run);
    assert_eq!(
        classify(&run.end.raw).detail.as_deref(),
        Some(ENDED_WITH_NO_PROMPT_OPEN)
    );
}

/// Issue 1026, the other side: the user's cancel is written to an open prompt and the engine sends nothing more. The client waits
/// the grace for the prompt's answer, and the detail still names the unanswered cancel.
#[tokio::test(start_paused = true)]
async fn a_cancel_the_open_prompt_never_answered_names_the_unanswered_cancel() {
    let (controls, _) = TurnControls::new();
    let c = controls.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    let t0 = tokio::time::Instant::now();
    let run = drive(
        vec![vec![chunk("first"), Step::Silent]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![Rounds::new(false)],
        Some(controls),
    )
    .await;
    // TRIGGER PRESENT: the grace of 10 s after the cancel passed.
    assert!(
        t0.elapsed() >= Duration::from_secs(15),
        "{:?}: the grace was not waited for",
        t0.elapsed()
    );
    was_the_users_stop(&run);
    assert_eq!(
        classify(&run.end.raw).detail.as_deref(),
        Some(NO_ANSWER_IN_THE_GRACE)
    );
}

/// The detail of a user's stop that the driver made itself after the engine answered the prompt the cancel was written to, while
/// it was at work by itself: nothing more was waited for.
const ANSWERED_AT_WORK: &str = "the user's cancel was written to the open prompt and the engine answered that prompt while it was at work by itself: the run ended at once and no other answer was waited for";

/// Issue 1026: the driver held the run for an engine at work, a module's prompt went out, and the user's cancel was written to
/// that open prompt. The engine answered the prompt with its own end of turn. The driver ends the run as the user's stop at
/// once and writes no second cancel (`NoWait::end`); nothing waited for an answer the engine did not give, and the detail says so.
#[tokio::test(start_paused = true)]
async fn a_cancel_written_to_a_prompt_the_working_engine_answered_says_what_was_answered() {
    let holder = Holder::new("goal", "NEVER").with_votes(vec![
        TurnVote::Wait {
            until: Duration::from_secs(1),
        },
        TurnVote::Prompt("go on".into()),
    ]);
    let (controls, _) = TurnControls::new();
    let c = controls.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    let t0 = tokio::time::Instant::now();
    let run = drive(
        vec![
            vec![chunk("first"), Step::Finish],
            vec![chunk("second"), Step::AtCancel("end_turn")],
        ],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![holder.clone()],
        Some(controls),
    )
    .await;
    // TRIGGER PRESENT: the first stop was held, the module's prompt went out, and the engine answered it with its own end of
    // turn after the cancel was written to it.
    assert_eq!(holder.asks.lock().unwrap().len(), 2, "{:?}", holder.asks);
    assert_eq!(count(&run.received, "session/prompt"), 2);
    assert!(
        matches!(&run.end.raw.watched, agentd::acp::Watched::Done(Err(_))),
        "the driver did not end the run itself: the test proves nothing ({:?})",
        run.end.raw.watched
    );
    assert!(
        t0.elapsed() < Duration::from_secs(8),
        "{:?}: a grace was waited for",
        t0.elapsed()
    );
    was_the_users_stop(&run);
    assert_eq!(
        classify(&run.end.raw).detail.as_deref(),
        Some(ANSWERED_AT_WORK)
    );
}

// ---- the count of a fresh session that keeps the engine process starts from the highest run (issue 1035) --------------------------

/// The start line of a fourth run, as the pinned engine's observer writes it.
const START_4: &str = r#"{"ev":"start","n":4,"t":7}"#;

/// A module that watches the engine's runs as the goal module does, with the log in two states: `at_change` is the rounds log
/// as the observer left it when the fresh session began, `at_cancel` the same log when the user's cancel is read. It answers
/// the read of the highest run (`DirectHook::highest_run`) with the product's read of the first and the question about an open
/// round with the product's look at the second, and keeps how often it was read and every count it was handed.
struct RoundsAtTheChange {
    at_change: std::path::PathBuf,
    at_cancel: std::path::PathBuf,
    reads: AtomicU32,
    counts: Mutex<Vec<u32>>,
}

impl RoundsAtTheChange {
    /// `at_change: None` is a log the read finds no number in (no file).
    fn new(at_change: Option<&[&str]>, at_cancel: &[&str]) -> Arc<Self> {
        let write = |name: &str, lines: &[&str]| {
            let path = scratch("i1035-hold").join(name);
            let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
            std::fs::write(&path, text).unwrap();
            path
        };
        let at_change = match at_change {
            Some(lines) => write("at-change.jsonl", lines),
            None => scratch("i1035-hold").join("no-such-log.jsonl"),
        };
        Arc::new(Self {
            at_change,
            at_cancel: write("at-cancel.jsonl", at_cancel),
            reads: AtomicU32::new(0),
            counts: Mutex::new(Vec::new()),
        })
    }

    fn counts(&self) -> Vec<u32> {
        self.counts.lock().unwrap().clone()
    }
}

impl DirectHook for RoundsAtTheChange {
    fn name(&self) -> &'static str {
        "rounds-at-the-change"
    }

    fn highest_run(&self) -> Option<u64> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        highest_run(&self.at_change)
    }

    fn round_open(&self, prompts_begun: u32) -> bool {
        self.counts.lock().unwrap().push(prompts_begun);
        follow_up_open(&self.at_cancel, prompts_begun)
    }
}

/// Issue 1035: the history of the issue 1029 tests of a fresh session that keeps the engine process, with the log read at the
/// change of the session. The first prompt ends with the provider's refusal of a conversation that is too long, a fresh session
/// starts in the live process and its first prompt is answered; the user's cancel is delivered at that answer.
async fn a_cancel_at_the_first_stop_of_a_kept_session(rounds: &Arc<RoundsAtTheChange>) -> Sessions {
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 2);
    let goal = Arc::new(WaitsForAClaim::default());
    let run = drive_sessions(
        vec![
            vec![Step::Fail(-32603, CONTEXT_FULL)],
            vec![chunk("second"), Step::Finish],
        ],
        Vec::new(),
        plan(10_000, 900, Some(controls.subscribe())),
        vec![at.clone(), goal.clone(), rounds.clone()],
        controls,
    )
    .await;
    // TRIGGER PRESENT: one fresh session in the one engine process, both prompts went to that engine, the cancel was delivered
    // at the answer of the second, and no module was asked for a vote.
    assert_eq!(run.end.fresh_sessions.len(), 1, "no fresh session began");
    assert!(
        !run.end.fresh_sessions[0].restarted_process,
        "the engine process was started again: the test proves nothing"
    );
    assert_eq!(count(&run.first, "session/new"), 2);
    assert_eq!(count(&run.first, "session/prompt"), 2);
    assert!(
        at.done.load(Ordering::SeqCst),
        "the cancel was not delivered at the answer of the new session's prompt: the test proves nothing"
    );
    assert_eq!(goal.first.load(Ordering::SeqCst), 0);
    assert_eq!(goal.later.load(Ordering::SeqCst), 0);
    run
}

/// The highest run was read once, at the change of the session.
fn read_once_at_the_change(rounds: &RoundsAtTheChange) {
    assert_eq!(
        rounds.reads.load(Ordering::SeqCst),
        1,
        "the highest run was not read once at the change of the session"
    );
}

/// Issue 1035, the limit issue 1029 left: the engine made a round of its own (its run 2) before the fresh session that keeps its
/// process, and the run of that session's first prompt is run 3, whose end line is not written at the cancel. The count starts
/// from the highest run at the change, 2, and adds the one prompt begun since: the look is handed 3 and says no, the run keeps
/// the engine's outcome and nothing is written. Before, the look was handed 2, the prompts alone, and said yes: the user's
/// stop, with `session/cancel` written once.
#[tokio::test(start_paused = true)]
async fn i1035_after_a_round_of_the_engines_own_before_the_change_the_open_first_run_of_a_kept_session_is_no_round()
 {
    let rounds = RoundsAtTheChange::new(
        Some(&[START_1, END_1_FAILED, START_2, END_2]),
        &[START_1, END_1_FAILED, START_2, END_2, START_3],
    );
    let run = a_cancel_at_the_first_stop_of_a_kept_session(&rounds).await;
    assert_eq!(
        rounds.counts(),
        [3],
        "the count did not start from the highest run at the change of the session"
    );
    the_engines_outcome_and_nothing_written(&run, &run.first);
    read_once_at_the_change(&rounds);
}

/// Issue 1035: the same history, and a round of the engine's own is open after the session's first run (its run 4): the look
/// is handed 3 and says yes, the user's stop, and the engine is told once.
#[tokio::test(start_paused = true)]
async fn i1035_a_round_open_after_the_first_run_of_a_kept_session_is_the_users_stop() {
    let rounds = RoundsAtTheChange::new(
        Some(&[START_1, END_1_FAILED, START_2, END_2]),
        &[
            START_1,
            END_1_FAILED,
            START_2,
            END_2,
            START_3,
            END_3,
            START_4,
        ],
    );
    let run = a_cancel_at_the_first_stop_of_a_kept_session(&rounds).await;
    assert_eq!(rounds.counts(), [3]);
    the_users_stop_and_one_cancel(&run, &run.first);
    read_once_at_the_change(&rounds);
}

/// Issue 1035: with no round of the engine's own before the change the highest run is the refused prompt's, 1, and the count
/// is 2, as it was: the session's own open run 2 is no round.
#[tokio::test(start_paused = true)]
async fn i1035_with_no_round_of_the_engines_own_before_the_change_the_count_is_as_before() {
    let rounds = RoundsAtTheChange::new(
        Some(&[START_1, END_1_FAILED]),
        &[START_1, END_1_FAILED, START_2],
    );
    let run = a_cancel_at_the_first_stop_of_a_kept_session(&rounds).await;
    assert_eq!(rounds.counts(), [2]);
    the_engines_outcome_and_nothing_written(&run, &run.first);
    read_once_at_the_change(&rounds);
}

/// Issue 1035: a log that says no number at the change (here no file) leaves the count of the prompts alone, 2, and the limit
/// with it: the open run 3 after a round of the engine's own is read as a round, the user's stop.
#[tokio::test(start_paused = true)]
async fn i1035_a_log_with_no_number_at_the_change_leaves_the_count_of_the_prompts() {
    let rounds = RoundsAtTheChange::new(None, &[START_1, END_1_FAILED, START_2, END_2, START_3]);
    let run = a_cancel_at_the_first_stop_of_a_kept_session(&rounds).await;
    assert_eq!(rounds.counts(), [2]);
    the_users_stop_and_one_cancel(&run, &run.first);
    read_once_at_the_change(&rounds);
}

/// Issue 1035: the highest run is never taken below the prompts begun in the process. A forged or lagging log whose highest
/// number at the change is below them (here a log of the refused prompt's start alone, numbered 1, after a line of the
/// engine's own was cut) changes nothing: the count is 2, as it was.
#[tokio::test(start_paused = true)]
async fn i1035_a_highest_run_below_the_prompts_begun_leaves_the_count_of_the_prompts() {
    let rounds = RoundsAtTheChange::new(Some(&[START_1]), &[START_1, END_1_FAILED, START_2]);
    let run = a_cancel_at_the_first_stop_of_a_kept_session(&rounds).await;
    assert_eq!(rounds.counts(), [2]);
    the_engines_outcome_and_nothing_written(&run, &run.first);
    read_once_at_the_change(&rounds);
}

/// Issue 1035: a fresh session that starts the engine process anew reads no highest run: the new process numbers its runs
/// from 1, and the count is the one prompt begun in it, as issue 1029 has it.
#[tokio::test(start_paused = true)]
async fn i1035_a_fresh_session_that_starts_the_engine_anew_reads_no_highest_run() {
    let rounds = RoundsAtTheChange::new(
        Some(&[START_1, END_1, START_2, END_2, START_3]),
        &log_over_a_restart(true, true),
    );
    let (controls, _) = TurnControls::new();
    let at = CancelAtTheAnswer::new(&controls, 2);
    let run = drive_sessions(
        dies_at_work(),
        vec![vec![vec![chunk("second"), Step::Finish]]],
        plan(10_000, 900, Some(controls.subscribe())),
        vec![at.clone(), Arc::new(ArmedAgain::default()), rounds.clone()],
        controls,
    )
    .await;
    assert!(
        run.end.fresh_sessions[0].restarted_process,
        "the engine process was not started again: the test proves nothing"
    );
    assert!(at.done.load(Ordering::SeqCst));
    assert_eq!(rounds.reads.load(Ordering::SeqCst), 0);
    assert_eq!(rounds.counts(), [1]);
    let second = run.second();
    the_users_stop_and_one_cancel(&run, &second);
}

/// A module that answers the read of the highest run with a fixed number, or panics in it.
struct HighestRunIs(Option<u64>, bool);

impl DirectHook for HighestRunIs {
    fn name(&self) -> &'static str {
        "highest-run-is"
    }

    fn highest_run(&self) -> Option<u64> {
        if self.1 {
            panic!("the read of the highest run panicked");
        }
        self.0
    }
}

/// Issue 1035: the modules' answers to the read of the highest run. The largest answer counts, whatever the order of the
/// modules; a module with none adds nothing; a module that panics in the read is switched off, counts as none, and the
/// modules after it are still read. An empty set reads none.
#[test]
fn i1035_the_largest_answer_of_the_modules_counts_and_a_panic_counts_as_none() {
    let set = |m: Vec<HighestRunIs>| {
        Hooks::new(
            m.into_iter()
                .map(|h| Arc::new(h) as Arc<dyn DirectHook>)
                .collect(),
        )
    };
    assert_eq!(Hooks::none().highest_run(), None);
    assert_eq!(set(vec![HighestRunIs(None, false)]).highest_run(), None);
    assert_eq!(
        set(vec![
            HighestRunIs(Some(2), false),
            HighestRunIs(Some(5), false)
        ])
        .highest_run(),
        Some(5)
    );
    assert_eq!(
        set(vec![
            HighestRunIs(Some(5), false),
            HighestRunIs(Some(2), false)
        ])
        .highest_run(),
        Some(5)
    );
    assert_eq!(
        set(vec![
            HighestRunIs(None, false),
            HighestRunIs(Some(4), false)
        ])
        .highest_run(),
        Some(4)
    );
    let panics = set(vec![
        HighestRunIs(Some(9), true),
        HighestRunIs(Some(3), false),
    ]);
    assert_eq!(panics.highest_run(), Some(3));
    assert_eq!(
        panics.highest_run(),
        Some(3),
        "the module that panicked is off from then on"
    );
}

/// Issue 1035, the sources, beside `b1011_one_place_of_the_worker_starts_an_engine_process_again`: where `fresh::start` starts
/// the engine process again it sets the runs that no prompt counts back to 0 behind the count of the new process, because the
/// observer of a new process numbers its runs from 1, and only where it keeps the process does it read the highest run. A
/// restart that kept the number of the process before would hand the new engine's question a count too high by it. No driver
/// test holds that history: a kept session followed by a restart needs two automatic sessions.
#[test]
fn i1035_a_restart_sets_the_runs_that_no_prompt_counts_back_and_only_a_kept_process_is_read() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut all = Vec::new();
    code_of_the_worker(&root, &root, &mut all);
    let one_place = [("direct/fresh.rs".to_string(), 1)];
    assert_eq!(places(&all, "runs_not_prompted = 0"), one_place);
    // The driver's own unit test calls it too; the worker's one caller is fresh::start.
    assert!(
        calls(&all, "session_kept_process").contains(&("direct/fresh.rs".to_string(), 1)),
        "fresh::start does not count the runs of a kept process"
    );
    let fresh = &all
        .iter()
        .find(|(name, _)| name == "direct/fresh.rs")
        .unwrap()
        .1;
    let at = |text: &str| fresh.find(text).unwrap();
    assert!(
        at("process_began_at = ") < at("runs_not_prompted = 0")
            && at("runs_not_prompted = 0") < at("} else {")
            && at("} else {") < at(".highest_run()")
            && at(".highest_run()") < at("session_kept_process("),
        "fresh::start does not set the runs back on a restart and read the highest run only where it keeps the process"
    );
}
