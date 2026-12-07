//! The worker writes one log line for the user's cancel it read. The cancel reaches the worker in the answer to its own
//! events call (`TurnControls::deliver`, called by the flusher). The line names what the driver held the run for at that read
//! in one of three fixed words (nothing, the engine at work, the claim wait) and gives the worker's clock at the read in
//! milliseconds since the epoch: `direct turn cancel read: the run was held for <word>, at <ms> ms`.
//!
//! The service tells the cancel again on every later answer while it is recorded. Only the first read, the one that
//! raised the cancel signal, is noted: a run that hears the cancel many times logs what a run that hears it once logs. A read
//! can come at any moment of a run, so the line is written at a fixed place of the log, right before the line of the turn's
//! end. The line is a note: no outcome, no event and no decision follows from it, and the tests of the driver's states below
//! also hold what the run did before.
//!
//! The driver's states are made over in-memory streams with a scripted engine and a paused clock; the line's own time is the
//! real clock's and only its form is held.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::acp::{AcpClient, Activity, HeldFor};
use agentd::direct::Deps;
use agentd::direct::classify::classify;
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::{NoProbe, PromptPlan, run_direct_prompt};
use agentd::direct::hooks::{DirectHook, Event, Hooks, StartupCtx, TurnEnd, TurnVote};
use agentd::direct::retry::RetryPolicy;
use agentd::events::{CancelRead, EventRecorder, TurnControls};
use direct_support::{Direct, Opts};
use harness_protocol::api::internal::PendingControl;
use harness_protocol::direct::{DirectOutcome, InstructAction, InstructOrigin};
use harness_protocol::envelope::EventType;
use harness_protocol::runtime::TurnOutcome;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const MODEL: &str = "us.anthropic.claude-opus-5-5";
const TOP: &str = "/mnt/workspace/run1/direct/repo";
const PROMPT: &str = "Add percent_change with tests";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

// ---- the line itself ---------------------------------------------------------------------------------------------------------------

/// The word and the time of a line of a read cancel; `None` for any other line. The time is 13 digits: milliseconds since
/// the epoch.
fn parse_read(line: &str) -> Option<(String, u64)> {
    let rest = line.strip_prefix("direct turn cancel read: the run was held for ")?;
    let (word, rest) = rest.split_once(", at ")?;
    let ms = rest.strip_suffix(" ms")?;
    if ms.len() != 13 || !ms.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((word.to_string(), ms.parse().ok()?))
}

#[test]
fn b1015_the_line_holds_one_of_three_fixed_words_and_the_time_and_nothing_else() {
    for (held, word) in [
        (HeldFor::Nothing, "nothing"),
        (HeldFor::Engine, "the engine at work"),
        (HeldFor::ClaimWait, "the claim wait"),
    ] {
        let read = CancelRead {
            held,
            at_ms: 1_764_512_345_678,
        };
        assert_eq!(
            read.line(),
            format!("direct turn cancel read: the run was held for {word}, at 1764512345678 ms")
        );
        assert_eq!(
            parse_read(&read.line()),
            Some((word.to_string(), 1_764_512_345_678))
        );
    }
    // what a hold is for follows the vote that asked for it, and a run starts held for nothing
    assert_eq!(HeldFor::of_hold(true), HeldFor::Engine);
    assert_eq!(HeldFor::of_hold(false), HeldFor::ClaimWait);
    assert_eq!(HeldFor::default(), HeldFor::Nothing);
    assert_eq!(
        Activity::new().held_for_while(|| {}),
        HeldFor::Nothing,
        "a run starts held for nothing"
    );
}

#[test]
fn b1015_a_batch_without_a_cancel_is_no_read_and_raises_nothing() {
    let (controls, cancel) = TurnControls::new();
    let _rx = controls.take_instructions().unwrap();
    controls.deliver(&[]);
    assert_eq!(controls.cancel_read(), None);
    let report = controls.deliver(&[PendingControl::Instruct {
        request_id: "01M5A2R7K3C9XJ4D8E6FQ0WT1N".to_string(),
        action: InstructAction::Finish,
        text: None,
        model: None,
        origin: InstructOrigin::User,
    }]);
    assert!(!report.cancel);
    assert_eq!(controls.cancel_read(), None);
    assert!(!*cancel.borrow());
    // the first cancel after them is the read, with the worker's clock
    let before = now_ms();
    assert!(controls.deliver(&[PendingControl::Cancel]).cancel);
    let after = now_ms();
    let read = controls
        .cancel_read()
        .expect("a batch with a Cancel is a read");
    assert_eq!(read.held, HeldFor::Nothing);
    assert!(before <= read.at_ms && read.at_ms <= after, "{read:?}");
    assert_eq!(
        parse_read(&read.line()),
        Some(("nothing".to_string(), read.at_ms)),
        "the line's time is 13 digits: {}",
        read.line()
    );
    assert!(*cancel.borrow());
}

