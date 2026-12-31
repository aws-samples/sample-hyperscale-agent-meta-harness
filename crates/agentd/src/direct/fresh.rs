//! The fresh session: a new
//! session in the SAME work tree, started either by agentd (a saved conversation the provider rejects, a full context window, a dead
//! engine) or by the person's answer. The new session sees the files as they are and a harness-written prompt; it does not see the old
//! conversation.
//!
//! This module does the wire part: optionally stop the engine process and start it again ([`Respawn`], used when the engine is dead, hung,
//! or keeps its counters between sessions), `initialize` after a restart, `session/new`, the check that the engine took the user's model
//! (never `session/set_config_option`, never a route exclusion), and the `new-session` event. The prompt and the digest are built by the
//! caller ([`crate::direct::input`]); the first send of the new session is the caller's `prompt_with_retry_from`.
//!
//! Issue 277: when agentd itself restarted a dead engine, or one silent a second time ([`FreshSpec::load`]), [`try_load`] first loads the
//! session the run had into the new process (`session/load`) when that process offers `loadSession`; the conversation then goes on with
//! the fixed resume sentence and no fresh session starts. Every way the load is not possible ends in the fresh session above, on the same
//! process.

use crate::acp::{AcpClient, AcpError, Activity};
use crate::direct::collector::DirectCollector;
use crate::direct::driver::{
    Fail, Inner, PromptPlan, Respawn, SessionTrigger, init_params, model_option, step,
};
use crate::direct::failover::FailoverRecord;
use crate::direct::hooks::{Event, SessionEnd, SessionEnded, SessionStarted};
use crate::engine::config::{acp_model_value, catalog_model_id};
use crate::time::{format_rfc3339, now_unix};
use harness_protocol::direct::{
    DIRECT_TURN, DirectFreshSession, DirectSwitch, DirectSwitchKind, MAX_DIRECT_SWITCHES,
    NewSessionPayload, PROGRESS_NEW_SESSION,
};
use harness_protocol::model_choice::same_model;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};

/// What a fresh session needs to know before it starts.
#[derive(Clone, Debug)]
pub struct FreshSpec {
    /// Stop the engine process and start it again first.
    pub restart: bool,
    /// Issue 277: after the restart, load the session the run had (`session/load`) when the new process offers `loadSession`
    /// ([`try_load`]); a session that is not loaded is a fresh session with [`Self::prompt`]. Set only for agentd's own restart of a
    /// dead engine or of one silent a second time; the host's switch `AGENTD_DIRECT_SESSION_LOAD` decides whether the load is tried.
    pub load: bool,
    /// The harness-written first prompt of the new session.
    pub prompt: String,
    pub trigger: SessionTrigger,
    /// The reason word of the stop that led here (`engine_stop`, `replay_rejected`, ...).
    pub reason: String,
    /// The question this answers; `None` for agentd's own fresh session.
    pub request_id: Option<String>,
    pub digest_bytes: u64,
    pub digest_sha256: String,
}

/// The `new-session` event.
pub fn new_session_event(n: u32, spec: &FreshSpec, prompt_bytes: usize) -> Value {
    let p = NewSessionPayload {
        turn: DIRECT_TURN,
        kind: PROGRESS_NEW_SESSION.to_string(),
        text: format!("Restarted from the work tree: fresh session {n}."),
        request_id: spec.request_id.clone(),
        session: n,
        trigger: spec.trigger.as_str().to_string(),
        reason: spec.reason.clone(),
        restarted_process: spec.restart,
        digest_bytes: spec.digest_bytes,
        prompt_bytes: prompt_bytes as u64,
    };
    serde_json::to_value(&p).unwrap_or(Value::Null)
}

fn could_not_start(stage: &'static str, why: impl std::fmt::Display) -> Box<Fail> {
    Box::new(Fail {
        // Not a setup failure of the run (row 1 of the stop table): the run was going, and the engine is what failed.
        setup: false,
        stage,
        err: AcpError::Protocol(format!("a fresh session could not start ({stage}): {why}")),
        fresh_start: true,
    })
}

/// How [`start`] ended: a fresh session, or the session the run had, loaded in the restarted process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Started {
    Fresh(String),
    Loaded(String),
}

