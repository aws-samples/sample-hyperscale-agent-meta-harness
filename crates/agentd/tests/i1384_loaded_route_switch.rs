//! Issue 1384: agentd restarts a dead engine and the restarted engine loads the saved session. When the loaded
//! session is on a route of the run that the run's switch record does not name (no switch recorded, or a switch to another route), the load
//! is recorded as one switch of class `session_loaded` with a detail sentence: the summary lists it, `finalModel` is that route, its detail
//! says "Ran on <route> after 1 switch." and one `provider-switch` progress event says so, as for every other switch. A load on the chosen
//! model, or on the route the record already names, records no switch, so such a run reads as before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::acp::{AcpClient, Activity};
use agentd::direct::classify::classify;
use agentd::direct::collector::DirectCollector;
use agentd::direct::context::ContextDir;
use agentd::direct::driver::{
    DriverEnd, InputWiring, NoProbe, PromptPlan, Respawn, run_direct_stages,
};
use agentd::direct::failover::{FailoverPlan, Route};
use agentd::direct::input::{ChangedFiles, DigestSource, DigestSources, InputPolicy, TreeSource};
use agentd::direct::retry::RetryPolicy;
use agentd::direct::summary::{SummaryInputs, build_summary};
use agentd::events::{EventRecorder, Instruct};
use harness_protocol::common::Protocol;
use harness_protocol::direct::{
    DirectGit, DirectModelSpec, DirectNudge, DirectPackages, DirectRulesPreflight, DirectSnapshots,
    DirectSummary, DirectSwitchKind, DirectTiming,
};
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
const FILTER: &str = "Internal error: Model returned no content because the response was blocked by a content filter. Retrying is unlikely to help — try rephrasing the request.";