#[test]
fn b1015_the_word_is_read_while_the_signal_is_raised_and_a_cancel_read_twice_keeps_its_first_read()
{
    let activity = Activity::new();
    let (controls, cancel) = TurnControls::new();
    controls.install_activity(&activity);
    let holding = activity.holding(HeldFor::ClaimWait);
    // While the signal is raised no change of the word goes through: a driver that begins a stage in that moment waits for
    // the read, so the word that is noted is the state in which the signal went up.
    let (changed, waited) = std::sync::mpsc::channel();
    let driver = activity.clone();
    let seen = activity.held_for_while(|| {
        std::thread::spawn(move || {
            let stage = driver.holding(HeldFor::Engine);
            drop(stage);
            let _ = changed.send(());
        });
        assert!(
            waited.recv_timeout(Duration::from_millis(300)).is_err(),
            "the word was changed while the signal was raised"
        );
    });
    assert_eq!(seen, HeldFor::ClaimWait);
    waited
        .recv_timeout(Duration::from_secs(30))
        .expect("the change goes through when the read has ended");
    // that stage has ended: the run is held for nothing, and the claim wait of this test is set again
    assert_eq!(activity.held_for_while(|| {}), HeldFor::Nothing);
    drop(holding);
    let holding = activity.holding(HeldFor::ClaimWait);
    // the first read: inside the claim wait
    controls.deliver(&[PendingControl::Cancel]);
    let first = controls.cancel_read().unwrap();
    assert_eq!(first.held, HeldFor::ClaimWait);
    assert!(*cancel.borrow());
    // The service tells the cancel again on every later answer. The hold has ended by then and the run is held for nothing:
    // the read that is noted stays the first, word and time.
    drop(holding);
    assert_eq!(activity.held_for_while(|| {}), HeldFor::Nothing);
    std::thread::sleep(Duration::from_millis(5));
    for _ in 0..3 {
        assert!(controls.deliver(&[PendingControl::Cancel]).cancel);
        assert_eq!(controls.cancel_read(), Some(first));
    }
    assert!(*cancel.borrow());
    // a second Activity is not taken: the controls keep the run's first
    let (controls, _cancel) = TurnControls::new();
    controls.install_activity(&activity);
    let other = Activity::new();
    let _work = other.holding(HeldFor::Engine);
    controls.install_activity(&other);
    controls.deliver(&[PendingControl::Cancel]);
    assert_eq!(controls.cancel_read().unwrap().held, HeldFor::Nothing);
}

// ---- the driver's states ---------------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Step {
    Update(Value),
    Finish,
    /// The engine waits for `session/cancel` and then answers the prompt with this stop reason.
    AtCancel(&'static str),
    /// Nothing more, ever.
    Silent,
}

fn chunk(text: &str) -> Step {
    Step::Update(
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
    )
}

fn frame(v: Value) -> String {
    format!("{v}\n")
}

type Received = Arc<Mutex<Vec<Value>>>;

/// An in-process engine as the client's two ends of its pipes; `prompts` holds the steps after each `session/prompt`, in order.
/// The steps after `Finish` run with no request open: the engine going on by itself.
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
                            Step::Finish => out
                                .write_all(frame(reply(json!({"stopReason": "end_turn"}))).as_bytes())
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

fn plan(cancel: tokio::sync::watch::Receiver<bool>) -> PromptPlan {
    PromptPlan {
        cwd: TOP.into(),
        engine: "cline".into(),
        model: MODEL.into(),
        prompt: PROMPT.into(),
        nudge: None,
        cancel: Some(cancel),
        timeout: Duration::from_secs(10_000),
        silence: Duration::from_secs(900),
        retry: RetryPolicy::off(),
        failover: None,
        engine_stop_resumes: 0,
    }
}

/// A module that answers each question at a turn end with the next of its votes, and with its last vote from then on. An
/// answer takes `think`.
struct Voter {
    votes: Mutex<VecDeque<TurnVote>>,
    think: Duration,
    asks: AtomicU32,
}

impl Voter {
    fn new(votes: Vec<TurnVote>, think: Duration) -> Arc<Self> {
        Arc::new(Self {
            votes: Mutex::new(votes.into()),
            think,
            asks: AtomicU32::new(0),
        })
    }
}

