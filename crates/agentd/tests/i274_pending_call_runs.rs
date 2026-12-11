//! Issue 274: a quiet sub-agent against the silence limit. The pinned Cline, launched with `--auto-approve true`, announces each tool call
//! `pending` only once the model's input for it is complete, runs it at once and never sends `in_progress`; the next line is the call's
//! `completed`.
//! The engine here is in-process and replays that wire with
//! the clock paused, through the real driver: a call of the qualified engine that is open is a tool at work and holds the silence clock,
//! while a silence after it ends, and every silence of an engine whose `pending` is the model still writing (OpenCode), keep the limit.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::b790_support;

use agentd::acp::Activity;
use agentd::direct::classify::classify;
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::{DriverEnd, NoProbe, PromptPlan, run_direct_prompt};
use agentd::direct::retry::RetryPolicy;
use agentd::events::EventRecorder;
use b790_support::{
    MODEL, MODEL_VALUE, Received, Script, Step, TOP, chunk, engine, methods, tool, tool_done,
};
use harness_protocol::direct::DirectOutcome;
use std::time::Duration;

/// The run's silence limit: agentd's default.
const SILENCE_S: u64 = 900;
/// How long the scripted call stays quiet: longer than the limit, as in the probe (960 s against 900 s).
const QUIET_S: u64 = 960;

fn plan(engine: &str) -> PromptPlan {
    PromptPlan {
        cwd: TOP.into(),
        engine: engine.into(),
        model: MODEL.into(),
        prompt: "Use a helper agent to check the repository.".into(),
        nudge: None,
        cancel: None,
        timeout: Duration::from_secs(27_900),
        silence: Duration::from_secs(SILENCE_S),
        retry: RetryPolicy::off(),
        failover: None,
        engine_stop_resumes: 0,
    }
}

async fn run(engine_name: &str, steps: Vec<Step>) -> (DriverEnd, Received) {
    let model = if engine_name == "opencode" {
        MODEL_VALUE
    } else {
        MODEL
    };
    let (client, received, _) = engine(Script {
        model: model.into(),
        prompts: vec![steps],
        ..Script::default()
    });
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let mut collector =
        DirectCollector::new(EventRecorder::new("run1", "direct")).with_engine(engine_name);
    let end = run_direct_prompt(
        &mut client,
        &mut collector,
        &activity,
        &plan(engine_name),
        &NoProbe,
    )
    .await;
    // The engine's reader task records a cancel a moment after it was written.
    tokio::time::sleep(Duration::from_millis(10)).await;
    (end, received)
}

/// The wire of the probe: the call announced `pending`, quiet for `QUIET_S`, `completed`, the final message and the answer.
fn quiet_call(id: &str, title: &str) -> Vec<Step> {
    vec![
        tool(id, title, "pending"),
        Step::Sleep(QUIET_S),
        tool_done(id),
        chunk("The helper found nothing to change."),
        Step::Finish("end_turn"),
    ]
}

fn cancelled(received: &Received) -> bool {
    methods(received).iter().any(|m| m == "session/cancel")
}

#[tokio::test(start_paused = true)]
async fn i274_a_helper_agent_that_stays_quiet_past_the_silence_limit_is_not_a_stall() {
    let (end, received) = run(
        "cline",
        quiet_call(
            "h1",
            "spawn_agent: Check the repository and report what you found.",
        ),
    )
    .await;
    let c = classify(&end.raw);
    assert_eq!(
        c.outcome,
        DirectOutcome::ReportedDone,
        "{:?} {:?}",
        end.raw.watched,
        c.detail
    );
    assert!(!cancelled(&received), "{:?}", methods(&received));
}

#[tokio::test(start_paused = true)]
async fn i274_a_command_that_stays_quiet_past_the_silence_limit_is_not_a_stall() {
    // The parent's own command under a command limit the user raised above the silence limit (`commands.timeout_seconds`, at most 1,800 s).
    let (end, received) = run("cline", quiet_call("c1", "run_commands: sleep 960")).await;
    let c = classify(&end.raw);
    assert_eq!(
        c.outcome,
        DirectOutcome::ReportedDone,
        "{:?} {:?}",
        end.raw.watched,
        c.detail
    );
    assert!(!cancelled(&received), "{:?}", methods(&received));
}

#[tokio::test(start_paused = true)]
async fn i274_a_silence_after_the_call_ended_still_ends_the_prompt_at_the_limit() {
    let (end, received) = run(
        "cline",
        vec![
            tool("h1", "spawn_agent: Check the repository", "pending"),
            Step::Sleep(30),
            tool_done("h1"),
            Step::Silent,
        ],
    )
    .await;
    assert_eq!(classify(&end.raw).outcome, DirectOutcome::StoppedSilence);
    assert!(cancelled(&received), "{:?}", methods(&received));
}

#[tokio::test(start_paused = true)]
async fn i274_the_tool_idle_limit_counts_an_open_pending_call_of_an_engine_that_runs_it() {
    // A stage may set a tool-idle limit (`AGENTD_DIRECT_TOOL_IDLE_S`): for an engine whose `pending` is a call it runs, a pending call
    // with no line for the limit is a stuck tool, as an `in_progress` one is; for every other engine it is not a tool at all.
    for (runs, stuck) in [(true, true), (false, false)] {
        let a = Activity::new();
        a.set_tool_idle(Some(Duration::from_secs(600)));
        a.set_pending_runs(runs);
        a.prompt_sent();
        a.observe_update(
            &serde_json::json!({"sessionUpdate": "tool_call", "toolCallId": "h1",
            "title": "spawn_agent: Check the repository", "status": "pending"}),
        );
        assert_eq!(
            a.tools_in_flight(),
            usize::from(runs),
            "pending_runs={runs}"
        );
        tokio::time::advance(Duration::from_secs(601)).await;
        assert_eq!(
            a.tool_idle_exceeded().is_some(),
            stuck,
            "pending_runs={runs}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn i274_an_engine_whose_pending_is_the_model_still_writing_keeps_the_limit() {
    // OpenCode announces a call `pending` while its input still streams and sends `in_progress` when it runs: a silence there is the
    // provider's (`stall.rs`, `only_a_running_tool_call_holds_the_watchdog_open`).
    let (end, received) = run(
        "opencode",
        vec![tool("t1", "bash", "pending"), Step::Silent],
    )
    .await;
    assert_eq!(classify(&end.raw).outcome, DirectOutcome::StoppedSilence);
    assert!(cancelled(&received), "{:?}", methods(&received));
}
