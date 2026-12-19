//! Issue 277: a second silence, while the run still has its automatic session, restarts the engine process as agentd restarts a dead one,
//! loads the saved session when the restarted process offers `loadSession`, and otherwise starts today's fresh session on the same work
//! tree. Only when no automatic session is left does it ask (`silence`, no continue). The first silence keeps its one resume of the same
//! session, and a silence on the restarted process asks at once. The real driver over in-memory streams with a scripted engine (one script
//! per process) and a paused clock, so a silence of 100 s takes no wall time.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::acp::{AcpClient, Activity};
use agentd::direct::classify::Classified;
use agentd::direct::classify::classify;
use agentd::direct::collector::DirectCollector;
use agentd::direct::context::ContextDir;
use agentd::direct::driver::{
    DriverEnd, InputWiring, NoProbe, PromptPlan, Respawn, run_direct_stages,
};
use agentd::direct::input::{
    AssessFacts, Assessment, AutoStage, ChangedFiles, DigestSource, DigestSources, InputPolicy,
    RunInputState, TreeSource, assess,
};
use agentd::direct::retry::{RESUME_PROMPT_INTERRUPTED, RetryPolicy};
use agentd::events::{EventRecorder, Instruct};
use harness_protocol::direct::NeedsInputReason;
use harness_protocol::direct::{DirectAttemptKind, DirectAttemptResult, DirectOutcome};
use harness_protocol::envelope::{Envelope, EventType, Payload};
use harness_protocol::runtime::TurnOutcome;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::{mpsc, watch};

const MODEL: &str = "us.anthropic.claude-opus-5-5";
const TOP: &str = "/mnt/workspace/run1/direct/repo";
const PROMPT: &str = "Add percent_change\nwith tests\n";
/// The silence limit of these runs, in seconds.
const SILENCE_S: u64 = 100;
/// The worker's sentence of the `session_loaded` notice after a silence.
const SILENCE_LOADED: &str = "Cline sent no output, so the harness started it again; it loaded its saved conversation and goes on with the task.";

/// What one prompt of a scripted process does.
#[derive(Clone, Debug)]
enum Step {
    Update(Value),
    /// The engine sends nothing for this many seconds.
    Sleep(u64),
    EndTurn,
    /// The process dies: its output closes.
    Die,
}

fn chunk(text: &str) -> Step {
    Step::Update(
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
    )
}

/// A prompt the engine never answers: it says one word and is silent for half as long again as the silence limit (after which it reads its
/// next line, as an engine back from a stalled request does).
fn silent() -> Vec<Step> {
    vec![chunk("thinking"), Step::Sleep(SILENCE_S + SILENCE_S / 2)]
}

fn done(text: &str) -> Vec<Step> {
    vec![chunk(text), Step::EndTurn]
}

/// How a process answers `session/load`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Load {
    /// `loadSession` is not offered (`false` in the `initialize` answer).
    NotOffered,
    /// Offered, and a load is answered.
    Serves,
    /// Offered, and a load is answered with an error.
    Refuses,
}

/// One engine process: the id its `session/new` names, how it answers a load, and one list of steps per prompt, in order.
#[derive(Clone)]
struct Script {
    new_sid: &'static str,
    load: Load,
    prompts: Vec<Vec<Step>>,
}

fn script(new_sid: &'static str, load: Load, prompts: Vec<Vec<Step>>) -> Script {
    Script {
        new_sid,
        load,
        prompts,
    }
}

type Received = Arc<Mutex<Vec<Value>>>;

fn frame(v: &Value) -> String {
    format!("{v}\n")
}

