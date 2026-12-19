//! The restarted process offers `loadSession` but gives the load no answer within the step's time; agentd falls back to `session/new` on
//! the same process. The engine is still replaying the old conversation under the earlier session id while `session/new` runs: those
//! lines are history, not live work of the fresh session (no tool call, no message text, no usage and no engine-stop count). A scripted
//! engine over in-memory streams, with a paused clock.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::acp::{AcpClient, Activity};
use agentd::direct::collector::DirectCollector;
use agentd::direct::context::ContextDir;
use agentd::direct::driver::{
    DriverEnd, InputWiring, NoProbe, PromptPlan, Respawn, run_direct_stages,
};
use agentd::direct::input::{ChangedFiles, DigestSource, DigestSources, InputPolicy, TreeSource};
use agentd::direct::retry::RetryPolicy;
use agentd::events::{EventRecorder, Instruct};
use harness_protocol::envelope::{Envelope, EventType, Payload};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::{mpsc, watch};

const OPUS: &str = "us.anthropic.claude-opus-5-5";
const TOP: &str = "/mnt/workspace/run1/direct/repo";
const PROMPT: &str = "Add percent_change\nwith tests\n";

type Received = Arc<Mutex<Vec<Value>>>;

fn frame(v: &Value) -> String {
    format!("{v}\n")
}

fn update(sid: &str, u: &Value) -> String {
    frame(
        &json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": u}}),
    )
}

/// The old conversation: a message, two identical tool calls (one failed) and a large usage figure.
fn history() -> Vec<Value> {
    vec![
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "OLD-HISTORY-TEXT"}}),
        json!({"sessionUpdate": "tool_call", "toolCallId": "old-1", "title": "make test", "kind": "execute", "status": "failed"}),
        json!({"sessionUpdate": "tool_call", "toolCallId": "old-2", "title": "make test", "kind": "execute", "status": "completed"}),
        json!({"sessionUpdate": "usage_update", "usage": {"inputTokens": 900_000, "outputTokens": 900_000}}),
    ]
}

/// One engine process. The first (`restarted` false) answers its prompt with one tool call and dies. The restarted one offers
/// `loadSession`, gives `session/load` no answer, and replays `history()` under the loaded id right before its answer to `session/new`
/// (`s-2`); its prompt does one tool call and ends the turn.
fn spawn_engine(restarted: bool) -> (DuplexStream, DuplexStream, Received) {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let received: Received = Arc::default();
    let seen = received.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        let mut loading: Option<String> = None;
        let sid = if restarted { "s-2" } else { "s-1" };
        while let Ok(Some(raw)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&raw).unwrap();
            seen.lock().unwrap().push(msg.clone());
            let id = msg.get("id").cloned();
            let reply =
                |result: Value| frame(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
            let options = json!([{"id": "model", "currentValue": OPUS, "options": []}]);
            let text = match msg["method"].as_str().unwrap_or_default() {
                "initialize" => reply(
                    json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": restarted}}),
                ),
                "session/load" => {
                    loading = msg["params"]["sessionId"].as_str().map(str::to_string);
                    String::new()
                }
                "session/new" => {
                    let mut s = String::new();
                    if let Some(old) = &loading {
                        s.extend(history().iter().map(|u| update(old, u)));
                    }
                    s.push_str(&reply(json!({"sessionId": sid, "configOptions": options})));
                    s
                }
                "session/prompt" if !restarted => {
                    let s = update(
                        sid,
                        &json!({"sessionUpdate": "tool_call", "toolCallId": "t-1", "title": "write a", "kind": "execute", "status": "completed"}),
                    );
                    let _ = out.write_all(s.as_bytes()).await;
                    let _ = out.flush().await;
                    return;
                }
                "session/prompt" => {
                    let mut s = update(
                        sid,
                        &json!({"sessionUpdate": "tool_call", "toolCallId": "t-2", "title": "write src/calc.py", "kind": "execute", "status": "completed"}),
                    );
                    s.push_str(&update(
                        sid,
                        &json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Done after the fallback."}}),
                    ));
                    s.push_str(&reply(json!({"stopReason": "end_turn"})));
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
            if !self.spawned.lock().unwrap().is_empty() {
                return Err("no engine left to start".to_string());
            }
            let (r, w, received) = spawn_engine(true);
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

async fn run() -> (DriverEnd, Vec<(EventType, Value)>, Vec<Received>) {
    let (r, w, received) = spawn_engine(false);
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let (_tx, rx) = mpsc::channel::<Instruct>(16);
    let rec = EventRecorder::new("run1", "direct");
    let activity = Activity::new();
    let mut client = AcpClient::new(r, w)
        .with_activity(activity.clone())
        .with_cancel(cancel_rx.clone(), Duration::from_secs(10));
    let plan = PromptPlan {
        cwd: TOP.into(),
        engine: "cline".into(),
        model: OPUS.into(),
        prompt: PROMPT.into(),
        nudge: None,
        cancel: Some(cancel_rx.clone()),
        timeout: Duration::from_secs(30_000),
        silence: Duration::from_secs(900),
        retry: RetryPolicy::off(),
        failover: None,
        engine_stop_resumes: 0,
    };
    let spawned: Arc<Mutex<Vec<Received>>> = Arc::default();
    let mut host = Host {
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
        context: ContextDir::create(&common::scratch("d277rfix-fallback")).unwrap(),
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
    (end, events, procs)
}

#[tokio::test(start_paused = true)]
async fn d277rfix_a_late_replay_during_the_fallback_session_new_is_no_live_work() {
    let (end, events, procs) = run().await;
    let methods: Vec<String> = procs[1]
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| m["method"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        methods.iter().take(3).collect::<Vec<_>>(),
        ["initialize", "session/load", "session/new"],
        "the load has no answer and the fresh session follows on the same process: {methods:?}"
    );
    let fresh: Vec<&Value> = events
        .iter()
        .filter(|(t, v)| *t == EventType::TurnProgress && v["kind"] == "new-session")
        .map(|(_, v)| v)
        .collect();
    assert_eq!(fresh.len(), 1, "today's fresh session: {fresh:?}");
    assert_eq!(fresh[0]["reason"], "engine_died");
    assert_eq!(end.session_id.as_deref(), Some("s-2"));
    let ids: Vec<&str> = events
        .iter()
        .filter(|(t, _)| *t == EventType::ToolSummary)
        .filter_map(|(_, v)| v["toolCallId"].as_str())
        .collect();
    assert_eq!(
        ids,
        ["t-1", "t-2"],
        "the late replay's calls are no new calls"
    );
    assert!(
        events
            .iter()
            .all(|(_, v)| !v.to_string().contains("OLD-HISTORY-TEXT")),
        "the late replay's message is no progress line"
    );
    assert_eq!(end.raw.message, "Done after the fallback.");
    assert_ne!(
        end.usage.map(|u| u.input_tokens),
        Some(900_000),
        "the late replay's usage is not the run's: {:?}",
        end.usage
    );
    let stop = end.engine_stop.as_ref();
    assert!(
        stop.is_none_or(|r| r.facts.tool_calls == 1 && r.facts.identical_tail <= 1),
        "{stop:?}"
    );
}
