//! Issue 938, ruling 7: the `notify` event of a disk stop carries a reason word of its own, `disk_stop`
//! (`harness_protocol::planned::DISK_STOP_NOTICE_REASON`), and the stop's question keeps `disk_full`
//! (`planned::DISK_FULL_REASON`): the question's `reason`, the record of the intervention and the attempt's `retry_class`.
//! A stop where nothing names the disk (the engine failed on every route while every route answered a test request) keeps
//! `engine_fault` on its notice and its attempt.
//!
//! These tests run the real driver over in-memory streams with a scripted engine, a scripted disk and a paused clock, as
//! `direct_disk_stop.rs` and `direct_local_fault.rs` do; their helpers are copied here in a short form.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::BoxFuture;
use agentd::acp::{AcpClient, Activity};
use agentd::direct::collector::DirectCollector;
use agentd::direct::context::ContextDir;
use agentd::direct::disk::{DiskCheck, DiskProbe, Limits, Reading};
use agentd::direct::driver::{
    DriverEnd, InputWiring, NoProbe, PromptPlan, Respawn, run_direct_stages,
};
use agentd::direct::failover::{FailoverPlan, ProbeAnswer, Route, RouteProbe};
use agentd::direct::input::{ChangedFiles, DigestSource, DigestSources, InputPolicy, TreeSource};
use agentd::direct::retry::RetryPolicy;
use agentd::events::{EventRecorder, Instruct};
use harness_protocol::direct::{InstructAction, InstructOrigin};
use harness_protocol::envelope::{Envelope, Payload};
use harness_protocol::planned::{DISK_FULL_REASON, DISK_STOP_NOTICE_REASON};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::{mpsc, watch};

const MODEL: &str = "us.anthropic.claude-opus-5-5";
const MODEL_B: &str = "global.anthropic.claude-opus-5-5";
const MODEL_C: &str = "us.anthropic.claude-sonnet-5-5";
const TOP: &str = "/mnt/workspace/run1/direct/repo";
const PROMPT: &str = "Add percent_change\nwith tests\n";

// ---- the disk and the probe -------------------------------------------------------------------------------------------------

fn ample() -> Reading {
    Reading {
        root_free_mb: Some(5700),
        workspace_used_mb: Some(40),
        workspace_partial: false,
        writable: None,
    }
}

/// The workspace is over its stop mark: 975 MiB of a 960 MiB mark.
fn full() -> Reading {
    Reading {
        root_free_mb: Some(2400),
        workspace_used_mb: Some(975),
        workspace_partial: false,
        writable: None,
    }
}

/// A disk that answers the readings in order, then the last one again. Once `refuse` is set, every reading says that a test
/// write failed.
#[derive(Debug)]
struct Scripted {
    readings: Mutex<VecDeque<Reading>>,
    last: Mutex<Reading>,
    refuse: Arc<AtomicBool>,
}

impl Scripted {
    fn new(readings: Vec<Reading>) -> Arc<Self> {
        Self::flipped_by(readings, Arc::new(AtomicBool::new(false)))
    }

    fn flipped_by(readings: Vec<Reading>, refuse: Arc<AtomicBool>) -> Arc<Self> {
        Arc::new(Self {
            readings: Mutex::new(readings.into()),
            last: Mutex::new(ample()),
            refuse,
        })
    }
}

impl DiskProbe for Scripted {
    fn measure(&self) -> BoxFuture<'_, Reading> {
        Box::pin(async move {
            let mut q = self.readings.lock().unwrap();
            let mut last = self.last.lock().unwrap();
            if let Some(next) = q.pop_front() {
                *last = next;
            }
            let mut r = *last;
            if self.refuse.load(Ordering::SeqCst) {
                r.writable = Some(false);
            }
            r
        })
    }
}

/// The small test request of a route: always healthy. It sets `flip`, when given, as it is asked: the disk the run measures after
/// the walk then says that a test write failed.
#[derive(Debug)]
struct Healthy {
    flip: Option<Arc<AtomicBool>>,
}

impl RouteProbe for Healthy {
    fn probe<'a>(
        &'a self,
        _route: &'a Route,
    ) -> Pin<Box<dyn Future<Output = ProbeAnswer> + Send + 'a>> {
        Box::pin(async move {
            if let Some(f) = &self.flip {
                f.store(true, Ordering::SeqCst);
            }
            ProbeAnswer::Healthy
        })
    }
}