/// What one prompt of a scripted process does.
#[derive(Clone, Debug)]
enum Step {
    Chunk(&'static str),
    EndTurn,
    Filter,
    /// The provider answers 503: a transient failure.
    Fail503,
    /// The engine's session figure: this many input tokens since the session was opened in this process.
    Figure(u64),
    /// The process dies: its output closes.
    Die,
    /// The engine says nothing for this many seconds, then reads its next line.
    Sleep(u64),
}

/// One engine process: it offers `loadSession`, answers `session/new` and `session/load` with the model `model`, and plays one list of
/// steps per prompt.
#[derive(Clone)]
struct Script {
    model: &'static str,
    prompts: Vec<Vec<Step>>,
    /// The process answers `session/load` with an error.
    refuses_load: bool,
}

type Received = Arc<Mutex<Vec<Value>>>;

fn frame(v: &Value) -> String {
    format!("{v}\n")
}

fn chunk_line(sid: &str, text: &str) -> String {
    frame(
        &json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update":
        {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}}}),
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
                "initialize" => {
                    reply(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}))
                }
                "session/new" => reply(json!({"sessionId": sid, "configOptions": options(&model)})),
                "session/load" if script.refuses_load => frame(
                    &json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "unknown session"}}),
                ),
                "session/load" => {
                    sid = msg["params"]["sessionId"].as_str().unwrap().to_string();
                    reply(json!({"configOptions": options(&model)}))
                }
                "session/set_config_option" => {
                    model = msg["params"]["value"].as_str().unwrap().to_string();
                    reply(json!({"configOptions": options(&model)}))
                }
                "session/prompt" => {
                    let mut s = String::new();
                    for step in prompts.pop_front().unwrap_or_default() {
                        match step {
                            Step::Chunk(t) => s.push_str(&chunk_line(&sid, t)),
                            Step::Figure(n) => s.push_str(&frame(
                                &json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update":
                                    {"sessionUpdate": "session_info_update", "_meta": {"harness": {"sessionUsage": {"inputTokens": n}}}}}}),
                            )),
                            Step::EndTurn => s.push_str(&reply(json!({"stopReason": "end_turn"}))),
                            Step::Fail503 => s.push_str(&frame(
                                &json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": "Internal error: Service unavailable",
                                    "data": {"isRetryable": true, "statusCode": 503, "errorName": "ServiceUnavailableException"}}}),
                            )),
                            Step::Filter => s.push_str(&frame(
                                &json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": FILTER}}),
                            )),
                            Step::Die => {
                                let _ = out.write_all(s.as_bytes()).await;
                                let _ = out.flush().await;
                                return;
                            }
                            Step::Sleep(secs) => {
                                let _ = out.write_all(s.as_bytes()).await;
                                let _ = out.flush().await;
                                s.clear();
                                tokio::time::sleep(Duration::from_secs(secs)).await;
                            }
                        }
                    }
                    s
                }
                _ => String::new(),
            };
            // A process the driver has replaced (after a silence) writes into a pipe nobody reads any more.
            if !text.is_empty()
                && (out.write_all(text.as_bytes()).await.is_err() || out.flush().await.is_err())
            {
                return;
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

/// The run and what it saw: the driver's end, every progress payload, and what each engine process received.
struct Ran {
    end: DriverEnd,
    events: Vec<(EventType, Value)>,
    procs: Vec<Received>,
    /// The input tokens the recorder counted for each model.
    sums: Vec<(String, u64)>,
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

    /// The summary agentd writes from this end: the end sequence hands the driver's switches and final model to it.
    fn summary(&self) -> DirectSummary {
        let s = build_summary(inputs(&self.end));
        s.validate().unwrap();
        s
    }
}

/// Runs the driver on the routes Opus 5.5 (chosen), its global route and Sonnet 5.5, over `first` and the processes `later` that each
/// restart starts. Nobody answers a question: it ends at its window.
async fn run(first: Script, later: Vec<Script>) -> Ran {
    let (r, w, received) = spawn_engine(first);
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let (_tx, rx) = mpsc::channel::<Instruct>(16);
    let rec = EventRecorder::new("run1", "direct");
    // The start of a session names the launch model (`session/engine.rs`), which this rig stands in for.
    rec.note_model(OPUS);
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
        failover: Some(FailoverPlan::new(vec![
            route(OPUS),
            route(OPUS_G),
            route(SONNET),
        ])),
        engine_stop_resumes: 0,
    };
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
        context: ContextDir::create(&common::scratch("i1384-driver")).unwrap(),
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
    let counted = rec.usage_by_model().into_iter();
    let sums = counted
        .map(|m| (m.model_id, m.usage.input_tokens))
        .collect();
    Ran {
        end,
        events,
        procs,
        sums,
    }
}

/// The summary inputs of the end, with the members the driver's end carries (switches, final model, pinned) and fixed values elsewhere.
fn inputs(end: &DriverEnd) -> SummaryInputs {
    let r = &end.raw;
    SummaryInputs {
        run_id: "01M9TQ0000000000000000AB84".into(),
        classified: classify(r),
        stop_reason: agentd::direct::classify::stop_reason(r),
        message: Some(r.message.clone()),
        model: DirectModelSpec {
            id: OPUS.into(),
            region: "us-east-1".into(),
            protocol: Protocol::Converse,
            context_tokens: 200_000,
            max_output_tokens: 32_000,
            default_reasoning_effort: None,
        },
        pinned: end.pinned.clone(),
        engine_name: "cline".into(),
        engine_version: Some("3.0.71".into()),
        engine_binary_sha256: Some("ab".repeat(32)),
        engine_identity: None,
        rules: vec![],
        rules_preflight: DirectRulesPreflight {
            ran: false,
            ms: None,
        },
        request_sha256: "cd".repeat(32),
        prompt_bytes: 13,
        nudge: DirectNudge {
            requested: false,
            honored: false,
        },
        usage: None,
        tool_calls: 0,
        timing: DirectTiming {
            started_at: "2026-12-14T12:39:00Z".into(),
            ended_at: "2026-12-14T12:41:00Z".into(),
            wall_s: 120,
            prompt_s: Some(110),
            max_silent_gap_s: None,
            timed_out_s: None,
        },
        git: DirectGit {
            base_sha: Some("1".repeat(40)),
            run_base_sha: None,
            head_sha: Some("2".repeat(40)),
            committed_by_harness: true,
            files_changed: 1,
            bundle_uri: None,
            bundle_bytes: None,
        },
        snapshots: DirectSnapshots::default(),
        packages: DirectPackages::default(),
        error: None,
        attempts: vec![],
        switches: end.switches.clone(),
        final_model: end.final_model.clone(),
        failover: None,
        outage_s: None,
        reasoning_effort: None,
        reasoning_source: None,
    }
}

