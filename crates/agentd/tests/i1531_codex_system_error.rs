//! Issue 1531: a Codex turn that failed ends like a finished one. Codex 0.172.0 sets its thread to `systemError`, codex-acp 2.13.0 writes the
//! error as an `agent_message_chunk` and answers the prompt `end_turn`. Such an end is a provider error like the other engines' -32603: it is
//! retried on the same session, and its text is never the engine's last message.
#![allow(clippy::unwrap_used)]

use crate::d524efix_codex_run::codex_profile;
use crate::direct_support::{Direct, Opts};

use agentd::acp::{AcpClient, AcpError, AcpHandler, Activity, Watched};
use agentd::direct::Deps;
use agentd::direct::classify::classify;
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::{DriverEnd, NoProbe, PromptPlan, run_direct_prompt};
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::hooks::Hooks;
use agentd::direct::input::{AssessFacts, reason_of};
use agentd::direct::retry::{RESUME_PROMPT, RetryClass, RetryPolicy, classify_failure};
use agentd::engine::config::acp_model_value;
use agentd::engine::goal::goal_engine;
use agentd::events::EventRecorder;
use harness_protocol::direct::{DirectOutcome, DirectSummary};
use harness_protocol::envelope::EventType;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const THROTTLED: &str = "exceeded retry limit, last status: 429 Too Many Requests";

// ---- whole runs -------------------------------------------------------------------------------------------------------------

/// A run on the Codex profile of the test, with the request's goal loop off or on (`goal`).
async fn start(scenario: &'static str, goal: bool) -> Direct {
    start_with(scenario, goal, false).await
}

/// [`start`], with the review round after the work when `review` is set.
async fn start_with(scenario: &'static str, goal: bool, review: bool) -> Direct {
    Direct::start(Opts {
        scenario,
        engine: "codex",
        goal: Some(json!({"enabled": goal})),
        timeout_s: 900,
        edit_cfg: Some(Box::new(move |cfg| {
            cfg.direct.review_round = review;
            cfg.direct.review_guard = Duration::from_secs(60);
            std::fs::write(cfg.profiles_dir.join("codex.toml"), codex_profile()).unwrap();
            cfg.direct.provider_retries = 3;
            cfg.direct.provider_retry_pause = Duration::from_millis(20);
        })),
        ..Opts::default()
    })
    .await
}

/// The requests of `method` the engine received, in order.
fn requests(d: &Direct, method: &str) -> Vec<Value> {
    d.fake_engine_log()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.strip_prefix("in ")?).ok())
        .filter(|v| v["method"] == method)
        .collect()
}