// ---- the scripted engine ----------------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Step {
    Update(Value),
    Finish(&'static str),
    ErrorWith(i64, &'static str, Value),
}

fn end_turn(text: &str) -> Vec<Step> {
    vec![
        Step::Update(
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
        ),
        Step::Finish("end_turn"),
    ]
}

/// The engine's bare error -32603 `Internal error`, with no data.
fn internal_error() -> Vec<Step> {
    vec![Step::ErrorWith(-32603, "Internal error", Value::Null)]
}

/// A -32603 whose text names no space left on device: the text decides by itself.
fn no_space() -> Vec<Step> {
    vec![Step::ErrorWith(
        -32603,
        "Internal error: No space left on device",
        Value::Null,
    )]
}

/// A provider fault the engine names and marks retryable.
fn provider_503() -> Vec<Step> {
    vec![Step::ErrorWith(
        -32603,
        "Internal error: Service unavailable",
        json!({"isRetryable": true, "statusCode": 503, "errorName": "ServiceUnavailableException"}),
    )]
}

fn frame(v: &Value) -> String {
    format!("{v}\n")
}

struct Proc {
    r: DuplexStream,
    w: DuplexStream,
}

/// The frames one engine message is answered with.
fn answer(
    msg: &Value,
    model: &mut String,
    prompts: &[Vec<Step>],
    prompt_no: &mut usize,
    refuse_switch: bool,
) -> Vec<Value> {
    let id = msg.get("id").cloned();
    let reply = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
    let error = |code: i64, message: &str, data: Value| json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message, "data": data}});
    match msg["method"].as_str().unwrap_or_default() {
        "initialize" => vec![reply(json!({"protocolVersion": 1}))],
        "session/new" => {
            let options = json!([{"id": "model", "currentValue": model, "options": []}]);
            vec![reply(json!({"sessionId": "s-1", "configOptions": options}))]
        }
        "session/set_config_option" if refuse_switch => {
            vec![error(-32603, "Internal error", Value::Null)]
        }
        "session/set_config_option" => {
            *model = msg["params"]["value"].as_str().unwrap().to_string();
            let options = json!([{"id": "model", "currentValue": model, "options": []}]);
            vec![reply(json!({"configOptions": options}))]
        }
        "session/prompt" => {
            let steps = prompts
                .get(*prompt_no)
                .cloned()
                .unwrap_or_else(internal_error);
            *prompt_no += 1;
            steps
                .into_iter()
                .map(|step| match step {
                    Step::Update(u) => {
                        json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s-1", "update": u}})
                    }
                    Step::Finish(reason) => reply(json!({"stopReason": reason})),
                    Step::ErrorWith(code, message, data) => error(code, message, data),
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// One engine process: `prompts` holds the steps of each `session/prompt`, in order; a prompt past the list fails with the bare
/// error. With `refuse_switch` the engine refuses `session/set_config_option` with the bare error, as the live engine did on a
/// machine whose files stopped taking writes.
fn spawn_engine(prompts: Vec<Vec<Step>>, refuse_switch: bool) -> Proc {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        while let Ok(Some(raw)) = lines.next_line().await {
            let _ = tx.send(serde_json::from_str::<Value>(&raw).unwrap());
        }
    });
    tokio::spawn(async move {
        let mut model = agentd::engine::config::acp_model_value("cline", MODEL);
        let mut prompt_no = 0usize;
        while let Some(msg) = rx.recv().await {
            for f in answer(&msg, &mut model, &prompts, &mut prompt_no, refuse_switch) {
                out.write_all(frame(&f).as_bytes()).await.unwrap();
            }
            out.flush().await.unwrap();
        }
    });
    Proc {
        r: client_r,
        w: client_w,
    }
}

/// A run that never restarts its engine.
struct NoRestart;

impl Respawn for NoRestart {
    type R = DuplexStream;
    type W = DuplexStream;
    fn respawn(
        &mut self,
    ) -> Pin<Box<dyn Future<Output = Result<(DuplexStream, DuplexStream), String>> + Send + '_>>
    {
        Box::pin(async { Err("no engine left to start".to_string()) })
    }
}

struct Tree;

impl TreeSource for Tree {
    fn changed_files(
        &self,
        _limit: usize,
    ) -> Pin<Box<dyn Future<Output = Option<ChangedFiles>> + Send + '_>> {
        Box::pin(async {
            Some(ChangedFiles {
                paths: vec!["src/lib.rs".into()],
                total: 1,
            })
        })
    }
}

struct Source;

impl DigestSource for Source {
    fn gather(&self) -> Pin<Box<dyn Future<Output = DigestSources> + Send + '_>> {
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

fn policy(wait_s: u64) -> InputPolicy {
    InputPolicy {
        wait: Duration::from_secs(wait_s),
        max_requests: 3,
        margin: Duration::from_secs(900),
        min_window: Duration::from_secs(300),
        max_auto_sessions: 1,
        max_user_sessions: 3,
    }
}

// ---- one run ----------------------------------------------------------------------------------------------------------------

struct Setup {
    prompts: Vec<Vec<Step>>,
    disk: Arc<Scripted>,
    /// Three routes whose small test request answers healthy; `None` runs without failover.
    routes: Option<Healthy>,
    refuse_switch: bool,
    wait_s: u64,
}

struct Live {
    tx: mpsc::Sender<Instruct>,
    _cancel: watch::Sender<bool>,
    rec: Arc<EventRecorder>,
    seen: Vec<Envelope>,
    handle: tokio::task::JoinHandle<DriverEnd>,
}

fn start(s: Setup) -> Live {
    let p0 = spawn_engine(s.prompts, s.refuse_switch);
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let (tx, rx) = mpsc::channel::<Instruct>(16);
    let rec = EventRecorder::new("run1", "direct");
    let activity = Activity::new();
    let client = AcpClient::new(p0.r, p0.w)
        .with_activity(activity.clone())
        .with_cancel(cancel_rx.clone(), Duration::from_secs(10));
    let plan = PromptPlan {
        cwd: TOP.into(),
        engine: "cline".into(),
        model: MODEL.into(),
        prompt: PROMPT.into(),
        nudge: None,
        cancel: Some(cancel_rx.clone()),
        timeout: Duration::from_secs(30_000),
        silence: Duration::from_secs(900),
        retry: RetryPolicy::new(3, Duration::from_secs(1))
            .with_disk(DiskCheck::new(s.disk.clone(), Limits::default())),
        failover: s.routes.map(|probe| {
            FailoverPlan::new(vec![route(MODEL), route(MODEL_B), route(MODEL_C)])
                .with_probe(Arc::new(probe))
        }),
        engine_stop_resumes: 0,
    };
    let wiring = InputWiring {
        delivery: None,
        starter: None,
        pushed: None,
        policy: policy(s.wait_s),
        instructions: rx,
        cancel: cancel_rx,
        tree: Arc::new(Tree),
        sources: Arc::new(Source),
        context: ContextDir::create(&common::scratch("i938-disk-stop")).unwrap(),
        task: PROMPT.to_string(),
        engine_label: agentd::engine::direct::engine_label("cline").to_string(),
        routes: Vec::new(),
        rec: rec.clone(),
        audit: None,
        log: None,
        review: None,
        check: None,
    };
    let rec2 = rec.clone();
    let handle = tokio::spawn(async move {
        let mut client = client;
        let mut host = NoRestart;
        let mut collector = DirectCollector::new(rec2);
        run_direct_stages(
            &mut client,
            &mut collector,
            &activity,
            &plan,
            &NoProbe,
            Some(wiring),
            &mut host,
        )
        .await
    });
    Live {
        tx,
        _cancel: cancel_tx,
        rec,
        seen: Vec::new(),
        handle,
    }
}

/// The inline value of an event that has a `kind`.
fn value_of(e: &Envelope) -> Option<Value> {
    let Payload::Inline { value } = &e.payload else {
        return None;
    };
    value.get("kind").and_then(Value::as_str)?;
    Some(value.clone())
}

impl Live {
    fn pull(&mut self) {
        self.seen.extend(self.rec.drain());
    }

    async fn needs_input(&mut self) -> Value {
        for _ in 0..20_000 {
            self.pull();
            if let Some(q) = self
                .seen
                .iter()
                .filter_map(value_of)
                .find(|v| v["kind"] == "needs-input")
            {
                return q;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        panic!("no needs-input event");
    }

    async fn finish_now(&self, request_id: &str) {
        self.tx
            .send(Instruct {
                request_id: request_id.to_string(),
                action: InstructAction::Finish,
                text: None,
                model: None,
                origin: InstructOrigin::User,
                cancelled_in_batch: false,
            })
            .await
            .unwrap();
    }

    async fn finish(mut self) -> (DriverEnd, Vec<Value>) {
        let end = (&mut self.handle).await.unwrap();
        self.pull();
        let all = self.seen.iter().filter_map(value_of).collect();
        (end, all)
    }
}

/// The reason word and the sentence of each `notify` event of the run but the early notice and the note about a large folder.
fn stop_notices(events: &[Value]) -> Vec<(String, String)> {
    events
        .iter()
        .filter(|v| v["kind"] == "notify")
        .map(|v| {
            (
                v["reason"].as_str().unwrap_or_default().to_string(),
                v["detail"].as_str().unwrap_or_default().to_string(),
            )
        })
        .filter(|(r, _)| !matches!(r.as_str(), "disk_low" | "disk_note"))
        .collect()
}

fn reasons(notes: &[(String, String)]) -> Vec<&str> {
    notes.iter().map(|(r, _)| r.as_str()).collect()
}

fn last_retry_class(end: &DriverEnd) -> Option<String> {
    end.attempts.last().and_then(|a| a.retry_class.clone())
}

// ---- the stop after an error that names the disk -----------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn i938_a_disk_stop_notice_says_disk_stop_and_its_question_keeps_disk_full() {
    // A provider fault first, so the run lists its attempts; then the engine's text names no space left, which stops the run.
    let mut live = start(Setup {
        prompts: vec![provider_503(), no_space(), end_turn("never sent")],
        disk: Scripted::new(vec![ample()]),
        routes: None,
        refuse_switch: false,
        wait_s: 1800,
    });
    let q = live.needs_input().await;
    // The question keeps its word.
    assert_eq!(q["reason"], DISK_FULL_REASON, "{q}");
    let id = q["requestId"].as_str().unwrap().to_string();
    live.finish_now(&id).await;
    let (end, events) = live.finish().await;
    assert!(end.disk_full.is_some(), "the stop names the disk");
    // The notice has its own word, once, with the worker's sentence; no notice of the stop says the question's word.
    let notes = stop_notices(&events);
    assert_eq!(reasons(&notes), vec![DISK_STOP_NOTICE_REASON], "{events:?}");
    assert!(
        notes[0].1.contains("ham say") && notes[0].1.contains("ham finish"),
        "{}",
        notes[0].1
    );
    // The record of the question and the attempt keep `disk_full`.
    assert_eq!(end.interventions.len(), 1, "{:?}", end.interventions);
    assert_eq!(end.interventions[0].reason, DISK_FULL_REASON);
    assert_eq!(end.attempts.len(), 2, "{:?}", end.attempts);
    assert_eq!(last_retry_class(&end).as_deref(), Some(DISK_FULL_REASON));
}

#[tokio::test(start_paused = true)]
async fn i938_a_full_disk_by_its_numbers_sends_one_disk_stop_notice() {
    // The engine's bare error, and the measurement after it says the workspace is over its stop mark.
    let mut live = start(Setup {
        prompts: vec![internal_error(), end_turn("never sent")],
        disk: Scripted::new(vec![ample(), full()]),
        routes: None,
        refuse_switch: false,
        wait_s: 1800,
    });
    let q = live.needs_input().await;
    assert_eq!(q["reason"], DISK_FULL_REASON, "{q}");
    let id = q["requestId"].as_str().unwrap().to_string();
    live.finish_now(&id).await;
    let (end, events) = live.finish().await;
    let notes = stop_notices(&events);
    assert_eq!(reasons(&notes), vec![DISK_STOP_NOTICE_REASON], "{events:?}");
    assert!(
        notes[0].1.starts_with("The session disk is full"),
        "{}",
        notes[0].1
    );
    assert_eq!(end.interventions[0].reason, DISK_FULL_REASON);
}

// ---- the stop after every route refused the switch ---------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn i938_a_local_fault_that_names_the_disk_sends_disk_stop_and_keeps_disk_full_on_its_attempt()
{
    // Every route answers its test request and refuses the switch; by the end of the walk a test write fails.
    let flip = Arc::new(AtomicBool::new(false));
    let live = start(Setup {
        prompts: vec![internal_error()],
        disk: Scripted::flipped_by(vec![ample()], flip.clone()),
        routes: Some(Healthy {
            flip: Some(flip.clone()),
        }),
        refuse_switch: true,
        wait_s: 0,
    });
    let (end, events) = live.finish().await;
    assert!(flip.load(Ordering::SeqCst), "the routes were probed");
    let cause = end.disk_full.as_ref().expect("the stop names a cause");
    assert!(cause.engine_fault && cause.unwritable, "{cause:?}");
    let notes = stop_notices(&events);
    assert_eq!(reasons(&notes), vec![DISK_STOP_NOTICE_REASON], "{events:?}");
    assert_eq!(last_retry_class(&end).as_deref(), Some(DISK_FULL_REASON));
}

#[tokio::test(start_paused = true)]
async fn i938_a_local_fault_that_names_nothing_keeps_engine_fault_on_its_notice_and_attempt() {
    let live = start(Setup {
        prompts: vec![internal_error()],
        disk: Scripted::new(vec![ample()]),
        routes: Some(Healthy { flip: None }),
        refuse_switch: true,
        wait_s: 0,
    });
    let (end, events) = live.finish().await;
    let cause = end.disk_full.as_ref().expect("the stop names a cause");
    assert!(cause.engine_fault && !cause.unwritable, "{cause:?}");
    let notes = stop_notices(&events);
    assert_eq!(reasons(&notes), vec!["engine_fault"], "{events:?}");
    assert_eq!(last_retry_class(&end).as_deref(), Some("engine_fault"));
}