/// Starts the new session and returns its id. `inner` learns the session, the model the engine reported, and that the usage of the
/// session before is final. On any failure the stage ends with an error that the stop table reads as a dead engine (rows 16 and 17
/// of the state machine decide what follows).
pub(crate) async fn start<R, W, S>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Arc<Activity>,
    plan: &PromptPlan,
    inner: &mut Inner,
    host: &mut S,
    spec: &FreshSpec,
) -> Result<Started, Box<Fail>>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
    S: Respawn<R = R, W = W>,
{
    // What the session before used is final from here on, whatever happens next.
    // Issue 1335: the heartbeats' figure seals what it holds as the base of the next session's figures, under the number that session
    // will get (`inner.sessions += 1` below gives it to the collector); a late figure of the session before is ignored from now on.
    collector.note_session_start(inner.sessions.saturating_add(1), &plan.model);
    inner.usage.new_session(collector.usage());
    collector.note_tally(inner.usage.total());
    let initialized = if spec.restart {
        let (reader, writer) = host
            .respawn()
            .await
            .map_err(|e| could_not_start("restart", e))?;
        client.replace_io(reader, writer);
        // The prompts begun so far went to the processes before this one. The new process numbers its runs from 1,
        // and the driver counts the prompts it begins in it from here.
        inner.process_began_at = collector.prompts_begun();
        // Issue 1035: no run of the new process was numbered before its first prompt.
        inner.runs_not_prompted = 0;
        // The new process has run nothing: its silence is counted from now, and no tool of the old one is open.
        activity.reset_for_stage();
        step(client, collector, "initialize", "initialize", init_params())
            .await
            .map_err(|f| could_not_start(f.stage, f.err))?
    } else {
        // Issue 1035: the process is kept and its observer's numbers go on. The runs it numbered before this change, the
        // rounds of the engine's own among them, are counted from the rounds log's highest run number now.
        let highest = collector.hooks().highest_run();
        inner.session_kept_process(collector, highest);
        Value::Null
    };
    // Issue 277: agentd's own restart of a dead engine loads the session it had, when the restarted engine offers that.
    if spec.load && !host.loads_sessions() {
        collector.log_line(
            "direct turn engine restarted: saved session not loaded (the switch is off); a fresh session starts",
        );
    }
    if spec.load && host.loads_sessions() {
        match try_load(client, collector, plan, inner, &initialized, &spec.reason).await {
            Loaded::Yes(sid, answer) => {
                // Issue 1335: the loaded session keeps its number; the figure sealed above stays its base, and its figures count again.
                collector.note_session_loaded();
                // As after any start of the process: the engine's sign for the command time limit is looked for again.
                if let Some(note) = host.confirm().await {
                    collector.record_notify(crate::engine::direct::LIMIT_REASON, None, &note);
                }
                // The session goes on in a new process: the modules hear of it as of a start, with the same id and number (the message
                // module marks the new engine process and keeps its epoch, the transcript records the new process's capabilities).
                collector
                    .hooks()
                    .clone()
                    .event(&Event::SessionStarted(SessionStarted {
                        session_id: &sid,
                        number: inner.sessions,
                        response: &answer,
                        cwd: &plan.cwd,
                        trigger: Some(spec.trigger.as_str()),
                    }));
                return Ok(Started::Loaded(sid));
            }
            Loaded::Dead(f) => return Err(f),
            Loaded::No(why) => collector.log_line(&format!(
                "direct turn engine restarted: saved session not loaded ({why}); a fresh session starts"
            )),
        }
    }
    // No `_meta`, and never `session/set_config_option`: the model is the one the launch pinned.
    let new = step(
        client,
        collector,
        "session/new",
        "session/new",
        json!({ "cwd": plan.cwd, "mcpServers": [] }),
    )
    .await
    .map_err(|f| could_not_start(f.stage, f.err))?;
    let session_id = new
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| could_not_start("session/new", "no sessionId in the answer"))?
        .to_string();
    // Issue 1198: the new session's own reasoning level, as the engine reports it.
    inner.failover.effort = crate::direct::driver::session_effort(&new);
    let got = model_option(&new).flatten();
    let wanted = acp_model_value(&plan.engine, &plan.model);
    if got.as_deref() != Some(wanted.as_str()) {
        return Err(could_not_start(
            "model pin",
            format!(
                "the engine took model {} instead of {}",
                got.as_deref().unwrap_or("none"),
                wanted
            ),
        ));
    }
    // The first start and a later start are treated alike: the engine's sign for the command time limit is looked for again.
    if let Some(note) = host.confirm().await {
        collector.record_notify(crate::engine::direct::LIMIT_REASON, None, &note);
    }
    // X9: a new session is given its title before its first prompt, as the first one is.
    crate::direct::driver::set_session_title(client, collector, &plan.engine, &session_id).await;
    let hooks = collector.hooks().clone();
    if let Some(old) = &inner.session_id {
        hooks.event(&Event::SessionEnded(SessionEnded {
            session_id: old,
            number: inner.sessions,
            why: SessionEnd::Replaced,
        }));
    }
    inner.sessions += 1;
    inner.session_id = Some(session_id.clone());
    // The old session may still send events (a prompt that was dropped keeps running until it is cancelled): they are ignored now.
    client.set_session(&session_id);
    collector.set_session(inner.sessions);
    inner.pinned = got.map(|g| catalog_model_id(&plan.engine, &g));
    // The fresh session begins on the route the user chose, whatever the ladder did before.
    if !inner.failover.switches.is_empty() {
        inner.failover.final_model = Some(plan.model.clone());
    }
    // Issue 1151: a block of the content filter belongs to the session whose history holds the blocked turn.
    inner.failover.blocked_models.clear();
    // Issue 1512: a chain that waits for its next prompt goes on in the new session, unless it left a model for a block of the old one.
    inner.failover.handed = inner
        .failover
        .handed
        .take()
        .filter(|h| h.ladder.blocked().is_empty());
    // Issue 1281: the model the user asked for stays the run's preferred model: the fresh session moves to it before its first prompt.
    if inner.failover.preferred.is_some() {
        inner.failover.final_model = Some(plan.model.clone());
        inner.failover.reapply = inner.failover.preferred.clone();
    }
    inner.fresh.push(DirectFreshSession {
        n: inner.sessions,
        trigger: spec.trigger.as_str().to_string(),
        reason: spec.reason.clone(),
        request_id: spec.request_id.clone(),
        started_at: format_rfc3339(now_unix()),
        restarted_process: spec.restart,
        digest_bytes: spec.digest_bytes,
        digest_sha256: spec.digest_sha256.clone(),
        at_attempt: u32::try_from(inner.attempts.len() + 1).unwrap_or(u32::MAX),
    });
    hooks.event(&Event::SessionStarted(SessionStarted {
        session_id: &session_id,
        number: inner.sessions,
        response: &new,
        cwd: &plan.cwd,
        trigger: Some(spec.trigger.as_str()),
    }));
    Ok(Started::Fresh(session_id))
}

