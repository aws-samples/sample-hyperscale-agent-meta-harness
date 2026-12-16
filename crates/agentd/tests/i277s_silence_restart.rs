//! Issue 277: the second silence of a run restarts the engine as agentd restarts a dead one, while the run has its automatic session left.
//! The restarted engine loads the saved session when it offers `loadSession`; otherwise today's fresh session starts on the same work tree;
//! with no automatic session (`AGENTD_DIRECT_AUTO_SESSIONS_MAX=0`) the second silence asks as before. Whole agent, in process (one test runs
//! the real `agentd serve`), with the fake engine and its switches `FAKE_ACP_SILENCE_S`, `FAKE_ACP_SILENCE_PROMPTS`,
//! `FAKE_ACP_CANCEL_DELAY_MS`, `FAKE_ACP_RESTART_SCENARIO` and `FAKE_ACP_LOAD_SESSION` (`crates/ham-e2e/src/bin/fake-acp-engine.rs`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::config::Config;
use direct_support::{Answer, CfgEdit, Direct, Opts};
use harness_protocol::direct::{DirectAttemptKind, DirectOutcome, InstructAction};
use serde_json::Value;
use std::time::Duration;

const FRESH: &str = "fresh_session_done";
const RESUME: &str = "A previous attempt on this work tree was interrupted. Inspect the work tree and continue the task.";
const LOADED_LINE: &str = "direct turn engine restarted: saved session loaded";
const RESTART_LINE: &str = "; the run restarts the engine";
const SILENCE_LOADED: &str = "Cline sent no output, so the harness started it again; it loaded its saved conversation and goes on with the task.";

fn tuned() -> Option<CfgEdit> {
    Some(Box::new(|c: &mut Config| {
        c.direct.provider_retries = 3;
        c.direct.provider_retry_pause = Duration::from_millis(10);
        c.direct.input_margin = Duration::ZERO;
        c.direct.input_min_window = Duration::from_secs(1);
    }))
}

/// The engine is silent on the first two prompts of the run (the prompt and the resume of the first silence) and answers a cancel after a
/// moment, as the real one does; a restarted process plays `fresh_session_done`.
fn opts(wait_s: Option<u32>, load: Option<&str>) -> Opts {
    let mut env = vec![
        ("FAKE_ACP_SILENCE_S", "30".to_string()),
        ("FAKE_ACP_SILENCE_PROMPTS", "2".to_string()),
        ("FAKE_ACP_CANCEL_DELAY_MS", "200".to_string()),
        ("FAKE_ACP_RESTART_SCENARIO", FRESH.to_string()),
    ];
    if let Some(l) = load {
        env.push(("FAKE_ACP_LOAD_SESSION", l.to_string()));
    }
    Opts {
        scenario: "silence_then_done",
        engine_env: env,
        input_wait_s: wait_s,
        provider_silence_s: Some(1),
        edit_cfg: tuned(),
        ..Opts::default()
    }
}

async fn run(d: &Direct) {
    d.invoke().await;
    d.wait_healthy().await;
}

fn has_work(d: &Direct) -> bool {
    std::fs::read_to_string(d.worktree().join("src/calc.py"))
        .unwrap_or_default()
        .contains("def percent_change(a, b):")
}

/// The JSON-RPC methods the fake engine received, in order, over every process of the run.
fn methods_in(d: &Direct) -> Vec<String> {
    d.fake_engine_log()
        .lines()
        .filter_map(|l| l.strip_prefix("in "))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| v["method"].as_str().map(str::to_string))
        .collect()
}

fn count(d: &Direct, method: &str) -> usize {
    methods_in(d).iter().filter(|m| *m == method).count()
}

fn notifies(d: &Direct, reason: &str) -> Vec<Value> {
    d.aws
        .progress("notify")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["reason"] == reason)
        .collect()
}

/// The log line of the restart after a second silence.
fn said_restart(d: &Direct) -> bool {
    d.log
        .lines()
        .iter()
        .any(|l| l.starts_with("direct turn silence: ") && l.ends_with(RESTART_LINE))
}

/// Today's fresh session after a second silence: one `new-session` event and one `freshSessions` row with trigger `harness`, reason
/// `silence` and the process restarted, no question, and the run done.
fn a_fresh_session_after_the_silence(d: &Direct) {
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::ReportedDone,
        "{s:?}\n{}",
        d.engine_trace()
    );
    assert!(has_work(d));
    assert!(
        d.aws.progress("needs-input").is_empty(),
        "{:?}",
        d.aws.progress_kinds()
    );
    let ns = d.aws.progress("new-session");
    assert_eq!(
        ns.len(),
        1,
        "{:?}\n{}",
        d.aws.progress_kinds(),
        d.engine_trace()
    );
    assert_eq!(ns[0].1["trigger"], "harness");
    assert_eq!(ns[0].1["reason"], "silence");
    assert_eq!(ns[0].1["restartedProcess"], true);
    assert_eq!(s.fresh_sessions.len(), 1);
    assert_eq!(s.fresh_sessions[0].trigger, "harness");
    assert_eq!(s.fresh_sessions[0].reason, "silence");
    assert!(s.fresh_sessions[0].restarted_process);
    assert!(notifies(d, "session_loaded").is_empty());
    assert!(said_restart(d), "{:?}", d.log.lines());
}

