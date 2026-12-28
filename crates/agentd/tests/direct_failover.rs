//! The second slice of provider failover over in-memory streams with a scripted engine and a paused clock: after the
//! resumes on the user's model are spent, agentd switches the SAME engine session to the next route (`session/set_config_option`),
//! records the switch, waits and probes when every route has failed, returns to the preferred route when it may, and stops at the
//! user's cancel. The decisions themselves are pinned in `direct_ladder.rs`; here the wire and the records.
#![allow(clippy::unwrap_used)]

use agentd::acp::{AcpClient, Activity};
use agentd::direct::classify::classify;
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::{DriverEnd, NoProbe, PromptPlan, run_direct_prompt};
use agentd::direct::failover::{
    FailoverPlan, FailoverRecord, OUTAGE_NOTICE_AFTER_S, ProbeAnswer, Route, RouteProbe,
};
use agentd::direct::hooks::{DirectHook, Event, Hooks, LadderEvent, TurnEnd, TurnVote};
use agentd::direct::retry::{
    RESUME_PROMPT, RESUME_PROMPT_INTERRUPTED, RetryPolicy, prompt_with_retry,
    prompt_with_retry_from,
};
use agentd::events::{EventRecorder, TurnControls};
use harness_protocol::api::internal::PendingControl;
use harness_protocol::direct::{
    DirectAttemptKind, DirectAttemptResult, DirectOutcome, DirectSwitchKind,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub(crate) const OPUS_US: &str = "us.anthropic.claude-opus-5-5";
pub(crate) const OPUS_GLOBAL: &str = "global.anthropic.claude-opus-5-5";
const SONNET_GLOBAL: &str = "global.anthropic.claude-sonnet-5-5";
const SOL_US: &str = "us.openai.gpt-6.1-sol";
const TOP: &str = "/mnt/workspace/run1/direct/repo";
const PROMPT: &str = "Add percent_change with tests";

#[derive(Clone, Debug)]
pub(crate) enum Step {
    Update(Value),
    Finish,
    /// The prompt's response is a JSON-RPC error with `data`.
    Fail(&'static str, Value),
    /// The prompt's response is `cancelled`, though nobody asked: Cline ending the run itself.
    Cancelled,
    /// The prompt's response is this stop reason.
    Stop(&'static str),
    /// The engine does nothing for this many seconds (the clock is paused: it only moves time).
    Pause(u64),
    /// The engine never answers this prompt.
    Hang,
    /// The engine ends its output: a closed pipe.
    Close,
}

pub(crate) fn say(text: &str) -> Step {
    Step::Update(
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
    )
}

/// 503 from the provider: a transient failure.
fn transient() -> Vec<Step> {
    vec![Step::Fail(
        "Internal error: Service unavailable",
        json!({"isRetryable": true, "statusCode": 503, "errorName": "ServiceUnavailableException"}),
    )]
}

/// The provider refuses the route itself.
fn unavailable() -> Vec<Step> {
    vec![Step::Fail(
        "Internal error: The provided model identifier is invalid.",
        json!({"statusCode": 400, "errorName": "ValidationException", "isRetryable": false}),
    )]
}

/// A request the provider refuses: permanent.
fn permanent() -> Vec<Step> {
    vec![Step::Fail(
        "Internal error: Malformed input request",
        json!({"statusCode": 400, "errorName": "ValidationException", "isRetryable": false}),
    )]
}

pub(crate) fn done(text: &str) -> Vec<Step> {
    vec![say(text), Step::Finish]
}

/// How the engine answers `session/set_config_option`.
#[derive(Clone, Debug, Default)]
pub(crate) enum Setting {
    /// Accept every id and report it back.
    #[default]
    Accept,
    /// Refuse the ids in the list with an error; accept the rest.
    Refuse(Vec<&'static str>),
    /// Accept, but report the first model the session had.
    Mismatch,
    /// Never answer.
    Silent,
}

pub(crate) struct Script {
    prompts: Vec<Vec<Step>>,
    pub(crate) setting: Setting,
}

impl Script {
    pub(crate) fn new(prompts: Vec<Vec<Step>>) -> Self {
        Self {
            prompts,
            setting: Setting::Accept,
        }
    }
}

pub(crate) type Client = AcpClient<tokio::io::DuplexStream, tokio::io::DuplexStream>;
/// `(method, params)` of every message the engine received, and `(prompt text, model the session was on)` of every prompt.
pub(crate) type Wire = Arc<Mutex<Vec<(String, Value)>>>;
pub(crate) type Prompts = Arc<Mutex<Vec<(String, String)>>>;

fn frame(v: Value) -> String {
    format!("{v}\n")
}

pub(crate) fn engine(script: Script, first_model: &'static str) -> (Client, Wire, Prompts) {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let wire: Wire = Arc::default();
    let prompts: Prompts = Arc::default();
    let (seen, seen_prompts) = (wire.clone(), prompts.clone());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        while let Ok(Some(raw)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&raw).unwrap();
            seen.lock().unwrap().push((
                msg["method"].as_str().unwrap_or_default().to_string(),
                msg["params"].clone(),
            ));
            let _ = tx.send(msg);
        }
    });
    tokio::spawn(async move {
        let mut current = first_model.to_string();
        let mut prompt_no = 0usize;
        while let Some(msg) = rx.recv().await {
            let id = msg.get("id").cloned();
            let reply = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
            let options = |m: &str| json!([{"id": "model", "currentValue": m, "options": []}]);
            match msg["method"].as_str().unwrap_or_default() {
                "initialize" => out
                    .write_all(frame(reply(json!({"protocolVersion": 1, "agentInfo": {"name": "scripted", "version": "9.9.9"}}))).as_bytes())
                    .await
                    .unwrap(),
                "session/new" => out
                    .write_all(frame(reply(json!({"sessionId": "s-1", "configOptions": options(&current)}))).as_bytes())
                    .await
                    .unwrap(),
                "session/set_config_option" => {
                    let want = msg["params"]["value"].as_str().unwrap_or_default().to_string();
                    match &script.setting {
                        Setting::Silent => {}
                        Setting::Refuse(ids) if ids.contains(&want.as_str()) => out
                            .write_all(frame(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": format!("Model \"{want}\" cannot be routed")}})).as_bytes())
                            .await
                            .unwrap(),
                        Setting::Mismatch => out
                            .write_all(frame(reply(json!({"configOptions": options(&current)}))).as_bytes())
                            .await
                            .unwrap(),
                        _ => {
                            current = want;
                            out.write_all(frame(reply(json!({"configOptions": options(&current)}))).as_bytes())
                                .await
                                .unwrap();
                        }
                    }
                }
                "session/prompt" => {
                    let text = msg["params"]["prompt"][0]["text"].as_str().unwrap_or_default().to_string();
                    seen_prompts.lock().unwrap().push((text, current.clone()));
                    let steps = script.prompts.get(prompt_no).cloned().unwrap_or_else(|| done("Done."));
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
                            Step::Fail(message, data) => out
                                .write_all(frame(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": message, "data": data}})).as_bytes())
                                .await
                                .unwrap(),
                            Step::Cancelled => out
                                .write_all(frame(reply(json!({"stopReason": "cancelled"}))).as_bytes())
                                .await
                                .unwrap(),
                            Step::Stop(reason) => out
                                .write_all(frame(reply(json!({"stopReason": reason}))).as_bytes())
                                .await
                                .unwrap(),
                            Step::Pause(secs) => tokio::time::sleep(Duration::from_secs(secs)).await,
                            Step::Hang => std::future::pending::<()>().await,
                            Step::Close => return,
                        }
                        out.flush().await.unwrap();
                    }
                }
                _ => {}
            }
            out.flush().await.unwrap();
        }
    });
    (AcpClient::new(client_r, client_w), wire, prompts)
}

fn route(id: &str) -> Route {
    Route {
        id: id.into(),
        region: "us-east-1".into(),
        context_tokens: 1_000_000,
        max_output_tokens: 128_000,
    }
}

/// Opus us (the user's), Opus global, Sonnet global, Sol us.
pub(crate) fn four() -> Vec<Route> {
    vec![
        route(OPUS_US),
        route(OPUS_GLOBAL),
        route(SONNET_GLOBAL),
        route(SOL_US),
    ]
}

/// The plan with no vendor on the Region rule's list.
fn without_region_rule(mut f: FailoverPlan) -> FailoverPlan {
    f.region_bound_vendors.clear();
    f
}

pub(crate) fn plan(routes: Vec<Route>) -> PromptPlan {
    PromptPlan {
        cwd: TOP.into(),
        engine: "cline".into(),
        model: OPUS_US.into(),
        prompt: PROMPT.into(),
        nudge: None,
        cancel: None,
        timeout: Duration::from_secs(27_900),
        silence: Duration::from_secs(900),
        retry: RetryPolicy::new(3, Duration::from_secs(5)),
        failover: Some(FailoverPlan::new(routes)),
        engine_stop_resumes: 1,
    }
}

pub(crate) struct Run {
    pub(crate) end: DriverEnd,
    wire: Wire,
    prompts: Prompts,
    rec: Arc<EventRecorder>,
}

pub(crate) async fn drive(
    script: Script,
    plan: PromptPlan,
    controls: Option<Arc<TurnControls>>,
) -> Run {
    drive_with(script, plan, controls, Hooks::none()).await
}

pub(crate) async fn drive_with(
    script: Script,
    plan: PromptPlan,
    controls: Option<Arc<TurnControls>>,
    hooks: Hooks,
) -> Run {
    let (client, wire, prompts) = engine(script, OPUS_US);
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    if let Some(c) = &controls {
        client = client.with_cancel(c.subscribe(), Duration::from_secs(10));
    }
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec.clone()).with_hooks(hooks);
    let end = run_direct_prompt(&mut client, &mut collector, &activity, &plan, &NoProbe).await;
    Run {
        end,
        wire,
        prompts,
        rec,
    }
}

/// The minutes an outage notice says (its one-line text: "Every model route has been down for N minutes. ...").
fn minutes_in(notice: &Value) -> u64 {
    let text = notice["text"].as_str().unwrap();
    text.split_whitespace()
        .zip(text.split_whitespace().skip(1))
        .find(|(_, unit)| unit.starts_with("minutes"))
        .and_then(|(n, _)| n.parse().ok())
        .unwrap_or_else(|| panic!("no minutes in {text:?}"))
}

pub(crate) fn events_of(run: &Run, kind: &str) -> Vec<Value> {
    run.rec
        .drain()
        .into_iter()
        .filter_map(|e| match e.payload {
            harness_protocol::envelope::Payload::Inline { value } if value["kind"] == kind => {
                Some(value)
            }
            _ => None,
        })
        .collect()
}

pub(crate) fn models_by_prompt(run: &Run) -> Vec<String> {
    run.prompts
        .lock()
        .unwrap()
        .iter()
        .map(|(_, m)| m.clone())
        .collect()
}

pub(crate) fn texts(run: &Run) -> Vec<String> {
    run.prompts
        .lock()
        .unwrap()
        .iter()
        .map(|(t, _)| t.clone())
        .collect()
}

pub(crate) fn set_calls(run: &Run) -> Vec<String> {
    run.wire
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m == "session/set_config_option")
        .map(|(_, p)| p["value"].as_str().unwrap().to_string())
        .collect()
}

// ---- the route switch ------------------------------------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn after_the_resumes_on_the_model_the_engine_is_switched_to_the_other_profile_and_the_work_goes_on()
 {
    // The user's prompt and three resumes fail; the fifth submission is on the global profile of the same model.
    let script = Script::new(vec![
        transient(),
        transient(),
        transient(),
        transient(),
        done("All done."),
    ]);
    let run = drive(script, plan(four()), None).await;
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert_eq!(run.end.raw.message, "All done.");
    assert_eq!(
        models_by_prompt(&run),
        [OPUS_US, OPUS_US, OPUS_US, OPUS_US, OPUS_GLOBAL],
        "the model of each submission"
    );
    assert_eq!(
        set_calls(&run),
        [OPUS_GLOBAL],
        "one switch, on the same session"
    );
    assert_eq!(
        texts(&run).last().map(String::as_str),
        Some(RESUME_PROMPT),
        "a switch sends the same fixed sentence a retry sends"
    );
    let methods: Vec<String> = run
        .wire
        .lock()
        .unwrap()
        .iter()
        .map(|(m, _)| m.clone())
        .collect();
    assert_eq!(
        methods.iter().filter(|m| *m == "session/new").count(),
        1,
        "no second session"
    );
    // The records.
    assert_eq!(run.end.switches.len(), 1);
    let sw = &run.end.switches[0];
    assert_eq!(
        (sw.n, sw.from.as_str(), sw.to.as_str()),
        (1, OPUS_US, OPUS_GLOBAL)
    );
    assert_eq!(sw.kind, DirectSwitchKind::Route);
    assert_eq!(sw.class, "transient");
    assert!(
        sw.detail
            .as_deref()
            .unwrap()
            .contains("Service unavailable")
    );
    assert_eq!(run.end.final_model.as_deref(), Some(OPUS_GLOBAL));
    let note = run.end.failover.as_ref().unwrap();
    assert_eq!((note.routes, note.passes, note.probes), (4, 0, 0));
    assert_eq!(
        (
            note.effective_max_output_tokens,
            note.effective_context_tokens
        ),
        (128_000, 1_000_000)
    );
    let a = &run.end.attempts;
    assert_eq!(a.len(), 5);
    assert_eq!(a[0].model_id.as_deref(), Some(OPUS_US));
    assert_eq!(a[4].model_id.as_deref(), Some(OPUS_GLOBAL));
}

#[tokio::test(start_paused = true)]
async fn each_switch_is_one_turn_progress_event() {
    let script = Script::new(vec![
        transient(),
        transient(),
        transient(),
        transient(),
        done("ok"),
    ]);
    let run = drive(script, plan(four()), None).await;
    let events = events_of(&run, "provider-switch");
    assert_eq!(events.len(), 1);
    let e = &events[0];
    assert_eq!(
        (e["n"].as_u64(), e["from"].as_str(), e["to"].as_str()),
        (Some(1), Some(OPUS_US), Some(OPUS_GLOBAL))
    );
    assert_eq!(e["switchKind"], "route");
    assert_eq!(e["class"], "transient");
}

#[tokio::test(start_paused = true)]
async fn when_the_other_profile_fails_too_the_next_model_is_next() {
    // Four on the user's model, two on the global profile (the switch and one resume), then Sonnet answers.
    let script = Script::new(vec![
        transient(),
        transient(),
        transient(),
        transient(), // opus us
        transient(),
        transient(), // opus global
        done("Sonnet finished."),
    ]);
    let run = drive(script, plan(four()), None).await;
    assert_eq!(run.end.raw.message, "Sonnet finished.");
    assert_eq!(set_calls(&run), [OPUS_GLOBAL, SONNET_GLOBAL]);
    let kinds: Vec<DirectSwitchKind> = run.end.switches.iter().map(|s| s.kind).collect();
    assert_eq!(kinds, [DirectSwitchKind::Route, DirectSwitchKind::Model]);
    assert_eq!(run.end.final_model.as_deref(), Some(SONNET_GLOBAL));
    assert_eq!(
        models_by_prompt(&run).last().map(String::as_str),
        Some(SONNET_GLOBAL)
    );
}

#[tokio::test(start_paused = true)]
async fn a_route_the_provider_refuses_is_left_without_a_resume() {
    let script = Script::new(vec![unavailable(), done("On the other profile.")]);
    let run = drive(script, plan(four()), None).await;
    assert_eq!(run.end.raw.message, "On the other profile.");
    assert_eq!(
        models_by_prompt(&run),
        [OPUS_US, OPUS_GLOBAL],
        "no resume on the refused route"
    );
    assert_eq!(run.end.switches[0].class, "unavailable");
    let a = &run.end.attempts;
    assert_eq!(a[0].retry_class.as_deref(), Some("unavailable"));
}

