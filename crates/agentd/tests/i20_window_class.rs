//! Issue 20: a full context window is its own class from the provider's field, not from the engine's words. The Cline fork (patch 0009)
//! puts the structure of a provider failure in the JSON-RPC error `data` of `session/prompt`; a response Bedrock stopped with the
//! `stopReason` `model_context_window_exceeded` carries that reason, the error name `ModelContextWindowExceeded` and the class
//! `context_window_exceeded`. Each of the three alone makes `RetryClass::HistoryUnusable` before the content-filter, never, flag, status
//! and name rules, so a full window is never resumed or switched as a 5xx; the stop it ends is `context_full`, which gets the automatic
//! fresh session from a digest. The pure rules first, then the real driver over in-memory streams with a scripted engine and a paused
//! clock.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::acp::{AcpClient, AcpError, Activity};
use agentd::direct::classify::Classified;
use agentd::direct::collector::DirectCollector;
use agentd::direct::context::ContextDir;
use agentd::direct::driver::{
    DriverEnd, InputWiring, NoProbe, PromptPlan, Respawn, run_direct_stages,
};
use agentd::direct::input::{
    AssessFacts, Assessment, AutoStage, ChangedFiles, DigestSource, DigestSources, InputPolicy,
    RunInputState, TreeSource, assess, reason_of,
};
use agentd::direct::retry::{RetryClass, RetryPolicy, classify_failure, is_window_stop};
use agentd::events::{EventRecorder, Instruct};
use harness_protocol::api::internal::FaultHint;
use harness_protocol::direct::{DirectOutcome, NeedsInputReason};
use harness_protocol::envelope::{Envelope, Payload};
use harness_protocol::runtime::TurnOutcome;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::{mpsc, watch};

/// A message that names no window, no filter and no limit: only the data can tell what happened.
const NEUTRAL: &str = "Internal error: the turn ended";

fn rpc(message: &str, data: Value) -> AcpError {
    AcpError::Rpc {
        code: -32603,
        message: message.into(),
        data: Some(data),
    }
}

/// The three fields of a full window, each alone in the data.
fn each_field_alone() -> [Value; 3] {
    [
        json!({"stopReason": "model_context_window_exceeded"}),
        json!({"errorName": "ModelContextWindowExceeded"}),
        json!({"errorClass": "context_window_exceeded"}),
    ]
}

/// The data of patch 0009 for a response Bedrock stopped on a full window.
fn fork_data() -> Value {
    json!({
        "message": "Model reached the context window limit before completing the turn",
        "errorName": "ModelContextWindowExceeded",
        "stopReason": "model_context_window_exceeded",
        "isRetryable": false,
        "phase": "stop",
        "errorClass": "context_window_exceeded",
    })
}

