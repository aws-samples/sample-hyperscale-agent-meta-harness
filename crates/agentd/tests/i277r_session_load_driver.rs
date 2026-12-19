//! Issue 277: the load of a saved session after agentd's own restart of a dead engine, at the driver, over in-memory streams with a
//! scripted engine whose processes offer `loadSession` and a paused clock. What the engine replays before its answer to `session/load` is the
//! old conversation: it is no tool call, no message text and no engine-stop count of the next attempt. A model the content filter blocked
//! before the death stays blocked after the load (the loaded history holds the blocked turn), and the resume after a load goes to the
//! model the load answer reports.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::acp::{AcpClient, Activity};
use agentd::direct::collector::DirectCollector;
use agentd::direct::context::ContextDir;
use agentd::direct::driver::{
    DriverEnd, InputWiring, NoProbe, PromptPlan, Respawn, run_direct_stages,
};
use agentd::direct::failover::{FailoverPlan, Route};
use agentd::direct::input::{ChangedFiles, DigestSource, DigestSources, InputPolicy, TreeSource};
use agentd::direct::retry::RetryPolicy;
use agentd::events::{EventRecorder, Instruct};
use harness_protocol::direct::{DirectAttemptKind, DirectOutcome};
use harness_protocol::envelope::{Envelope, EventType, Payload};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::{mpsc, watch};

const OPUS: &str = "us.anthropic.claude-opus-5-5";
const OPUS_G: &str = "global.anthropic.claude-opus-5-5";
const SONNET: &str = "us.anthropic.claude-sonnet-5-5";
const TOP: &str = "/mnt/workspace/run1/direct/repo";
const PROMPT: &str = "Add percent_change\nwith tests\n";
const RESUME: &str = "A previous attempt on this work tree was interrupted. Inspect the work tree and continue the task.";
const FILTER: &str = "Internal error: Model returned no content because the response was blocked by a content filter. Retrying is unlikely to help — try rephrasing the request.";

/// What one prompt of a scripted process does.
#[derive(Clone, Debug)]
enum Step {
    Update(Value),
    EndTurn,
    Filter,
    /// The process dies: its output closes.
    Die,
}

fn chunk(text: &str) -> Step {
    Step::Update(
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
    )
}

fn tool(id: &str, title: &str, status: &str) -> Step {
    Step::Update(
        json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": "execute", "status": status}),
    )
}

/// One engine process: it offers `loadSession` when `offers_load`, answers `session/load` after replaying `history`, and plays one list
/// of steps per prompt, in order. `model` is the model its `session/new` and `session/load` answers report.
#[derive(Clone)]
struct Script {
    model: &'static str,
    offers_load: bool,
    history: Vec<Value>,
    prompts: Vec<Vec<Step>>,
}

type Received = Arc<Mutex<Vec<Value>>>;

fn frame(v: &Value) -> String {
    format!("{v}\n")
}

fn update(sid: &str, u: &Value) -> String {
    frame(
        &json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": u}}),
    )
}

fn spawn_engine(script: Script) -> (DuplexStream, DuplexStream, Received) {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let received: Received = Arc::default();
    let seen = received.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        let mut model = script.model.to_string();
        let mut prompts: VecDeque<Vec<Step>> = script.prompts.clone().into();
        let mut sid = "s-1".to_string();
        while let Ok(Some(raw)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&raw).unwrap();
            seen.lock().unwrap().push(msg.clone());
            let id = msg.get("id").cloned();
            let reply =
                |result: Value| frame(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
            let options = |m: &str| json!([{"id": "model", "currentValue": m, "options": []}]);
            let text = match msg["method"].as_str().unwrap_or_default() {
                "initialize" => reply(
                    json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": script.offers_load}}),
                ),
                "session/new" => reply(json!({"sessionId": sid, "configOptions": options(&model)})),
                "session/load" => {
                    sid = msg["params"]["sessionId"].as_str().unwrap().to_string();
                    let mut s: String = script.history.iter().map(|u| update(&sid, u)).collect();
                    s.push_str(&reply(json!({"configOptions": options(&model)})));
                    s
                }
                "session/set_config_option" => {
                    model = msg["params"]["value"].as_str().unwrap().to_string();
                    reply(json!({"configOptions": options(&model)}))
                }
                "session/prompt" => {
                    let mut s = String::new();
                    for step in prompts.pop_front().unwrap_or_default() {
                        match step {
                            Step::Update(u) => s.push_str(&update(&sid, &u)),
                            Step::EndTurn => s.push_str(&reply(json!({"stopReason": "end_turn"}))),
                            Step::Filter => s.push_str(&frame(
                                &json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": FILTER}}),
                            )),
                            Step::Die => {
                                let _ = out.write_all(s.as_bytes()).await;
                                let _ = out.flush().await;
                                return;
                            }
                        }
                    }
                    s
                }
                _ => String::new(),
            };
            if !text.is_empty() {
                out.write_all(text.as_bytes()).await.unwrap();
                out.flush().await.unwrap();
            }
        }
    });
    (client_r, client_w, received)
}

