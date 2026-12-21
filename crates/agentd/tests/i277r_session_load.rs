//! Issue 277: when agentd itself restarts a dead engine and the restarted engine offers `loadSession`, agentd loads the session it had
//! (`session/load`) and resumes it with the fixed resume sentence; when the load is not possible or fails, the run goes on as before with a
//! fresh session on the same, restarted process. Whole agent, in process (one test runs the real `agentd serve`), with the fake engine and
//! its switch `FAKE_ACP_LOAD_SESSION` (`crates/ham-e2e/src/bin/fake-acp-engine.rs`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::config::Config;
use direct_support::{Answer, CfgEdit, Direct, Opts};
use harness_protocol::direct::{DirectAttemptKind, DirectOutcome, InstructAction};
use harness_protocol::envelope::EventType;
use serde_json::Value;
use std::time::Duration;

const FRESH: &str = "fresh_session_done";
const RESUME: &str = "A previous attempt on this work tree was interrupted. Inspect the work tree and continue the task.";
const LOADED_LINE: &str = "direct turn engine restarted: saved session loaded";

fn tuned() -> Option<CfgEdit> {
    Some(Box::new(|c: &mut Config| {
        c.direct.provider_retries = 3;
        c.direct.engine_stop_resumes = 1;
        c.direct.provider_retry_pause = Duration::from_millis(10);
        c.direct.input_margin = Duration::ZERO;
        c.direct.input_min_window = Duration::from_secs(1);
    }))
}