#[tokio::test(start_paused = true)]
async fn a_failure_the_work_causes_is_not_answered_with_another_route() {
    // The output limit. Since issue 1151 a content filter moves the session to the vendor's next model (the i1151_ tests).
    let script = Script::new(vec![vec![Step::Fail(
        "Internal error: Model reached the maximum output token limit before completing the turn",
        json!({"isRetryable": true}),
    )]]);
    let run = drive(script, plan(four()), None).await;
    assert!(set_calls(&run).is_empty());
    assert_eq!(texts(&run).len(), 1);
    assert!(run.end.switches.is_empty());
    assert_ne!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
}

#[tokio::test(start_paused = true)]
async fn a_permanent_failure_on_the_model_gets_one_resume_then_the_switch() {
    let script = Script::new(vec![permanent(), permanent(), done("fine")]);
    let run = drive(script, plan(four()), None).await;
    assert_eq!(models_by_prompt(&run), [OPUS_US, OPUS_US, OPUS_GLOBAL]);
    assert_eq!(run.end.switches[0].class, "permanent");
}

#[tokio::test(start_paused = true)]
async fn a_permanent_failure_right_after_a_switch_leaves_that_route_for_good() {
    // The global profile refuses its first submission as invalid: it is out, and Sonnet is next.
    let script = Script::new(vec![unavailable(), permanent(), done("Sonnet.")]);
    let run = drive(script, plan(four()), None).await;
    assert_eq!(
        models_by_prompt(&run),
        [OPUS_US, OPUS_GLOBAL, SONNET_GLOBAL]
    );
    assert_eq!(set_calls(&run), [OPUS_GLOBAL, SONNET_GLOBAL]);
}

#[tokio::test(start_paused = true)]
async fn a_switch_the_engine_refuses_counts_for_nothing_and_the_next_route_is_asked() {
    let mut script = Script::new(vec![unavailable(), done("Sonnet.")]);
    script.setting = Setting::Refuse(vec![OPUS_GLOBAL]);
    let run = drive(script, plan(four()), None).await;
    assert_eq!(
        set_calls(&run),
        [OPUS_GLOBAL, SONNET_GLOBAL],
        "the refused id was asked once, then the next"
    );
    assert_eq!(
        run.end.switches.len(),
        1,
        "only a confirmed switch is listed"
    );
    assert_eq!(run.end.switches[0].to, SONNET_GLOBAL);
    assert_eq!(models_by_prompt(&run), [OPUS_US, SONNET_GLOBAL]);
}

#[tokio::test(start_paused = true)]
async fn an_engine_that_reports_another_model_after_a_switch_has_refused_it() {
    let mut script = Script::new(vec![
        unavailable(),
        unavailable(),
        unavailable(),
        unavailable(),
    ]);
    script.setting = Setting::Mismatch;
    let mut p = plan(four());
    // One pass is enough to see the outcome: the wait after it is long, so cap the run.
    p.timeout = Duration::from_secs(40);
    let run = drive(script, p, None).await;
    assert!(run.end.switches.is_empty(), "no switch was confirmed");
    assert_eq!(set_calls(&run).len(), 3, "each other route was asked once");
}

#[tokio::test(start_paused = true)]
async fn an_engine_that_never_answers_a_switch_is_waited_for_no_longer_than_the_timeout() {
    let mut script = Script::new(vec![unavailable()]);
    script.setting = Setting::Silent;
    let mut p = plan(four());
    p.failover.as_mut().unwrap().switch_timeout = Duration::from_secs(10);
    p.timeout = Duration::from_secs(60);
    let t0 = tokio::time::Instant::now();
    let run = drive(script, p, None).await;
    assert!(t0.elapsed() < Duration::from_secs(120));
    assert!(run.end.switches.is_empty());
}

// ---- the run with one route stays what it was ------------------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_run_with_no_routes_after_the_model_retries_and_stops_as_in_the_first_slice() {
    let script = Script::new(vec![transient(), transient(), transient(), transient()]);
    let mut p = plan(vec![route(OPUS_US)]);
    p.failover = None;
    let run = drive(script, p, None).await;
    assert_eq!(texts(&run).len(), 4);
    assert!(set_calls(&run).is_empty());
    assert!(
        run.end.switches.is_empty() && run.end.failover.is_none() && run.end.final_model.is_none()
    );
    assert!(run.end.attempts.iter().all(|a| a.model_id.is_none()));
}

// ---- every route down: wait, probe, begin again ----------------------------------------------------------------------------------

/// Every submission on every route fails once; the preferred route answers on the second pass.
pub(crate) fn all_fail_then(n_fail: usize, then: &str) -> Script {
    let mut p = Vec::new();
    for _ in 0..n_fail {
        p.extend(std::iter::once(transient()));
    }
    p.push(done(then));
    Script::new(p)
}

#[tokio::test(start_paused = true)]
async fn when_every_route_has_failed_the_run_waits_and_begins_again_at_the_model_the_user_chose() {
    // 4 submissions on the user's model, then 2 each on the other three routes = 10 failures; the 11th (the next pass) works.
    let script = all_fail_then(10, "Back on the preferred route.");
    let t0 = tokio::time::Instant::now();
    let run = drive(script, plan(four()), None).await;
    assert_eq!(run.end.raw.message, "Back on the preferred route.");
    assert_eq!(
        models_by_prompt(&run).last().map(String::as_str),
        Some(OPUS_US)
    );
    let note = run.end.failover.as_ref().unwrap();
    assert_eq!(note.passes, 1);
    assert!(note.waited_s >= 30, "waited {}", note.waited_s);
    assert!(t0.elapsed() >= Duration::from_secs(30));
    let waits = events_of(&run, "provider-wait");
    assert_eq!(waits.len(), 1);
    assert_eq!(waits[0]["pass"], 1);
    // The way back is a switch to the preferred route, recorded as a return.
    assert_eq!(
        run.end.switches.last().unwrap().kind,
        DirectSwitchKind::Return
    );
    assert_eq!(run.end.final_model.as_deref(), Some(OPUS_US));
}

#[tokio::test(start_paused = true)]
async fn a_long_outage_is_waited_through_without_the_silence_watchdog_ending_the_run() {
    // 2 outages' worth of failures: the waits add up to more than the 900 s silence limit.
    let mut script = all_fail_then(10, "ignored");
    // The second pass fails again on every route too (10 more), then works: waits of 30 and 45 s plus the resumes' own.
    script.prompts.truncate(10);
    for _ in 0..10 {
        script.prompts.push(transient());
    }
    script.prompts.push(done("After a long outage."));
    let mut p = plan(four());
    let f = p.failover.as_mut().unwrap();
    f.wait_base = Duration::from_secs(400);
    f.wait_cap = Duration::from_secs(600);
    f.wait_slice = Duration::from_secs(30);
    let run = drive(script, p, None).await;
    assert_eq!(run.end.raw.message, "After a long outage.");
    assert!(run.end.failover.as_ref().unwrap().waited_s > 900);
    let outage = events_of(&run, "provider-outage");
    assert_eq!(outage.len(), 1, "the alarm is sent once per stretch");
}

#[tokio::test(start_paused = true)]
async fn the_run_deadline_ends_a_wait_with_every_route_down() {
    let script = all_fail_then(100, "never");
    let mut p = plan(four());
    p.timeout = Duration::from_secs(400);
    let run = drive(script, p, None).await;
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedTimeout
    );
}

#[tokio::test(start_paused = true)]
async fn the_users_cancel_ends_a_wait_with_every_route_down() {
    let (controls, _) = TurnControls::new();
    let script = all_fail_then(100, "never");
    let mut p = plan(four());
    p.cancel = Some(controls.subscribe());
    let c = controls.clone();
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(100)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    let run = drive(script, p, Some(controls)).await;
    canceller.await.unwrap();
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::StoppedByUser);
}

// ---- probes ---------------------------------------------------------------------------------------------------------------------

#[derive(Debug)]
struct Probes {
    answers: Mutex<BTreeMap<String, VecDeque<ProbeAnswer>>>,
    asked: Mutex<Vec<String>>,
}

impl Probes {
    fn new(pairs: &[(&str, Vec<ProbeAnswer>)]) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(
                pairs
                    .iter()
                    .map(|(id, a)| (id.to_string(), a.iter().cloned().collect()))
                    .collect(),
            ),
            asked: Mutex::default(),
        })
    }
}

impl RouteProbe for Probes {
    fn probe<'a>(
        &'a self,
        route: &'a Route,
    ) -> Pin<Box<dyn Future<Output = ProbeAnswer> + Send + 'a>> {
        Box::pin(async move {
            self.asked.lock().unwrap().push(route.id.clone());
            let mut all = self.answers.lock().unwrap();
            let q = all.entry(route.id.clone()).or_default();
            if q.len() > 1 {
                q.pop_front().unwrap()
            } else {
                q.front()
                    .cloned()
                    .unwrap_or(ProbeAnswer::Down("no script".into()))
            }
        })
    }
}

#[tokio::test(start_paused = true)]
async fn while_every_route_is_down_small_test_requests_pick_the_route_the_next_pass_begins_on() {
    // The preferred route and the other profile stay down; Sonnet answers the probe on the second round. No prompt reaches a fallback
    // route before its small test request is answered: the switch targets are probed first, found down and
    // skipped, the run waits, and the probe round finds Sonnet.
    let probes = Probes::new(&[
        (OPUS_US, vec![ProbeAnswer::Down("503".into())]),
        (OPUS_GLOBAL, vec![ProbeAnswer::Down("503".into())]),
        (
            SONNET_GLOBAL,
            vec![ProbeAnswer::Down("503".into()), ProbeAnswer::Healthy],
        ),
        (SOL_US, vec![ProbeAnswer::Down("429".into())]),
    ]);
    let script = all_fail_then(4, "On Sonnet after the probes.");
    let mut p = plan(four());
    p.failover = Some(FailoverPlan::new(four()).with_probe(probes.clone()));
    let run = drive(script, p, None).await;
    assert_eq!(run.end.raw.message, "On Sonnet after the probes.");
    assert_eq!(
        models_by_prompt(&run).last().map(String::as_str),
        Some(SONNET_GLOBAL)
    );
    assert_eq!(set_calls(&run), [SONNET_GLOBAL]);
    let note = run.end.failover.as_ref().unwrap();
    assert_eq!(
        *probes.asked.lock().unwrap(),
        [
            OPUS_GLOBAL,
            SONNET_GLOBAL,
            SOL_US,
            OPUS_US,
            OPUS_GLOBAL,
            SONNET_GLOBAL
        ]
        .map(String::from),
        "the three targets before any switch, then the round: three routes, the one that answered ends it"
    );
    assert_eq!(note.probes, 6);
    // No full-context prompt was sent while the routes were down: the four on the user's route and the one that worked.
    assert_eq!(texts(&run).len(), 5);
}

#[tokio::test(start_paused = true)]
async fn a_route_the_probe_finds_refused_is_not_asked_again_and_not_used() {
    let probes = Probes::new(&[
        (OPUS_US, vec![ProbeAnswer::Refused("403".into())]),
        (OPUS_GLOBAL, vec![ProbeAnswer::Healthy]),
        (SONNET_GLOBAL, vec![ProbeAnswer::Healthy]),
        (SOL_US, vec![ProbeAnswer::Healthy]),
    ]);
    let script = all_fail_then(10, "Used the other profile.");
    let mut p = plan(four());
    p.failover = Some(without_region_rule(
        FailoverPlan::new(four()).with_probe(probes.clone()),
    ));
    let run = drive(script, p, None).await;
    assert_eq!(
        models_by_prompt(&run).last().map(String::as_str),
        Some(OPUS_GLOBAL)
    );
    let asked = probes.asked.lock().unwrap();
    assert_eq!(
        asked.iter().filter(|id| id.as_str() == OPUS_US).count(),
        1,
        "asked once, found refused, out for the session: {asked:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn when_the_probes_find_every_route_refused_the_run_stops_with_the_provider_error() {
    let refused = |id: &'static str| (id, vec![ProbeAnswer::Refused("403".into())]);
    let probes = Probes::new(&[
        refused(OPUS_US),
        refused(OPUS_GLOBAL),
        refused(SONNET_GLOBAL),
        refused(SOL_US),
    ]);
    let script = all_fail_then(10, "never");
    let mut p = plan(four());
    p.failover = Some(FailoverPlan::new(four()).with_probe(probes));
    let run = drive(script, p, None).await;
    assert_ne!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert_eq!(
        texts(&run).len(),
        4,
        "the three targets were found refused before any prompt, and the user's route was found refused at the end"
    );
    assert!(set_calls(&run).is_empty());
}

// ---- the return to the preferred route -------------------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_fallback_that_fails_after_the_dwell_sends_the_run_back_to_the_model_the_user_chose() {
    // The preferred route fails 4 times; the other profile works for a long while (a 200 s sleep inside the prompt), then fails; the dwell
    // of 120 s since the preferred route's failure has passed, so the preferred route gets one submission.
    let mut slow_then_fail = vec![Step::Update(
        json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "run", "kind": "execute", "status": "pending"}),
    )];
    slow_then_fail.extend(transient());
    let script = Script::new(vec![
        transient(),
        transient(),
        transient(),
        transient(),                                    // opus us
        slow_then_fail,                                 // opus global fails after the work above
        transient(),                                    // its one resume
        done("Finished on the preferred route again."), // the return trial
    ]);
    let mut p = plan(four());
    p.failover.as_mut().unwrap().return_dwell = Duration::from_secs(1);
    let run = drive(script, p, None).await;
    assert_eq!(
        run.end.raw.message,
        "Finished on the preferred route again."
    );
    let kinds: Vec<DirectSwitchKind> = run.end.switches.iter().map(|s| s.kind).collect();
    assert_eq!(kinds, [DirectSwitchKind::Route, DirectSwitchKind::Return]);
    assert_eq!(run.end.final_model.as_deref(), Some(OPUS_US));
}

// ---- the summary's card sentence and limits --------------------------------------------------------------------------------------

#[test]
fn the_card_says_where_the_run_ran_and_after_how_many_switches() {
    use agentd::direct::summary::ran_on_sentence;
    assert_eq!(
        ran_on_sentence(SONNET_GLOBAL, 1),
        "Ran on global.anthropic.claude-sonnet-5-5 after 1 switch."
    );
    assert_eq!(
        ran_on_sentence(SONNET_GLOBAL, 3),
        "Ran on global.anthropic.claude-sonnet-5-5 after 3 switches."
    );
}

// ---- Cline's own stops are not provider failures -----------------------------------------------------------

/// A completed tool call, as Cline reports it: the call, then its update.
pub(crate) fn completed_call(id: &str, title: &str) -> Vec<Step> {
    vec![
        Step::Update(
            json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": "execute", "status": "pending"}),
        ),
        Step::Update(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed"}),
        ),
    ]
}

fn failed_call(id: &str, title: &str) -> Vec<Step> {
    vec![
        Step::Update(
            json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": "read", "status": "pending"}),
        ),
        Step::Update(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "failed"}),
        ),
    ]
}

/// Cline's loop guard from outside (run A12 of 2026-10-15): `n` completed calls with the same title, then `cancelled`.
pub(crate) fn loop_guard_stop(n: usize) -> Vec<Step> {
    let mut v = vec![Step::Pause(30)];
    for i in 0..n {
        v.extend(completed_call(
            &format!("c{i}"),
            "timeout 29s sh -c 'sleep 25; date -u'",
        ));
        v.push(Step::Pause(30));
    }
    v.push(Step::Cancelled);
    v
}