/// The second silence with the automatic session left: the restarted stand-in offers `loadSession` and loads the first session. No second
/// `session/new`, the next prompt is the resume sentence, one `session_loaded` notice with the silence sentence, no question, no fresh
/// session, and the run ends with the work done.
#[tokio::test(flavor = "multi_thread")]
async fn i277s_a_second_silence_restarts_the_stand_in_which_loads_its_saved_session() {
    let d = Direct::start(opts(None, Some("serve"))).await;
    run(&d).await;
    let sessions = d.engine_sessions();
    assert!(
        sessions
            .iter()
            .any(|l| l == "load-session fake-session-0001 generation=1"),
        "the restarted engine was not asked to load the session it had: {sessions:?}\n{}",
        d.engine_trace()
    );
    assert_eq!(count(&d, "session/new"), 1, "{:?}", methods_in(&d));
    assert_eq!(count(&d, "session/load"), 1, "{:?}", methods_in(&d));
    let prompts = d.prompts_received();
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert_eq!(prompts[1], RESUME, "the first silence's resume");
    assert_eq!(prompts[2], RESUME, "the loaded session's resume");
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::ReportedDone,
        "{s:?}\n{}",
        d.engine_trace()
    );
    assert!(has_work(&d));
    assert!(
        d.aws.progress("needs-input").is_empty(),
        "{:?}",
        d.aws.progress_kinds()
    );
    assert!(
        d.aws.progress("new-session").is_empty(),
        "a load is no fresh session"
    );
    assert!(s.fresh_sessions.is_empty(), "{:?}", s.fresh_sessions);
    assert_eq!(
        s.attempts.last().map(|a| a.kind),
        Some(DirectAttemptKind::Resume)
    );
    let said = notifies(&d, "session_loaded");
    assert_eq!(said.len(), 1, "{:?}", d.aws.progress_kinds());
    assert_eq!(said[0]["detail"], SILENCE_LOADED);
    let lines = d.log.lines();
    assert!(lines.iter().any(|l| l == LOADED_LINE), "{lines:?}");
    assert!(said_restart(&d), "{lines:?}");
}

/// The restarted stand-in offers `loadSession` and refuses the load: today's fresh session with reason `silence`, and the log says why.
#[tokio::test(flavor = "multi_thread")]
async fn i277s_a_refused_load_after_a_silence_gives_a_fresh_session_with_reason_silence() {
    let d = Direct::start(opts(None, Some("refuse"))).await;
    run(&d).await;
    assert_eq!(count(&d, "session/load"), 1, "{:?}", methods_in(&d));
    a_fresh_session_after_the_silence(&d);
    assert!(
        d.log
            .lines()
            .iter()
            .any(|l| l.contains("saved session not loaded (the engine refused the load")),
        "{:?}",
        d.log.lines()
    );
}

/// The restarted stand-in offers no `loadSession`: no load, today's fresh session with reason `silence`, and the log says why.
#[tokio::test(flavor = "multi_thread")]
async fn i277s_an_engine_that_offers_no_load_gets_a_fresh_session_with_reason_silence() {
    let d = Direct::start(opts(None, None)).await;
    run(&d).await;
    assert_eq!(count(&d, "session/load"), 0, "{:?}", methods_in(&d));
    a_fresh_session_after_the_silence(&d);
    assert!(
        d.log
            .lines()
            .iter()
            .any(|l| l.contains("saved session not loaded (the engine offers no loadSession)")),
        "{:?}",
        d.log.lines()
    );
}

/// `AGENTD_DIRECT_SESSION_LOAD=0` on the real `agentd serve`: the second silence still restarts the engine, always as a fresh session.
#[tokio::test(flavor = "multi_thread")]
async fn i277s_the_load_switch_at_0_restarts_after_a_silence_with_a_fresh_session() {
    let mut o = opts(None, Some("serve"));
    o.agentd_env = vec![("AGENTD_DIRECT_SESSION_LOAD", "0".to_string())];
    let d = Direct::start_process(o).await;
    run(&d).await;
    assert_eq!(count(&d, "session/load"), 0, "{:?}", methods_in(&d));
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{s:?}");
    let ns = d.aws.progress("new-session");
    assert_eq!(ns.len(), 1, "{:?}", d.aws.progress_kinds());
    assert_eq!(ns[0].1["reason"], "silence");
    assert_eq!(ns[0].1["restartedProcess"], true);
    let log = d.process.as_ref().unwrap().log_text();
    assert!(
        log.contains("saved session not loaded (the switch is off)"),
        "{log}"
    );
}