struct Host {
    next: VecDeque<Script>,
    spawned: Arc<Mutex<Vec<Received>>>,
}

impl Respawn for Host {
    type R = DuplexStream;
    type W = DuplexStream;
    fn respawn(
        &mut self,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<(DuplexStream, DuplexStream), String>>
                + Send
                + '_,
        >,
    > {
        Box::pin(async move {
            let script = self.next.pop_front().ok_or("no engine left to start")?;
            let (r, w, received) = spawn_engine(script);
            self.spawned.lock().unwrap().push(received);
            Ok((r, w))
        })
    }
}

struct Tree;

impl TreeSource for Tree {
    fn changed_files(
        &self,
        _limit: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<ChangedFiles>> + Send + '_>>
    {
        Box::pin(async {
            Some(ChangedFiles {
                paths: vec!["src/calc.py".into()],
                total: 1,
            })
        })
    }
}

struct Source;

impl DigestSource for Source {
    fn gather(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = DigestSources> + Send + '_>> {
        Box::pin(async {
            DigestSources {
                task: PROMPT.to_string(),
                ..DigestSources::default()
            }
        })
    }
}

fn route(id: &str) -> Route {
    Route {
        id: id.into(),
        region: "us-east-1".into(),
        context_tokens: 200_000,
        max_output_tokens: 32_000,
    }
}

fn plan(failover: Option<FailoverPlan>) -> PromptPlan {
    PromptPlan {
        cwd: TOP.into(),
        engine: "cline".into(),
        model: OPUS.into(),
        prompt: PROMPT.into(),
        nudge: None,
        cancel: None,
        timeout: Duration::from_secs(30_000),
        silence: Duration::from_secs(900),
        retry: RetryPolicy::off(),
        failover,
        engine_stop_resumes: 0,
    }
}

/// The run and what it saw: the driver's end, every progress payload, and what each engine process received.
struct Ran {
    end: DriverEnd,
    events: Vec<(EventType, Value)>,
    procs: Vec<Received>,
}

impl Ran {
    fn progress(&self, kind: &str) -> Vec<&Value> {
        self.events
            .iter()
            .filter(|(t, v)| *t == EventType::TurnProgress && v["kind"] == kind)
            .map(|(_, v)| v)
            .collect()
    }

    fn methods(&self, proc: usize) -> Vec<String> {
        self.procs[proc]
            .lock()
            .unwrap()
            .iter()
            .filter_map(|m| m["method"].as_str().map(str::to_string))
            .collect()
    }