/// Cline's mistake limit from outside (live row A13-8): `n` failed calls with different titles, then `cancelled`.
fn mistake_stop(n: usize) -> Vec<Step> {
    let mut v = Vec::new();
    for i in 0..n {
        v.extend(failed_call(&format!("m{i}"), &format!("read file-{i}.txt")));
    }
    v.push(Step::Cancelled);
    v
}

fn engine_stop_attempts(run: &Run) -> Vec<(String, Option<String>)> {
    run.end
        .attempts
        .iter()
        .map(|a| (format!("{:?}", a.result), a.retry_class.clone()))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn the_loop_guard_of_cline_is_resumed_once_on_the_model_the_user_chose_and_never_switched() {
    // The A12 shape on a run with eight failover routes: every prompt ends `cancelled` after identical completed calls.
    let script = Script::new((0..6).map(|_| loop_guard_stop(5)).collect());
    let t0 = tokio::time::Instant::now();
    let run = drive(script, plan(four()), None).await;
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedEngineCancelled
    );
    assert_eq!(
        texts(&run),
        [PROMPT.to_string(), RESUME_PROMPT_INTERRUPTED.to_string()],
        "one resume, the sentence that does not name the provider"
    );
    assert_eq!(models_by_prompt(&run), [OPUS_US, OPUS_US]);
    assert!(
        set_calls(&run).is_empty(),
        "the engine was never asked to change model: {:?}",
        set_calls(&run)
    );
    assert!(run.end.switches.is_empty());
    assert_eq!(run.end.final_model, None);
    assert_eq!(
        engine_stop_attempts(&run),
        [
            (
                "EngineCancelled".to_string(),
                Some("engine_stop".to_string())
            ),
            (
                "EngineCancelled".to_string(),
                Some("engine_stop".to_string())
            ),
        ]
    );
    // Two attempts of 5 x 30 s plus one 5 s pause: nothing like the 24 minutes of the nine-model walk.
    assert!(
        t0.elapsed() < Duration::from_secs(2 * 6 * 30 + 20),
        "{:?}",
        t0.elapsed()
    );
    let note = run.end.failover.as_ref().unwrap();
    assert_eq!((note.passes, note.probes, note.waited_s), (0, 0, 0));
}

#[tokio::test(start_paused = true)]
async fn the_engine_stop_is_one_progress_event_with_its_shape_and_the_model_that_stayed() {
    let script = Script::new((0..3).map(|_| loop_guard_stop(5)).collect());
    let run = drive(script, plan(four()), None).await;
    let stops = events_of(&run, "engine-stop");
    assert_eq!(stops.len(), 1, "one resume, one event: {stops:?}");
    assert_eq!(stops[0]["hint"], "loop-guard");
    assert_eq!(stops[0]["attempt"], 1);
    assert_eq!(stops[0]["of"], 1);
    assert_eq!(stops[0]["backoffS"], 5);
    let detail = stops[0]["detail"].as_str().unwrap();
    assert!(
        detail.contains("5 identical tool calls in a row"),
        "{detail}"
    );
    assert!(
        detail.contains(OPUS_US),
        "the model that stayed is named: {detail}"
    );
    assert!(events_of(&run, "provider-switch").is_empty());
    assert!(events_of(&run, "provider-retry").is_empty());
    let a = run.end.attempts[0].detail.as_deref().unwrap();
    assert!(a.contains("no cancel request"), "{a}");
    assert!(a.contains("5 identical tool calls in a row"), "{a}");
    assert!(a.contains("model was not changed"), "{a}");
}

#[tokio::test(start_paused = true)]
async fn the_mistake_limit_of_cline_gets_the_same_treatment() {
    let script = Script::new((0..3).map(|_| mistake_stop(6)).collect());
    let run = drive(script, plan(four()), None).await;
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedEngineCancelled
    );
    assert_eq!(models_by_prompt(&run), [OPUS_US, OPUS_US]);
    assert!(set_calls(&run).is_empty());
    assert!(run.end.switches.is_empty());
    let stops = events_of(&run, "engine-stop");
    assert_eq!(stops[0]["hint"], "mistake-limit");
}