impl DirectHook for Voter {
    fn name(&self) -> &'static str {
        "voter"
    }

    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            self.asks.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.think).await;
            let mut votes = self.votes.lock().unwrap();
            if votes.len() > 1 {
                votes.pop_front().unwrap()
            } else {
                votes.front().cloned().unwrap_or(TurnVote::Done)
            }
        })
    }
}

struct Run {
    end: agentd::direct::driver::DriverEnd,
    received: Received,
}

/// The driver over the scripted engine. The controls are given the run's `Activity` where the product gives it to them: when
/// the `Activity` is made, before the engine's first line.
async fn drive(
    prompts: Vec<Vec<Step>>,
    modules: Vec<Arc<dyn DirectHook>>,
    controls: &Arc<TurnControls>,
) -> Run {
    let (r, w, received) = pipes(prompts);
    let activity = Activity::new();
    controls.install_activity(&activity);
    let hooks = Hooks::new(modules);
    let mut client = AcpClient::new(r, w)
        .with_activity(activity.clone())
        .with_cancel(controls.subscribe(), Duration::from_secs(10));
    if let Some(tap) = hooks.tap() {
        client = client.with_tap(tap);
    }
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec).with_hooks(hooks);
    let end = run_direct_prompt(
        &mut client,
        &mut collector,
        &activity,
        &plan(controls.subscribe()),
        &NoProbe,
    )
    .await;
    // the engine's reader task records what was written; let it catch up before a test counts
    tokio::time::sleep(Duration::from_millis(50)).await;
    Run { end, received }
}

/// Reads a cancel `after` from now, as the flusher does with an answer that carries one, and hands back what the read found.
fn read_cancel_after(
    controls: &Arc<TurnControls>,
    after: Duration,
) -> tokio::task::JoinHandle<CancelRead> {
    let c = controls.clone();
    tokio::spawn(async move {
        tokio::time::sleep(after).await;
        c.deliver(&[PendingControl::Cancel]);
        c.cancel_read().expect("a batch with a Cancel is a read")
    })
}

fn cancels_written(received: &Received) -> usize {
    received
        .lock()
        .unwrap()
        .iter()
        .filter(|m| m["method"] == "session/cancel")
        .count()
}

#[tokio::test(start_paused = true)]
async fn b1015_a_cancel_read_while_the_first_prompt_is_open_names_the_engine_at_work() {
    let (controls, _) = TurnControls::new();
    let read = read_cancel_after(&controls, Duration::from_secs(5));
    let run = drive(
        vec![vec![chunk("working"), Step::AtCancel("cancelled")]],
        vec![],
        &controls,
    )
    .await;
    let read = read.await.unwrap();
    assert_eq!(read.held, HeldFor::Engine);
    assert_eq!(
        read.line(),
        format!(
            "direct turn cancel read: the run was held for the engine at work, at {} ms",
            read.at_ms
        )
    );
    // the run is what it was: the user's stop, told to the engine once
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::StoppedByUser);
    assert_eq!(cancels_written(&run.received), 1);
}

#[tokio::test(start_paused = true)]
async fn b1015_a_cancel_read_while_a_later_prompt_is_open_names_the_engine_at_work() {
    // The first prompt is answered at once; a module asks for a second prompt, which the engine holds open. A later stage
    // resets what a stage must not hand on, and what the run is held for is not part of that.
    let voter = Voter::new(
        vec![TurnVote::Prompt("go on".into()), TurnVote::Done],
        Duration::ZERO,
    );
    let (controls, _) = TurnControls::new();
    let read = read_cancel_after(&controls, Duration::from_secs(5));
    let run = drive(
        vec![
            vec![chunk("first"), Step::Finish],
            vec![chunk("second"), Step::AtCancel("cancelled")],
        ],
        vec![voter],
        &controls,
    )
    .await;
    let read = read.await.unwrap();
    assert_eq!(read.held, HeldFor::Engine);
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::StoppedByUser);
    assert_eq!(cancels_written(&run.received), 1);
}

#[tokio::test(start_paused = true)]
async fn b1015_a_cancel_read_in_a_hold_for_an_engine_that_works_by_itself_names_the_engine_at_work()
{
    let voter = Voter::new(
        vec![TurnVote::Wait {
            until: Duration::from_secs(1),
        }],
        Duration::ZERO,
    );
    let (controls, _) = TurnControls::new();
    let read = read_cancel_after(&controls, Duration::from_millis(5500));
    let run = drive(
        vec![vec![chunk("first"), Step::Finish, Step::Silent]],
        vec![voter],
        &controls,
    )
    .await;
    let read = read.await.unwrap();
    assert_eq!(read.held, HeldFor::Engine);
    // the run is what it was: the user's stop with one cancel written
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::StoppedByUser);
    assert_eq!(cancels_written(&run.received), 1);
}