/// The error's text is in no message of the engine: not in the summary's last message and not in a message line of the run's events.
fn error_is_no_message(d: &Direct, s: &DirectSummary) {
    let last = s.cline_message.as_deref().unwrap_or_default();
    assert!(!last.contains("exceeded retry limit"), "{last}");
    for e in d.events_of(EventType::TurnProgress) {
        if e["kind"] == "message" {
            assert!(!e.to_string().contains("exceeded retry limit"), "{e}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1531_a_throttled_codex_turn_is_resumed_on_its_session_and_the_work_is_finished() {
    let d = start("codex_throttle_then_done", false).await;
    d.invoke().await;
    let s = d.summary();
    let prompts = d.prompts_received();
    assert_eq!(prompts.len(), 2, "{} {:?}", s.label, s.cline_message);
    assert_eq!(prompts[1], RESUME_PROMPT);
    // The same process and the same session go on, so nothing that was done is asked for again.
    assert_eq!(requests(&d, "initialize").len(), 1);
    assert_eq!(requests(&d, "session/new").len(), 1);
    let sent = requests(&d, "session/prompt");
    assert_eq!(
        sent[0]["params"]["sessionId"],
        sent[1]["params"]["sessionId"]
    );
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{}", s.label);
    assert_eq!(s.label, "Codex reported done");
    assert_eq!(
        s.cline_message.as_deref().map(str::trim),
        Some("Added percent_change with tests.")
    );
    assert_eq!(s.attempts.len(), 2);
    // The failed try answered with its tokens too: 120 and 5 in each of the two answers.
    let spent = s.usage.unwrap();
    assert_eq!((spent.input_tokens, spent.output_tokens), (240, 10));
    let by_model = &d.aws.complete()[0].usage_by_model;
    let sum: u64 = by_model.iter().map(|m| m.usage.input_tokens).sum();
    assert_eq!(sum, 240, "{by_model:?}");
    assert_eq!(s.attempts[0].retry_class.as_deref(), Some("transient"));
    let why = s.attempts[0].detail.as_deref().unwrap_or_default();
    assert!(why.contains(THROTTLED), "{why}");
    error_is_no_message(&d, &s);
}

/// Without its log database Codex warns once in each process. codex-acp writes a warning as text of the model unless the client takes notices.
#[tokio::test(flavor = "multi_thread")]
async fn i1531_a_codex_warning_reaches_agentd_as_a_notice_and_not_as_text_of_the_model() {
    let d = start("codex_throttle_then_done", false).await;
    d.invoke().await;
    let sent = &requests(&d, "initialize")[0]["params"]["clientCapabilities"];
    assert_eq!(sent["session"], json!({"notices": {}}), "{sent}");
    assert_eq!(sent["terminal"], false);
    // And a notice is no message of the engine.
    let mut c = DirectCollector::new(EventRecorder::new("run1", "direct")).with_engine("codex");
    let notice =
        json!({"sessionUpdate": "notice", "severity": "warning", "title": "No log database."});
    c.on_notification("session/update", &json!({"update": notice}));
    assert!(c.last_messages().is_empty(), "{:?}", c.last_messages());
}

#[tokio::test(flavor = "multi_thread")]
async fn i1531_a_codex_run_that_stays_throttled_stops_on_the_provider_error() {
    let d = start("codex_throttle_always", false).await;
    d.invoke().await;
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedProviderError,
        "{} {:?}",
        s.label,
        s.cline_message
    );
    assert_eq!(d.prompts_received().len(), 4, "the prompt and 3 resumes");
    assert!(s.label.starts_with("Codex stopped: "), "{}", s.label);
    let detail = s.detail.as_deref().unwrap_or_default();
    assert!(detail.contains(THROTTLED), "{detail}");
    error_is_no_message(&d, &s);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1531_a_throttled_round_of_the_goal_loop_is_resumed_and_the_goal_closes_on_the_claim() {
    let d = start("codex_goal_throttled_round", true).await;
    let settings = GoalSettings::from_lookup(&|k| match k {
        "AGENTD_GOAL_POLL_MS" => Some("20".into()),
        "AGENTD_GOAL_EVENTS_EVERY_S" => Some("0".into()),
        _ => None,
    });
    let goal = GoalHook::new(settings, goal_engine("codex").unwrap());
    goal.use_nonce("TESTNONCE0000000");
    let deps = Deps {
        hooks: Some(Hooks::new(vec![goal])),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let s = d.summary();
    let prompts = d.prompts_received();
    assert!(prompts[1].contains("Are you sure"), "{}", prompts[1]);
    assert!(
        prompts[2].starts_with(RESUME_PROMPT),
        "the throttled round is resumed, not counted as a round: {}",
        prompts[2]
    );
    // The loop reads a claim only in a round that its own prompt began, for every engine, so it asks once more after a resumed round.
    assert_eq!(prompts.len(), 4, "{} {prompts:#?}", s.label);
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{}", s.label);
    let done: Vec<Value> = d
        .aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["phase"] == "done")
        .collect();
    assert_eq!(done.len(), 1, "{done:?}");
    assert_eq!(done[0]["summary"], "added percent_change");
    error_is_no_message(&d, &s);
}

/// The record of the review round holds the tokens of its throttled try and of the resume, and none of a throttled try before the round.
#[tokio::test(flavor = "multi_thread")]
async fn i1531_the_review_round_counts_the_tokens_of_its_throttled_try() {
    for (scenario, input, output) in [
        ("codex_goal_throttled_round", 240, 10),
        ("codex_throttle_then_done", 120, 5),
    ] {
        let d = start_with(scenario, false, true).await;
        d.invoke().await;
        let s = d.summary();
        assert_eq!(d.prompts_received().len(), 3, "{scenario}: {}", s.label);
        let review = s.review.unwrap();
        assert_eq!(
            (review.input_tokens, review.output_tokens),
            (Some(input), Some(output)),
            "{scenario}"
        );
        let run = s.usage.unwrap();
        assert_eq!((run.input_tokens, run.output_tokens), (360, 15));
    }
}

// ---- the kinds of error, through the driver ---------------------------------------------------------------------------------

fn status(kind: &str) -> Value {
    json!({"sessionUpdate": "session_info_update", "_meta": {"codex": {"threadStatus": {"type": kind}}}})
}

fn says(text: &str) -> Value {
    json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})
}

/// One prompt of `engine` with no retries, answered with `updates` and then `answer` (a `result` or an `error`).
async fn one_prompt(engine: &str, updates: Vec<Value>, answer: Value) -> DriverEnd {
    one_prompt_with(engine, updates, answer, false, RetryPolicy::off()).await
}

/// [`one_prompt`] under `retry`, each try answered alike; with `cancelled` the user cancels while the prompt is open.
async fn one_prompt_with(
    engine: &str,
    updates: Vec<Value>,
    answer: Value,
    cancelled: bool,
    retry: RetryPolicy,
) -> DriverEnd {
    let rec = EventRecorder::new("run1", "direct");
    one_prompt_on(rec, engine, updates, answer, cancelled, retry).await
}

/// [`one_prompt_with`] on the recorder `rec`.
async fn one_prompt_on(
    rec: Arc<EventRecorder>,
    engine: &str,
    updates: Vec<Value>,
    answer: Value,
    cancelled: bool,
    retry: RetryPolicy,
) -> DriverEnd {
    let (cancel, cancel_seen) = tokio::sync::watch::channel(false);
    const MODEL: &str = "aws-mantle/openai.gpt-6.2-sol";
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let model = acp_model_value(engine, MODEL);
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        while let Ok(Some(raw)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&raw).unwrap();
            let mut reply = match msg["method"].as_str().unwrap_or_default() {
                "initialize" => json!({"result": {"protocolVersion": 1}}),
                "session/new" => {
                    json!({"result": {"sessionId": "s-1", "configOptions": [{"id": "model", "currentValue": model, "options": []}]}})
                }
                "session/prompt" => {
                    cancel.send_replace(cancelled);
                    for update in &updates {
                        let line = json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s-1", "update": update}});
                        out.write_all(format!("{line}\n").as_bytes()).await.unwrap();
                    }
                    answer.clone()
                }
                _ => json!({"result": {}}),
            };
            reply["jsonrpc"] = json!("2.0");
            reply["id"] = msg["id"].clone();
            out.write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    let activity = Activity::new();
    let mut client = AcpClient::new(client_r, client_w)
        .with_activity(activity.clone())
        .with_cancel(cancel_seen.clone(), Duration::from_secs(5));
    let mut collector = DirectCollector::new(rec).with_engine(engine);
    let plan = PromptPlan {
        cwd: "/mnt/workspace/run1/direct/repo".into(),
        engine: engine.into(),
        model: MODEL.into(),
        prompt: "go".into(),
        nudge: None,
        cancel: Some(cancel_seen),
        timeout: Duration::from_secs(60),
        silence: Duration::from_secs(60),
        retry,
        failover: None,
        engine_stop_resumes: 0,
    };
    run_direct_prompt(&mut client, &mut collector, &activity, &plan, &NoProbe).await
}

async fn codex_fails_with(text: &str) -> DriverEnd {
    codex_fails_as("end_turn", text).await
}

async fn codex_fails_as(stop: &str, text: &str) -> DriverEnd {
    let updates = vec![
        status("active"),
        says("Half of it is done."),
        status("systemError"),
        says(&format!("{text}\n\n")),
    ];
    one_prompt("codex", updates, json!({"result": {"stopReason": stop}})).await
}

fn failure(end: &DriverEnd) -> &AcpError {
    match &end.raw.watched {
        Watched::Done(Err(e)) => e,
        other => panic!("the turn reads as finished: {other:?}"),
    }
}

/// The texts are those of `codex-rs/protocol/src/error.rs` in the pinned release, with a body of the provider where one is quoted.
#[tokio::test]
async fn i1531_each_codex_error_text_is_a_provider_error_of_its_kind() {
    use RetryClass::{ContentFilter, HistoryUnusable, Never, Permanent, Transient, Unavailable};
    let cases = [
        (THROTTLED, Transient),
        (
            "exceeded retry limit, last status: 429 Too Many Requests, request id: r-1",
            Transient,
        ),
        ("rate limit exceeded: slow down", Transient),
        (
            "unexpected status 503 Service Unavailable: Unknown error, url: https://b.example/v1",
            Transient,
        ),
        (
            "We’re currently experiencing high demand, which may cause temporary errors.",
            Transient,
        ),
        (
            "Selected model is at capacity. Please try a different model.",
            Transient,
        ),
        (
            "stream disconnected before completion: stream closed before response.completed",
            Transient,
        ),
        (
            "Policy-restricted capacity is unavailable. Please try again later.",
            Transient,
        ),
        ("unexpected status 5000: no HTTP status", Permanent),
        ("request timed out", Transient),
        ("Connection failed: error sending request", Transient),
        (
            "Error while reading the server response: connection reset",
            Transient,
        ),
        (
            "unexpected status 403 Forbidden: The security token included in the request is expired",
            Transient,
        ),
        (
            "unexpected status 403 Forbidden: The security token included in the request is invalid",
            Never,
        ),
        (
            "Codex ran out of room in the model's context window. Start a new thread or clear earlier history before retrying.",
            HistoryUnusable,
        ),
        (
            "stream disconnected before completion: Incomplete response returned, reason: content_filter",
            ContentFilter,
        ),
        (
            "Incomplete response returned, reason: max_output_tokens",
            Never,
        ),
        (
            "unexpected status 403 Forbidden: Access denied",
            Unavailable,
        ),
        (
            "unexpected status 404 Not Found: Unknown error",
            Unavailable,
        ),
        (
            "The model `openai.gpt-x` does not exist or you do not have access to it.",
            Unavailable,
        ),
        ("something nobody has seen yet", Permanent),
        ("", Permanent),
    ];
    for (text, kind) in cases {
        let end = codex_fails_with(text).await;
        let error = failure(&end);
        assert_eq!(classify_failure(error), kind, "{text}");
        assert!(error.to_string().contains(text), "{error}");
        assert_eq!(
            classify(&end.raw).outcome,
            DirectOutcome::StoppedProviderError,
            "{text}"
        );
        assert_eq!(end.raw.message, "Half of it is done.", "{text}");
    }
}

#[tokio::test]
async fn i1531_the_stop_reason_of_a_failed_turn_changes_nothing() {
    for stop in ["cancelled", "refusal", "max_tokens"] {
        let end = codex_fails_as(stop, THROTTLED).await;
        assert_eq!(classify_failure(failure(&end)), RetryClass::Transient);
    }
}

/// A used-up plan is a JSON-RPC error of the adapter that names nothing; the text before it does.
#[tokio::test]
async fn i1531_an_error_answer_keeps_the_text_that_came_before_it() {
    let updates = vec![status("systemError"), says("You’ve hit your usage limit.")];
    let answer = json!({"error": {"code": -32603, "message": "Internal error"}});
    let end = one_prompt("codex", updates, answer).await;
    let error = failure(&end).to_string();
    assert!(error.contains("hit your usage limit"), "{error}");
}

/// HTTP 401 is the adapter's own error with no text before it: it stays what it is.
#[tokio::test]
async fn i1531_an_error_answer_without_text_is_left_alone() {
    let answer = json!({"error": {"code": -32000, "message": "Authentication required"}});
    let end = one_prompt("codex", vec![status("systemError")], answer).await;
    let error = failure(&end);
    assert!(
        matches!(error, AcpError::Rpc { code: -32000, .. }),
        "{error}"
    );
    assert_eq!(classify_failure(error), RetryClass::Never);
}

#[tokio::test]
async fn i1531_the_question_after_a_failed_turn_names_the_cause() {
    use harness_protocol::direct::NeedsInputReason::{OutputLimit, ProviderError, Refused};
    for (text, reason) in [
        (
            "stream disconnected before completion: Incomplete response returned, reason: content_filter",
            Refused,
        ),
        (
            "Incomplete response returned, reason: max_output_tokens",
            OutputLimit,
        ),
        (THROTTLED, ProviderError),
    ] {
        let end = codex_fails_with(text).await;
        let asked = reason_of(&classify(&end.raw), &AssessFacts::default());
        assert_eq!(asked, Some(reason), "{text}");
    }
}

/// Issue 1541: the heartbeats of a throttled run carry the tokens of its failed turns, as the end of the turn does: no prompt is answered while
/// the run waits and tries again.
#[tokio::test]
async fn i1541_the_live_figure_holds_the_tokens_of_a_failed_turn() {
    let rec = EventRecorder::new("run1", "direct");
    rec.send_live_usage(Arc::new(|| None));
    let updates = vec![status("systemError"), says(THROTTLED)];
    let usage = json!({"inputTokens": 100, "outputTokens": 7});
    let answer = json!({"result": {"stopReason": "end_turn", "usage": usage}});
    let retry = RetryPolicy::new(1, Duration::from_millis(1));
    let end = one_prompt_on(rec.clone(), "codex", updates, answer, false, retry).await;
    let used = end.usage.unwrap();
    assert_eq!((used.input_tokens, used.output_tokens), (200, 14));
    assert_eq!(rec.live_usage(), Some(used));
}

/// Pins what stays (issue 1531): the mark of a failed turn is gone when the next prompt begins, also when Codex says nothing of its thread.
#[test]
fn i1531_the_next_prompt_begins_without_the_error_of_the_turn_before() {
    let mut c = DirectCollector::new(EventRecorder::new("run1", "direct")).with_engine("codex");
    let told = |c: &mut DirectCollector, update: Value| {
        c.on_notification("session/update", &json!({ "update": update }));
    };
    c.begin_prompt();
    told(&mut c, status("systemError"));
    told(&mut c, says(THROTTLED));
    assert_eq!(c.final_message(), "");
    c.begin_prompt();
    told(&mut c, says("All done."));
    assert_eq!(c.final_message(), "All done.");
}

/// The user's cancel stays the user's stop when the turn it met failed.
#[tokio::test]
async fn i1531_a_cancelled_turn_that_failed_is_the_users_stop() {
    let updates = vec![status("systemError"), says(THROTTLED)];
    let answer = json!({"result": {"stopReason": "end_turn"}});
    let end = one_prompt_with("codex", updates, answer, true, RetryPolicy::off()).await;
    assert_eq!(classify(&end.raw).outcome, DirectOutcome::StoppedByUser);
}

#[tokio::test]
async fn i1531_a_turn_that_went_on_after_an_error_keeps_its_end() {
    for later in ["active", "idle"] {
        let updates = vec![
            status("systemError"),
            says(THROTTLED),
            status(later),
            says("All done."),
        ];
        let end = one_prompt(
            "codex",
            updates,
            json!({"result": {"stopReason": "end_turn"}}),
        )
        .await;
        assert_eq!(classify(&end.raw).outcome, DirectOutcome::ReportedDone);
        assert_eq!(end.raw.message, "All done.");
    }
}

/// The parity row "failed turn": the throttle that ends a turn, in the form each engine gives it, is a provider error that is tried again on the
/// session, and a run that stays throttled stops on it.
pub(crate) fn failed_turn(engine: &str) -> Result<(), String> {
    let half = says("Half of it is done.");
    let (updates, answer) = if engine == "codex" {
        let updates = vec![half, status("systemError"), says(THROTTLED)];
        (updates, json!({"result": {"stopReason": "end_turn"}}))
    } else {
        let error = json!({"code": -32603, "message": "Internal error: Too many requests",
            "data": {"statusCode": 429, "errorName": "ThrottlingException"}});
        (vec![half], json!({"error": error}))
    };
    let once = RetryPolicy::new(1, Duration::ZERO);
    let end = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(one_prompt_with(engine, updates, answer, false, once));
    let outcome = classify(&end.raw).outcome;
    let tries: Vec<_> = end
        .attempts
        .iter()
        .map(|a| a.retry_class.as_deref())
        .collect();
    if outcome == DirectOutcome::StoppedProviderError && tries == [Some("transient"); 2] {
        return Ok(());
    }
    Err(format!(
        "{outcome:?} after {tries:?}: {:?}",
        end.raw.watched
    ))
}