/// The first process dies on the chosen model with no switch recorded.
fn dies_on_the_chosen_model() -> Script {
    Script {
        refuses_load: false,
        model: OPUS,
        prompts: vec![vec![Step::Chunk("Working."), Step::Die]],
    }
}

/// A restarted process that loads the session on `model` and ends its first prompt.
fn loads_on(model: &'static str) -> Script {
    Script {
        refuses_load: false,
        model,
        prompts: vec![vec![Step::Chunk("Done after the restart."), Step::EndTurn]],
    }
}

/// The issue's case: the loaded session is on Sonnet 5.5, a route of the run that no switch named.
#[tokio::test(start_paused = true)]
async fn i1384_a_load_on_another_route_with_no_switch_is_one_session_loaded_switch() {
    let ran = run(dies_on_the_chosen_model(), vec![loads_on(SONNET)]).await;
    let methods = ran.methods(1);
    assert!(methods.contains(&"session/load".to_string()), "{methods:?}");
    assert!(!methods.contains(&"session/new".to_string()), "{methods:?}");
    let end = &ran.end;
    assert_eq!(
        end.switches.len(),
        1,
        "TRIGGER PRESENT: the load on another route recorded no switch: {:?}",
        end.switches
    );
    let w = &end.switches[0];
    assert_eq!(w.n, 1);
    assert_eq!(w.class, "session_loaded");
    assert_eq!((w.from.as_str(), w.to.as_str()), (OPUS, SONNET));
    assert_eq!(w.kind, DirectSwitchKind::Model);
    let detail = w.detail.clone().unwrap();
    assert_eq!(
        detail,
        format!(
            "The engine stopped and was started again; the restarted engine loaded its saved conversation on {SONNET}."
        )
    );
    assert!(!detail.to_lowercase().contains("failure"), "{detail}");
    assert_eq!(end.final_model.as_deref(), Some(SONNET));
    let s = ran.summary();
    assert_eq!(s.final_model.as_deref(), Some(SONNET), "{s:?}");
    assert_eq!(s.switches.len(), 1);
    let d = s.detail.clone().unwrap_or_default();
    assert!(
        d.contains(&format!("Ran on {SONNET} after 1 switch.")),
        "{d}"
    );
    let switches = ran.progress("provider-switch");
    assert_eq!(switches.len(), 1, "{switches:?}");
    let p = switches[0];
    assert_eq!(p["n"], 1, "{p}");
    assert_eq!(p["from"], OPUS, "{p}");
    assert_eq!(p["to"], SONNET, "{p}");
    assert_eq!(p["switchKind"], "model", "{p}");
    assert_eq!(p["class"], "session_loaded", "{p}");
    assert_eq!(p["detail"], detail.as_str(), "{p}");
    // The notice of the load is written as before, once.
    assert_eq!(
        ran.progress("notify")
            .iter()
            .filter(|v| v["reason"] == "session_loaded")
            .count(),
        1
    );
}

/// A loaded session on another route of the chosen model is a switch of kind `route`.
#[tokio::test(start_paused = true)]
async fn i1384_a_load_on_another_route_of_the_chosen_model_is_a_route_switch() {
    let ran = run(dies_on_the_chosen_model(), vec![loads_on(OPUS_G)]).await;
    let end = &ran.end;
    assert_eq!(end.switches.len(), 1, "TRIGGER PRESENT: {:?}", end.switches);
    assert_eq!(end.switches[0].kind, DirectSwitchKind::Route);
    assert_eq!(end.switches[0].class, "session_loaded");
    assert_eq!(end.final_model.as_deref(), Some(OPUS_G));
    assert_eq!(ran.summary().final_model.as_deref(), Some(OPUS_G));
    assert_eq!(ran.progress("provider-switch").len(), 1);
}