#[tokio::test(start_paused = true)]
async fn b1015_a_cancel_read_in_a_hold_for_a_wait_that_is_not_work_names_the_claim_wait() {
    let voter = Voter::new(
        vec![TurnVote::WaitIdle {
            until: Duration::from_secs(1),
        }],
        Duration::ZERO,
    );
    let (controls, _) = TurnControls::new();
    let read = read_cancel_after(&controls, Duration::from_millis(5500));
    let run = drive(
        vec![vec![chunk("first"), Step::Finish, Step::Silent]],
        vec![voter.clone()],
        &controls,
    )
    .await;
    let read = read.await.unwrap();
    assert_eq!(read.held, HeldFor::ClaimWait);
    assert_eq!(
        read.line(),
        format!(
            "direct turn cancel read: the run was held for the claim wait, at {} ms",
            read.at_ms
        )
    );
    assert!(
        voter.asks.load(Ordering::SeqCst) >= 5,
        "the run was not held from wait to wait: the test proves nothing"
    );
    // the run is what it was: nothing is written to an engine that ended its turn, and its answer stands
    assert_eq!(cancels_written(&run.received), 0);
    assert!(!run.end.raw.cancel_sent);
    assert_eq!(run.end.raw.message, "first");
}

#[tokio::test(start_paused = true)]
async fn b1015_a_cancel_read_while_the_modules_are_asked_names_nothing() {
    // The prompt is answered at once and the module takes ten seconds to vote: no stage is open and the run is held for no
    // module when the cancel is read.
    let voter = Voter::new(vec![TurnVote::Done], Duration::from_secs(10));
    let (controls, _) = TurnControls::new();
    let read = read_cancel_after(&controls, Duration::from_secs(5));
    let run = drive(
        vec![vec![chunk("first"), Step::Finish]],
        vec![voter.clone()],
        &controls,
    )
    .await;
    let read = read.await.unwrap();
    assert_eq!(
        voter.asks.load(Ordering::SeqCst),
        1,
        "the module was not asked once: the test proves nothing"
    );
    assert_eq!(read.held, HeldFor::Nothing);
    assert_eq!(
        read.line(),
        format!(
            "direct turn cancel read: the run was held for nothing, at {} ms",
            read.at_ms
        )
    );
    assert_eq!(cancels_written(&run.received), 0);
}

#[test]
fn b1015_a_cancel_read_before_the_engine_starts_names_nothing() {
    let (controls, _) = TurnControls::new();
    // before the engine is started the controls know no Activity
    controls.deliver(&[PendingControl::Cancel]);
    let first = controls.cancel_read().unwrap();
    assert_eq!(first.held, HeldFor::Nothing);
    // The engine then starts and a stage is open. The service tells the cancel again on every answer: the read that is noted
    // stays the first.
    let activity = Activity::new();
    controls.install_activity(&activity);
    let _stage = activity.holding(HeldFor::Engine);
    controls.deliver(&[PendingControl::Cancel]);
    assert_eq!(controls.cancel_read(), Some(first));
}

#[tokio::test(start_paused = true)]
async fn b1015_a_cancel_read_after_the_drivers_last_stop_names_nothing() {
    // The driver runs its stage (the engine at work) and ends with the engine's answer. However the stage ended, the run is
    // held for nothing again.
    let (controls, _) = TurnControls::new();
    let run = drive(vec![vec![chunk("done"), Step::Finish]], vec![], &controls).await;
    assert_eq!(run.end.raw.message, "done");
    assert_eq!(controls.cancel_read(), None);
    controls.deliver(&[PendingControl::Cancel]);
    assert_eq!(controls.cancel_read().unwrap().held, HeldFor::Nothing);
    assert_eq!(cancels_written(&run.received), 0);
}

// ---- whole runs of the worker ----------------------------------------------------------------------------------------------------------

/// The lines of a read cancel in the worker's log, and the line that follows the first of them.
fn cancel_lines(d: &Direct) -> (Vec<String>, Option<String>) {
    let all = d.log.lines();
    let lines: Vec<String> = all
        .iter()
        .filter(|l| l.contains("cancel read"))
        .cloned()
        .collect();
    let next = all
        .iter()
        .position(|l| l.contains("cancel read"))
        .and_then(|i| all.get(i + 1).cloned());
    (lines, next)
}

