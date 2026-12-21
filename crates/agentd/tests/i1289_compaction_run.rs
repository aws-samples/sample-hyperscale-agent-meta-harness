//! Issue 1289: the run says each compaction the engine reports in the answer of a `session/prompt`.
//!
//! The engine's patch 0010 returns, with every answered prompt, `_meta.harness`: `compaction` (the settings the turn ran with) and
//! `compactions` (what the turn did). Before this change agentd read `_meta.usage` of the answer and nothing else of `_meta`, so the
//! run's events never said whether the conversation was compacted. These tests run the real driver over in-memory streams with a
//! scripted engine and a paused clock, and read the events as the service gets them: from the batches a flusher handed to a sink.
//! The data are the four compactions of the long test run of issue 23 (prompt 3 held the first three, prompt 4 the last).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::BoxFuture;
use agentd::acp::{AcpClient, Activity};
use agentd::direct::classify::classify;
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::{DriverEnd, NoProbe, Nudge, PromptPlan, run_direct_prompt};
use agentd::direct::retry::RetryPolicy;
use agentd::events::EventRecorder;
use agentd::logging::MemoryLog;
use harness_protocol::direct::DirectOutcome;
use harness_protocol::envelope::{Envelope, Payload};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};

const MODEL: &str = "us.anthropic.claude-opus-5-5";
const TOP: &str = "/mnt/workspace/run1/direct/repo";
const PROMPT: &str = "Add percent_change\nwith tests\n";

/// The worker's sentences for the four compactions of a run of Cline; the first of each answer says the trigger once.
pub const S1: &str = "Cline compacted the conversation at its trigger in the last prompt: an estimated 83,795 to 40,236 tokens, 89 to 34 messages; trigger 0.1 of 920,000 tokens.";
pub const S2: &str = "Cline compacted the conversation at its trigger in the last prompt: an estimated 86,331 to 42,115 tokens, 113 to 45 messages.";
pub const S3: &str = "Cline compacted the conversation at its trigger in the last prompt: an estimated 82,997 to 39,941 tokens, 104 to 27 messages.";
pub const S4: &str = "Cline compacted the conversation at its trigger in the last prompt: an estimated 80,746 to 42,887 tokens, 81 to 24 messages; trigger 0.1 of 920,000 tokens.";

pub fn e1() -> Value {
    json!({"mode": "auto", "tokensBefore": 83_795, "tokensAfter": 40_236, "messagesBefore": 89, "messagesAfter": 34})
}
pub fn e2() -> Value {
    json!({"mode": "auto", "tokensBefore": 86_331, "tokensAfter": 42_115, "messagesBefore": 113, "messagesAfter": 45})
}
pub fn e3() -> Value {
    json!({"mode": "auto", "tokensBefore": 82_997, "tokensAfter": 39_941, "messagesBefore": 104, "messagesAfter": 27})
}
pub fn e4() -> Value {
    json!({"mode": "auto", "tokensBefore": 80_746, "tokensAfter": 42_887, "messagesBefore": 81, "messagesAfter": 24})
}

/// The settings of the test run of issue 23, as its two answers carried them.
pub fn settings() -> Value {
    json!({"enabled": true, "strategy": "agentic", "thresholdRatio": 0.1, "windowTokens": 920_000})
}

/// The answer of a prompt that ended its turn and reported `compactions` (any JSON value) with the run's settings.
pub fn answer_with(compactions: Value) -> Value {
    json!({
        "stopReason": "end_turn",
        "usage": {"inputTokens": 1200, "outputTokens": 300},
        "_meta": {"harness": {"compactions": compactions, "compaction": settings()}}
    })
}

fn plain_answer() -> Value {
    json!({"stopReason": "end_turn", "usage": {"inputTokens": 1200, "outputTokens": 300}})
}

// ---- the scripted engine -----------------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum Step {
    Update(Value),
    /// The prompt's response: this whole `result`.
    Answer(Value),
}

fn chunk(text: &str) -> Step {
    Step::Update(
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
    )
}

/// A prompt whose answer is the engine's words and then `result`.
pub fn prompt(result: Value) -> Vec<Step> {
    vec![chunk("i1289 the engine's words"), Step::Answer(result)]
}

fn frame(v: Value) -> String {
    format!("{v}\n")
}