/// `extra`'s members added to `base`.
fn with(base: &Value, extra: &Value) -> Value {
    let mut v = base.clone();
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

// ---- the retry class -----------------------------------------------------------------------------------------------------------

#[test]
fn i20_each_window_field_alone_is_history_unusable_without_window_words() {
    for data in each_field_alone() {
        assert_eq!(
            classify_failure(&rpc(NEUTRAL, data.clone())),
            RetryClass::HistoryUnusable,
            "{data}"
        );
        assert!(is_window_stop(data.as_object()), "{data}");
    }
}

#[test]
fn i20_a_window_field_wins_over_a_retry_flag_and_a_5xx_status() {
    for data in each_field_alone() {
        for extra in [
            json!({"isRetryable": true}),
            json!({"statusCode": 503}),
            json!({"isRetryable": true, "statusCode": 503}),
            json!({"isRetryable": true, "status": 503, "errorType": "ServiceUnavailableException"}),
        ] {
            let d = with(&data, &extra);
            assert_eq!(
                classify_failure(&rpc(NEUTRAL, d.clone())),
                RetryClass::HistoryUnusable,
                "{d}"
            );
        }
    }
}

#[test]
fn i20_the_forks_exact_data_is_history_unusable() {
    // With the fork's own sentence (its words already made the class) and with a neutral one (only the data does).
    for message in [
        "Internal error: Model reached the context window limit before completing the turn",
        NEUTRAL,
    ] {
        assert_eq!(
            classify_failure(&rpc(message, fork_data())),
            RetryClass::HistoryUnusable,
            "{message}"
        );
    }
    assert!(is_window_stop(fork_data().as_object()));
}

#[test]
fn i20_an_input_too_long_rejection_the_fork_classed_as_a_window_is_history_unusable_by_its_class() {
    // Patch 0009: an overflow that cannot be compacted keeps the rejection's details (a 400 `ValidationException`, which names many
    // causes) and adds the class `context_window_exceeded`. With a neutral message only the class tells it from another 400.
    let classed = json!({
        "errorName": "ValidationException",
        "statusCode": 400,
        "isRetryable": false,
        "phase": "request",
        "errorClass": "context_window_exceeded",
    });
    assert_eq!(
        classify_failure(&rpc(NEUTRAL, classed)),
        RetryClass::HistoryUnusable
    );
    // The same 400 without the class and without the words is an ordinary refusal.
    assert_eq!(
        classify_failure(&rpc(
            NEUTRAL,
            json!({"errorName": "ValidationException", "statusCode": 400, "isRetryable": false})
        )),
        RetryClass::Permanent
    );
}

#[test]
fn i20_the_stop_reason_matches_as_the_fork_matches() {
    // The fork compares `trim().toLowerCase().replaceAll("-", "_")` with `model_context_window_exceeded`.
    for reason in [
        "MODEL-CONTEXT-WINDOW-EXCEEDED",
        "  Model_Context-Window_Exceeded \n",
        "model-context-window-exceeded",
    ] {
        let d = json!({"stopReason": reason, "isRetryable": true, "statusCode": 503});
        assert!(is_window_stop(d.as_object()), "{reason:?}");
        assert_eq!(
            classify_failure(&rpc(NEUTRAL, d.clone())),
            RetryClass::HistoryUnusable,
            "{reason:?}"
        );
    }
    // Another reason, a near miss or a value that is no string is no window.
    for d in [
        json!({"stopReason": "max_tokens", "isRetryable": true}),
        json!({"stopReason": "model_context_window", "isRetryable": true}),
        json!({"stopReason": "model context window exceeded", "isRetryable": true}),
        json!({"stopReason": true, "isRetryable": true}),
        json!({"errorClass": "rate_limit", "isRetryable": true}),
        json!({"errorName": "ValidationException", "isRetryable": true}),
    ] {
        assert!(!is_window_stop(d.as_object()), "{d}");
        assert_eq!(
            classify_failure(&rpc(NEUTRAL, d.clone())),
            RetryClass::Transient,
            "{d}"
        );
    }
    assert!(!is_window_stop(None));
}

#[test]
fn i20_only_the_window_fields_move_a_class_and_they_come_before_the_word_rules() {
    // The window field is the more specific fact: it comes before the content-filter and never words.
    for message in [
        "Internal error: Model returned no content because the response was blocked by a content filter.",
        "Internal error: the response hit the maximum output token limit",
    ] {
        assert_eq!(
            classify_failure(&rpc(message, fork_data())),
            RetryClass::HistoryUnusable,
            "{message}"
        );
    }
    // Without a window field the classes stay: an ordinary 503 that may be retried is transient, a content filter is its own class.
    assert_eq!(
        classify_failure(&rpc(
            "Internal error: service unavailable",
            json!({"statusCode": 503, "isRetryable": true, "errorName": "ServiceUnavailableException"})
        )),
        RetryClass::Transient
    );
    assert_eq!(
        classify_failure(&rpc(
            "Internal error: Model returned no content because the response was blocked by a content filter.",
            json!({"isRetryable": false})
        )),
        RetryClass::ContentFilter
    );
}

// ---- the stop's reason and the fresh session ----------------------------------------------------------------------------------

fn provider_stop(detail: &str) -> Classified {
    Classified {
        outcome: DirectOutcome::StoppedProviderError,
        turn_outcome: TurnOutcome::Failed,
        detail: Some(detail.to_string()),
        fault_hint: None::<FaultHint>,
    }
}

fn window_facts(window_stop: bool) -> AssessFacts {
    AssessFacts {
        client_alive: true,
        prompt_answered: true,
        attempts: 1,
        tool_calls: 12,
        files_changed: Some(2),
        run_s: 600,
        window_stop,
        ..AssessFacts::default()
    }
}

#[test]
fn i20_a_window_stop_with_a_neutral_detail_is_context_full_and_gets_the_automatic_fresh_session() {
    let c = provider_stop("engine error -32603: Internal error: the turn ended");
    assert_eq!(
        reason_of(&c, &window_facts(true)),
        Some(NeedsInputReason::ContextFull)
    );
    assert_eq!(
        assess(
            &c,
            &window_facts(true),
            &RunInputState::default(),
            &InputPolicy::new(Duration::from_secs(1800)),
            Duration::from_secs(27_000),
        ),
        Assessment::Auto(AutoStage {
            reason: NeedsInputReason::ContextFull,
            restart_process: false,
        })
    );
    // The same stop without the fact keeps the reason its words give.
    assert_eq!(
        reason_of(&c, &window_facts(false)),
        Some(NeedsInputReason::ProviderError)
    );
}

#[test]
fn i20_the_window_fact_is_read_only_for_a_provider_stop() {
    // Another outcome keeps its own reason; a provider stop whose words name a filter is still a window when the data says so, as the
    // retry class reads it.
    let mut other = provider_stop("the turn ended");
    other.outcome = DirectOutcome::StoppedNoChanges;
    assert_eq!(
        reason_of(&other, &window_facts(true)),
        Some(NeedsInputReason::NoChanges)
    );
    let filtered = provider_stop(
        "engine error -32603: Internal error: Model returned no content because the response was blocked by a content filter.",
    );
    assert_eq!(
        reason_of(&filtered, &window_facts(true)),
        Some(NeedsInputReason::ContextFull)
    );
}

// ---- the real driver --------------------------------------------------------------------------------------------------------

const MODEL: &str = "us.anthropic.claude-opus-5-5";
const TOP: &str = "/mnt/workspace/run1/direct/repo";
const PROMPT: &str = "Add percent_change\nwith tests\n";

type Received = Arc<Mutex<Vec<Value>>>;

fn frame(v: &Value) -> String {
    format!("{v}\n")
}

/// One engine process: every prompt of the first session ends with -32603, a neutral message and `data`; a prompt of a later session
/// writes a message and ends its turn.
fn spawn_engine(data: Value) -> (DuplexStream, DuplexStream, Received) {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let received: Received = Arc::default();
    let seen = received.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        let mut sessions = 0u32;
        while let Ok(Some(raw)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&raw).unwrap();
            seen.lock().unwrap().push(msg.clone());
            let id = msg.get("id").cloned();
            let reply =
                |result: Value| frame(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
            let options = json!([{"id": "model", "currentValue": MODEL, "options": []}]);
            let text = match msg["method"].as_str().unwrap_or_default() {
                "initialize" => reply(json!({"protocolVersion": 1})),
                "session/new" => {
                    sessions += 1;
                    reply(json!({"sessionId": format!("s-{sessions}"), "configOptions": options}))
                }
                "session/prompt" if msg["params"]["sessionId"] == "s-1" => frame(&json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {"code": -32603, "message": NEUTRAL, "data": data},
                })),
                "session/prompt" => {
                    let sid = msg["params"]["sessionId"].clone();
                    let update = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Done in the fresh session."}});
                    let mut s = frame(&json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {"sessionId": sid, "update": update},
                    }));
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

/// No restart of the process is expected.
struct Host;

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
        Box::pin(async { Err("no engine left to start".to_string()) })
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

async fn run(data: Value) -> (DriverEnd, Vec<Value>, Received) {
    let (r, w, received) = spawn_engine(data);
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
        model: MODEL.into(),
        prompt: PROMPT.into(),
        nudge: None,
        cancel: Some(cancel_rx.clone()),
        timeout: Duration::from_secs(30_000),
        silence: Duration::from_secs(900),
        retry: RetryPolicy::new(3, Duration::from_secs(1)),
        failover: None,
        engine_stop_resumes: 0,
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
        context: ContextDir::create(&common::scratch("i20-window")).unwrap(),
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
        &mut Host,
    )
    .await;
    drop(collector);
    let events = rec
        .drain()
        .into_iter()
        .filter_map(|e: Envelope| match e.payload {
            Payload::Inline { value } => Some(value),
            _ => None,
        })
        .collect();
    (end, events, received)
}