/// No automatic session (`AGENTD_DIRECT_AUTO_SESSIONS_MAX=0`, here through the worker's settings): the second silence asks as today
/// (`silence`, no continue, a new session or the end) and nothing is restarted before the person answers.
#[tokio::test(flavor = "multi_thread")]
async fn i277s_with_auto_sessions_max_0_the_second_silence_asks_as_today() {
    let mut o = opts(Some(30), Some("serve"));
    o.edit_cfg = Some(Box::new(|c: &mut Config| {
        c.direct.provider_retries = 3;
        c.direct.provider_retry_pause = Duration::from_millis(10);
        c.direct.input_margin = Duration::ZERO;
        c.direct.input_min_window = Duration::from_secs(1);
        c.direct.auto_sessions_max = 0;
    }));
    let d = Direct::start(o).await;
    d.aws
        .instruct_on("needs-input", Answer::new(InstructAction::Finish));
    run(&d).await;
    let q = d.aws.progress("needs-input");
    assert_eq!(q.len(), 1, "{:?}", d.aws.progress_kinds());
    let q = &q[0].1;
    assert_eq!(q["reason"], "silence", "{q}");
    assert_eq!(q["canContinue"], false);
    assert_eq!(
        q["options"],
        serde_json::json!(["new_session_with_prompt", "finish"])
    );
    assert_eq!(count(&d, "session/load"), 0, "{:?}", methods_in(&d));
    assert_eq!(
        count(&d, "initialize"),
        1,
        "no restart: {:?}",
        methods_in(&d)
    );
    assert!(d.aws.progress("new-session").is_empty());
    assert_eq!(d.summary().outcome, DirectOutcome::StoppedSilence);
}

/// Issue 277, a guard of the goal loop under the default budget (one automatic session): a goal round that goes silent
/// (`goal_silent_round`) is resumed once, its second silence restarts the engine once (the restarted process plays `fresh_session_done`),
/// the goal module keeps writing its phases, and no brake stops the run.
#[tokio::test(flavor = "multi_thread")]
async fn i277s_a_silent_goal_round_restarts_the_engine_once_under_the_default_budget() {
    use agentd::direct::Deps;
    use agentd::direct::goal::GoalHook;
    use agentd::direct::goal::settings::GoalSettings;
    use agentd::direct::hooks::{DirectHook, Hooks};
    use std::sync::Arc;
    let d = Direct::start(Opts {
        scenario: "goal_silent_round",
        timeout_s: 60,
        provider_silence_s: Some(2),
        engine_env: vec![("FAKE_ACP_RESTART_SCENARIO", FRESH.to_string())],
        edit_cfg: tuned(),
        ..Opts::default()
    })
    .await;
    let plugins = common::plugin_folder().display().to_string();
    let goal_env: Vec<(&str, String)> = vec![
        ("AGENTD_GOAL_PLUGIN_DIR", plugins),
        ("AGENTD_GOAL_POLL_MS", "20".into()),
        ("AGENTD_GOAL_SETTLE_MS", "150".into()),
        ("AGENTD_GOAL_DEAD_GRACE_MS", "150".into()),
        ("AGENTD_GOAL_KICK_AFTER_S", "1".into()),
        ("AGENTD_GOAL_DRAIN_S", "3".into()),
        ("AGENTD_GOAL_CLEARED_CONFIRM_MS", "200".into()),
        ("AGENTD_GOAL_FALLBACK_QUIET_S", "1".into()),
        ("AGENTD_GOAL_CLAIM_WAIT_MS", "300".into()),
        ("AGENTD_GOAL_EVENTS_EVERY_S", "0".into()),
    ];
    let settings = GoalSettings::from_lookup(&|k| {
        goal_env
            .iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| v.clone())
    });
    let goal =
        GoalHook::for_engine("cline", settings).expect("the plugin folder is in the repository");
    let modules: Vec<Arc<dyn DirectHook>> = vec![goal];
    let deps = Deps {
        hooks: Some(Hooks::new(modules)),
        ..Deps::default()
    };
    let _ = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let restarts = d
        .log
        .lines()
        .iter()
        .filter(|l| l.starts_with("direct turn silence: ") && l.ends_with(RESTART_LINE))
        .count();
    assert_eq!(
        restarts,
        1,
        "one restart: {:?}\n{}",
        d.log.lines(),
        d.engine_trace()
    );
    let phases: Vec<String> = d
        .aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v["phase"].as_str().unwrap_or_default().to_string())
        .collect();
    assert!(
        !phases.is_empty(),
        "the goal module wrote its phases: {}",
        d.engine_trace()
    );
    assert!(!phases.iter().any(|p| p == "brake"), "no brake: {phases:?}");
    assert!(
        d.aws.progress("needs-input").is_empty(),
        "no question while the automatic session was left: {:?}",
        d.aws.progress_kinds()
    );
}