/// Issue 277: the reason word of the `notify` event that says agentd restarted a dead engine and the engine loaded its saved conversation.
pub const SESSION_LOADED_REASON: &str = "session_loaded";

/// Issue 277: the log line of a load of the saved session.
pub const SESSION_LOADED_LINE: &str = "direct turn engine restarted: saved session loaded";

/// Issue 277: the worker's sentence of the [`SESSION_LOADED_REASON`] notice, with the engine's display name.
pub fn loaded_sentence(engine_label: &str) -> String {
    format!(
        "{engine_label} stopped and was started again; it loaded its saved conversation and goes on with the task."
    )
}

/// Issue 277: the worker's sentence of the [`SESSION_LOADED_REASON`] notice when the restart followed a second silence.
pub fn loaded_after_silence_sentence(engine_label: &str) -> String {
    format!(
        "{engine_label} sent no output, so the harness started it again; it loaded its saved conversation and goes on with the task."
    )
}

/// Issue 1384: the class of the switch a load records when the loaded session is on a route of the run that the run's switch record does
/// not name. The same word as the notice's reason ([`SESSION_LOADED_REASON`]); no failure caused the switch.
pub const SESSION_LOADED_CLASS: &str = "session_loaded";

/// Issue 1384: the switch a load of the session on `on` records, or `None`. The record names the model the run was on before the load
/// (`final_model`, else the launch model); a session on that model is no switch, and with the list full ([`MAX_DIRECT_SWITCHES`], the most
/// the summary lists) none is recorded. A session back on the launch model after a switch is one, so the newest switch names the model the
/// run is on. The switch is not the ladder's: no fruitless-switch bound counts it.
fn loaded_switch(record: &FailoverRecord, launch: &str, on: &str) -> Option<DirectSwitch> {
    let named = record.final_model.as_deref().unwrap_or(launch);
    if on == named || record.switches.len() >= MAX_DIRECT_SWITCHES {
        return None;
    }
    Some(DirectSwitch {
        n: u32::try_from(record.switches.len() + 1).unwrap_or(u32::MAX),
        at: format_rfc3339(now_unix()),
        from: named.to_string(),
        to: on.to_string(),
        kind: if same_model(named, on) {
            DirectSwitchKind::Route
        } else {
            DirectSwitchKind::Model
        },
        class: SESSION_LOADED_CLASS.to_string(),
        detail: Some(format!(
            "The engine stopped and was started again; the restarted engine loaded its saved conversation on {on}."
        )),
    })
}