/// A module of the test that keeps the run's controls and delivers the user's cancel, as an events answer does, the moment
/// the driver begins its first prompt: a stage is open then.
#[derive(Default)]
struct CancelAtTheFirstPrompt {
    controls: Mutex<Option<Arc<TurnControls>>>,
    read: Mutex<Option<CancelRead>>,
}

impl DirectHook for CancelAtTheFirstPrompt {
    fn name(&self) -> &'static str {
        "cancel-at-the-first-prompt"
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            *self.controls.lock().unwrap() = Some(ctx.env.controls.clone());
            Ok(())
        })
    }

    fn on_event(&self, event: &Event<'_>) {
        if let Event::PromptSent(p) = event
            && p.no == 1
        {
            let controls = self.controls.lock().unwrap().clone().unwrap();
            controls.deliver(&[PendingControl::Cancel]);
            *self.read.lock().unwrap() = controls.cancel_read();
        }
    }
}

/// A real run of the worker with the scripted engine process. The cancel is read the moment the driver begins the first
/// prompt, and the engine holds that prompt open until it is told. The run's controls were given the run's `Activity`, so the
/// read names the engine at work, and the worker's log holds its line once, right before the line of the turn's end.
#[tokio::test(flavor = "multi_thread")]
async fn b1015_a_real_run_logs_the_read_of_a_cancel_that_met_an_open_prompt_as_the_engine_at_work()
{
    let d = Direct::start(Opts {
        scenario: "end_turn_done",
        engine_env: vec![("FAKE_ACP_HOLD_PROMPTS", "1".into())],
        timeout_s: 60,
        ..Opts::default()
    })
    .await;
    let module = Arc::new(CancelAtTheFirstPrompt::default());
    let deps = Deps {
        hooks: Some(Hooks::new(vec![module.clone() as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let before = now_ms();
    let resp = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let after = now_ms();
    assert_eq!(resp.outcome, TurnOutcome::Cancelled, "{resp:?}");
    assert_eq!(d.summary().outcome, DirectOutcome::StoppedByUser);
    let read = module
        .read
        .lock()
        .unwrap()
        .expect("the cancel was not delivered at the first prompt: the test proves nothing");
    assert_eq!(read.held, HeldFor::Engine);
    assert!(before <= read.at_ms && read.at_ms <= after, "{read:?}");
    let (lines, next) = cancel_lines(&d);
    assert_eq!(
        lines,
        [format!(
            "direct turn cancel read: the run was held for the engine at work, at {} ms",
            read.at_ms
        )],
        "{:?}",
        d.log.lines()
    );
    assert_eq!(
        parse_read(&lines[0]),
        Some(("the engine at work".to_string(), read.at_ms))
    );
    assert!(
        next.as_deref()
            .is_some_and(|l| l.starts_with("direct turn ended: ")),
        "the line does not stand right before the line of the turn's end: {:?}",
        d.log.lines()
    );
}

/// A real run of the worker in which the service tells the cancel on every answer from the first event on, every
/// 100 ms here, while the engine holds its prompt open. The worker reads the cancel many times and its log holds ONE line, of
/// the first read, right before the line of the turn's end.
#[tokio::test(flavor = "multi_thread")]
async fn b1015_a_real_run_that_hears_the_cancel_on_every_answer_logs_one_line_of_its_first_read() {
    let d = Direct::start(Opts {
        scenario: "end_turn_done",
        engine_env: vec![("FAKE_ACP_HOLD_PROMPTS", "1".into())],
        timeout_s: 60,
        ..Opts::default()
    })
    .await;
    d.aws.cancel_on_every_answer(EventType::TurnStarted);
    let before = now_ms();
    let (_, resp) = d.invoke().await;
    let after = now_ms();
    assert_eq!(resp.outcome, TurnOutcome::Cancelled, "{resp:?}");
    assert!(
        d.aws.cancels_told() > 1,
        "TRIGGER PRESENT: the Cancel was told {} time(s)",
        d.aws.cancels_told()
    );
    let (lines, next) = cancel_lines(&d);
    assert_eq!(lines.len(), 1, "{:?}", d.log.lines());
    let (word, at_ms) =
        parse_read(&lines[0]).unwrap_or_else(|| panic!("not the line's form: {lines:?}"));
    assert!(
        ["nothing", "the engine at work"].contains(&word.as_str()),
        "no module of this run votes a wait that is not work: {lines:?}"
    );
    assert!(before <= at_ms && at_ms <= after, "{lines:?}");
    assert!(
        next.as_deref()
            .is_some_and(|l| l.starts_with("direct turn ended: ")),
        "the line does not stand right before the line of the turn's end: {:?}",
        d.log.lines()
    );
}