#[tokio::test(start_paused = true)]
async fn the_resume_after_a_stop_cline_chose_can_finish_the_work_on_the_same_model() {
    let mut script = Script::new(vec![loop_guard_stop(5), done("Finished after the nudge.")]);
    script.setting = Setting::Accept;
    let run = drive(script, plan(four()), None).await;
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert_eq!(run.end.raw.message, "Finished after the nudge.");
    assert_eq!(models_by_prompt(&run), [OPUS_US, OPUS_US]);
    assert!(set_calls(&run).is_empty());
    assert!(run.end.switches.is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_setting_at_zero_ends_the_run_at_the_first_stop_without_any_resume() {
    let script = Script::new(vec![loop_guard_stop(5), done("never")]);
    let mut p = plan(four());
    p.engine_stop_resumes = 0;
    let run = drive(script, p, None).await;
    assert_eq!(texts(&run), [PROMPT.to_string()]);
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedEngineCancelled
    );
    assert!(run.end.attempts.is_empty(), "a run with one try lists none");
    assert!(events_of(&run, "engine-stop").is_empty());
    assert!(set_calls(&run).is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_setting_allows_more_than_one_resume() {
    let script = Script::new((0..6).map(|_| loop_guard_stop(5)).collect());
    let mut p = plan(four());
    p.engine_stop_resumes = 2;
    let run = drive(script, p, None).await;
    assert_eq!(texts(&run).len(), 3);
    assert_eq!(models_by_prompt(&run), [OPUS_US, OPUS_US, OPUS_US]);
    let stops = events_of(&run, "engine-stop");
    assert_eq!(
        stops
            .iter()
            .map(|e| e["attempt"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(
        stops[1]["backoffS"], 10,
        "the wait doubles as the provider retry's does"
    );
}

#[tokio::test(start_paused = true)]
async fn an_engine_stop_on_a_fallback_route_stays_on_that_route_and_switches_nowhere() {
    // The preferred route fails 4 times (a real provider outage), the other profile takes over and Cline then stops itself there.
    let mut prompts = vec![transient(), transient(), transient(), transient()];
    prompts.push(loop_guard_stop(5));
    prompts.push(loop_guard_stop(5));
    prompts.push(done("never"));
    let run = drive(Script::new(prompts), plan(four()), None).await;
    assert_eq!(
        models_by_prompt(&run),
        [OPUS_US, OPUS_US, OPUS_US, OPUS_US, OPUS_GLOBAL, OPUS_GLOBAL]
    );
    assert_eq!(
        set_calls(&run),
        [OPUS_GLOBAL],
        "the one switch the provider failures earned"
    );
    assert_eq!(run.end.switches.len(), 1);
    assert_eq!(run.end.final_model.as_deref(), Some(OPUS_GLOBAL));
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedEngineCancelled
    );
}

#[tokio::test(start_paused = true)]
async fn an_engine_stop_does_not_use_up_the_provider_budget_of_the_route() {
    // Cline stops itself first; the route then fails like a provider: it still gets its three resumes before any switch.
    let script = Script::new(vec![
        loop_guard_stop(5),
        transient(),
        transient(),
        transient(),
        transient(),
        done("Other profile."),
    ]);
    let run = drive(script, plan(four()), None).await;
    assert_eq!(
        models_by_prompt(&run),
        [OPUS_US, OPUS_US, OPUS_US, OPUS_US, OPUS_US, OPUS_GLOBAL]
    );
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert_eq!(run.end.switches[0].class, "transient");
}

#[tokio::test(start_paused = true)]
async fn the_users_cancel_during_the_wait_before_the_resume_ends_the_run_as_the_users_stop() {
    let script = Script::new(vec![loop_guard_stop(5), done("never")]);
    let (controls, _) = TurnControls::new();
    let mut p = plan(four());
    p.cancel = Some(controls.subscribe());
    let c = controls.clone();
    let canceller = tokio::spawn(async move {
        // The loop-guard prompt takes 6 x 30 s; the wait before the resume is 5 s after it.
        tokio::time::sleep(Duration::from_secs(183)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    let run = drive(script, p, Some(controls)).await;
    canceller.await.unwrap();
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::StoppedByUser);
    assert_eq!(texts(&run), [PROMPT.to_string()]);
}

// ---- an unexplained stop with no progress: one probe ------------------------------------------------------------------------------

fn probed(answer: ProbeAnswer) -> (Arc<Probes>, PromptPlan) {
    let probes = Probes::new(&[(OPUS_US, vec![answer])]);
    let mut p = plan(four());
    p.failover = Some(FailoverPlan::new(four()).with_probe(probes.clone()));
    (probes, p)
}

#[tokio::test(start_paused = true)]
async fn an_unexplained_stop_with_no_completed_call_asks_the_route_once_and_a_dead_route_is_a_provider_failure()
 {
    let (probes, p) = probed(ProbeAnswer::Down("503".into()));
    let script = Script::new(vec![vec![Step::Cancelled], done("The route came back.")]);
    let run = drive(script, p, None).await;
    assert_eq!(*probes.asked.lock().unwrap(), [OPUS_US.to_string()]);
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert_eq!(
        run.end.attempts[0].retry_class.as_deref(),
        Some("transient"),
        "a route that is down answers the stop with the provider path"
    );
    assert_eq!(run.end.failover.as_ref().unwrap().probes, 1);
    assert!(events_of(&run, "engine-stop").is_empty());
    assert_eq!(models_by_prompt(&run), [OPUS_US, OPUS_US]);
}

#[tokio::test(start_paused = true)]
async fn an_unexplained_stop_on_a_route_that_answers_the_probe_is_an_engine_stop() {
    let (probes, p) = probed(ProbeAnswer::Healthy);
    let script = Script::new(vec![vec![Step::Cancelled], done("Resumed.")]);
    let run = drive(script, p, None).await;
    assert_eq!(probes.asked.lock().unwrap().len(), 1);
    assert_eq!(
        run.end.attempts[0].retry_class.as_deref(),
        Some("engine_stop")
    );
    assert_eq!(events_of(&run, "engine-stop")[0]["hint"], "unexplained");
    assert!(set_calls(&run).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_route_the_probe_finds_refused_is_not_made_a_provider_failure_by_a_stop_cline_chose() {
    let (_, p) = probed(ProbeAnswer::Refused("403".into()));
    let script = Script::new(vec![vec![Step::Cancelled], vec![Step::Cancelled]]);
    let run = drive(script, p, None).await;
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedEngineCancelled
    );
    assert!(set_calls(&run).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_stop_after_a_completed_call_or_after_two_minutes_or_with_a_shape_asks_no_probe() {
    let after_work = {
        let mut v = completed_call("a", "ls");
        v.push(Step::Cancelled);
        v
    };
    let slow = vec![Step::Pause(120), Step::Cancelled];
    for (name, first) in [
        ("a completed call", after_work),
        ("two minutes", slow),
        ("mistake shape", mistake_stop(6)),
    ] {
        let (probes, p) = probed(ProbeAnswer::Down("503".into()));
        let script = Script::new(vec![first, done("Resumed.")]);
        let run = drive(script, p, None).await;
        assert!(probes.asked.lock().unwrap().is_empty(), "{name}");
        assert_eq!(
            run.end.attempts[0].retry_class.as_deref(),
            Some("engine_stop"),
            "{name}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_run_with_one_route_has_no_probe_and_an_unexplained_stop_is_an_engine_stop() {
    let script = Script::new(vec![
        vec![Step::Cancelled],
        vec![Step::Cancelled],
        done("never"),
    ]);
    let mut p = plan(four());
    p.failover = None;
    let run = drive(script, p, None).await;
    assert_eq!(texts(&run).len(), 2);
    assert_eq!(
        engine_stop_attempts(&run)[0].1.as_deref(),
        Some("engine_stop")
    );
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedEngineCancelled
    );
}

// ---- every other end of the prompt leaves the model alone --------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn the_ends_that_are_not_provider_failures_never_switch_or_resume() {
    let cases: [(&str, Vec<Step>); 4] = [
        ("max_tokens", vec![say("cut"), Step::Stop("max_tokens")]),
        (
            "max_turn_requests",
            vec![say("cut"), Step::Stop("max_turn_requests")],
        ),
        ("refusal", vec![Step::Stop("refusal")]),
        ("give-up", done("The task cannot be done.")),
    ];
    for (name, first) in cases {
        let run = drive(Script::new(vec![first, done("never")]), plan(four()), None).await;
        assert_eq!(texts(&run).len(), 1, "{name}");
        assert!(set_calls(&run).is_empty(), "{name}");
        assert!(run.end.switches.is_empty(), "{name}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_content_filter_a_permanent_failure_and_a_refused_route_keep_their_slice_two_answers() {
    // A content filter with the switch of issue 1151 off: no resume, no switch. Unavailable: left at once. Permanent: one resume, then
    // the switch.
    let filter = vec![Step::Fail(
        "Internal error: The response was blocked by a content filter",
        json!({"statusCode": 400}),
    )];
    let mut off = plan(four());
    if let Some(f) = off.failover.as_mut() {
        f.content_filter_switch = false;
    }
    let run = drive(Script::new(vec![filter, done("never")]), off, None).await;
    assert_eq!(texts(&run).len(), 1);
    assert!(set_calls(&run).is_empty());
    let run = drive(
        Script::new(vec![unavailable(), done("Other.")]),
        plan(four()),
        None,
    )
    .await;
    assert_eq!(models_by_prompt(&run), [OPUS_US, OPUS_GLOBAL]);
    let run = drive(
        Script::new(vec![permanent(), permanent(), done("Other.")]),
        plan(four()),
        None,
    )
    .await;
    assert_eq!(models_by_prompt(&run), [OPUS_US, OPUS_US, OPUS_GLOBAL]);
}

#[tokio::test(start_paused = true)]
async fn a_silent_engine_and_a_closed_pipe_end_the_run_without_a_switch() {
    let mut p = plan(four());
    p.silence = Duration::from_secs(60);
    let run = drive(Script::new(vec![vec![Step::Hang]]), p, None).await;
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedSilence
    );
    assert!(set_calls(&run).is_empty());
    let run = drive(Script::new(vec![vec![Step::Close]]), plan(four()), None).await;
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedEngineDied
    );
    assert!(set_calls(&run).is_empty());
    assert!(run.end.switches.is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_provider_failure_slice_two_handles_still_resumes_three_times_then_switches_route_then_model()
 {
    // The regression guard of the whole change: a 503 is a provider failure, not an engine stop.
    let mut prompts: Vec<Vec<Step>> = (0..4).map(|_| transient()).collect();
    prompts.extend((0..2).map(|_| transient()));
    prompts.push(done("Third route."));
    let run = drive(Script::new(prompts), plan(four()), None).await;
    assert_eq!(
        models_by_prompt(&run),
        [
            OPUS_US,
            OPUS_US,
            OPUS_US,
            OPUS_US,
            OPUS_GLOBAL,
            OPUS_GLOBAL,
            SONNET_GLOBAL
        ]
    );
    assert_eq!(
        run.end.switches.iter().map(|s| s.kind).collect::<Vec<_>>(),
        [DirectSwitchKind::Route, DirectSwitchKind::Model]
    );
    assert!(
        run.end
            .attempts
            .iter()
            .all(|a| a.result != DirectAttemptResult::EngineCancelled)
    );
}

// ---- the sanity bound on switching: fruitless switches, then hold on the chosen route ---------------------------------------------

#[tokio::test(start_paused = true)]
async fn switches_that_achieve_nothing_put_the_run_on_hold_on_the_chosen_route_which_keeps_being_probed()
 {
    // Four routes, and every probe passes while every prompt fails. Pass 1: the user's model fails 4 times, then each of the other three
    // fails twice (a switch and one resume): three fruitless switches, every route used, the run waits. The user's route is down at the
    // first probe round, the other profile answers and is tried: a fourth fruitless switch, so the run goes on hold. From then on a failure
    // gets no resume, only the route the user chose is probed, and the engine switches back to it when it answers.
    let probes = Probes::new(&[
        (
            OPUS_US,
            vec![
                ProbeAnswer::Down("503".into()),
                ProbeAnswer::Down("503".into()),
                ProbeAnswer::Healthy,
            ],
        ),
        (OPUS_GLOBAL, vec![ProbeAnswer::Healthy]),
        (SONNET_GLOBAL, vec![ProbeAnswer::Healthy]),
        (SOL_US, vec![ProbeAnswer::Healthy]),
    ]);
    // 10 failures in pass 1, one more on the other profile (the hold begins), then the user's route answers.
    let script = all_fail_then(11, "Back on the chosen route.");
    let mut p = plan(four());
    p.failover = Some(without_region_rule(
        FailoverPlan::new(four()).with_probe(probes.clone()),
    ));
    let run = drive(script, p, None).await;
    assert_eq!(run.end.raw.message, "Back on the chosen route.");
    assert_eq!(
        set_calls(&run),
        [OPUS_GLOBAL, SONNET_GLOBAL, SOL_US, OPUS_GLOBAL, OPUS_US],
        "no switch to another fallback once the hold began"
    );
    assert_eq!(
        *probes.asked.lock().unwrap(),
        [
            OPUS_GLOBAL,
            SONNET_GLOBAL,
            SOL_US,
            OPUS_US,
            OPUS_GLOBAL,
            OPUS_US,
            OPUS_US
        ]
        .map(String::from),
        "the three targets before their switches, the pass-2 round, then during the hold only the chosen route"
    );
    assert_eq!(
        models_by_prompt(&run).last().map(String::as_str),
        Some(OPUS_US)
    );
    assert_eq!(
        run.end.switches.last().unwrap().kind,
        DirectSwitchKind::Return
    );
    let waits = events_of(&run, "provider-wait");
    assert!(
        waits
            .iter()
            .any(|w| w["detail"].as_str().unwrap().contains("on hold")),
        "{waits:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn on_hold_the_run_does_not_give_up_while_the_deadline_has_not_come() {
    // Every route 503s for good and the chosen route never answers a probe: the run waits until its deadline and ends as a timeout.
    let probes = Probes::new(&[
        (OPUS_US, vec![ProbeAnswer::Down("503".into())]),
        (OPUS_GLOBAL, vec![ProbeAnswer::Down("503".into())]),
        (SONNET_GLOBAL, vec![ProbeAnswer::Healthy]),
        (SOL_US, vec![ProbeAnswer::Down("503".into())]),
    ]);
    let script = all_fail_then(400, "never");
    let mut p = plan(four());
    p.timeout = Duration::from_secs(3_000);
    p.failover = Some(FailoverPlan::new(four()).with_probe(probes.clone()));
    let run = drive(script, p, None).await;
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedTimeout
    );
    // 3,000 s of waits that grow to 300 s: a few dozen at most, not hundreds.
    assert!(set_calls(&run).len() <= 12, "{:?}", set_calls(&run));
}

// ---- the history the provider refuses is class 4 of the recovery ladder: no resume, no switch, no exclusion ------------------------------

const ASTRA_SHAPE: &str = "Internal error: The format of the value at messages.7.content.0.toolUse.input is invalid. Provide a json object for the field and try again.";

fn history_refused() -> Vec<Step> {
    vec![Step::Fail(
        ASTRA_SHAPE,
        json!({"statusCode": 400, "errorName": "ValidationException", "isRetryable": false}),
    )]
}

#[tokio::test(start_paused = true)]
async fn a_history_the_provider_refuses_ends_the_run_with_no_resume_no_switch_and_no_exclusion() {
    let run = drive(
        Script::new(vec![history_refused(), done("never")]),
        plan(four()),
        None,
    )
    .await;
    assert_eq!(
        texts(&run).len(),
        1,
        "another try would send the same history"
    );
    assert!(set_calls(&run).is_empty());
    assert!(run.end.switches.is_empty());
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedProviderError
    );
    let notices = events_of(&run, "notify");
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["reason"], "history_unusable");
    assert!(notices[0]["outageMinutes"].is_null());
    let detail = notices[0]["detail"].as_str().unwrap();
    assert!(detail.contains("messages.7"), "{detail}");
    assert!(
        detail.contains(OPUS_US),
        "the route is named as not at fault: {detail}"
    );
}

#[tokio::test(start_paused = true)]
async fn the_same_history_error_on_a_fallback_route_leaves_that_route_in_place() {
    let mut prompts: Vec<Vec<Step>> = (0..4).map(|_| transient()).collect();
    prompts.push(history_refused());
    prompts.push(done("never"));
    let run = drive(Script::new(prompts), plan(four()), None).await;
    assert_eq!(texts(&run).len(), 5);
    assert_eq!(
        set_calls(&run),
        [OPUS_GLOBAL],
        "only the switch the provider failures earned"
    );
    assert_eq!(events_of(&run, "notify")[0]["reason"], "history_unusable");
}

#[tokio::test(start_paused = true)]
async fn a_plain_validation_error_keeps_the_permanent_treatment() {
    // A 400 that names no message of the history is a request-shape error of the route: one resume, then the switch (slice two).
    let script = Script::new(vec![permanent(), permanent(), done("fine")]);
    let run = drive(script, plan(four()), None).await;
    assert_eq!(models_by_prompt(&run), [OPUS_US, OPUS_US, OPUS_GLOBAL]);
    assert!(events_of(&run, "notify").is_empty());
}

// ---- a small test request before every provider-fault switch ---------------------------------------------------------------------------------

fn probed_four(probes: &Arc<Probes>) -> PromptPlan {
    let mut p = plan(four());
    p.failover = Some(FailoverPlan::new(four()).with_probe(probes.clone()));
    p
}

fn four_failures_then(then: &str) -> Script {
    all_fail_then(4, then)
}

#[tokio::test(start_paused = true)]
async fn a_switch_is_made_only_after_the_target_answered_a_small_test_request() {
    let probes = Probes::new(&[(OPUS_GLOBAL, vec![ProbeAnswer::Healthy])]);
    let run = drive(
        four_failures_then("Other profile."),
        probed_four(&probes),
        None,
    )
    .await;
    assert_eq!(*probes.asked.lock().unwrap(), [OPUS_GLOBAL.to_string()]);
    assert_eq!(set_calls(&run), [OPUS_GLOBAL]);
    assert_eq!(
        models_by_prompt(&run),
        [OPUS_US, OPUS_US, OPUS_US, OPUS_US, OPUS_GLOBAL]
    );
    assert_eq!(run.end.failover.as_ref().unwrap().probes, 1);
}

#[tokio::test(start_paused = true)]
async fn a_target_that_does_not_answer_is_skipped_without_a_prompt_and_the_next_is_asked() {
    let probes = Probes::new(&[
        (OPUS_GLOBAL, vec![ProbeAnswer::Down("503".into())]),
        (SONNET_GLOBAL, vec![ProbeAnswer::Healthy]),
    ]);
    let run = drive(four_failures_then("Sonnet."), probed_four(&probes), None).await;
    assert_eq!(
        *probes.asked.lock().unwrap(),
        [OPUS_GLOBAL, SONNET_GLOBAL].map(String::from)
    );
    assert_eq!(set_calls(&run), [SONNET_GLOBAL]);
    assert_eq!(
        models_by_prompt(&run),
        [OPUS_US, OPUS_US, OPUS_US, OPUS_US, SONNET_GLOBAL],
        "no prompt went to the profile that did not answer"
    );
    assert_eq!(run.end.switches[0].kind, DirectSwitchKind::Model);
}

#[tokio::test(start_paused = true)]
async fn a_target_the_probe_finds_refused_is_out_for_the_session() {
    let probes = Probes::new(&[
        (OPUS_GLOBAL, vec![ProbeAnswer::Refused("403".into())]),
        (SONNET_GLOBAL, vec![ProbeAnswer::Healthy]),
    ]);
    let run = drive(four_failures_then("Sonnet."), probed_four(&probes), None).await;
    assert_eq!(set_calls(&run), [SONNET_GLOBAL]);
    assert_eq!(
        probes
            .asked
            .lock()
            .unwrap()
            .iter()
            .filter(|id| id.as_str() == OPUS_GLOBAL)
            .count(),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn when_no_target_answers_the_run_waits_and_no_fallback_sees_a_prompt() {
    let probes = Probes::new(&[
        (OPUS_US, vec![ProbeAnswer::Healthy]),
        (OPUS_GLOBAL, vec![ProbeAnswer::Down("503".into())]),
        (SONNET_GLOBAL, vec![ProbeAnswer::Down("503".into())]),
        (SOL_US, vec![ProbeAnswer::Down("503".into())]),
    ]);
    let run = drive(
        four_failures_then("The user's route came back."),
        probed_four(&probes),
        None,
    )
    .await;
    assert_eq!(texts(&run).len(), 5);
    assert!(set_calls(&run).is_empty());
    assert_eq!(
        *probes.asked.lock().unwrap(),
        [OPUS_GLOBAL, SONNET_GLOBAL, SOL_US, OPUS_US].map(String::from)
    );
    assert_eq!(run.end.failover.as_ref().unwrap().passes, 1);
}

#[tokio::test(start_paused = true)]
async fn a_return_to_the_users_route_is_probed_like_any_other_switch() {
    // The other profile works for a long while then fails; the dwell since the user's route failed has passed, so the user's route is the
    // next target: it is asked first, found down, and the run goes on to the next route instead of sending it the history.
    let long_call = |secs: u64| {
        let mut v = completed_call("t1", "work");
        v.push(Step::Pause(secs));
        v.extend(transient());
        v
    };
    let probes = Probes::new(&[
        (OPUS_GLOBAL, vec![ProbeAnswer::Healthy]),
        (OPUS_US, vec![ProbeAnswer::Down("503".into())]),
        (SONNET_GLOBAL, vec![ProbeAnswer::Healthy]),
    ]);
    let mut prompts: Vec<Vec<Step>> = (0..4).map(|_| transient()).collect();
    prompts.push(long_call(200));
    prompts.push(transient());
    prompts.push(done("Sonnet."));
    let run = drive(Script::new(prompts), probed_four(&probes), None).await;
    assert_eq!(
        *probes.asked.lock().unwrap(),
        [OPUS_GLOBAL, OPUS_US, SONNET_GLOBAL].map(String::from)
    );
    assert_eq!(set_calls(&run), [OPUS_GLOBAL, SONNET_GLOBAL]);
    assert_eq!(run.end.raw.message, "Sonnet.");
}

// ---- the bound on prompts that achieve nothing, and the outage notice ---------------------------------------------------------------------------

/// The nine routes of the five supported models, the user's first.
const NINE: [&str; 9] = [
    OPUS_US,
    OPUS_GLOBAL,
    SONNET_GLOBAL,
    "us.anthropic.claude-sonnet-5-5",
    SOL_US,
    "global.openai.gpt-6.1-sol",
    "us.openai.gpt-6-astra",
    "global.openai.gpt-6-astra",
    "us.zai.glm-5.3",
];

/// Issue 1524: a run whose switches have reached the most its summary lists is on hold for that, not for prompts or switches that achieved nothing.
#[tokio::test(start_paused = true)]
async fn i1524_a_wait_at_the_limit_of_switches_names_the_limit() {
    let made = harness_protocol::direct::DirectSwitch {
        n: 1,
        at: "2026-01-01T00:00:00Z".into(),
        from: OPUS_GLOBAL.into(),
        to: OPUS_US.into(),
        kind: DirectSwitchKind::Return,
        class: "transient".into(),
        detail: None,
    };
    let mut record = FailoverRecord {
        switches: vec![made; harness_protocol::direct::MAX_DIRECT_SWITCHES],
        ..FailoverRecord::default()
    };
    let (client, _, _) = engine(all_fail_then(1, "Built."), OPUS_US);
    let activity = Activity::new();
    let rec = EventRecorder::new("run1", "direct");
    let ended = prompt_with_retry(
        &mut client.with_activity(activity.clone()),
        &mut DirectCollector::new(rec.clone()),
        &activity,
        "s-1",
        PROMPT,
        &plan(four()),
        &mut Vec::new(),
        &mut record,
    )
    .await;
    assert!(ended.is_ok(), "{ended:?}");
    let waits: Vec<String> = rec
        .drain()
        .into_iter()
        .filter_map(|e| match e.payload {
            harness_protocol::envelope::Payload::Inline { value } => Some(value),
            _ => None,
        })
        .filter(|v| v["kind"] == "provider-wait")
        .map(|v| v["detail"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(waits.len(), 1, "{waits:?}");
    assert!(
        waits[0].starts_with(
            "switching is on hold because the run has made 96 switches, the most it records, so only the route you chose is asked, once per answered test request; engine error -32603"
        ),
        "{}",
        waits[0]
    );
}

#[tokio::test(start_paused = true)]
async fn prompts_that_achieve_nothing_stop_after_twelve_then_one_per_answered_probe_until_the_deadline()
 {
    // Every probe passes and every prompt fails: the shape that fed a whole history to a failing provider again and again. After 12
    // prompts with no completed tool call the ladder is on hold (nine routes, so the switch bound of nine is not reached first): a failure
    // gets no resume, only the user's route is asked, once per answered probe, and the waits grow to 300 s. The run goes on to its
    // deadline.
    let answers: Vec<(&str, Vec<ProbeAnswer>)> = NINE
        .iter()
        .map(|id| (*id, vec![ProbeAnswer::Healthy]))
        .collect();
    let probes = Probes::new(&answers);
    let routes: Vec<Route> = NINE.iter().map(|id| route(id)).collect();
    let mut p = plan(routes.clone());
    p.failover = Some(FailoverPlan::new(routes).with_probe(probes.clone()));
    p.timeout = Duration::from_secs(3_000);
    let run = drive(all_fail_then(400, "never"), p, None).await;
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedTimeout
    );
    let models = models_by_prompt(&run);
    assert!(
        (13..=30).contains(&models.len()),
        "12 prompts, then one per cycle of 45 to 300 s: {}",
        models.len()
    );
    // The first 12 prompts took the ladder: 4 on the user's route, then a switch and one resume on each of the next four.
    assert_eq!(&models[..4], [OPUS_US; 4]);
    assert_eq!(models[4], models[5]);
    assert_eq!(models[10], models[11]);
    assert_ne!(models[11], OPUS_US);
    // After the twelfth no fallback sees a prompt: the hold probes only the user's route, which is where the engine goes back to.
    assert!(
        models[12..].iter().all(|m| m == OPUS_US),
        "{:?}",
        &models[12..]
    );
    assert_eq!(
        set_calls(&run).len(),
        5,
        "four switches on the way, one return: {:?}",
        set_calls(&run)
    );
    // Issue 1524: this hold is not the limit of switches, and its words say what it is.
    let waits = events_of(&run, "provider-wait");
    assert!(
        waits[0]["detail"].as_str().unwrap().starts_with(
            "switching is on hold after 12 prompts and 4 switches that achieved nothing, so only"
        ),
        "{}",
        waits[0]
    );
}

#[tokio::test(start_paused = true)]
async fn every_route_down_for_thirty_minutes_raises_one_notice_and_the_run_goes_on_waiting() {
    let probes = Probes::new(&[
        (OPUS_US, vec![ProbeAnswer::Down("503".into())]),
        (OPUS_GLOBAL, vec![ProbeAnswer::Down("503".into())]),
        (SONNET_GLOBAL, vec![ProbeAnswer::Down("503".into())]),
        (SOL_US, vec![ProbeAnswer::Down("503".into())]),
    ]);
    let mut p = probed_four(&probes);
    p.timeout = Duration::from_secs(4_000);
    let run = drive(all_fail_then(400, "never"), p, None).await;
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedTimeout
    );
    // The notice is the non-blocking `needs-input` (reason provider_outage), not the stand-in `notify`.
    let notices: Vec<Value> = events_of(&run, "needs-input");
    assert_eq!(notices.len(), 1, "once per stretch: {notices:?}");
    assert_eq!(notices[0]["reason"], "provider_outage");
    assert_eq!(notices[0]["blocking"], false);
    let minutes = minutes_in(&notices[0]);
    assert!((30..40).contains(&minutes), "{minutes}");
    assert!(
        notices[0]["text"]
            .as_str()
            .unwrap()
            .contains("keeps trying"),
        "{notices:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn the_notice_after_is_a_plan_setting_and_the_outage_event_carries_the_minutes() {
    let probes = Probes::new(&[
        (OPUS_US, vec![ProbeAnswer::Down("503".into())]),
        (OPUS_GLOBAL, vec![ProbeAnswer::Down("503".into())]),
        (SONNET_GLOBAL, vec![ProbeAnswer::Down("503".into())]),
        (SOL_US, vec![ProbeAnswer::Down("503".into())]),
    ]);
    let mut f = FailoverPlan::new(four()).with_probe(probes);
    assert_eq!(f.notice_after, Duration::from_secs(OUTAGE_NOTICE_AFTER_S));
    assert_eq!(OUTAGE_NOTICE_AFTER_S, 1_800);
    f.notice_after = Duration::from_secs(300);
    let mut p = plan(four());
    p.failover = Some(f);
    p.timeout = Duration::from_secs(2_000);
    let run = drive(all_fail_then(400, "never"), p, None).await;
    let rec = run.rec.drain();
    let find = |kind: &str| -> Vec<Value> {
        rec.iter()
            .filter_map(|e| match &e.payload {
                harness_protocol::envelope::Payload::Inline { value } if value["kind"] == kind => {
                    Some(value.clone())
                }
                _ => None,
            })
            .collect()
    };
    let notices = find("needs-input");
    assert_eq!(notices.len(), 1);
    assert!((5..10).contains(&minutes_in(&notices[0])));
    let alarms = find("provider-outage");
    assert_eq!(alarms.len(), 1, "the 900 s alarm is unchanged");
    assert!(alarms[0]["outageMinutes"].as_u64().unwrap() >= 15);
}

// ---- what the user-correction path needs from the recovery loop ---------------------------------------------------------------------

/// Drives `prompt_with_retry` twice on one engine session and one list of attempts, as a stage loop does.
async fn two_calls(
    script: Script,
    plan: &PromptPlan,
) -> (
    Vec<harness_protocol::direct::DirectAttempt>,
    FailoverRecord,
    Vec<String>,
) {
    let (mut client, _wire, prompts) = engine(script, OPUS_US);
    let activity = Activity::new();
    client = client.with_activity(activity.clone());
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec);
    client
        .request("initialize", json!({"protocolVersion": 1}), &mut collector)
        .await
        .unwrap();
    client
        .request(
            "session/new",
            json!({"cwd": TOP, "mcpServers": []}),
            &mut collector,
        )
        .await
        .unwrap();
    let mut attempts = Vec::new();
    let mut record = FailoverRecord::default();
    let first = prompt_with_retry(
        &mut client,
        &mut collector,
        &activity,
        "s-1",
        PROMPT,
        plan,
        &mut attempts,
        &mut record,
    )
    .await;
    assert!(first.is_ok());
    let second = prompt_with_retry_from(
        &mut client,
        &mut collector,
        &activity,
        "s-1",
        "The user's new instruction",
        plan,
        &mut attempts,
        &mut record,
        DirectAttemptKind::Prompt,
    )
    .await;
    assert!(second.is_ok());
    let sent = prompts
        .lock()
        .unwrap()
        .iter()
        .map(|(t, _)| t.clone())
        .collect();
    (attempts, record, sent)
}

#[tokio::test(start_paused = true)]
async fn a_second_call_continues_the_attempt_numbers_and_its_first_send_is_a_prompt() {
    let script = Script::new(vec![transient(), done("one"), transient(), done("two")]);
    let (attempts, _, sent) = two_calls(script, &plan(four())).await;
    let seen: Vec<(u32, DirectAttemptKind)> = attempts.iter().map(|a| (a.n, a.kind)).collect();
    assert_eq!(
        seen,
        [
            (1, DirectAttemptKind::Prompt),
            (2, DirectAttemptKind::Resume),
            (3, DirectAttemptKind::Prompt),
            (4, DirectAttemptKind::Resume)
        ]
    );
    assert_eq!(
        sent,
        [
            PROMPT.to_string(),
            RESUME_PROMPT.to_string(),
            "The user's new instruction".to_string(),
            RESUME_PROMPT.to_string()
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn each_call_has_its_own_engine_stop_resume_and_the_stage_facts_start_over() {
    // The user's instruction after a stop gets its own budget: the engine-stop resume is counted per call (per stage).
    let script = Script::new(vec![
        loop_guard_stop(5),
        loop_guard_stop(5),
        loop_guard_stop(5),
        done("fine"),
    ]);
    let (_, record, sent) = two_calls(script, &plan(four())).await;
    assert_eq!(
        sent.len(),
        4,
        "prompt + one resume, instruction + one resume"
    );
    assert_eq!(record.stage.stage_engine_stops, 3);
    assert_eq!(record.stage.identical_calls, Some(5));
    assert_eq!(record.stage.failed_turns, Some(0));
    assert_eq!(
        record.stage.last_shape,
        Some(agentd::direct::engine_stop::Shape::LoopGuard)
    );
    assert!(!record.stage.cap_hit);
    let mut record = record;
    record.begin_stage();
    assert_eq!(
        record.stage,
        agentd::direct::engine_stop::StageFacts::default()
    );
    assert_eq!(record.stage.stage_engine_stops, 0);
    assert_eq!(record.stage.identical_calls, None);
}

#[tokio::test(start_paused = true)]
async fn the_stage_facts_say_when_the_ladder_stopped_on_its_prompt_bound() {
    let answers: Vec<(&str, Vec<ProbeAnswer>)> = NINE
        .iter()
        .map(|id| (*id, vec![ProbeAnswer::Healthy]))
        .collect();
    let probes = Probes::new(&answers);
    let routes: Vec<Route> = NINE.iter().map(|id| route(id)).collect();
    let mut p = plan(routes.clone());
    p.failover = Some(FailoverPlan::new(routes).with_probe(probes));
    p.timeout = Duration::from_secs(3_000);
    // The facts live in the record the caller owns; drive the loop directly so the test can read it when the deadline ends the call.
    let (mut client, _, _) = engine(all_fail_then(400, "never"), OPUS_US);
    let activity = Activity::new();
    client = client.with_activity(activity.clone());
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec);
    client
        .request("initialize", json!({"protocolVersion": 1}), &mut collector)
        .await
        .unwrap();
    client
        .request(
            "session/new",
            json!({"cwd": TOP, "mcpServers": []}),
            &mut collector,
        )
        .await
        .unwrap();
    let mut attempts = Vec::new();
    let mut record = FailoverRecord::default();
    let _ = tokio::time::timeout(
        Duration::from_secs(600),
        prompt_with_retry(
            &mut client,
            &mut collector,
            &activity,
            "s-1",
            PROMPT,
            &p,
            &mut attempts,
            &mut record,
        ),
    )
    .await;
    assert!(record.stage.cap_hit, "{:?}", record.stage);
    assert_eq!(record.stage.stage_engine_stops, 0);
}

#[test]
fn a_plan_can_start_its_ladder_on_the_route_the_engine_is_on() {
    let mut f = FailoverPlan::new(four());
    assert_eq!(f.start, None);
    assert_eq!(
        f.ladder(RetryPolicy::new(3, Duration::from_secs(5)))
            .current(),
        0
    );
    f.start = Some(2);
    assert_eq!(
        f.ladder(RetryPolicy::new(3, Duration::from_secs(5)))
            .current(),
        2
    );
    // Seeded from the model the record says the run ended on.
    let f = FailoverPlan::new(four()).starting_on(Some(SONNET_GLOBAL));
    assert_eq!(f.start, Some(2));
    assert_eq!(
        FailoverPlan::new(four()).starting_on(Some(OPUS_US)).start,
        Some(0)
    );
    assert_eq!(
        FailoverPlan::new(four())
            .starting_on(Some("us.nobody.nothing"))
            .start,
        None
    );
    assert_eq!(FailoverPlan::new(four()).starting_on(None).start, None);
}

#[tokio::test(start_paused = true)]
async fn the_outage_notice_is_one_call_of_the_collector() {
    let rec = EventRecorder::new("run1", "direct");
    let c = DirectCollector::new(rec.clone());
    c.record_outage_notice(1_860);
    let events: Vec<Value> = rec
        .drain()
        .into_iter()
        .filter_map(|e| match e.payload {
            harness_protocol::envelope::Payload::Inline { value } => Some(value),
            _ => None,
        })
        .collect();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["kind"], "needs-input");
    assert_eq!(events[0]["reason"], "provider_outage");
    assert_eq!(events[0]["blocking"], false);
    assert_eq!(minutes_in(&events[0]), 31);
}

// ---- the answer of a try the loop drops -------------------------------------------------------------------------------------

/// What a module that counts the usage of a run is told about the prompts: when each went out and was answered, and when the loop dropped
/// an answered try for another (so that run's tokens are counted from the log, not from the answer).
#[derive(Default)]
struct Trace(Mutex<Vec<String>>);

impl DirectHook for Trace {
    fn name(&self) -> &'static str {
        "trace"
    }

    fn on_event(&self, event: &Event<'_>) {
        let line = match event {
            Event::PromptSent(p) => format!("sent {}", p.no),
            Event::PromptReplied(r) => format!("replied {}", r.no),
            Event::Ladder(LadderEvent::AnswerDropped) => "dropped".to_string(),
            _ => return,
        };
        self.0.lock().unwrap().push(line);
    }
}

async fn traced(
    script: Script,
    plan: PromptPlan,
    controls: Option<Arc<TurnControls>>,
) -> Vec<String> {
    let trace = Arc::new(Trace::default());
    let hooks = Hooks::new(vec![trace.clone() as Arc<dyn DirectHook>]);
    drive_with(script, plan, controls, hooks).await;
    trace.0.lock().unwrap().clone()
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(ToString::to_string).collect()
}

#[tokio::test(start_paused = true)]
async fn b824_an_answered_try_dropped_after_the_probe_found_the_route_down_is_reported_dropped() {
    // The engine ended the prompt `cancelled` with no cancel request, completed no call, and the route does not answer a small test
    // request: the class is a provider failure, not an engine stop, and the answer is dropped all the same.
    let (probes, p) = probed(ProbeAnswer::Down("503".into()));
    let script = Script::new(vec![vec![Step::Cancelled], done("The route came back.")]);
    let seen = traced(script, p, None).await;
    assert_eq!(probes.asked.lock().unwrap().len(), 1);
    assert_eq!(
        seen,
        words(&["sent 1", "replied 1", "dropped", "sent 2", "replied 2"])
    );
}

#[tokio::test(start_paused = true)]
async fn b824_an_answered_try_dropped_for_an_engine_stop_is_reported_dropped_once() {
    let (_, p) = probed(ProbeAnswer::Healthy);
    let script = Script::new(vec![vec![Step::Cancelled], done("Resumed.")]);
    let seen = traced(script, p, None).await;
    assert_eq!(
        seen,
        words(&["sent 1", "replied 1", "dropped", "sent 2", "replied 2"])
    );
}

#[tokio::test(start_paused = true)]
async fn b824_an_answer_the_loop_returns_is_never_reported_dropped() {
    // An answer that ends the prompt.
    let seen = traced(Script::new(vec![done("Done.")]), plan(four()), None).await;
    assert_eq!(seen, words(&["sent 1", "replied 1"]));
    // A provider error is no answer: its try is resumed and there is nothing to take back.
    let script = Script::new(vec![transient(), done("Back.")]);
    let seen = traced(script, plan(four()), None).await;
    assert_eq!(seen, words(&["sent 1", "replied 1", "sent 2", "replied 2"]));
    // The engine's own stop with no resume left: the loop returns the answer, so the driver counts it.
    let mut p = plan(four());
    p.engine_stop_resumes = 0;
    let seen = traced(Script::new(vec![vec![Step::Cancelled]]), p, None).await;
    assert_eq!(seen, words(&["sent 1", "replied 1"]));
    // The first stop is resumed and dropped; the second is returned.
    let script = Script::new(vec![vec![Step::Cancelled], vec![Step::Cancelled]]);
    let seen = traced(script, plan(four()), None).await;
    assert_eq!(
        seen,
        words(&["sent 1", "replied 1", "dropped", "sent 2", "replied 2"])
    );
}

#[tokio::test(start_paused = true)]
async fn b824_a_user_cancel_while_the_loop_waits_after_dropping_an_answer_reports_it_dropped() {
    // The loop returns the user's `cancelled`, not the answer it held, so the held answer's usage is not the driver's.
    let script = Script::new(vec![loop_guard_stop(5), done("never")]);
    let (controls, _) = TurnControls::new();
    let mut p = plan(four());
    p.cancel = Some(controls.subscribe());
    let c = controls.clone();
    let canceller = tokio::spawn(async move {
        // The loop-guard prompt takes 6 x 30 s; the wait before the resume is 5 s after it.
        tokio::time::sleep(Duration::from_secs(183)).await;
        c.deliver(&[PendingControl::Cancel]);
    });
    let seen = traced(script, p, Some(controls)).await;
    canceller.await.unwrap();
    assert_eq!(seen, words(&["sent 1", "replied 1", "dropped"]));
}

// ---- a wait that is sent again is no loop ----------------------------------------------------------------------------

/// A call that blocks for `blocked_s` seconds and then completes, as a bounded wait on a background job does.
fn waited_call(id: &str, title: &str, blocked_s: u64) -> Vec<Step> {
    vec![
        Step::Update(
            json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": "execute", "status": "pending"}),
        ),
        Step::Pause(blocked_s),
        Step::Update(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed"}),
        ),
    ]
}

/// The first engine's guard on a wait that was sent again, as the live proof of release 5.22 recorded it:
/// four identical calls that each blocked for `blocked_s` seconds, then the fifth, which the guard
/// refuses. The engine answers the refused call in the same second as a completed call whose command was aborted, and ends the prompt
/// `cancelled`.
fn wait_guard_stop(blocked_s: u64) -> Vec<Step> {
    let mut v = waits_before_the_guard(blocked_s);
    v.push(Step::Update(json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "w4", "status": "completed",
        "rawOutput": [{"error": "Command failed: Command was aborted", "query": WAIT_TITLE, "result": "", "success": false}],
    })));
    v.push(Step::Cancelled);
    v
}

/// The same stop from an engine that leaves the refused call open: the fifth call starts and the prompt ends `cancelled`.
fn wait_guard_stop_unanswered(blocked_s: u64) -> Vec<Step> {
    let mut v = waits_before_the_guard(blocked_s);
    v.push(Step::Cancelled);
    v
}

const WAIT_TITLE: &str = "run_commands: timeout 100 sh -c 'until test -s /tmp/soak.end; do sleep 1; done'; wc -l /tmp/soak.out; cat /tmp/soak.end";

/// Four identical waits that each blocked for `blocked_s` seconds, and the start of the fifth.
fn waits_before_the_guard(blocked_s: u64) -> Vec<Step> {
    let mut v = Vec::new();
    for i in 0..4 {
        v.extend(waited_call(&format!("w{i}"), WAIT_TITLE, blocked_s));
    }
    v.push(Step::Update(
        json!({"sessionUpdate": "tool_call", "toolCallId": "w4", "title": WAIT_TITLE, "kind": "execute", "status": "pending"}),
    ));
    v
}

/// [`drive`] with the bound of one wait the launch carries.
async fn drive_waiting(script: Script, plan: PromptPlan, wait_bound: Option<u32>) -> Run {
    let (client, wire, prompts) = engine(script, OPUS_US);
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec.clone()).with_wait_bound(wait_bound);
    let end = run_direct_prompt(&mut client, &mut collector, &activity, &plan, &NoProbe).await;
    Run {
        end,
        wire,
        prompts,
        rec,
    }
}

fn stop_hints(run: &Run) -> Vec<(String, Option<u64>)> {
    events_of(run, "engine-stop")
        .iter()
        .map(|e| {
            (
                e["hint"].as_str().unwrap_or_default().to_string(),
                e["attempt"].as_u64(),
            )
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn b826_the_guard_on_a_wait_that_was_sent_again_does_not_spend_the_resume() {
    // Two guard stops on waits of 240 s each (the bound is 240 s, so the threshold is its ceiling of 50 s), then the work ends. With one automatic
    // resume the second stop would have ended the run.
    let mut script = Script::new(vec![
        wait_guard_stop(240),
        wait_guard_stop(240),
        done("The job ended and the work is finished."),
    ]);
    script.setting = Setting::Accept;
    let run = drive_waiting(script, plan(four()), Some(240)).await;
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert_eq!(
        texts(&run),
        [
            PROMPT.to_string(),
            RESUME_PROMPT_INTERRUPTED.to_string(),
            RESUME_PROMPT_INTERRUPTED.to_string()
        ]
    );
    assert_eq!(
        stop_hints(&run),
        [
            ("wait-repeated".to_string(), None),
            ("wait-repeated".to_string(), None)
        ],
        "neither stop is a numbered try"
    );
    assert!(set_calls(&run).is_empty());
    assert!(run.end.switches.is_empty());
}

#[tokio::test(start_paused = true)]
async fn b826_at_most_three_guard_stops_on_a_wait_are_forgiven_in_a_session() {
    // A model that only waits still ends its session: three stops are forgiven, the fourth spends the one resume, the fifth ends
    // the session. The count is the collector's, which lives for one session of a run.
    let script = Script::new((0..7).map(|_| wait_guard_stop(240)).collect());
    let run = drive_waiting(script, plan(four()), Some(240)).await;
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedEngineCancelled
    );
    assert_eq!(
        texts(&run).len(),
        5,
        "the prompt, three forgiven resumes, one counted resume"
    );
    assert_eq!(
        stop_hints(&run),
        [
            ("wait-repeated".to_string(), None),
            ("wait-repeated".to_string(), None),
            ("wait-repeated".to_string(), None),
            ("loop-guard".to_string(), Some(1)),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn b826_identical_calls_that_return_quickly_spend_the_resume_as_before() {
    // The same bound, and calls that return at once or block for less than the threshold of 50 s: a loop, one resume, then the end.
    for script in [
        Script::new((0..3).map(|_| loop_guard_stop(5)).collect()),
        Script::new((0..3).map(|_| wait_guard_stop(49)).collect()),
    ] {
        let run = drive_waiting(script, plan(four()), Some(240)).await;
        assert_eq!(
            classify(&run.end.raw).outcome,
            DirectOutcome::StoppedEngineCancelled
        );
        assert_eq!(texts(&run).len(), 2);
        assert_eq!(stop_hints(&run), [("loop-guard".to_string(), Some(1))]);
    }
}

#[tokio::test(start_paused = true)]
async fn b826_the_threshold_is_never_under_five_seconds_and_a_launch_without_a_bound_forgives_nothing()
 {
    // A bound of 6 s: half of it is 3 s, the threshold stays 5 s. Calls of 4 s are a loop, calls of 5 s a wait.
    let quick = drive_waiting(
        Script::new((0..3).map(|_| wait_guard_stop(4)).collect()),
        plan(four()),
        Some(6),
    )
    .await;
    assert_eq!(stop_hints(&quick), [("loop-guard".to_string(), Some(1))]);
    let mut script = Script::new(vec![wait_guard_stop(5), wait_guard_stop(5), done("Done.")]);
    script.setting = Setting::Accept;
    let waited = drive_waiting(script, plan(four()), Some(6)).await;
    assert_eq!(
        classify(&waited.end.raw).outcome,
        DirectOutcome::ReportedDone
    );
    // No bound in the launch (an engine with no arm): the stop is counted, however long the calls blocked.
    let none = drive_waiting(
        Script::new((0..3).map(|_| wait_guard_stop(240)).collect()),
        plan(four()),
        None,
    )
    .await;
    assert_eq!(
        classify(&none.end.raw).outcome,
        DirectOutcome::StoppedEngineCancelled
    );
    assert_eq!(stop_hints(&none), [("loop-guard".to_string(), Some(1))]);
    // A stage that allows no resume at all ends at the first stop, on a wait too.
    let mut p = plan(four());
    p.engine_stop_resumes = 0;
    let off = drive_waiting(
        Script::new(vec![wait_guard_stop(240), done("never")]),
        p,
        Some(240),
    )
    .await;
    assert_eq!(texts(&off), [PROMPT.to_string()]);
    assert!(events_of(&off, "engine-stop").is_empty());
}

#[tokio::test(start_paused = true)]
async fn b826_the_call_the_guard_refused_is_not_judged_as_a_wait() {
    // The trigger: the engine's own answer to the refused call arrives at once (0 s). Judged as a wait it would make every guard stop a
    // loop. Both shapes of the stop are forgiven: the refused call answered as aborted (the pinned engine), and left open.
    assert!(
        wait_guard_stop(240)
            .iter()
            .any(|s| matches!(s, Step::Update(u) if u["toolCallId"] == "w4"
            && u["status"] == "completed" && u["rawOutput"][0]["success"] == false)),
        "TRIGGER PRESENT: the stand-in answers the fifth call as the engine does"
    );
    for stop in [
        wait_guard_stop as fn(u64) -> Vec<Step>,
        wait_guard_stop_unanswered,
    ] {
        let mut script = Script::new(vec![stop(240), done("The job ended.")]);
        script.setting = Setting::Accept;
        let run = drive_waiting(script, plan(four()), Some(240)).await;
        assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
        assert_eq!(stop_hints(&run), [("wait-repeated".to_string(), None)]);
    }
}

#[tokio::test(start_paused = true)]
async fn b826_a_refused_call_does_not_excuse_calls_that_returned_quickly() {
    // Four calls that returned at once and a fifth that the guard refused: a loop, whatever the answer to the fifth looks like.
    for stop in [
        wait_guard_stop as fn(u64) -> Vec<Step>,
        wait_guard_stop_unanswered,
    ] {
        let run = drive_waiting(
            Script::new(vec![stop(0), stop(0), done("never")]),
            plan(four()),
            Some(240),
        )
        .await;
        assert_eq!(
            classify(&run.end.raw).outcome,
            DirectOutcome::StoppedEngineCancelled
        );
        assert_eq!(stop_hints(&run), [("loop-guard".to_string(), Some(1))]);
    }
}

#[tokio::test(start_paused = true)]
async fn b826_the_waits_that_sessions_send_are_passed_over_at_every_bound_a_launch_carries() {
    // What sessions really send: the 100 s wait of a rules file of an earlier lifecycle pack under the default bound of 240 s, the same wait
    // under the bound of a command limit that could not be placed (108 s), a model's own 110 s and 115 s, the session's bound itself, and the
    // bound itself at a short command limit (54 s). Half of the bound alone would count the first four as a loop.
    for (blocked_s, bound) in [
        (100, 240),
        (100, 108),
        (110, 240),
        (115, 240),
        (240, 240),
        (54, 54),
    ] {
        let mut script = Script::new(vec![wait_guard_stop(blocked_s), done("The job ended.")]);
        script.setting = Setting::Accept;
        let run = drive_waiting(script, plan(four()), Some(bound)).await;
        assert_eq!(
            classify(&run.end.raw).outcome,
            DirectOutcome::ReportedDone,
            "{blocked_s} s under a bound of {bound} s"
        );
        assert_eq!(
            stop_hints(&run),
            [("wait-repeated".to_string(), None)],
            "{blocked_s} s under a bound of {bound} s"
        );
    }
    // The threshold itself is enough at the default bound, and one second less is a loop.
    let mut script = Script::new(vec![wait_guard_stop(50), done("The job ended.")]);
    script.setting = Setting::Accept;
    let at = drive_waiting(script, plan(four()), Some(240)).await;
    assert_eq!(stop_hints(&at), [("wait-repeated".to_string(), None)]);
    let under = drive_waiting(
        Script::new((0..3).map(|_| wait_guard_stop(49)).collect()),
        plan(four()),
        Some(240),
    )
    .await;
    assert_eq!(stop_hints(&under), [("loop-guard".to_string(), Some(1))]);
    // Under a short bound the threshold is half of it: 27 s for 54 s. Calls of 26 s are a loop there.
    let quick = drive_waiting(
        Script::new((0..3).map(|_| wait_guard_stop(26)).collect()),
        plan(four()),
        Some(54),
    )
    .await;
    assert_eq!(stop_hints(&quick), [("loop-guard".to_string(), Some(1))]);
}

// ---- issue 1130: the idle-limit note through route failover, on the default ladder of issue 1138 --------------------------------------

/// The idle-timeout text of the first engine, as the ACP layer forwards it.
const I1130_TIMEOUT: &str = "Internal error: The operation timed out.";
/// The detail of each try that the engine's own idle limit ended, and of each switch that followed one: the engine's text, the note that
/// the limit is the engine's, and the silence and the try's length as agentd measured them.
const I1130_WANT: &str = "engine error -32603: Internal error: The operation timed out. The engine gives this text when its own time limit ends one \
                          model request; the harness set no such limit, and the provider returned no error. The text names no value. \
                          Measured on Cline 3.0.71 with a stream that sent nothing: that request ended after about 360 s; when its timer \
                          starts is not known. The engine sent nothing for the last 360 s of this attempt, which ran 360 s; the files it \
                          changed stay in the work tree.";

/// One try that the engine's own idle limit ends: some output, 360 s of silence, one line right before the error (both real engines send
/// a notification about a millisecond before it), then the error.
fn i1130_idle_try() -> Vec<Step> {
    vec![
        say("working"),
        Step::Pause(360),
        say("."),
        Step::Fail(
            I1130_TIMEOUT,
            json!({"message": "The operation timed out."}),
        ),
    ]
}

/// Every try that the engine's own idle limit ended, and every switch that followed one, says that the limit is the engine's, with the
/// silence measured as the longer of the last two gaps: the line right before the error does not hide the 360 s before it.
#[tokio::test(start_paused = true)]
async fn i1130_each_try_and_switch_of_the_default_idle_ladder_names_the_engines_limit() {
    let mut prompts: Vec<Vec<Step>> = (0..5).map(|_| i1130_idle_try()).collect();
    prompts.push(done("All done."));
    let run = drive(Script::new(prompts), plan(four()), None).await;
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert_eq!(
        models_by_prompt(&run),
        [
            OPUS_US,
            OPUS_US,
            OPUS_GLOBAL,
            OPUS_GLOBAL,
            OPUS_US,
            SONNET_GLOBAL
        ],
        "the default ladder after the engine's idle timeout: 2 tries, 2 on the other profile, 1 return trial, then the next model"
    );
    let kinds: Vec<DirectSwitchKind> = run.end.switches.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        [
            DirectSwitchKind::Route,
            DirectSwitchKind::Return,
            DirectSwitchKind::Model
        ]
    );
    assert_eq!(run.end.final_model.as_deref(), Some(SONNET_GLOBAL));
    let a = &run.end.attempts;
    assert_eq!(a.len(), 6);
    for t in &a[..5] {
        assert_eq!(t.result, DirectAttemptResult::ProviderError);
        assert_eq!(t.detail.as_deref(), Some(I1130_WANT), "attempt {}", t.n);
    }
    assert_eq!(a[5].result, DirectAttemptResult::Ok);
    for s in &run.end.switches {
        assert_eq!(s.detail.as_deref(), Some(I1130_WANT), "switch {}", s.n);
    }
}

// ---- issue 1151: a content filter moves the session to the next model of the same vendor -----------------------------------

/// The engine's text in the run of issue 1151 (Cline, Claude Opus 5.5).
const I1151_FILTER: &str = "Internal error: Model returned no content because the response was blocked by a content filter. Retrying is unlikely to help — try rephrasing the request.";
const SONNET_US: &str = "us.anthropic.claude-sonnet-5-5";

fn i1151_blocked() -> Vec<Step> {
    vec![Step::Fail(I1151_FILTER, json!({}))]
}

#[tokio::test(start_paused = true)]
async fn i1151_the_issue_s_content_filter_moves_the_session_to_sonnet() {
    let script = Script::new(vec![i1151_blocked(), done("Built on Sonnet.")]);
    let run = drive(script, plan(four()), None).await;
    assert_eq!(models_by_prompt(&run), [OPUS_US, SONNET_GLOBAL]);
    assert_eq!(set_calls(&run), [SONNET_GLOBAL]);
    assert_eq!(texts(&run)[1], RESUME_PROMPT);
    assert_eq!(run.end.switches.len(), 1);
    let s = &run.end.switches[0];
    assert_eq!(s.kind, DirectSwitchKind::Model);
    assert_eq!(s.class, "content_filter");
    assert!(
        s.detail
            .as_deref()
            .is_some_and(|d| d.contains("blocked by a content filter")),
        "{s:?}"
    );
    assert_eq!(
        run.end.attempts[0].retry_class.as_deref(),
        Some("content_filter")
    );
    assert_eq!(run.end.raw.message, "Built on Sonnet.");
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
}

#[tokio::test(start_paused = true)]
async fn i1151_a_refused_switch_to_sonnet_tries_its_other_profile_and_never_another_vendor() {
    let mut script = Script::new(vec![i1151_blocked(), done("On Sonnet US.")]);
    script.setting = Setting::Refuse(vec![SONNET_GLOBAL]);
    let routes = vec![
        route(OPUS_US),
        route(OPUS_GLOBAL),
        route(SONNET_GLOBAL),
        route(SONNET_US),
        route(SOL_US),
    ];
    let run = drive(script, plan(routes), None).await;
    assert_eq!(models_by_prompt(&run), [OPUS_US, SONNET_US]);
    assert_eq!(run.end.raw.message, "On Sonnet US.");
    let mut script = Script::new(vec![i1151_blocked(), done("never")]);
    script.setting = Setting::Refuse(vec![SONNET_GLOBAL]);
    let run = drive(script, plan(four()), None).await;
    assert_eq!(texts(&run).len(), 1, "Sol is never the answer to a block");
    assert!(run.end.switches.is_empty());
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedProviderError
    );
}

#[tokio::test(start_paused = true)]
async fn i1151_with_the_switch_off_the_session_stays_and_the_run_ends_on_the_provider() {
    let mut p = plan(four());
    if let Some(f) = p.failover.as_mut() {
        f.content_filter_switch = false;
    }
    let run = drive(Script::new(vec![i1151_blocked(), done("never")]), p, None).await;
    assert_eq!(texts(&run).len(), 1);
    assert!(set_calls(&run).is_empty());
    assert!(run.end.switches.is_empty());
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedProviderError
    );
}

// ---- issue 1151: a later prompt of the session never goes to a model the content filter blocked -----------------------------
// The third round of the lane: the engine can still be on the blocked model when the move away from it could not be made. The tests
// call the loop as the driver does for a later prompt: a plan that starts on the model the engine is on and carries the blocks.

/// The block on the first call, then one later call of the same session with the plan the driver builds for it (`stage_plan`).
async fn i1151_later_call(
    script: Script,
    plan: &PromptPlan,
) -> (
    Result<String, String>,
    FailoverRecord,
    Vec<String>,
    Vec<(String, String)>,
) {
    i1151_later_call_with(script, plan, |_| {}).await
}

/// [`i1151_later_call`], with `between` run on the record between the two calls.
async fn i1151_later_call_with(
    script: Script,
    plan: &PromptPlan,
    between: impl FnOnce(&mut FailoverRecord),
) -> (
    Result<String, String>,
    FailoverRecord,
    Vec<String>,
    Vec<(String, String)>,
) {
    let (mut client, wire, prompts) = engine(script, OPUS_US);
    let activity = Activity::new();
    client = client.with_activity(activity.clone());
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec.clone());
    client
        .request("initialize", json!({"protocolVersion": 1}), &mut collector)
        .await
        .unwrap();
    client
        .request(
            "session/new",
            json!({"cwd": TOP, "mcpServers": []}),
            &mut collector,
        )
        .await
        .unwrap();
    let mut attempts = Vec::new();
    let mut record = FailoverRecord::default();
    let first = prompt_with_retry(
        &mut client,
        &mut collector,
        &activity,
        "s-1",
        PROMPT,
        plan,
        &mut attempts,
        &mut record,
    )
    .await;
    assert!(first.is_err(), "the first call ends on the block");
    assert_eq!(record.blocked_models, [OPUS_US]);
    between(&mut record);
    let before = record.switches.len();
    rec.drain();
    let mut later = plan.clone();
    later.failover = plan.failover.clone().map(|f| {
        f.starting_on(record.final_model.as_deref())
            .blocking(&record.blocked_models)
    });
    let second = prompt_with_retry_from(
        &mut client,
        &mut collector,
        &activity,
        "s-1",
        "The user's new instruction",
        &later,
        &mut attempts,
        &mut record,
        DirectAttemptKind::Prompt,
    )
    .await;
    let switch_events = rec
        .drain()
        .into_iter()
        .filter(|e| {
            matches!(&e.payload, harness_protocol::envelope::Payload::Inline { value }
                if value["kind"] == "provider-switch")
        })
        .count();
    assert_eq!(
        switch_events,
        record.switches.len() - before,
        "one provider-switch event for each switch of the later call"
    );
    let sets = wire
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m == "session/set_config_option")
        .map(|(_, p)| p["value"].as_str().unwrap().to_string())
        .collect();
    let sent = prompts.lock().unwrap().clone();
    (
        second
            .map(|_| collector.final_message())
            .map_err(|e| e.to_string()),
        record,
        sets,
        sent,
    )
}

#[tokio::test(start_paused = true)]
async fn i1151_a_later_prompt_on_a_blocked_model_moves_first_to_the_vendors_next_model() {
    // Sonnet does not answer its small test request at the block, so the session stays on Opus; at the next prompt it answers.
    let probes = Probes::new(&[(
        SONNET_GLOBAL,
        vec![ProbeAnswer::Down("503".into()), ProbeAnswer::Healthy],
    )]);
    let mut p = plan(four());
    p.failover = Some(FailoverPlan::new(four()).with_probe(probes.clone()));
    let script = Script::new(vec![i1151_blocked(), done("Built on Sonnet.")]);
    let (second, record, sets, sent) = i1151_later_call(script, &p).await;
    assert_eq!(second.as_deref(), Ok("Built on Sonnet."));
    assert_eq!(
        sent,
        [
            (PROMPT.to_string(), OPUS_US.to_string()),
            (
                "The user's new instruction".to_string(),
                SONNET_GLOBAL.to_string()
            )
        ],
        "the later prompt goes to Sonnet, never to the blocked Opus"
    );
    assert_eq!(sets, [SONNET_GLOBAL]);
    assert_eq!(record.switches.len(), 1, "{:?}", record.switches);
    let s = &record.switches[0];
    assert_eq!((s.from.as_str(), s.to.as_str()), (OPUS_US, SONNET_GLOBAL));
    assert_eq!(s.kind, DirectSwitchKind::Model);
    assert_eq!(s.class, "content_filter");
    assert!(
        s.detail
            .as_deref()
            .is_some_and(|d| d.contains("blocked by a content filter")),
        "{s:?}"
    );
    assert_eq!(record.final_model.as_deref(), Some(SONNET_GLOBAL));
    assert_eq!(
        record.probes, 2,
        "one small test request at the block and one before the later prompt"
    );
}

/// Issue 1151: the guard's move before a later prompt is a switch of the ladder too, so the attempt of that prompt names the route it
/// went to (`ladder.switched(to)` in `leave_blocked_model`).
#[tokio::test(start_paused = true)]
async fn i1151_the_attempt_of_a_prompt_after_the_guards_move_names_the_route_it_went_to() {
    // Sonnet does not answer its small test request at the block, so the session stays on Opus; at the next prompt it answers.
    let probes = Probes::new(&[(
        SONNET_GLOBAL,
        vec![ProbeAnswer::Down("503".into()), ProbeAnswer::Healthy],
    )]);
    let mut p = plan(four());
    p.failover = Some(FailoverPlan::new(four()).with_probe(probes.clone()));
    let script = Script::new(vec![i1151_blocked(), done("Built on Sonnet.")]);
    let (mut client, _wire, prompts) = engine(script, OPUS_US);
    let activity = Activity::new();
    client = client.with_activity(activity.clone());
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec.clone());
    client
        .request("initialize", json!({"protocolVersion": 1}), &mut collector)
        .await
        .unwrap();
    client
        .request(
            "session/new",
            json!({"cwd": TOP, "mcpServers": []}),
            &mut collector,
        )
        .await
        .unwrap();
    let mut attempts = Vec::new();
    let mut record = FailoverRecord::default();
    let first = prompt_with_retry(
        &mut client,
        &mut collector,
        &activity,
        "s-1",
        PROMPT,
        &p,
        &mut attempts,
        &mut record,
    )
    .await;
    assert!(first.is_err(), "the first call ends on the block");
    let before = attempts.len();
    let mut later = p.clone();
    later.failover = p.failover.clone().map(|f| {
        f.starting_on(record.final_model.as_deref())
            .blocking(&record.blocked_models)
    });
    let second = prompt_with_retry_from(
        &mut client,
        &mut collector,
        &activity,
        "s-1",
        "The user's new instruction",
        &later,
        &mut attempts,
        &mut record,
        DirectAttemptKind::Prompt,
    )
    .await;
    assert!(second.is_ok(), "{:?}", second.err());
    let sent = prompts.lock().unwrap().clone();
    assert_eq!(
        sent.last().map(|(_, m)| m.as_str()),
        Some(SONNET_GLOBAL),
        "{sent:?}"
    );
    let named: Vec<Option<String>> = attempts[before..]
        .iter()
        .map(|a| a.model_id.clone())
        .collect();
    assert_eq!(
        named,
        [Some(SONNET_GLOBAL.to_string())],
        "the attempt of the later prompt names the route it went to"
    );
}

#[tokio::test(start_paused = true)]
async fn i1151_a_later_prompt_is_not_sent_when_no_model_of_the_vendor_is_left() {
    let routes = vec![route(OPUS_US), route(OPUS_GLOBAL), route(SOL_US)];
    let script = Script::new(vec![i1151_blocked(), done("Answered on the blocked Opus.")]);
    let (second, record, sets, sent) = i1151_later_call(script, &plan(routes)).await;
    assert_eq!(
        sent.len(),
        1,
        "the later prompt went to the blocked Opus: {sent:?}"
    );
    assert!(
        sets.is_empty(),
        "Sol is never the answer to a block: {sets:?}"
    );
    let err = second.expect_err("the call ends as the block ended");
    assert!(err.contains("blocked by a content filter"), "{err}");
    assert!(
        err.contains("Model returned no content"),
        "the call ends with the provider's own answer: {err}"
    );
    assert!(record.switches.is_empty());
}

#[tokio::test(start_paused = true)]
async fn i1151_a_later_prompt_is_not_sent_when_every_move_is_refused() {
    let mut script = Script::new(vec![i1151_blocked(), done("Answered on the blocked Opus.")]);
    script.setting = Setting::Refuse(vec![SONNET_GLOBAL]);
    let (second, record, sets, sent) = i1151_later_call(script, &plan(four())).await;
    assert_eq!(
        sent.len(),
        1,
        "the later prompt went to the blocked Opus: {sent:?}"
    );
    assert_eq!(
        sets,
        [SONNET_GLOBAL, SONNET_GLOBAL],
        "the later prompt asks for the move again before it would be sent"
    );
    let err = second.expect_err("the call ends as the block ended");
    assert!(err.contains("blocked by a content filter"), "{err}");
    assert!(record.switches.is_empty());
}

#[tokio::test(start_paused = true)]
async fn i1151_a_later_prompt_on_a_blocked_model_goes_on_past_a_target_that_fails() {
    let five = || {
        vec![
            route(OPUS_US),
            route(OPUS_GLOBAL),
            route(SONNET_GLOBAL),
            route(SONNET_US),
            route(SOL_US),
        ]
    };
    // At the block both Sonnet routes are silent, so the session stays on Opus. At the next prompt Sonnet global is silent again, its
    // small test request is refused, or the engine refuses the switch to it: the move goes on to Sonnet US.
    let cases: [(&str, ProbeAnswer, Setting, &[&str]); 3] = [
        (
            "silent",
            ProbeAnswer::Down("503".into()),
            Setting::Accept,
            &[SONNET_US],
        ),
        (
            "probe refused",
            ProbeAnswer::Refused("403".into()),
            Setting::Accept,
            &[SONNET_US],
        ),
        (
            "switch refused",
            ProbeAnswer::Healthy,
            Setting::Refuse(vec![SONNET_GLOBAL]),
            &[SONNET_GLOBAL, SONNET_US],
        ),
    ];
    for (case, later, setting, want_sets) in cases {
        let probes = Probes::new(&[
            (SONNET_GLOBAL, vec![ProbeAnswer::Down("503".into()), later]),
            (
                SONNET_US,
                vec![ProbeAnswer::Down("503".into()), ProbeAnswer::Healthy],
            ),
        ]);
        let mut p = plan(five());
        p.failover = Some(FailoverPlan::new(five()).with_probe(probes.clone()));
        let mut script = Script::new(vec![i1151_blocked(), done("Built on Sonnet US.")]);
        script.setting = setting;
        let (second, record, sets, sent) = i1151_later_call(script, &p).await;
        assert_eq!(second.as_deref(), Ok("Built on Sonnet US."), "{case}");
        assert_eq!(sent.len(), 2, "{case}: {sent:?}");
        assert_eq!(
            sent[1].1, SONNET_US,
            "{case}: the later prompt goes to Sonnet US: {sent:?}"
        );
        assert_eq!(sets, want_sets, "{case}");
        assert_eq!(record.switches.len(), 1, "{case}: {:?}", record.switches);
        assert_eq!(record.switches[0].to, SONNET_US, "{case}");
        assert_eq!(record.final_model.as_deref(), Some(SONNET_US), "{case}");
    }
}

#[tokio::test(start_paused = true)]
async fn i1151_a_later_prompt_on_a_blocked_model_does_not_move_past_the_switch_limit() {
    let probes = Probes::new(&[(
        SONNET_GLOBAL,
        vec![ProbeAnswer::Down("503".into()), ProbeAnswer::Healthy],
    )]);
    let mut p = plan(four());
    p.failover = Some(FailoverPlan::new(four()).with_probe(probes.clone()));
    let script = Script::new(vec![i1151_blocked(), done("Answered on the blocked Opus.")]);
    // The run has made as many switches as its summary can list: the ladder is on hold and switches nothing more.
    let (second, record, sets, sent) = i1151_later_call_with(script, &p, |r| {
        let s = harness_protocol::direct::DirectSwitch {
            n: 1,
            at: "2026-01-01T00:00:00Z".into(),
            from: OPUS_GLOBAL.into(),
            to: OPUS_US.into(),
            kind: DirectSwitchKind::Return,
            class: "transient".into(),
            detail: None,
        };
        r.switches = vec![s; harness_protocol::direct::MAX_DIRECT_SWITCHES];
    })
    .await;
    assert_eq!(
        sent.len(),
        1,
        "the later prompt went to the blocked Opus: {sent:?}"
    );
    assert!(sets.is_empty(), "{sets:?}");
    assert!(second.is_err());
    assert_eq!(
        record.switches.len(),
        harness_protocol::direct::MAX_DIRECT_SWITCHES
    );
}

// ---- issue 1151: OpenCode's form of a content-filter block ----------------------------------------------------------------------
// The pinned OpenCode ends a prompt whose response the provider's content filter blocked with the stop reason `refusal` and sends no
// error and no text. agentd reads that stop of that engine as the first engine's -32603 content-filter error: the same class, the same
// move to the vendor's next model, the same stop on the provider.

fn i1151_opencode(routes: Vec<Route>) -> PromptPlan {
    PromptPlan {
        engine: "opencode".into(),
        ..plan(routes)
    }
}

/// The catalog ids of the models the prompts went to (the engine takes them with its own prefix).
fn i1151_catalog(run: &Run) -> Vec<String> {
    models_by_prompt(run)
        .iter()
        .map(|m| agentd::engine::config::catalog_model_id("opencode", m))
        .collect()
}

fn i1151_refused() -> Vec<Step> {
    vec![Step::Stop("refusal")]
}

/// The value OpenCode reports for the run's model at `session/new`.
const I1151_OPUS_OPENCODE: &str = "amazon-bedrock/us.anthropic.claude-opus-5-5";

/// [`drive`] with the fake engine on OpenCode's value of the run's model.
async fn i1151_drive_opencode(script: Script, plan: PromptPlan) -> Run {
    assert_eq!(
        agentd::engine::config::acp_model_value("opencode", OPUS_US),
        I1151_OPUS_OPENCODE
    );
    let (client, wire, prompts) = engine(script, I1151_OPUS_OPENCODE);
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec.clone()).with_hooks(Hooks::none());
    let end = run_direct_prompt(&mut client, &mut collector, &activity, &plan, &NoProbe).await;
    Run {
        end,
        wire,
        prompts,
        rec,
    }
}

#[tokio::test(start_paused = true)]
async fn i1151_opencode_s_refusal_moves_the_session_to_the_vendors_next_model() {
    let script = Script::new(vec![i1151_refused(), done("Built on Sonnet.")]);
    let run = i1151_drive_opencode(script, i1151_opencode(four())).await;
    assert_eq!(i1151_catalog(&run), [OPUS_US, SONNET_GLOBAL]);
    assert_eq!(texts(&run)[1], RESUME_PROMPT);
    assert_eq!(run.end.switches.len(), 1, "{:?}", run.end.switches);
    let s = &run.end.switches[0];
    assert_eq!(s.kind, DirectSwitchKind::Model);
    assert_eq!(s.class, "content_filter");
    assert!(
        s.detail.as_deref().is_some_and(|d| d
            .contains("OpenCode ended the prompt with stop reason refusal")
            && d.contains("blocked by a content filter")),
        "{s:?}"
    );
    assert_eq!(
        run.end.attempts[0].retry_class.as_deref(),
        Some("content_filter")
    );
    assert_eq!(run.end.raw.message, "Built on Sonnet.");
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
}

#[tokio::test(start_paused = true)]
async fn i1151_opencode_s_refusal_with_the_switch_off_ends_the_run_on_the_provider() {
    let mut p = i1151_opencode(four());
    if let Some(f) = p.failover.as_mut() {
        f.content_filter_switch = false;
    }
    let run = i1151_drive_opencode(Script::new(vec![i1151_refused(), done("never")]), p).await;
    assert_eq!(texts(&run).len(), 1);
    assert!(run.end.switches.is_empty());
    let c = classify(&run.end.raw);
    assert_eq!(c.outcome, DirectOutcome::StoppedProviderError);
    let detail = c.detail.unwrap_or_default();
    assert_eq!(
        detail,
        "OpenCode ended the prompt with stop reason refusal, its sign that the response was blocked by a content filter"
    );
}

#[tokio::test(start_paused = true)]
async fn i1151_opencode_s_refusal_of_a_nudge_ends_the_run_on_the_provider() {
    let mut p = i1151_opencode(four());
    p.nudge = Some(agentd::direct::driver::Nudge {
        text: "Go on until the work is done.".into(),
        max: 1,
    });
    let run =
        i1151_drive_opencode(Script::new(vec![done("Half of it."), i1151_refused()]), p).await;
    assert_eq!(texts(&run).len(), 2);
    let c = classify(&run.end.raw);
    assert_eq!(c.outcome, DirectOutcome::StoppedProviderError);
    assert!(
        c.detail
            .as_deref()
            .is_some_and(|d| d.contains("blocked by a content filter")),
        "{c:?}"
    );
}

/// The first engine sends its content-filter block as an error, so its `refusal` stays the model's own stop.
#[tokio::test(start_paused = true)]
async fn i1151_cline_s_refusal_stays_the_model_s_own_stop() {
    let run = drive(
        Script::new(vec![i1151_refused(), done("never")]),
        plan(four()),
        None,
    )
    .await;
    assert_eq!(texts(&run).len(), 1);
    assert!(run.end.switches.is_empty());
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedRefusal
    );
}

/// The reading of the block was made on the pinned release of OpenCode: a move of the pin reads the new release again before this passes.
#[test]
fn i1151_the_opencode_pin_is_the_release_the_block_was_read_on() {
    let pin = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../engine/sources/opencode.toml"
    ))
    .unwrap();
    let version = pin
        .lines()
        .find_map(|l| l.strip_prefix("version = \""))
        .and_then(|v| v.strip_suffix('"'))
        .unwrap();
    assert_eq!(
        version,
        agentd::engine::config::CONTENT_FILTER_STOP_READ_ON,
        "the OpenCode pin moved: read the stop reason a content-filter block gives in that release, then move the constant"
    );
    assert_eq!(
        agentd::engine::config::content_filter_stop("opencode"),
        Some("refusal")
    );
    assert_eq!(agentd::engine::config::content_filter_stop("cline"), None);
}

// ---- issue 1281, the review: a switch the user asks for with a message --------------------------------------------
// A module asks, at each turn end, for the next model of its list the way an events response hands out control-api's `switchModel`
// control (`Hooks::controls`), and votes the next prompt; with its list spent it votes nothing and the run ends. The driver applies the
// request before that prompt (`driver::apply_requested_model`).

struct Asker {
    hooks: Mutex<Option<Hooks>>,
    asks: Mutex<VecDeque<String>>,
}

impl DirectHook for Asker {
    fn name(&self) -> &'static str {
        "asker"
    }

    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> agentd::BoxFuture<'a, TurnVote> {
        Box::pin(async move {
            let next = self.asks.lock().unwrap().pop_front();
            let hooks = self.hooks.lock().unwrap().clone();
            match (next, hooks) {
                (Some(model), Some(h)) => {
                    h.controls(&[PendingControl::SwitchModel {
                        message_id: "01M5A2R7K3C9XJ4D8E6F000001".into(),
                        model,
                    }]);
                    TurnVote::Prompt("Go on with the parser.".into())
                }
                _ => TurnVote::Done,
            }
        })
    }
}

/// A run of `plan` whose user asks for the models `asks`, one at each turn end, on an engine that starts on `first`.
async fn asked(script: Script, plan: PromptPlan, first: &'static str, asks: &[&str]) -> Run {
    let asker = Arc::new(Asker {
        hooks: Mutex::new(None),
        asks: Mutex::new(asks.iter().map(ToString::to_string).collect()),
    });
    let hooks = Hooks::new(vec![asker.clone() as Arc<dyn DirectHook>]);
    *asker.hooks.lock().unwrap() = Some(hooks.clone());
    let (client, wire, prompts) = engine(script, first);
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec.clone()).with_hooks(hooks);
    let end = run_direct_prompt(&mut client, &mut collector, &activity, &plan, &NoProbe).await;
    // The cycle of the module and its set: broken here so nothing outlives the run.
    *asker.hooks.lock().unwrap() = None;
    Run {
        end,
        wire,
        prompts,
        rec,
    }
}

fn refusals(run: &Run) -> Vec<String> {
    events_of(run, "notify")
        .into_iter()
        .filter(|v| v["reason"] == "model_refused")
        .map(|v| v["detail"].as_str().unwrap_or_default().to_string())
        .collect()
}

fn one_sentence(s: &str) {
    assert!(
        s.ends_with('.') && !s.contains(". ") && !s.contains('\n'),
        "not one sentence: {s}"
    );
}

/// Finding 7: a run admits up to 100 messages, and summary.json lists at most `MAX_DIRECT_SWITCHES` (96) switches: past them the
/// summary validator refuses the summary. A requested switch with the list full is refused in one sentence, as the ladder holds there.
#[tokio::test(start_paused = true)]
async fn dnew_r45bfix_a_requested_switch_past_the_switch_limit_is_refused_in_one_sentence() {
    use harness_protocol::direct::MAX_DIRECT_SWITCHES;
    let asks: Vec<&str> = (0..=MAX_DIRECT_SWITCHES)
        .map(|i| if i % 2 == 0 { OPUS_GLOBAL } else { OPUS_US })
        .collect();
    let run = asked(Script::new(Vec::new()), plan(four()), OPUS_US, &asks).await;
    assert_eq!(
        run.end.switches.len(),
        MAX_DIRECT_SWITCHES,
        "the switches the summary can list, and not one more"
    );
    assert!(
        run.end.switches.iter().all(|s| s.class == "requested"),
        "{:?}",
        run.end.switches.first()
    );
    assert_eq!(set_calls(&run).len(), MAX_DIRECT_SWITCHES);
    let words = refusals(&run);
    assert_eq!(words.len(), 1, "{words:?}");
    assert!(
        words[0].contains(&MAX_DIRECT_SWITCHES.to_string()) && words[0].contains(OPUS_GLOBAL),
        "{words:?}"
    );
    one_sentence(&words[0]);
    // Every message still went out: only the switch is refused, and the last prompt runs on the model of the last switch.
    let models = models_by_prompt(&run);
    assert_eq!(models.len(), MAX_DIRECT_SWITCHES + 2);
    assert_eq!(models.last().map(String::as_str), Some(OPUS_US));
}

fn sol_plan(routes: Vec<Route>) -> PromptPlan {
    PromptPlan {
        model: SOL_US.into(),
        ..plan(routes)
    }
}

/// Finding 6: a session on a vendor whose encrypted reasoning is bound to its Region (openai, `region_bound.json`) never moves to a route
/// that may serve from another Region: the ladder screens such routes out, and a requested switch to one (a `global.` profile)
/// is refused in one sentence; the run stays on its model.
#[tokio::test(start_paused = true)]
async fn dnew_r45bfix_a_requested_switch_from_a_region_bound_session_to_a_global_route_is_refused()
{
    let routes = vec![route(SOL_US), route(SONNET_GLOBAL), route(OPUS_US)];
    let run = asked(
        Script::new(Vec::new()),
        sol_plan(routes),
        SOL_US,
        &[SONNET_GLOBAL],
    )
    .await;
    assert!(set_calls(&run).is_empty(), "{:?}", set_calls(&run));
    assert!(run.end.switches.is_empty(), "{:?}", run.end.switches);
    assert_eq!(models_by_prompt(&run), [SOL_US, SOL_US]);
    let words = refusals(&run);
    assert_eq!(words.len(), 1, "{words:?}");
    assert!(
        words[0].contains(SONNET_GLOBAL) && words[0].contains(SOL_US),
        "{words:?}"
    );
    one_sentence(&words[0]);
}

/// Second review of issue 1281, finding 4: the Region refusal compares a model with a Region, not a model with a model.
#[tokio::test(start_paused = true)]
async fn dnew_r45bfixfix_the_region_refusal_says_the_conversation_is_bound_to_its_region() {
    let routes = vec![route(SOL_US), route(SONNET_GLOBAL), route(OPUS_US)];
    let run = asked(
        Script::new(Vec::new()),
        sol_plan(routes),
        SOL_US,
        &[SONNET_GLOBAL],
    )
    .await;
    assert_eq!(
        refusals(&run),
        [format!(
            "Model {SONNET_GLOBAL} may serve from another Region, and the conversation on {SOL_US} is bound to its Region, so the run stays on {SOL_US}."
        )]
    );
}

/// The guard of finding 6: the same session moves to a route in its own Region (`us.` to `us.`), as the ladder would.
#[tokio::test(start_paused = true)]
async fn dnew_r45bcov_a_requested_switch_from_a_region_bound_session_within_its_region_is_made() {
    let routes = vec![route(SOL_US), route(SONNET_GLOBAL), route(OPUS_US)];
    let run = asked(
        Script::new(Vec::new()),
        sol_plan(routes),
        SOL_US,
        &[OPUS_US],
    )
    .await;
    assert_eq!(set_calls(&run), [OPUS_US]);
    assert_eq!(models_by_prompt(&run), [SOL_US, OPUS_US]);
    assert_eq!(run.end.switches.len(), 1);
    assert_eq!(run.end.switches[0].kind, DirectSwitchKind::Model);
    assert!(refusals(&run).is_empty());
}

// ---- issue 1281, the review: the branches of a requested switch no test reached --------------------------------------

/// A requested model that is no route of the run is refused in one sentence that names the routes, and nothing is switched.
#[tokio::test(start_paused = true)]
async fn dnew_r45bcov_a_requested_model_that_is_no_route_is_refused_in_one_sentence() {
    let run = asked(
        Script::new(Vec::new()),
        plan(four()),
        OPUS_US,
        &["us.example.no-such-model"],
    )
    .await;
    assert!(set_calls(&run).is_empty());
    assert!(run.end.switches.is_empty());
    let words = refusals(&run);
    assert_eq!(
        words,
        [harness_protocol::model_choice::not_a_route_sentence(
            "us.example.no-such-model",
            &[
                OPUS_US.into(),
                OPUS_GLOBAL.into(),
                SONNET_GLOBAL.into(),
                SOL_US.into()
            ]
        )]
    );
    one_sentence(&words[0]);
}

/// A run without routes (no failover) has its own model as its one route: a request for another is refused with that model named.
#[tokio::test(start_paused = true)]
async fn dnew_r45bcov_a_request_on_a_run_without_routes_names_its_own_model() {
    let mut p = plan(four());
    p.failover = None;
    let run = asked(Script::new(Vec::new()), p, OPUS_US, &[SONNET_GLOBAL]).await;
    assert!(set_calls(&run).is_empty());
    assert_eq!(
        refusals(&run),
        [harness_protocol::model_choice::not_a_route_sentence(
            SONNET_GLOBAL,
            &[OPUS_US.into()]
        )]
    );
}

/// A requested model off the run's approved list is refused with the list's sentence (the routes hold only approved models; the list
/// is the plan's words), and nothing is switched.
#[tokio::test(start_paused = true)]
async fn dnew_r45bcov_a_requested_model_off_the_list_is_refused_with_the_list_sentence() {
    let mut p = plan(four());
    if let Some(f) = p.failover.as_mut() {
        f.allowed_models = vec![OPUS_US.into()];
    }
    let run = asked(Script::new(Vec::new()), p, OPUS_US, &[SOL_US]).await;
    assert!(set_calls(&run).is_empty());
    assert_eq!(
        refusals(&run),
        [harness_protocol::model_choice::not_allowed_sentence(
            SOL_US,
            &[OPUS_US.into()]
        )]
    );
}

/// A requested model the engine does not take is refused in one sentence with the engine's reason; the run stays on its model and no
/// switch is recorded.
#[tokio::test(start_paused = true)]
async fn dnew_r45bcov_a_requested_model_the_engine_refuses_leaves_the_run_on_its_model() {
    let mut script = Script::new(Vec::new());
    script.setting = Setting::Refuse(vec![SONNET_GLOBAL]);
    let run = asked(script, plan(four()), OPUS_US, &[SONNET_GLOBAL]).await;
    assert_eq!(set_calls(&run), [SONNET_GLOBAL]);
    assert!(run.end.switches.is_empty());
    assert_eq!(models_by_prompt(&run), [OPUS_US, OPUS_US]);
    let words = refusals(&run);
    assert_eq!(words.len(), 1, "{words:?}");
    assert!(
        words[0].starts_with(&format!(
            "The engine did not take model {SONNET_GLOBAL}, so the run stays on {OPUS_US}"
        )),
        "{words:?}"
    );
}

/// A request for the model the session is on switches nothing and records nothing; a request for the same model's other profile is a
/// switch of the kind `route`, and that model is the preferred route of the later prompts.
#[tokio::test(start_paused = true)]
async fn dnew_r45bcov_a_request_for_the_model_it_is_on_switches_nothing_and_its_other_profile_is_a_route()
 {
    let run = asked(
        Script::new(Vec::new()),
        plan(four()),
        OPUS_US,
        &[OPUS_US, OPUS_GLOBAL],
    )
    .await;
    assert_eq!(set_calls(&run), [OPUS_GLOBAL]);
    assert_eq!(run.end.switches.len(), 1);
    assert_eq!(run.end.switches[0].kind, DirectSwitchKind::Route);
    assert_eq!(run.end.switches[0].class, "requested");
    assert_eq!(run.end.final_model.as_deref(), Some(OPUS_GLOBAL));
    assert_eq!(models_by_prompt(&run), [OPUS_US, OPUS_US, OPUS_GLOBAL]);
    assert!(refusals(&run).is_empty());
}

/// The approved list of the stored request, checked again by the worker: a list that breaks the one check and a run whose own model is off
/// it end the run before any model call, in words that name the problem; a list that holds the model, and no list, pass it on.
#[test]
fn dnew_r45bcov_the_worker_checks_the_approved_list_of_the_stored_request_again() {
    use agentd::direct::request::allowed_models;
    let start = |list: &[&str]| -> harness_protocol::api::v1::StartDirectRunRequest {
        serde_json::from_value(json!({
            "prompt": "Fix the parser", "target": {"mode": "s3-only"}, "model": OPUS_US, "allowedModels": list
        }))
        .unwrap()
    };
    assert_eq!(
        allowed_models(&start(&[OPUS_GLOBAL, SONNET_GLOBAL]), OPUS_US).unwrap(),
        [OPUS_GLOBAL, SONNET_GLOBAL]
    );
    assert!(allowed_models(&start(&[]), OPUS_US).unwrap().is_empty());
    assert_eq!(
        allowed_models(&start(&[SONNET_GLOBAL]), OPUS_US).unwrap_err(),
        harness_protocol::model_choice::not_allowed_sentence(OPUS_US, &[SONNET_GLOBAL.into()])
    );
    let e = allowed_models(&start(&[OPUS_US, OPUS_US]), OPUS_US).unwrap_err();
    assert!(e.contains("twice"), "{e}");
}