/// A load on the chosen model, with no switch before it, records no switch: the summary has no `finalModel` and no `Ran on` sentence, as before.
#[tokio::test(start_paused = true)]
async fn i1384_a_load_on_the_chosen_model_records_no_switch() {
    let ran = run(dies_on_the_chosen_model(), vec![loads_on(OPUS)]).await;
    assert!(ran.methods(1).contains(&"session/load".to_string()));
    assert!(ran.end.switches.is_empty(), "{:?}", ran.end.switches);
    assert!(ran.progress("provider-switch").is_empty());
    let s = ran.summary();
    assert!(s.final_model.is_none(), "{s:?}");
    assert!(s.switches.is_empty());
    assert!(
        s.detail.as_deref().is_none_or(|d| !d.contains("Ran on")),
        "{:?}",
        s.detail
    );
}

/// The content filter moved the session from Opus 5.5 to Sonnet 5.5 (switch 1), then the engine died there; the restarted engine loads
/// the session on Sonnet 5.5, the route the record names: no second switch.
#[tokio::test(start_paused = true)]
async fn i1384_a_load_on_the_route_the_record_names_records_no_second_switch() {
    let first = Script {
        refuses_load: false,
        model: OPUS,
        prompts: vec![
            vec![Step::Filter],
            vec![Step::Chunk("On Sonnet now."), Step::Die],
        ],
    };
    let ran = run(first, vec![loads_on(SONNET)]).await;
    assert!(ran.methods(1).contains(&"session/load".to_string()));
    let end = &ran.end;
    assert_eq!(end.switches.len(), 1, "{:?}", end.switches);
    assert_eq!(end.switches[0].class, "content_filter");
    assert_eq!(end.switches[0].to, SONNET);
    assert_eq!(end.final_model.as_deref(), Some(SONNET));
    assert_eq!(ran.progress("provider-switch").len(), 1);
}

/// The provider failed on Opus 5.5 and the ladder moved the session to the global route of Opus (switch 1); the engine died there, and the
/// restarted engine loads the session on the launch model, as an engine that keeps no per-session setting does. The run is on Opus 5.5
/// again, which the record does not name: the load is switch 2, from the global route back to the launch route, so the newest switch
/// event (what `ham watch --json` reads) and the summary's `finalModel` (what `ham runs --json` reads) both name Opus 5.5.
#[tokio::test(start_paused = true)]
async fn i1384_a_load_back_on_the_launch_model_after_a_switch_is_one_more_switch() {
    let first = Script {
        refuses_load: false,
        model: OPUS,
        prompts: vec![
            vec![Step::Fail503],
            vec![Step::Chunk("On the global route now."), Step::Die],
        ],
    };
    let ran = run(first, vec![loads_on(OPUS)]).await;
    assert!(ran.methods(1).contains(&"session/load".to_string()));
    let end = &ran.end;
    assert_eq!(
        end.switches.first().map(|w| w.to.as_str()),
        Some(OPUS_G),
        "{:?}",
        end.switches
    );
    assert_eq!(
        end.switches.len(),
        2,
        "TRIGGER PRESENT: the load back on the launch model recorded no switch: {:?}",
        end.switches
    );
    let w = &end.switches[1];
    assert_eq!((w.n, w.class.as_str()), (2, "session_loaded"));
    assert_eq!((w.from.as_str(), w.to.as_str()), (OPUS_G, OPUS));
    assert_eq!(w.kind, DirectSwitchKind::Route);
    // The restarted engine loaded the conversation saved on the global route back on the launch model: the detail names the route it
    // loaded on, never the route the conversation was saved on.
    assert_eq!(
        w.detail.as_deref(),
        Some(
            format!(
                "The engine stopped and was started again; the restarted engine loaded its saved conversation on {OPUS}."
            )
            .as_str()
        )
    );
    assert_eq!(end.final_model.as_deref(), Some(OPUS));
    let events = ran.progress("provider-switch");
    assert_eq!(
        events.last().map(|p| p["to"].clone()),
        Some(json!(OPUS)),
        "{events:?}"
    );
    assert_eq!(ran.summary().final_model.as_deref(), Some(OPUS));
}