fn opts(wait_s: Option<u32>, env: &[(&'static str, &str)]) -> Opts {
    Opts {
        scenario: "engine_dies_then_fresh",
        engine_env: env.iter().map(|(k, v)| (*k, (*v).to_string())).collect(),
        input_wait_s: wait_s,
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

fn loads(d: &Direct) -> usize {
    methods_in(d)
        .iter()
        .filter(|m| *m == "session/load")
        .count()
}

fn notifies(d: &Direct, reason: &str) -> Vec<Value> {
    d.aws
        .progress("notify")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["reason"] == reason)
        .collect()
}

/// The fresh session of today after agentd's own restart of a dead engine: one `new-session` event and one `freshSessions` row.
fn todays_fresh_session(d: &Direct) {
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{s:?}");
    assert!(has_work(d));
    let ns = d.aws.progress("new-session");
    assert_eq!(
        ns.len(),
        1,
        "{:?}\n{}",
        d.aws.progress_kinds(),
        d.engine_trace()
    );
    assert_eq!(ns[0].1["trigger"], "harness");
    assert_eq!(ns[0].1["reason"], "engine_died");
    assert_eq!(ns[0].1["restartedProcess"], true);
    assert_eq!(s.fresh_sessions.len(), 1);
    assert!(s.fresh_sessions[0].restarted_process);
    assert!(notifies(d, "session_loaded").is_empty());
}

/// The engine dies on its first prompt; the restarted process offers `loadSession` and loads the session the first process served. No
/// second `session/new`, the next prompt is the resume sentence, and the run ends with the work done.
#[tokio::test(flavor = "multi_thread")]
async fn i277r_a_dead_engine_that_offers_load_resumes_its_saved_session() {
    let d = Direct::start(opts(
        None,
        &[
            ("FAKE_ACP_DIE_ON_PROMPT", "3"),
            ("FAKE_ACP_RESTART_SCENARIO", FRESH),
            ("FAKE_ACP_LOAD_SESSION", "serve"),
        ],
    ))
    .await;
    run(&d).await;
    let sessions = d.engine_sessions();
    assert!(
        sessions
            .iter()
            .any(|l| l == "load-session fake-session-0001 generation=1"),
        "the restarted engine was not asked to load the session it had: {sessions:?}\n{}",
        d.engine_trace()
    );
    assert_eq!(
        sessions,
        [
            "new-session fake-session-0001 generation=0",
            "prompt fake-session-0001 history=0",
            "load-session fake-session-0001 generation=1",
            "prompt fake-session-0001 history=1",
        ],
        "no second session/new"
    );
    let news = methods_in(&d)
        .iter()
        .filter(|m| *m == "session/new")
        .count();
    assert_eq!(news, 1);
    let prompts = d.prompts_received();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert_eq!(prompts[1], RESUME, "the next prompt is the resume sentence");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{s:?}");
    assert!(has_work(&d));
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
    let detail = said[0]["detail"].as_str().unwrap();
    assert!(detail.contains("loaded its saved conversation"), "{detail}");
    let lines = d.log.lines();
    assert!(lines.iter().any(|l| l == LOADED_LINE), "{lines:?}");
    // The replayed tool call is history: one tool summary for it (the first process's), and the run's count is the first process's one
    // call and the resumed attempt's three.
    let summaries = d
        .events_of(EventType::ToolSummary)
        .into_iter()
        .filter(|v| v["toolCallId"] == "die-1")
        .count();
    assert_eq!(summaries, 1, "the replayed call is no new tool call");
    assert_eq!(s.tool_calls, 4, "{s:?}");
}

/// The restarted engine offers `loadSession` and refuses the load: today's fresh session on the same, restarted process.
#[tokio::test(flavor = "multi_thread")]
async fn i277r_a_refused_load_gives_todays_fresh_session() {
    let d = Direct::start(opts(
        None,
        &[
            ("FAKE_ACP_DIE_ON_PROMPT", "3"),
            ("FAKE_ACP_RESTART_SCENARIO", FRESH),
            ("FAKE_ACP_LOAD_SESSION", "refuse"),
        ],
    ))
    .await;
    run(&d).await;
    assert_eq!(
        loads(&d),
        1,
        "the load was tried once: {:?}",
        methods_in(&d)
    );
    todays_fresh_session(&d);
    let lines = d.log.lines();
    assert!(
        lines
            .iter()
            .any(|l| l.contains("saved session not loaded (the engine refused the load")),
        "{lines:?}"
    );
}

/// The restarted engine offers no `loadSession` (every recorded handshake says `false`): no load is tried, and the log says why.
#[tokio::test(flavor = "multi_thread")]
async fn i277r_an_engine_that_offers_no_load_gets_todays_fresh_session() {
    let d = Direct::start(opts(
        None,
        &[
            ("FAKE_ACP_DIE_ON_PROMPT", "3"),
            ("FAKE_ACP_RESTART_SCENARIO", FRESH),
        ],
    ))
    .await;
    run(&d).await;
    assert_eq!(loads(&d), 0, "{:?}", methods_in(&d));
    todays_fresh_session(&d);
    let lines = d.log.lines();
    assert!(
        lines
            .iter()
            .any(|l| l.contains("saved session not loaded (the engine offers no loadSession)")),
        "{lines:?}"
    );
}

/// `AGENTD_DIRECT_SESSION_LOAD=0` on the real `agentd serve`: an engine that offers the load gets today's fresh session and no `session/load`.
#[tokio::test(flavor = "multi_thread")]
async fn i277r_the_switch_at_0_sends_no_load_and_gives_todays_fresh_session() {
    let mut o = opts(
        None,
        &[
            ("FAKE_ACP_DIE_ON_PROMPT", "3"),
            ("FAKE_ACP_RESTART_SCENARIO", FRESH),
            ("FAKE_ACP_LOAD_SESSION", "serve"),
        ],
    );
    o.agentd_env = vec![("AGENTD_DIRECT_SESSION_LOAD", "0".to_string())];
    let d = Direct::start_process(o).await;
    run(&d).await;
    assert_eq!(loads(&d), 0, "{:?}", methods_in(&d));
    todays_fresh_session(&d);
    let log = d.process.as_ref().unwrap().log_text();
    assert!(
        log.contains("saved session not loaded (the switch is off)"),
        "{log}"
    );
}

/// Every process dies on its prompt: after the one load the second death asks as today (`engine_died`, no continue).
#[tokio::test(flavor = "multi_thread")]
async fn i277r_a_second_death_after_a_load_asks_as_today() {
    let d = Direct::start(opts(
        Some(30),
        &[
            ("FAKE_ACP_DIE_ON_PROMPT", "3"),
            ("FAKE_ACP_LOAD_SESSION", "serve"),
        ],
    ))
    .await;
    d.aws
        .instruct_on("needs-input", Answer::new(InstructAction::Finish));
    run(&d).await;
    assert_eq!(
        notifies(&d, "session_loaded").len(),
        1,
        "the first restart loaded the session: {:?}\n{}",
        d.aws.progress_kinds(),
        d.engine_trace()
    );
    assert_eq!(loads(&d), 1, "{:?}", methods_in(&d));
    let q = d.aws.progress("needs-input");
    assert_eq!(q.len(), 1, "{:?}", d.aws.progress_kinds());
    let q = &q[0].1;
    assert_eq!(q["reason"], "engine_died", "{q}");
    assert_eq!(q["canContinue"], false);
    assert_eq!(
        q["options"],
        serde_json::json!(["new_session_with_prompt", "finish"])
    );
    assert_eq!(d.summary().outcome, DirectOutcome::StoppedEngineDied);
    assert!(d.aws.progress("new-session").is_empty());
}

/// A person's answer "new session" restarts nothing by load: the second death asks, the person asks for a new session, and the engine
/// (which offers `loadSession`) is sent `session/new` and never `session/load` for it. The automatic restart before it is off here
/// (`AGENTD_DIRECT_AUTO_SESSIONS_MAX` 0), so the only restart is the person's.
#[tokio::test(flavor = "multi_thread")]
async fn i277r_a_persons_new_session_never_loads() {
    let mut o = opts(
        Some(30),
        &[
            ("FAKE_ACP_DIE_ON_PROMPT", "3"),
            ("FAKE_ACP_RESTART_SCENARIO", FRESH),
            ("FAKE_ACP_LOAD_SESSION", "serve"),
        ],
    );
    o.edit_cfg = Some(Box::new(|c: &mut Config| {
        c.direct.provider_retries = 3;
        c.direct.provider_retry_pause = Duration::from_millis(10);
        c.direct.input_margin = Duration::ZERO;
        c.direct.input_min_window = Duration::from_secs(1);
        c.direct.auto_sessions_max = 0;
    }));
    let d = Direct::start(o).await;
    d.aws.instruct_on(
        "needs-input",
        Answer::new(InstructAction::NewSessionWithPrompt).text("start again from the files"),
    );
    run(&d).await;
    assert_eq!(loads(&d), 0, "{:?}", methods_in(&d));
    let ns = d.aws.progress("new-session");
    assert_eq!(ns.len(), 1, "{:?}", d.aws.progress_kinds());
    assert_eq!(ns[0].1["trigger"], "user");
    assert!(notifies(&d, "session_loaded").is_empty());
    assert_eq!(d.summary().outcome, DirectOutcome::ReportedDone);
}

/// A conversation the provider refuses (`replay_rejected`, the `history_unusable` stop): the history is what failed, so the automatic
/// fresh session never loads it, even from an engine that offers `loadSession`.
#[tokio::test(flavor = "multi_thread")]
async fn i277r_a_history_unusable_stop_never_loads() {
    let mut o = opts(
        None,
        &[
            ("FAKE_ACP_NEW_SESSION_SCENARIO", FRESH),
            ("FAKE_ACP_RESTART_SCENARIO", FRESH),
            ("FAKE_ACP_LOAD_SESSION", "serve"),
        ],
    );
    o.scenario = "replay_rejected_then_fresh_done";
    let d = Direct::start(o).await;
    run(&d).await;
    assert!(
        !notifies(&d, "history_unusable").is_empty(),
        "{:?}",
        d.aws.progress_kinds()
    );
    assert_eq!(loads(&d), 0, "{:?}", methods_in(&d));
    let ns = d.aws.progress("new-session");
    assert_eq!(ns.len(), 1, "{:?}", d.aws.progress_kinds());
    assert_eq!(ns[0].1["reason"], "replay_rejected");
    assert!(notifies(&d, "session_loaded").is_empty());
    assert_eq!(d.summary().outcome, DirectOutcome::ReportedDone);
}

/// Issue 309: the question is refused once by the plane (409 `event-behind-shard`, nothing stored); agentd re-mints it, the
/// stored question names its new id as its request id, the person answers that id, and the run's open window takes the answer: the run
/// finishes on it as it does without the refusal.
#[tokio::test(flavor = "multi_thread")]
async fn i309_a_question_refused_behind_the_shard_and_re_minted_is_answered_by_its_new_id() {
    let d = Direct::start(opts(
        Some(30),
        &[
            ("FAKE_ACP_DIE_ON_PROMPT", "3"),
            ("FAKE_ACP_LOAD_SESSION", "serve"),
        ],
    ))
    .await;
    d.aws.refuse_behind_once("needs-input");
    d.aws
        .instruct_on("needs-input", Answer::new(InstructAction::Finish));
    run(&d).await;
    let q = d.aws.progress("needs-input");
    assert_eq!(q.len(), 1, "{:?}", d.aws.progress_kinds());
    let (id, payload) = &q[0];
    assert_eq!(
        payload["requestId"],
        serde_json::json!(id),
        "the stored question names its own id"
    );
    let received = d.aws.progress("input-received");
    assert_eq!(
        received.len(),
        1,
        "the window took the answer: {:?}",
        d.aws.progress_kinds()
    );
    assert_eq!(d.summary().outcome, DirectOutcome::StoppedEngineDied);
}