fn prompts_to(received: &Received, sid: &str) -> usize {
    received
        .lock()
        .unwrap()
        .iter()
        .filter(|m| m["method"] == "session/prompt" && m["params"]["sessionId"] == sid)
        .count()
}

#[tokio::test(start_paused = true)]
async fn i20_the_driver_starts_a_fresh_session_for_a_window_stop_whose_text_names_no_window() {
    // The window field with the flag and the status of a 5xx: only the field keeps it from a resume.
    let data = with(
        &json!({"stopReason": "model_context_window_exceeded"}),
        &json!({"isRetryable": true, "statusCode": 503}),
    );
    let (end, events, received) = run(data).await;
    assert_eq!(
        prompts_to(&received, "s-1"),
        1,
        "a full window is not resumed as a 5xx"
    );
    assert!(
        events.iter().all(|v| v["kind"] != "needs-input"),
        "no question: the automatic remedy comes first: {events:?}"
    );
    assert_eq!(end.fresh_sessions.len(), 1, "{:?}", end.fresh_sessions);
    let f = &end.fresh_sessions[0];
    assert_eq!(
        (f.trigger.as_str(), f.reason.as_str(), f.restarted_process),
        ("harness", "context_full", false)
    );
    assert!(!end.attempts.is_empty(), "the first try is listed");
    assert_eq!(
        end.attempts[0].retry_class.as_deref(),
        Some("history_unusable")
    );
    assert_eq!(prompts_to(&received, "s-2"), 1);
    assert_eq!(end.raw.message, "Done in the fresh session.");
}