type Received = Arc<Mutex<Vec<Value>>>;

/// One engine process; `prompts` holds the steps of each `session/prompt` of its one session, in order.
fn spawn_engine(
    prompts: Vec<Vec<Step>>,
) -> (tokio::io::DuplexStream, tokio::io::DuplexStream, Received) {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let received: Received = Arc::default();
    let seen = received.clone();
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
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
                    .write_all(frame(reply(json!({"protocolVersion": 1}))).as_bytes())
                    .await
                    .unwrap(),
                "session/new" => {
                    let options = json!([{"id": "model", "currentValue": MODEL, "options": []}]);
                    out.write_all(
                        frame(reply(json!({"sessionId": "s-1", "configOptions": options})))
                            .as_bytes(),
                    )
                    .await
                    .unwrap();
                }
                "session/prompt" => {
                    let steps = prompts.get(prompt_no).cloned().unwrap_or_default();
                    prompt_no += 1;
                    for step in steps {
                        let line = match step {
                            Step::Update(u) => frame(
                                json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s-1", "update": u}}),
                            ),
                            Step::Answer(result) => frame(reply(result)),
                        };
                        out.write_all(line.as_bytes()).await.unwrap();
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

/// What a flusher posted, batch by batch.
#[derive(Default)]
struct Posted {
    batches: Mutex<Vec<harness_protocol::api::internal::EventsBatchRequest>>,
}

impl agentd::events::EventSink for Posted {
    fn post_events<'a>(
        &'a self,
        batch: harness_protocol::api::internal::EventsBatchRequest,
    ) -> BoxFuture<'a, Result<harness_protocol::api::internal::EventsBatchResponse, String>> {
        let n = batch.events.len() as u32;
        self.batches.lock().unwrap().push(batch);
        Box::pin(async move {
            Ok(harness_protocol::api::internal::EventsBatchResponse {
                accepted: n,
                pending: vec![],
                reminted: Default::default(),
            })
        })
    }

    fn heartbeat<'a>(
        &'a self,
        _req: harness_protocol::api::internal::HeartbeatRequest,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

fn kind_of(e: &Envelope) -> Option<(String, Value)> {
    let Payload::Inline { value } = &e.payload else {
        return None;
    };
    value
        .get("kind")
        .and_then(Value::as_str)
        .map(|k| (k.to_string(), value.clone()))
}

pub struct Run {
    pub end: DriverEnd,
    posted: Vec<Envelope>,
    received: Received,
}

impl Run {
    /// The posted `notify` events in order: reason and detail.
    pub fn notify(&self) -> Vec<(String, String)> {
        self.posted
            .iter()
            .filter_map(kind_of)
            .filter(|(k, _)| k == "notify")
            .map(|(_, v)| {
                (
                    v["reason"].as_str().unwrap_or_default().to_string(),
                    v["detail"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect()
    }

    /// The details of the posted `notify` events with the reason `compaction`, in order.
    pub fn compactions(&self) -> Vec<String> {
        self.notify()
            .into_iter()
            .filter(|(r, _)| r == "compaction")
            .map(|(_, d)| d)
            .collect()
    }

    /// The posted events with every `notify` of the reason `compaction` left out: type and kind, in order.
    fn rest(&self) -> Vec<String> {
        self.posted
            .iter()
            .filter(|e| {
                !kind_of(e).is_some_and(|(k, v)| k == "notify" && v["reason"] == "compaction")
            })
            .map(|e| {
                format!(
                    "{:?}/{}",
                    e.event_type,
                    kind_of(e).map(|(k, _)| k).unwrap_or_default()
                )
            })
            .collect()
    }

    pub fn prompts(&self) -> usize {
        self.received
            .lock()
            .unwrap()
            .iter()
            .filter(|m| m["method"] == "session/prompt")
            .count()
    }
}

/// One session of the worker: the real driver of a run of Cline, the scripted engine, and a flusher that posts to a sink. More than
/// one prompt is sent only through the nudge (`nudges` of them at most). `collector` is the run's collector before the driver starts.
pub async fn run_with(
    prompts: Vec<Vec<Step>>,
    nudges: u32,
    collector: impl FnOnce(DirectCollector) -> DirectCollector,
) -> Run {
    let (r, w, received) = spawn_engine(prompts);
    let rec = EventRecorder::new("run1", "direct");
    let activity = Activity::new();
    let mut client = AcpClient::new(r, w).with_activity(activity.clone());
    let plan = PromptPlan {
        cwd: TOP.into(),
        engine: "cline".into(),
        model: MODEL.into(),
        prompt: PROMPT.into(),
        nudge: (nudges > 0).then(|| Nudge {
            text: "Go on.".into(),
            max: nudges,
        }),
        cancel: None,
        timeout: Duration::from_secs(30_000),
        silence: Duration::from_secs(900),
        retry: RetryPolicy::new(3, Duration::from_secs(1)).with_log(MemoryLog::new()),
        failover: None,
        engine_stop_resumes: 0,
    };
    let sink = Arc::new(Posted::default());
    let (cancel, _cancelled) = watch::channel(false);
    let flusher = agentd::events::spawn_flusher(
        rec.clone(),
        sink.clone(),
        Duration::from_millis(50),
        Duration::from_secs(60),
        1,
        MemoryLog::new(),
        cancel,
    );
    let mut collector = collector(DirectCollector::new(rec.clone()).with_engine("cline"));
    let end = run_direct_prompt(&mut client, &mut collector, &activity, &plan, &NoProbe).await;
    flusher.stop().await;
    let posted = sink
        .batches
        .lock()
        .unwrap()
        .iter()
        .flat_map(|b| b.events.iter().cloned())
        .collect();
    Run {
        end,
        posted,
        received,
    }
}

async fn run(prompts: Vec<Vec<Step>>, nudges: u32) -> Run {
    run_with(prompts, nudges, |c| c).await
}

pub fn outcome(end: &DriverEnd) -> DirectOutcome {
    classify(&end.raw).outcome
}

// ---- (1) the compactions of an answer, in order ----------------------------------------------------------------------------

/// Two compactions in one answer post two `notify` events with the reason `compaction`, in the engine's order, each with both token
/// counts and both message counts; the trigger and the window are said once, in the first. Neither stops or prolongs the run.
#[tokio::test(start_paused = true)]
async fn i1289_two_compactions_in_one_answer_post_two_notices_in_order() {
    let run = run(vec![prompt(answer_with(json!([e1(), e2()])))], 0).await;
    assert_eq!(run.prompts(), 1);
    assert_eq!(
        run.compactions(),
        vec![S1.to_string(), S2.to_string()],
        "the notify events: {:?}",
        run.notify()
    );
    for (said, counts) in run.compactions().iter().zip([
        ["83,795", "40,236", "89", "34"],
        ["86,331", "42,115", "113", "45"],
    ]) {
        for c in counts {
            assert!(said.contains(c), "{said} lacks {c}");
        }
    }
    let joined = run.compactions().join(" ");
    assert_eq!(
        joined.matches("0.1 of 920,000 tokens").count(),
        1,
        "{joined}"
    );
    assert_eq!(outcome(&run.end), DirectOutcome::ReportedDone);
}

/// Two answered prompts (the user's prompt and a nudge) each say their own compactions, and each says the trigger once: the answers
/// of the test run of issue 23, three compactions and then one.
#[tokio::test(start_paused = true)]
async fn i1289_each_answered_prompt_says_its_own_compactions_and_the_trigger_once() {
    let run = run(
        vec![
            prompt(answer_with(json!([e1(), e2(), e3()]))),
            prompt(answer_with(json!([e4()]))),
        ],
        1,
    )
    .await;
    assert_eq!(run.prompts(), 2);
    assert_eq!(
        run.compactions(),
        vec![
            S1.to_string(),
            S2.to_string(),
            S3.to_string(),
            S4.to_string()
        ]
    );
    assert_eq!(outcome(&run.end), DirectOutcome::ReportedDone);
}

// ---- (2) nothing to say, and what cannot be read ---------------------------------------------------------------------------

/// An empty list, an answer without `_meta`, a `compactions` or `harness` that is not what the engine writes: no event with the
/// reason `compaction` for that answer, and the run goes on. The nudge after it answers with one compaction, and only that one is
/// said; apart from it the run posts the same events, in the same order, as a run whose two answers carried nothing.
#[tokio::test(start_paused = true)]
async fn i1289_an_empty_list_or_no_meta_posts_nothing_and_the_run_goes_on() {
    let control = run(vec![prompt(plain_answer()), prompt(plain_answer())], 1).await;
    assert!(control.compactions().is_empty());
    assert_eq!(control.prompts(), 2);
    for result in [
        answer_with(json!([])),
        plain_answer(),
        answer_with(json!({"mode": "auto"})),
        answer_with(Value::Null),
        json!({"stopReason": "end_turn", "_meta": {"harness": "compacted"}}),
        json!({"stopReason": "end_turn", "_meta": {"harness": {"compaction": settings()}}}),
    ] {
        let r = run(
            vec![prompt(result.clone()), prompt(answer_with(json!([e4()])))],
            1,
        )
        .await;
        assert_eq!(r.compactions(), vec![S4.to_string()], "{result}");
        assert_eq!(outcome(&r.end), DirectOutcome::ReportedDone, "{result}");
        assert_eq!(r.prompts(), 2, "{result}");
        assert_eq!(r.rest(), control.rest(), "{result}");
    }
}

/// Entries that are not what the engine writes (a string, a number, no mode, an unknown mode, a negative, a text or a fractional
/// count) beside a good one: only the good one is said, and the run ends as it would have.
#[tokio::test(start_paused = true)]
async fn i1289_a_malformed_entry_is_skipped_beside_a_good_one() {
    let list = json!([
        "compacted",
        {"tokensBefore": 83_795, "tokensAfter": 40_236},
        {"mode": "sideways", "tokensBefore": 83_795, "tokensAfter": 40_236},
        {"mode": "auto", "tokensBefore": -5, "tokensAfter": 40_236},
        {"mode": "auto", "tokensBefore": "83795", "tokensAfter": 40_236},
        {"mode": "auto", "tokensBefore": 83_795.5, "tokensAfter": 40_236},
        e1(),
        7
    ]);
    let control = run(vec![prompt(plain_answer())], 0).await;
    let run = run(vec![prompt(answer_with(list))], 0).await;
    assert_eq!(run.compactions(), vec![S1.to_string()]);
    assert_eq!(outcome(&run.end), DirectOutcome::ReportedDone);
    assert_eq!(run.prompts(), 1);
    assert_eq!(run.rest(), control.rest());
}

// ---- (3) the cap -----------------------------------------------------------------------------------------------------------

/// Eleven compactions in one answer: the first eight are said one by one and one more line names the three left out.
#[tokio::test(start_paused = true)]
async fn i1289_past_the_cap_one_line_names_how_many_were_left_out() {
    let list: Vec<Value> = (0..11)
        .map(|i| match i % 4 {
            0 => e1(),
            1 => e2(),
            2 => e3(),
            _ => e4(),
        })
        .collect();
    let run = run(vec![prompt(answer_with(Value::Array(list)))], 0).await;
    let said = run.compactions();
    assert_eq!(said.len(), 9, "{said:?}");
    assert_eq!(said[0], S1);
    assert_eq!(said[1], S2);
    assert_eq!(said[2], S3);
    assert_eq!(
        said[8],
        "Cline compacted the conversation 3 more times in the last prompt; the run names the first 8."
    );
    assert_eq!(outcome(&run.end), DirectOutcome::ReportedDone);
}

// ---- the log -------------------------------------------------------------------------------------------------------------------

/// Each sentence has its log line (`direct turn compaction: ...`) in the run's log, in the same order; an answer without compactions
/// writes none.
#[tokio::test(start_paused = true)]
async fn i1289_each_notice_has_its_log_line() {
    let log = MemoryLog::new();
    let sink = log.clone();
    let run = run_with(
        vec![
            prompt(answer_with(json!([e1(), e2()]))),
            prompt(plain_answer()),
        ],
        1,
        move |c| c.with_log(sink),
    )
    .await;
    assert_eq!(run.prompts(), 2);
    let lines: Vec<String> = log
        .lines()
        .into_iter()
        .filter(|l| l.starts_with("direct turn compaction"))
        .collect();
    assert_eq!(
        lines,
        vec![
            format!("direct turn compaction: {S1}"),
            format!("direct turn compaction: {S2}"),
        ]
    );
}