    fn prompts(&self, proc: usize) -> Vec<String> {
        self.procs[proc]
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
            .collect()
    }
}

/// Runs the driver with an answer window of 1800 s (nobody answers: a question ends at its window) over `first` and the processes
/// `later` that each restart starts.
async fn run(first: Script, later: Vec<Script>, failover: Option<FailoverPlan>) -> Ran {
    let (r, w, received) = spawn_engine(first);
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let (_tx, rx) = mpsc::channel::<Instruct>(16);
    let rec = EventRecorder::new("run1", "direct");
    let activity = Activity::new();
    let mut client = AcpClient::new(r, w)
        .with_activity(activity.clone())
        .with_cancel(cancel_rx.clone(), Duration::from_secs(10));
    let mut plan = plan(failover);
    plan.cancel = Some(cancel_rx.clone());
    let spawned: Arc<Mutex<Vec<Received>>> = Arc::default();
    let mut host = Host {
        next: later.into(),
        spawned: spawned.clone(),
    };
    let wiring = InputWiring {
        delivery: None,
        starter: None,
        pushed: None,
        policy: InputPolicy {
            wait: Duration::from_secs(1800),
            max_requests: 1,
            margin: Duration::from_secs(900),
            min_window: Duration::from_secs(300),
            max_auto_sessions: 1,
            max_user_sessions: 3,
        },
        instructions: rx,
        cancel: cancel_rx,
        tree: Arc::new(Tree),
        sources: Arc::new(Source),
        context: ContextDir::create(&common::scratch("i277r-driver")).unwrap(),
        task: PROMPT.to_string(),
        engine_label: "Cline".to_string(),
        routes: Vec::new(),
        rec: rec.clone(),
        audit: None,
        log: None,
        review: None,
        check: None,
    };
    let mut collector = DirectCollector::new(rec.clone());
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
    drop(collector);
    let events = rec
        .drain()
        .into_iter()
        .filter_map(|e: Envelope| match e.payload {
            Payload::Inline { value } => Some((e.event_type, value)),
            _ => None,
        })
        .collect();
    let mut procs = vec![received];
    procs.extend(spawned.lock().unwrap().iter().cloned());
    Ran { end, events, procs }
}

/// The old conversation the restarted engine replays: the user's prompt, a message, and two tool calls with the same title (a tail of
/// identical calls, as a loop guard counts them), one of them failed.
fn history() -> Vec<Value> {
    vec![
        json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": PROMPT}}),
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "OLD-HISTORY-TEXT"}}),
        json!({"sessionUpdate": "tool_call", "toolCallId": "old-1", "title": "make test", "kind": "execute", "status": "failed"}),
        json!({"sessionUpdate": "tool_call", "toolCallId": "old-2", "title": "make test", "kind": "execute", "status": "pending"}),
        json!({"sessionUpdate": "usage_update", "usage": {"inputTokens": 900_000, "outputTokens": 900_000}}),
    ]
}

/// The first process works one tool call and dies; the second offers `loadSession`, replays the old conversation and answers the resume
/// with one new tool call. The replay is no new work: no tool summary, no message text, no usage and no shape count of the attempt.
#[tokio::test(start_paused = true)]
async fn i277r_the_replayed_history_counts_as_no_new_work() {
    let first = Script {
        model: OPUS,
        offers_load: true,
        history: Vec::new(),
        prompts: vec![vec![
            tool("t-1", "make test", "completed"),
            chunk("Working."),
            Step::Die,
        ]],
    };
    let second = Script {
        model: OPUS,
        offers_load: true,
        history: history(),
        prompts: vec![vec![
            tool("t-2", "write src/calc.py", "completed"),
            chunk("Done after the restart."),
            Step::EndTurn,
        ]],
    };
    let ran = run(first, vec![second], None).await;
    assert_eq!(
        ran.methods(1),
        ["initialize", "session/load", "session/prompt"],
        "the restarted process loads the session and gets no session/new"
    );
    assert_eq!(
        ran.procs[1].lock().unwrap()[1]["params"]["sessionId"],
        "s-1"
    );
    assert_eq!(ran.prompts(1), [RESUME]);
    let end = &ran.end;
    assert!(end.fresh_sessions.is_empty(), "{:?}", end.fresh_sessions);
    assert_eq!(end.session_id.as_deref(), Some("s-1"));
    assert_eq!(
        end.attempts.last().map(|a| a.kind),
        Some(DirectAttemptKind::Resume)
    );
    assert_eq!(
        end.raw.message, "Done after the restart.",
        "the replayed text is not the message"
    );
    let summaries: Vec<&Value> = ran
        .events
        .iter()
        .filter(|(t, _)| *t == EventType::ToolSummary)
        .map(|(_, v)| v)
        .collect();
    let ids: Vec<&str> = summaries
        .iter()
        .filter_map(|v| v["toolCallId"].as_str())
        .collect();
    assert_eq!(ids, ["t-1", "t-2"], "the replayed calls are no new calls");
    assert!(
        ran.events
            .iter()
            .all(|(_, v)| !v.to_string().contains("OLD-HISTORY-TEXT")),
        "the replayed message is no progress line"
    );
    assert_ne!(
        end.usage.map(|u| u.input_tokens),
        Some(900_000),
        "the replayed usage is not the run's: {:?}",
        end.usage
    );
    let stop = end.engine_stop.as_ref();
    assert!(
        stop.is_none_or(|r| r.facts.tool_calls == 1 && r.facts.identical_tail <= 1),
        "{stop:?}"
    );
    assert_eq!(
        ran.progress("notify")
            .iter()
            .filter(|v| v["reason"] == "session_loaded")
            .count(),
        1
    );
    assert!(ran.progress("new-session").is_empty());
    assert!(matches!(
        agentd::direct::classify::classify(&end.raw).outcome,
        DirectOutcome::ReportedDone | DirectOutcome::StoppedNoChanges
    ));
}