/// Issue 277: the session the client names while a session loads: no engine line carries it, so every line tagged with a session is a
/// line of no live session ([`AcpClient::set_session`]).
const LOADING: &str = "";

/// Issue 277: what the engine says while it loads a session (the old conversation, `session/update` before the answer) goes nowhere: it is
/// history, not the work of the next attempt, so no tool call, message text, usage or shape count of the collector takes it. The wire tap
/// still shows the lines to the modules (the transcript keeps them out as history), and a request of the engine in the replay is refused.
struct History;

impl crate::acp::AcpHandler for History {
    fn on_notification(&mut self, _method: &str, _params: &Value) {}

    fn on_request(&mut self, method: &str, _params: &Value) -> Result<Value, (i64, String)> {
        Err((
            -32601,
            format!("method {method} is not served while a session loads"),
        ))
    }
}

/// The end of [`try_load`].
enum Loaded {
    /// The session the run had is the session now, with the engine's answer to `session/load`.
    Yes(String, Value),
    /// Not loaded, and why (for the log line); today's fresh session follows on the same process.
    No(String),
    /// The restarted engine died during the load: a dead engine as before.
    Dead(Box<Fail>),
}

/// Issue 277: loads the session the run had into the restarted engine process (`initialized` is that process's `initialize` answer):
/// `session/load` with the earlier id, the work tree and no MCP servers, as `session/new` is sent. The process must offer
/// `agentCapabilities.loadSession`. The answer's model must be the run's pinned model or a route of the run, else the load counts as failed.
/// On success the session id and its number stay, the model and the reasoning level are the ones the answer reports, and the models the
/// content filter blocked stay blocked (the loaded history holds the blocked turn); the notice, the log line and no `new-session` event say
/// what happened. Every other end is [`Loaded::No`] with its reason, or [`Loaded::Dead`] when the pipe closed during the load.
async fn try_load<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    plan: &PromptPlan,
    inner: &mut Inner,
    initialized: &Value,
    reason: &str,
) -> Loaded
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let Some(earlier) = inner.session_id.clone() else {
        return Loaded::No("the run has no earlier session id".into());
    };
    let offers = initialized
        .pointer("/agentCapabilities/loadSession")
        .and_then(Value::as_bool)
        == Some(true);
    if !offers {
        return Loaded::No("the engine offers no loadSession".into());
    }
    let params = json!({ "sessionId": earlier, "cwd": plan.cwd, "mcpServers": [] });
    // The replay is the old conversation, not the work of the next attempt: while the load runs the client names no live session, so
    // every line the engine tags with the session (the replayed `session/update`s) is a line of no live session. The collector, the
    // activity and the modules leave such lines out (`Wire::stale`), so the replay is no tool call, no message text, no usage and no
    // count of a brake; the transcript stores none of it, as it stores no replay. The answer carries no session id and is read as always.
    client.set_session(LOADING);
    let answer = tokio::time::timeout(
        crate::direct::driver::SETUP_STEP_TIMEOUT,
        client.request("session/load", params, &mut History),
    )
    .await;
    let loaded = match answer {
        Ok(Ok(v)) => v,
        Ok(Err(e @ (AcpError::Closed | AcpError::Io(_)))) => {
            return Loaded::Dead(could_not_start("session/load", e));
        }
        // A refused, unanswered or cut-off load leaves no live session named: an engine that is still replaying the old conversation sends
        // it while the fresh `session/new` runs, and it stays stale until that answer names the new session (`start`).
        Ok(Err(e)) => return Loaded::No(format!("the engine refused the load: {e}")),
        Err(_) => {
            return Loaded::No(format!(
                "no answer to session/load within {} s",
                crate::direct::driver::SETUP_STEP_TIMEOUT.as_secs()
            ));
        }
    };
    // The model the loaded session runs on: per-session settings start again from the launch, so it is the launch model or, when the
    // engine keeps the session's own, a route the run had moved it to. Another model is no session of this run.
    let got = model_option(&loaded).flatten();
    let model = got.as_deref().map(|g| catalog_model_id(&plan.engine, g));
    let routes: Vec<&str> = plan.failover.as_ref().map_or_else(Vec::new, |f| {
        f.routes
            .iter()
            .map(|r| r.id.as_str())
            .chain(f.chain.iter().map(|c| c.route.id.as_str()))
            .collect()
    });
    let fits = match model.as_deref() {
        Some(m) => m == plan.model || routes.contains(&m),
        // An answer with no model option leaves the launch's own, which `session/new` checked when the run began.
        None => model_option(&loaded).is_none(),
    };
    if !fits {
        return Loaded::No(format!(
            "the loaded session is on model {}, which is no model of this run",
            got.as_deref().unwrap_or("none")
        ));
    }
    // Issue 1198: the loaded session's own reasoning level, as the engine reports it.
    inner.failover.effort = crate::direct::driver::session_effort(&loaded);
    let on = model.unwrap_or_else(|| plan.model.clone());
    inner.pinned = Some(on.clone());
    collector.note_model(&on);
    // Issue 1384: a session on a route of the run that the record does not name is a switch the record has not seen.
    let switch = loaded_switch(&inner.failover, &plan.model, &on);
    // The ladder starts the resume on the model the session is on: the launch model unless the answer names a route.
    inner.failover.final_model =
        (on != plan.model || !inner.failover.switches.is_empty()).then_some(on);
    // Issue 1281: the model the user asked for stays the run's preferred model: the session moves back to it before the resume.
    if inner.failover.preferred.is_some() {
        inner.failover.reapply = inner.failover.preferred.clone();
    }
    let label = crate::engine::direct::engine_label(&plan.engine);
    let sentence = if reason == harness_protocol::direct::NeedsInputReason::Silence.as_str() {
        loaded_after_silence_sentence(label)
    } else {
        loaded_sentence(label)
    };
    collector.record_note(SESSION_LOADED_REASON, &sentence);
    collector.log_line(SESSION_LOADED_LINE);
    if let Some(switch) = switch {
        collector.record_provider_switch(&switch);
        inner.failover.switches.push(switch);
    }
    // Only a load names the earlier session again: its replay is over with the answer.
    client.set_session(&earlier);
    Loaded::Yes(earlier, loaded)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod loaded_switch_record {
    //! Issue 1384: what [`loaded_switch`] records for a session the restarted engine loaded, from the run's switch record alone.
    use super::{FailoverRecord, MAX_DIRECT_SWITCHES, loaded_switch};
    use harness_protocol::direct::{DirectSwitch, DirectSwitchKind};

    const OPUS: &str = "us.anthropic.claude-opus-5-5";
    const OPUS_G: &str = "global.anthropic.claude-opus-5-5";
    const SONNET: &str = "us.anthropic.claude-sonnet-5-5";

    fn switched(n: usize, last: &str) -> FailoverRecord {
        let mut r = FailoverRecord::default();
        for i in 0..n {
            r.switches.push(DirectSwitch {
                n: u32::try_from(i + 1).unwrap(),
                at: "2026-12-14T12:00:00Z".into(),
                from: OPUS.into(),
                to: last.into(),
                kind: DirectSwitchKind::Model,
                class: "transient".into(),
                detail: None,
            });
        }
        r.final_model = (n > 0).then(|| last.to_string());
        r
    }

    #[test]
    fn i1384_a_session_on_the_model_the_record_names_is_no_switch() {
        assert!(loaded_switch(&switched(0, OPUS), OPUS, OPUS).is_none());
        assert!(loaded_switch(&switched(1, SONNET), OPUS, SONNET).is_none());
    }

    #[test]
    fn i1384_a_session_back_on_the_launch_model_after_a_switch_is_one() {
        let w = loaded_switch(&switched(1, OPUS_G), OPUS, OPUS).unwrap();
        assert_eq!((w.n, w.from.as_str(), w.to.as_str()), (2, OPUS_G, OPUS));
        assert_eq!(w.kind, DirectSwitchKind::Route);
    }

    #[test]
    fn i1384_with_the_list_full_the_load_records_none() {
        let full = switched(MAX_DIRECT_SWITCHES, SONNET);
        assert!(loaded_switch(&full, OPUS, OPUS_G).is_none());
        let one_short = switched(MAX_DIRECT_SWITCHES - 1, SONNET);
        let w = loaded_switch(&one_short, OPUS, OPUS_G).unwrap();
        assert_eq!(w.n, u32::try_from(MAX_DIRECT_SWITCHES).unwrap());
        assert_eq!(w.kind, DirectSwitchKind::Model);
    }
}