/// Issues 277 and 1384 together: the first process is silent on its prompt and on the resume of that silence (the run's silence limit is
/// 900 s), so the second silence restarts the engine while the one automatic session is unspent, and the restarted engine loads the
/// session on Sonnet 5.5, a route of the run that no switch named. The load records one switch of class `session_loaded` from Opus 5.5
/// to Sonnet 5.5, and the session-loaded note is the sentence of a restart after a silence (`fresh::loaded_after_silence_sentence`).
#[tokio::test(start_paused = true)]
async fn i1384_a_load_after_the_second_silence_is_one_switch_and_says_the_silence() {
    let silent = || vec![Step::Chunk("thinking"), Step::Sleep(1_350)];
    let first = Script {
        refuses_load: false,
        model: OPUS,
        prompts: vec![silent(), silent()],
    };
    let ran = run(first, vec![loads_on(SONNET)]).await;
    assert_eq!(ran.procs.len(), 2, "the engine was restarted once");
    assert!(ran.methods(1).contains(&"session/load".to_string()));
    assert!(!ran.methods(1).contains(&"session/new".to_string()));
    let end = &ran.end;
    assert_eq!(end.switches.len(), 1, "{:?}", end.switches);
    let w = &end.switches[0];
    assert_eq!(w.class, "session_loaded");
    assert_eq!((w.from.as_str(), w.to.as_str()), (OPUS, SONNET));
    let s = ran.summary();
    assert_eq!(s.switches.len(), 1, "{s:?}");
    assert_eq!(s.switches[0].class, "session_loaded");
    assert_eq!(
        (s.switches[0].from.as_str(), s.switches[0].to.as_str()),
        (OPUS, SONNET)
    );
    let notes: Vec<&Value> = ran
        .progress("notify")
        .into_iter()
        .filter(|v| v["reason"] == "session_loaded")
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(
        notes[0]["detail"],
        agentd::direct::fresh::loaded_after_silence_sentence("Cline")
    );
    assert_eq!(
        notes[0]["detail"],
        "Cline sent no output, so the harness started it again; it loaded its saved conversation and goes on with the task."
    );
}

/// Issue 894: the content filter moved the session from Opus 5.5 to Sonnet 5.5, then the engine died. Each request counts at the model it ran
/// on: the loaded session goes on on Sonnet, the route the record names, and a fresh session in its place starts on Opus, the launch model.
#[tokio::test(start_paused = true)]
async fn i894_the_requests_after_a_restart_count_at_the_model_of_the_session() {
    for (refuses_load, model, want) in [
        (false, SONNET, [(OPUS, 10), (SONNET, 25)]),
        (true, OPUS, [(OPUS, 15), (SONNET, 20)]),
    ] {
        let first = Script {
            refuses_load: false,
            model: OPUS,
            prompts: vec![
                vec![Step::Figure(10), Step::Filter],
                vec![Step::Figure(30), Step::Die],
            ],
        };
        let second = Script {
            refuses_load,
            model,
            prompts: vec![vec![Step::Figure(5), Step::Chunk("Done."), Step::EndTurn]],
        };
        let ran = run(first, vec![second]).await;
        let fresh = ran.methods(1).contains(&"session/new".to_string());
        assert_eq!(fresh, refuses_load, "{:?}", ran.methods(1));
        assert_eq!(ran.sums, want.map(|(m, n)| (m.to_string(), n)));
    }
}