/// The content filter blocks Opus 5.5 before the engine dies (the session moved to Sonnet 5.5, and then the process died there). The
/// restarted process loads the session and reports the launch model, Opus 5.5: the loaded history holds the blocked turn, so the block
/// stays, the session moves off Opus before the resume, and no prompt goes to a route of the blocked model.
#[tokio::test(start_paused = true)]
async fn i277r_a_model_blocked_before_the_death_stays_blocked_after_the_load() {
    let first = Script {
        model: OPUS,
        offers_load: true,
        history: Vec::new(),
        prompts: vec![vec![Step::Filter], vec![chunk("On Sonnet now."), Step::Die]],
    };
    let second = Script {
        model: OPUS,
        offers_load: true,
        history: history(),
        prompts: vec![vec![chunk("Done on Sonnet."), Step::EndTurn]],
    };
    let failover = FailoverPlan::new(vec![route(OPUS), route(OPUS_G), route(SONNET)]);
    let ran = run(first, vec![second], Some(failover)).await;
    assert!(
        ran.methods(1).contains(&"session/load".to_string()),
        "{:?}",
        ran.methods(1)
    );
    // Every prompt of the restarted process went out on a model that is not a route of the blocked Opus 5.5.
    let mut model = OPUS.to_string();
    for m in ran.procs[1].lock().unwrap().iter() {
        match m["method"].as_str() {
            Some("session/set_config_option") => {
                model = m["params"]["value"].as_str().unwrap().to_string()
            }
            Some("session/prompt") => assert_eq!(model, SONNET, "a prompt went to {model}"),
            _ => {}
        }
    }
    assert_eq!(ran.prompts(1), [RESUME]);
    assert_eq!(ran.end.raw.message, "Done on Sonnet.");
}

/// The restarted process loads the session but reports a model that is neither the run's model nor a route of the run: that is no session
/// of this run, so the load counts as failed and the run goes on as before with a fresh session (`session/new`) on the same process.
#[tokio::test(start_paused = true)]
async fn i277r_a_load_on_a_model_outside_the_run_falls_back_to_a_fresh_session() {
    let first = Script {
        model: OPUS,
        offers_load: true,
        history: Vec::new(),
        prompts: vec![vec![chunk("Working."), Step::Die]],
    };
    let second = Script {
        model: "us.example.model-not-of-this-run",
        offers_load: true,
        history: history(),
        prompts: vec![vec![chunk("Done."), Step::EndTurn]],
    };
    let ran = run(first, vec![second], None).await;
    let methods = ran.methods(1);
    assert!(methods.contains(&"session/load".to_string()), "{methods:?}");
    assert!(
        methods.contains(&"session/new".to_string()),
        "a load on another model is followed by today's fresh session: {methods:?}"
    );
    assert!(
        ran.progress("notify")
            .iter()
            .all(|v| v["reason"] != "session_loaded"),
        "no notice of a load"
    );
}