fn spawn_engine(script: Script) -> (DuplexStream, DuplexStream, Received) {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let received: Received = Arc::default();
    let seen = received.clone();
    // What arrives is recorded as it arrives, also while the engine is silent on a prompt (a stuck engine still has its input open).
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
        let mut prompts: VecDeque<Vec<Step>> = script.prompts.clone().into();
        let mut sid = script.new_sid.to_string();
        let options = json!([{"id": "model", "currentValue": MODEL, "options": []}]);
        while let Some(msg) = rx.recv().await {
            let id = msg.get("id").cloned();
            let reply =
                |result: Value| frame(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
            let update = |sid: &str, u: &Value| {
                frame(
                    &json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": u}}),
                )
            };
            let text = match msg["method"].as_str().unwrap_or_default() {
                "initialize" => reply(
                    json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": script.load != Load::NotOffered}}),
                ),
                "session/new" => {
                    sid = script.new_sid.to_string();
                    reply(json!({"sessionId": sid, "configOptions": options}))
                }
                "session/load" if script.load == Load::Serves => {
                    sid = msg["params"]["sessionId"].as_str().unwrap().to_string();
                    reply(json!({"configOptions": options}))
                }
                "session/load" => frame(
                    &json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32002, "message": "the engine refuses to load sessions"}}),
                ),
                "session/prompt" => {
                    let mut s = String::new();
                    for step in prompts.pop_front().unwrap_or_default() {
                        match step {
                            Step::Update(u) => s.push_str(&update(&sid, &u)),
                            Step::Sleep(secs) => {
                                let _ = out.write_all(s.as_bytes()).await;
                                let _ = out.flush().await;
                                s.clear();
                                tokio::time::sleep(Duration::from_secs(secs)).await;
                            }
                            Step::EndTurn => s.push_str(&reply(json!({"stopReason": "end_turn"}))),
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
            // A process the driver has replaced writes into a pipe nobody reads any more.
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

/// One changed file after every stage: a stage that ends its turn is the engine's done claim.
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

fn plan() -> PromptPlan {
    PromptPlan {
        cwd: TOP.into(),
        engine: "cline".into(),
        model: MODEL.into(),
        prompt: PROMPT.into(),
        nudge: None,
        cancel: None,
        timeout: Duration::from_secs(30_000),
        silence: Duration::from_secs(SILENCE_S),
        retry: RetryPolicy::off(),
        failover: None,
        engine_stop_resumes: 0,
    }
}

/// The policy of these runs: an answer window of 1800 s that nobody answers (a question ends at its window), and `auto` automatic
/// sessions (`AGENTD_DIRECT_AUTO_SESSIONS_MAX`).
fn policy(auto: u32) -> InputPolicy {
    InputPolicy {
        wait: Duration::from_secs(1800),
        max_requests: 3,
        margin: Duration::from_secs(900),
        min_window: Duration::from_secs(300),
        max_auto_sessions: auto,
        max_user_sessions: 3,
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

    fn notifies(&self, reason: &str) -> Vec<&Value> {
        self.progress("notify")
            .into_iter()
            .filter(|v| v["reason"] == reason)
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

    fn outcome(&self) -> DirectOutcome {
        classify(&self.end.raw).outcome
    }

    fn kinds(&self) -> Vec<String> {
        self.events
            .iter()
            .filter_map(|(_, v)| v["kind"].as_str().map(str::to_string))
            .collect()
    }
}

/// Runs the driver over `first` and the processes `later` that each restart starts, with `auto` automatic sessions. `cancel_at`: the
/// person's cancel, that many seconds after the start.
async fn run(first: Script, later: Vec<Script>, auto: u32, cancel_at: Option<u64>) -> Ran {
    let (r, w, received) = spawn_engine(first);
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let cancel_tx = Arc::new(cancel_tx);
    if let Some(at) = cancel_at {
        let tx = cancel_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(at)).await;
            let _ = tx.send(true);
        });
    }
    let (_tx, rx) = mpsc::channel::<Instruct>(16);
    let rec = EventRecorder::new("run1", "direct");
    let activity = Activity::new();
    let mut client = AcpClient::new(r, w)
        .with_activity(activity.clone())
        .with_cancel(cancel_rx.clone(), Duration::from_secs(10));
    let mut plan = plan();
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
        policy: policy(auto),
        instructions: rx,
        cancel: cancel_rx,
        tree: Arc::new(Tree),
        sources: Arc::new(Source),
        context: ContextDir::create(&common::scratch("i277s-driver")).unwrap(),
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
    drop(cancel_tx);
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

/// The first process: silent on its prompt and on the resume of the first silence.
fn twice_silent() -> Script {
    script("s-1", Load::NotOffered, vec![silent(), silent()])
}

/// What the first process saw in every test of a second silence: the prompt, the cancel, the one resume of the same session, the cancel.
fn first_process_saw_two_silences(ran: &Ran) {
    assert_eq!(
        ran.methods(0),
        [
            "initialize",
            "session/new",
            "session/prompt",
            "session/cancel",
            "session/prompt",
            "session/cancel"
        ],
        "{:?}",
        ran.kinds()
    );
    assert_eq!(ran.prompts(0), [PROMPT, RESUME_PROMPT_INTERRUPTED]);
}

/// The fresh session after a silence: one `new-session` event and one `freshSessions` row, both with trigger `harness`, reason `silence`
/// and the process restarted, and no question.
fn a_fresh_session_after_the_silence(ran: &Ran) {
    first_process_saw_two_silences(ran);
    assert_eq!(ran.procs.len(), 2, "the engine was restarted once");
    assert!(ran.progress("needs-input").is_empty(), "{:?}", ran.kinds());
    let ns = ran.progress("new-session");
    assert_eq!(ns.len(), 1, "{:?}", ran.kinds());
    assert_eq!(ns[0]["trigger"], "harness");
    assert_eq!(ns[0]["reason"], "silence");
    assert_eq!(ns[0]["restartedProcess"], true);
    assert_eq!(ran.end.fresh_sessions.len(), 1);
    let row = &ran.end.fresh_sessions[0];
    assert_eq!(row.trigger, "harness");
    assert_eq!(row.reason, "silence");
    assert!(row.restarted_process);
    assert!(ran.notifies("session_loaded").is_empty());
    assert_eq!(ran.end.session_id.as_deref(), Some("s-2"));
    assert_eq!(ran.outcome(), DirectOutcome::ReportedDone);
}

/// The question after a second silence, as today: reason `silence`, no continue, a new session or the end.
fn asks_as_today(ran: &Ran) {
    let q = ran.progress("needs-input");
    assert_eq!(q.len(), 1, "{:?}", ran.kinds());
    assert_eq!(q[0]["reason"], "silence", "{}", q[0]);
    assert_eq!(q[0]["canContinue"], false);
    assert_eq!(
        q[0]["options"],
        json!(["new_session_with_prompt", "finish"])
    );
    assert_eq!(ran.outcome(), DirectOutcome::StoppedSilence);
}

/// The second silence with the automatic session left: the engine is restarted, the new process offers `loadSession` and loads the
/// session the first process had. No `session/new` in it, the next prompt is the resume sentence, one `session_loaded` notice that names
/// the silence, no question, no fresh session, and the run ends with the engine's done.
#[tokio::test(start_paused = true)]
async fn i277s_a_second_silence_restarts_the_engine_and_loads_its_saved_session() {
    let ran = run(
        twice_silent(),
        vec![script(
            "s-2",
            Load::Serves,
            vec![done("Added percent_change.")],
        )],
        1,
        None,
    )
    .await;
    first_process_saw_two_silences(&ran);
    assert_eq!(
        ran.procs.len(),
        2,
        "the engine was restarted once: {:?}",
        ran.kinds()
    );
    assert_eq!(
        ran.methods(1),
        ["initialize", "session/load", "session/prompt"],
        "no session/new in the restarted process"
    );
    let load = ran.procs[1]
        .lock()
        .unwrap()
        .iter()
        .find(|m| m["method"] == "session/load")
        .cloned()
        .unwrap();
    assert_eq!(load["params"]["sessionId"], "s-1", "{load}");
    assert_eq!(ran.prompts(1), [RESUME_PROMPT_INTERRUPTED]);
    assert!(ran.progress("needs-input").is_empty(), "{:?}", ran.kinds());
    assert!(ran.progress("new-session").is_empty(), "{:?}", ran.kinds());
    assert!(ran.end.fresh_sessions.is_empty());
    let said = ran.notifies("session_loaded");
    assert_eq!(said.len(), 1, "{:?}", ran.kinds());
    assert_eq!(said[0]["detail"], SILENCE_LOADED);
    assert_eq!(ran.end.session_id.as_deref(), Some("s-1"));
    assert_eq!(ran.outcome(), DirectOutcome::ReportedDone);
}

/// The restarted process offers `loadSession` and refuses the load: today's fresh session on that process, with reason `silence`.
#[tokio::test(start_paused = true)]
async fn i277s_a_refused_load_after_a_silence_gives_a_fresh_session() {
    let ran = run(
        twice_silent(),
        vec![script(
            "s-2",
            Load::Refuses,
            vec![done("Added percent_change.")],
        )],
        1,
        None,
    )
    .await;
    a_fresh_session_after_the_silence(&ran);
    assert_eq!(
        ran.methods(1),
        [
            "initialize",
            "session/load",
            "session/new",
            "session/prompt"
        ]
    );
}

/// The restarted process offers no `loadSession`: no load is tried, and today's fresh session starts with reason `silence`.
#[tokio::test(start_paused = true)]
async fn i277s_an_engine_that_offers_no_load_after_a_silence_gets_a_fresh_session() {
    let ran = run(
        twice_silent(),
        vec![script(
            "s-2",
            Load::NotOffered,
            vec![done("Added percent_change.")],
        )],
        1,
        None,
    )
    .await;
    a_fresh_session_after_the_silence(&ran);
    assert_eq!(
        ran.methods(1),
        ["initialize", "session/new", "session/prompt"]
    );
}

/// With no automatic session (`AGENTD_DIRECT_AUTO_SESSIONS_MAX=0`), the second silence asks as today and restarts nothing.
#[tokio::test(start_paused = true)]
async fn i277s_with_no_automatic_session_the_second_silence_asks_as_today() {
    let ran = run(
        twice_silent(),
        vec![script("s-2", Load::Serves, vec![done("unused")])],
        0,
        None,
    )
    .await;
    first_process_saw_two_silences(&ran);
    asks_as_today(&ran);
    assert_eq!(ran.procs.len(), 1, "no restart");
    assert!(ran.progress("new-session").is_empty());
}

/// The ask path lists both stalled tries too: with no automatic session the second silence asks, and the record shows the stalled prompt
/// and the stalled resume of the first silence, as the restart path does.
#[tokio::test(start_paused = true)]
async fn i277s_the_ask_after_the_second_silence_lists_both_stalled_tries() {
    let ran = run(
        twice_silent(),
        vec![script("s-2", Load::Serves, vec![done("unused")])],
        0,
        None,
    )
    .await;
    asks_as_today(&ran);
    let silence = Some("silence".to_string());
    let got = attempts(&ran);
    assert_eq!(
        got.iter().filter(|a| a.2 == silence).count(),
        2,
        "TRIGGER PRESENT: the stalled resume of the second silence is not listed on the ask path: {got:?}"
    );
    assert_eq!(
        got[..2],
        [
            (
                1,
                DirectAttemptKind::Prompt,
                silence.clone(),
                DirectAttemptResult::ProviderError
            ),
            (
                2,
                DirectAttemptKind::Resume,
                silence,
                DirectAttemptResult::ProviderError
            ),
        ],
        "{got:?}"
    );
}

/// An engine death used the automatic session first (its restart, a fresh session); the second silence of the new process then asks as
/// today and restarts nothing more.
#[tokio::test(start_paused = true)]
async fn i277s_after_an_engine_death_used_the_automatic_session_the_second_silence_asks() {
    let ran = run(
        script(
            "s-1",
            Load::NotOffered,
            vec![vec![chunk("working"), Step::Die]],
        ),
        vec![
            script("s-2", Load::NotOffered, vec![silent(), silent()]),
            script("s-3", Load::Serves, vec![done("unused")]),
        ],
        1,
        None,
    )
    .await;
    asks_as_today(&ran);
    assert_eq!(ran.procs.len(), 2, "only the restart after the death");
    let ns = ran.progress("new-session");
    assert_eq!(ns.len(), 1, "{:?}", ran.kinds());
    assert_eq!(ns[0]["reason"], "engine_died");
    let p = ran.prompts(1);
    assert_eq!(p.len(), 2, "{p:?}");
    assert_eq!(p[1], RESUME_PROMPT_INTERRUPTED);
}

/// The first silence still resumes the same session once with the resume sentence and restarts nothing (a guard of what stays).
#[tokio::test(start_paused = true)]
async fn i277s_the_first_silence_still_resumes_the_same_session_and_restarts_nothing() {
    let ran = run(
        script(
            "s-1",
            Load::Serves,
            vec![silent(), done("Added percent_change.")],
        ),
        vec![script("s-2", Load::Serves, vec![done("unused")])],
        1,
        None,
    )
    .await;
    assert_eq!(ran.procs.len(), 1, "no restart");
    assert_eq!(
        ran.methods(0),
        [
            "initialize",
            "session/new",
            "session/prompt",
            "session/cancel",
            "session/prompt"
        ]
    );
    assert_eq!(ran.prompts(0), [PROMPT, RESUME_PROMPT_INTERRUPTED]);
    let sent = ran.procs[0].lock().unwrap().clone();
    assert_eq!(sent[4]["params"]["sessionId"], "s-1");
    assert!(ran.progress("new-session").is_empty());
    assert!(ran.notifies("session_loaded").is_empty());
    assert!(ran.end.fresh_sessions.is_empty());
    assert_eq!(ran.outcome(), DirectOutcome::ReportedDone);
}

/// A silence on the restarted process asks at once: the one resume of the run is used and so is the automatic session, so there is no
/// second resume and no second restart.
#[tokio::test(start_paused = true)]
async fn i277s_a_silence_on_the_restarted_process_asks_at_once() {
    let ran = run(
        twice_silent(),
        vec![
            script("s-2", Load::Serves, vec![silent(), done("unused")]),
            script("s-3", Load::Serves, vec![done("unused")]),
        ],
        1,
        None,
    )
    .await;
    first_process_saw_two_silences(&ran);
    assert_eq!(ran.procs.len(), 2, "one restart only: {:?}", ran.kinds());
    assert_eq!(
        ran.prompts(1),
        [RESUME_PROMPT_INTERRUPTED],
        "no second resume"
    );
    assert_eq!(ran.notifies("session_loaded").len(), 1);
    asks_as_today(&ran);
}

/// The person's cancel while the resumed session is silent stops the run as before, with no restart.
#[tokio::test(start_paused = true)]
async fn i277s_a_persons_cancel_during_the_silence_stops_the_run_without_a_restart() {
    let ran = run(
        twice_silent(),
        vec![script("s-2", Load::Serves, vec![done("unused")])],
        1,
        // The first silence ends at 100 s; the engine is back with a word at 150 s, so the resume's silence ends near 250 s: the cancel
        // comes between them.
        Some(2 * SILENCE_S - SILENCE_S / 5),
    )
    .await;
    assert_eq!(
        ran.outcome(),
        DirectOutcome::StoppedByUser,
        "{:?}",
        ran.kinds()
    );
    assert_eq!(ran.procs.len(), 1, "no restart");
    assert!(ran.progress("needs-input").is_empty(), "{:?}", ran.kinds());
    assert!(ran.progress("new-session").is_empty());
}

/// The attempts of the run, as `summary.json` lists them: number, kind, retry class and result.
fn attempts(ran: &Ran) -> Vec<(u32, DirectAttemptKind, Option<String>, DirectAttemptResult)> {
    ran.end
        .attempts
        .iter()
        .map(|a| (a.n, a.kind, a.retry_class.clone(), a.result))
        .collect()
}

/// The stalled resume of the first silence is listed before the restart, as the stalled prompt is before the resume: the record of the run
/// and the digest of a fresh session show both silences.
#[tokio::test(start_paused = true)]
async fn i277s_both_stalled_tries_are_listed_before_a_restart_that_loads() {
    let ran = run(
        twice_silent(),
        vec![script(
            "s-2",
            Load::Serves,
            vec![done("Added percent_change.")],
        )],
        1,
        None,
    )
    .await;
    let silence = Some("silence".to_string());
    assert_eq!(
        attempts(&ran),
        [
            (
                1,
                DirectAttemptKind::Prompt,
                silence.clone(),
                DirectAttemptResult::ProviderError
            ),
            (
                2,
                DirectAttemptKind::Resume,
                silence,
                DirectAttemptResult::ProviderError
            ),
            (3, DirectAttemptKind::Resume, None, DirectAttemptResult::Ok),
        ]
    );
}

/// The same before a fresh session: the second stalled try is listed, and the fresh session's first prompt is the next attempt.
#[tokio::test(start_paused = true)]
async fn i277s_both_stalled_tries_are_listed_before_a_fresh_session() {
    let ran = run(
        twice_silent(),
        vec![script(
            "s-2",
            Load::NotOffered,
            vec![done("Added percent_change.")],
        )],
        1,
        None,
    )
    .await;
    let got = attempts(&ran);
    assert_eq!(got.len(), 3, "{got:?}");
    assert_eq!(got[1].1, DirectAttemptKind::Resume);
    assert_eq!(got[1].2.as_deref(), Some("silence"), "{got:?}");
    assert_eq!(got[2].1, DirectAttemptKind::FreshSession, "{got:?}");
    assert_eq!(ran.end.fresh_sessions[0].at_attempt, 3);
}

fn silence_stop() -> Classified {
    Classified {
        outcome: DirectOutcome::StoppedSilence,
        turn_outcome: TurnOutcome::Failed,
        detail: Some("provider stall: no engine output for 900 s".into()),
        fault_hint: None,
    }
}

/// The rule itself: a silence that reaches `assess` is the automatic restart while a session is left and the run has time; with no time
/// left nothing restarts.
#[test]
fn i277s_assess_restarts_a_silence_only_with_time_left() {
    let f = AssessFacts::default();
    let st = RunInputState::default();
    assert_eq!(
        assess(
            &silence_stop(),
            &f,
            &st,
            &policy(1),
            Duration::from_secs(27_000)
        ),
        Assessment::Auto(AutoStage {
            reason: NeedsInputReason::Silence,
            restart_process: true
        })
    );
    assert_eq!(
        assess(&silence_stop(), &f, &st, &policy(1), Duration::ZERO),
        Assessment::Finish
    );
}
