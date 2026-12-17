//! Issue 1397: a run the provider's content filter stopped with no model left to move to ends with a detail that names the command that goes
//! on from its code on another model: `ham continue <run id> --model <alias> '<prompt>'`. Whole runs in process with the fake engine, as in
//! `i277v_whole_run.rs`: the scenario `content_filter_twice_then_done` blocks the first prompt (Claude Opus 5.5) and the second (Claude Sonnet
//! 5.5) and answers the third. Each way the step to another vendor's model does not happen ends `stopped_provider_error` with the sentence in
//! `summary.json`'s detail; a run that moved to GPT-6.2 Sol and a provider error that is no content filter carry none.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::classify::{
    CONTINUE_HINT_LEAD_ROOM, Classified, continue_hint, with_continue_hint,
};
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::{
    DirectChainRoute, DirectModelSpec, DirectOutcome, MAX_DIRECT_DETAIL_CHARS,
};
use harness_protocol::runtime::TurnOutcome;
use std::time::Duration;

const OPUS_US: &str = "us.anthropic.claude-opus-5-5";
const OPUS_GL: &str = "global.anthropic.claude-opus-5-5";
const SONNET_GL: &str = "global.anthropic.claude-sonnet-5-5";
const SONNET_US: &str = "us.anthropic.claude-sonnet-5-5";
const SOL61_US: &str = "us.openai.gpt-6.1-sol";
const SOL2_US: &str = "us.openai.gpt-6.2-sol";
const SOL2_GL: &str = "global.openai.gpt-6.2-sol";

/// The words every such stop carries, with the run's own id.
fn hint() -> String {
    format!("ham continue {RUN} --model <alias> '<prompt>'")
}

fn spec(id: &str, window: u32, out: u32) -> DirectModelSpec {
    DirectModelSpec {
        id: id.into(),
        region: "us-east-1".into(),
        protocol: harness_protocol::common::Protocol::Converse,
        context_tokens: window,
        max_output_tokens: out,
        default_reasoning_effort: None,
    }
}

/// The failover list of the Opus run: its other profile, Sonnet's two, GPT-6.1 Sol.
fn failover() -> Vec<DirectModelSpec> {
    vec![
        spec(OPUS_GL, 1_000_000, 128_000),
        spec(SONNET_GL, 1_000_000, 128_000),
        spec(SONNET_US, 1_000_000, 128_000),
        spec(SOL61_US, 920_000, 128_000),
    ]
}

/// The chain of the run: GPT-6.2 Sol, its us. route first and its global. route after it.
fn chain() -> Vec<DirectChainRoute> {
    [SOL2_US, SOL2_GL]
        .iter()
        .map(|id| DirectChainRoute {
            route: spec(id, 920_000, 128_000),
            leaves_out: Vec::new(),
        })
        .collect()
}

fn quick() -> direct_support::CfgEdit {
    Box::new(|c| {
        c.direct.provider_retries = 3;
        c.direct.provider_retry_pause = Duration::from_millis(20);
        c.direct.failover_wait = Duration::from_millis(100);
        c.direct.failover_wait_cap = Duration::from_millis(200);
        c.direct.failover_probe = false;
    })
}

fn opts() -> Opts {
    Opts {
        scenario: "content_filter_twice_then_done",
        engine: "cline",
        edit_cfg: Some(quick()),
        failover: failover(),
        content_filter_chain: chain(),
        goal: Some(serde_json::json!({"enabled": false})),
        ..Opts::default()
    }
}

/// The run ended on the provider at a content filter, and its detail names the command with the run's id, whole, after the provider's text.
fn assert_names_the_command(d: &Direct) -> String {
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedProviderError,
        "{}\n{}",
        s.label,
        d.engine_trace()
    );
    let detail = s.detail.clone().unwrap_or_default();
    assert!(
        detail.contains("blocked by a content filter"),
        "the provider's text stays: {detail}"
    );
    assert!(detail.contains(&hint()), "the run's detail: {detail}");
    assert!(
        detail.contains("ham models lists the aliases"),
        "the run's detail: {detail}"
    );
    assert!(
        detail.find("blocked by a content filter") < detail.find(&hint()),
        "the provider's text comes first: {detail}"
    );
    detail
}

/// No chain in the invocation (a model whose catalog row names no next model): the run stops at Sonnet and names the command.
#[tokio::test(flavor = "multi_thread")]
async fn i1397_a_content_filter_stop_with_no_chain_names_ham_continue_with_a_model() {
    let d = Direct::start(Opts {
        content_filter_chain: Vec::new(),
        ..opts()
    })
    .await;
    d.invoke().await;
    assert_eq!(d.prompts_received().len(), 2);
    assert_names_the_command(&d);
}

/// The request's `contentFilterOtherVendor: false`: no step to another vendor, and the stop names the command.
#[tokio::test(flavor = "multi_thread")]
async fn i1397_with_the_other_vendor_step_off_the_stop_names_ham_continue_with_a_model() {
    let d = Direct::start(Opts {
        content_filter_other_vendor: Some(false),
        ..opts()
    })
    .await;
    d.invoke().await;
    assert_eq!(d.prompts_received().len(), 2);
    assert_names_the_command(&d);
}

/// The approved model list leaves GPT-6.2 Sol out: the detail keeps the words of issue 1281 and adds the command after them.
#[tokio::test(flavor = "multi_thread")]
async fn i1397_off_the_approved_list_the_stop_keeps_the_off_list_words_and_names_ham_continue() {
    let d = Direct::start(Opts {
        allowed_models: vec![OPUS_US, SONNET_GL],
        ..opts()
    })
    .await;
    d.invoke().await;
    assert_eq!(d.prompts_received().len(), 2);
    let detail = assert_names_the_command(&d);
    let words = "is not on this run's approved model list";
    assert!(
        detail.contains(words) && detail.contains(SOL2_US),
        "{detail}"
    );
    assert!(
        detail.find(words) < detail.find(&hint()),
        "the command follows the off-list words: {detail}"
    );
    // The end sequence hands the off-list words to the sentence's step, which joins the provider's text and the words once.
    assert!(
        detail.contains(&format!(
            "try rephrasing the request. {}",
            "The content filter blocked"
        )),
        "{detail}"
    );
}

/// The request's `contentFilterSwitch: false`: the run ends at the first block and names the command.
#[tokio::test(flavor = "multi_thread")]
async fn i1397_with_the_filter_switch_off_the_first_block_names_ham_continue_with_a_model() {
    let d = Direct::start(Opts {
        content_filter_switch: Some(false),
        ..opts()
    })
    .await;
    d.invoke().await;
    assert_eq!(d.prompts_received().len(), 1);
    assert_names_the_command(&d);
}

/// The engine refuses both routes of GPT-6.2 Sol, the model of the chain, and the failover list holds no other model of its vendor: no model
/// is left to move to, and the stop names the command.
#[tokio::test(flavor = "multi_thread")]
async fn i1397_when_every_route_of_the_next_vendor_is_refused_the_stop_names_ham_continue() {
    let d = Direct::start(Opts {
        engine_env: vec![("FAKE_ACP_REFUSE_MODELS", format!("{SOL2_US},{SOL2_GL}"))],
        failover: failover()
            .into_iter()
            .filter(|s| s.id != SOL61_US)
            .collect(),
        ..opts()
    })
    .await;
    d.invoke().await;
    assert_eq!(d.prompts_received().len(), 2, "{}", d.engine_trace());
    assert_names_the_command(&d);
}

/// A run with one route (no failover list and no chain, scenario `content_filter_then_done`): the first block ends the run, and the stop
/// names the command.
#[tokio::test(flavor = "multi_thread")]
async fn i1397_a_run_with_one_route_names_ham_continue_at_the_first_block() {
    let d = Direct::start(Opts {
        scenario: "content_filter_then_done",
        failover: Vec::new(),
        content_filter_chain: Vec::new(),
        ..opts()
    })
    .await;
    d.invoke().await;
    assert_eq!(d.prompts_received().len(), 1);
    assert_names_the_command(&d);
}

/// The run that moves to GPT-6.2 Sol and ends reported done names no command.
#[tokio::test(flavor = "multi_thread")]
async fn i1397_a_run_that_moved_to_gpt_6_2_sol_names_no_ham_continue() {
    let d = Direct::start(opts()).await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{}", d.engine_trace());
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{}", s.label);
    assert_eq!(s.final_model.as_deref(), Some(SOL2_US));
    let detail = s.detail.clone().unwrap_or_default();
    assert!(!detail.contains("ham continue"), "{detail}");
}

/// A provider error that is no content filter (the provider's throttling after the resumes, the scenario `rpc_error`) names no command.
#[tokio::test(flavor = "multi_thread")]
async fn i1397_a_provider_error_that_is_no_content_filter_names_no_ham_continue() {
    let d = Direct::start(Opts {
        scenario: "rpc_error",
        edit_cfg: Some(Box::new(|c| {
            c.direct.disk_low_mb = 0;
            c.direct.workspace_limit_mb = 0;
        })),
        ..Opts::default()
    })
    .await;
    d.invoke().await;
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedProviderError, "{s:?}");
    let detail = s.detail.clone().unwrap_or_default();
    assert!(
        !detail.is_empty() && !detail.contains("ham continue"),
        "{detail}"
    );
    let error = s.error.clone().unwrap_or_default();
    assert!(!error.contains("ham continue"), "{error}");
}

// ---- the pure function ------------------------------------------------------------------------------------------------------------------

/// A made-up run id. Crockford base32 has no `I`, so no ULID holds `ASIA` or `AKIA` and the key-id redaction never touches one.
const RUN_B: &str = "01M9TESTRVNCQNTENTF1XTER07";

fn provider_stop(detail: &str) -> Classified {
    Classified {
        outcome: DirectOutcome::StoppedProviderError,
        turn_outcome: TurnOutcome::Failed,
        detail: Some(detail.to_string()),
        fault_hint: None,
    }
}

/// The provider's text fills the 1,000 characters of a detail: it is cut, the sentence stays whole and the whole fits beside the summary's
/// lead sentences.
#[test]
fn i1397_a_detail_of_1000_characters_keeps_the_whole_sentence() {
    let filled = format!(
        "engine error -32603: blocked by a content filter {}",
        "x".repeat(MAX_DIRECT_DETAIL_CHARS)
    );
    let filled: String = filled.chars().take(MAX_DIRECT_DETAIL_CHARS).collect();
    assert_eq!(filled.chars().count(), MAX_DIRECT_DETAIL_CHARS);
    let c = with_continue_hint(provider_stop(&filled), None, true, RUN_B);
    let detail = c.detail.unwrap();
    let hint = continue_hint(RUN_B);
    assert!(detail.ends_with(&format!("; {hint}")), "{detail}");
    assert!(detail.starts_with("engine error -32603: blocked by a content filter"));
    assert!(detail.contains(&format!("ham continue {RUN_B} --model <alias> '<prompt>'")));
    assert!(
        detail.chars().count() <= MAX_DIRECT_DETAIL_CHARS - CONTINUE_HINT_LEAD_ROOM,
        "{}",
        detail.chars().count()
    );
    // The summary's lead (`Ran on ...`) and the cut at 1,000 characters keep the sentence.
    let lead = format!(
        "Ran on {} after 20 switches. Every route was down for the last 99999 s.",
        "m".repeat(80)
    );
    let joined = format!("{lead} {detail}");
    let cut = harness_protocol::direct::head_chars(&joined, MAX_DIRECT_DETAIL_CHARS);
    assert!(cut.ends_with(&hint), "{cut}");
}

/// Only a provider-error stop at a content filter with no model left gets the sentence; an empty detail gets the sentence alone.
#[test]
fn i1397_only_a_content_filter_stop_gets_the_sentence() {
    let said = "engine error -32603: Internal error: The output was blocked by a content filter.";
    assert_eq!(
        with_continue_hint(provider_stop(said), None, false, RUN_B),
        provider_stop(said)
    );
    let other = Classified {
        outcome: DirectOutcome::StoppedOther,
        ..provider_stop(said)
    };
    assert_eq!(with_continue_hint(other.clone(), None, true, RUN_B), other);
    assert_eq!(
        with_continue_hint(provider_stop(said), None, true, RUN_B).detail,
        Some(format!("{said} {}", continue_hint(RUN_B)))
    );
    let bare = Classified {
        detail: None,
        ..provider_stop(said)
    };
    assert_eq!(
        with_continue_hint(bare, None, true, RUN_B).detail,
        Some(continue_hint(RUN_B))
    );
}

/// Issue 1281 with issue 1397: a stop off the approved list whose provider's text fills the detail keeps the whole off-list words and the
/// whole sentence after them, in the order the end sequence (`finish`) applies them: only the provider's text is cut.
#[test]
fn i1397_a_long_provider_text_keeps_the_off_list_words_and_the_whole_sentence() {
    let note = agentd::direct::failover::off_list_note(
        "anthropic",
        SOL2_US,
        &[OPUS_US.to_string(), SONNET_GL.to_string()],
    );
    let filled = format!(
        "engine error -32603: blocked by a content filter {}",
        "y".repeat(MAX_DIRECT_DETAIL_CHARS)
    );
    let c = with_continue_hint(
        agentd::direct::classify::with_off_list(provider_stop(&filled), Some(&note)),
        Some(&note),
        true,
        RUN_B,
    );
    let detail = c.detail.unwrap();
    assert!(
        detail.starts_with("engine error -32603: blocked by a content filter"),
        "{detail}"
    );
    assert!(
        detail.ends_with(&format!("{note} {}", continue_hint(RUN_B))),
        "the off-list words and the sentence stay whole: {detail}"
    );
    assert!(
        detail.contains(&format!("y; {note}")) && !detail.contains(";;"),
        "one separator before the off-list words: {detail}"
    );
    assert!(detail.chars().count() <= MAX_DIRECT_DETAIL_CHARS - CONTINUE_HINT_LEAD_ROOM);
}

/// Issue 1281 with issue 1397: an approved list of 32 long ids makes the off-list words longer than the room the detail leaves: they are cut
/// at their end, and the sentence stays whole within the limit.
#[test]
fn i1397_off_list_words_longer_than_the_room_are_cut_and_the_sentence_stays_whole() {
    let allowed: Vec<String> = (0..32)
        .map(|n| format!("us.example.model-{n:02}-{}", "z".repeat(100)))
        .collect();
    let note = agentd::direct::failover::off_list_note("anthropic", SOL2_US, &allowed);
    assert!(
        note.chars().count() > MAX_DIRECT_DETAIL_CHARS,
        "{}",
        note.len()
    );
    let said = "engine error -32603: blocked by a content filter";
    let c = with_continue_hint(
        agentd::direct::classify::with_off_list(provider_stop(said), Some(&note)),
        Some(&note),
        true,
        RUN_B,
    );
    let detail = c.detail.unwrap();
    assert!(detail.ends_with(&continue_hint(RUN_B)), "{detail}");
    assert!(
        detail.contains("is not on this run's approved model list"),
        "{detail}"
    );
    assert!(detail.chars().count() <= MAX_DIRECT_DETAIL_CHARS - CONTINUE_HINT_LEAD_ROOM);
}

/// Issue 1281 with issue 1397: a short provider text and the off-list words are joined once, with the sentence after them; nothing is cut.
#[test]
fn i1397_a_short_provider_text_and_the_off_list_words_are_joined_once() {
    let note =
        agentd::direct::failover::off_list_note("anthropic", SOL2_US, &[OPUS_US.to_string()]);
    let said = "engine error -32603: blocked by a content filter";
    let c = with_continue_hint(
        agentd::direct::classify::with_off_list(provider_stop(said), Some(&note)),
        Some(&note),
        true,
        RUN_B,
    );
    assert_eq!(
        c.detail.as_deref(),
        Some(format!("{said}; {note} {}", continue_hint(RUN_B)).as_str())
    );
}

// ---- the stage fact, at the loop over the routes --------------------------------------------------------------------------------------
// A scripted engine over in-memory streams (as in `direct_failover.rs`): every prompt is answered with the steps of its turn.

use agentd::acp::{AcpClient, Activity};
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::PromptPlan;
use agentd::direct::failover::{FailoverPlan, FailoverRecord, Route};
use agentd::direct::retry::{RetryPolicy, prompt_with_retry, prompt_with_retry_from};
use agentd::events::EventRecorder;
use harness_protocol::direct::DirectAttemptKind;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const FILTER: &str = "Internal error: Model returned no content because the response was blocked by a content filter. Retrying is unlikely to help — try rephrasing the request.";

/// One turn of the scripted engine: the content filter's block, the provider's throttling, or an answer.
#[derive(Clone, Copy)]
enum Turn {
    Blocked,
    Throttled,
    Done,
}

type Client = AcpClient<tokio::io::DuplexStream, tokio::io::DuplexStream>;

fn scripted(turns: Vec<Turn>) -> (Client, std::sync::Arc<std::sync::Mutex<usize>>) {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let prompts = std::sync::Arc::new(std::sync::Mutex::new(0usize));
    let seen = prompts.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        let mut current = OPUS_US.to_string();
        while let Ok(Some(raw)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&raw).unwrap();
            let id = msg.get("id").cloned();
            let options = |m: &str| json!([{"id": "model", "currentValue": m, "options": []}]);
            let reply = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
            let answer = match msg["method"].as_str().unwrap_or_default() {
                "initialize" => vec![reply(json!({"protocolVersion": 1}))],
                "session/new" => vec![reply(
                    json!({"sessionId": "s-1", "configOptions": options(&current)}),
                )],
                "session/set_config_option" => {
                    current = msg["params"]["value"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    vec![reply(json!({"configOptions": options(&current)}))]
                }
                "session/prompt" => {
                    let n = {
                        let mut p = seen.lock().unwrap();
                        *p += 1;
                        *p
                    };
                    match turns.get(n - 1).copied().unwrap_or(Turn::Done) {
                        Turn::Blocked => vec![
                            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": FILTER}}),
                        ],
                        Turn::Throttled => vec![
                            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": "ThrottlingException: Too many requests, please wait", "data": {"statusCode": 429}}}),
                        ],
                        Turn::Done => vec![
                            json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s-1", "update":
                                {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Done."}}}}),
                            reply(json!({"stopReason": "end_turn"})),
                        ],
                    }
                }
                _ => Vec::new(),
            };
            for line in answer {
                out.write_all(format!("{line}\n").as_bytes()).await.unwrap();
            }
            out.flush().await.unwrap();
        }
    });
    (AcpClient::new(client_r, client_w), prompts)
}

fn route(id: &str) -> Route {
    Route {
        id: id.into(),
        region: "us-east-1".into(),
        context_tokens: 1_000_000,
        max_output_tokens: 128_000,
    }
}

/// The user's Claude Opus 5.5 and its global. profile, and GPT-6.1 Sol: no other model of anthropic, and no chain.
fn loop_plan() -> PromptPlan {
    PromptPlan {
        cwd: "/mnt/workspace/run1/direct/repo".into(),
        engine: "cline".into(),
        model: OPUS_US.into(),
        prompt: "Add percent_change with tests".into(),
        nudge: None,
        cancel: None,
        timeout: Duration::from_secs(27_900),
        silence: Duration::from_secs(900),
        retry: RetryPolicy::new(3, Duration::from_secs(5)),
        failover: Some(FailoverPlan::new(vec![
            route(OPUS_US),
            route(OPUS_GL),
            route(SOL61_US),
        ])),
        engine_stop_resumes: 1,
    }
}

/// Two calls of one engine session, as the driver makes them for a later prompt (`stage_plan`): the record between them starts a new
/// stage. Returns the record after each call and the prompts the engine received.
async fn two_calls(turns: Vec<Turn>, plan: PromptPlan) -> (bool, bool, usize) {
    let (client, prompts) = scripted(turns);
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec);
    client
        .request("initialize", json!({"protocolVersion": 1}), &mut collector)
        .await
        .unwrap();
    client
        .request(
            "session/new",
            json!({"cwd": "/mnt/workspace/run1/direct/repo", "mcpServers": []}),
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
        &plan.prompt,
        &plan,
        &mut attempts,
        &mut record,
    )
    .await;
    assert!(first.is_err(), "the first call ends on the provider");
    let after_first = record.stage.content_filter_stop;
    record.begin_stage();
    let mut later = plan.clone();
    later.failover = plan.failover.clone().map(|f| {
        f.starting_on(record.final_model.as_deref())
            .blocking(&record.blocked_models)
    });
    let _ = prompt_with_retry_from(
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
    let after_later = record.stage.content_filter_stop;
    let sent = *prompts.lock().unwrap();
    (after_first, after_later, sent)
}

/// The block on Opus leaves no model of anthropic and no chain: the stage records the stop at the content filter. The later prompt of the
/// same session is not sent (no route takes the session off the blocked Opus), and its stage records the same stop.
#[tokio::test(start_paused = true)]
async fn i1397_the_stage_records_a_content_filter_stop_also_when_a_later_prompt_is_not_sent() {
    let (after_first, after_later, sent) =
        two_calls(vec![Turn::Blocked, Turn::Done], loop_plan()).await;
    assert!(after_first, "the ladder stopped at the content filter");
    assert_eq!(sent, 1, "the later prompt is not sent to the blocked Opus");
    assert!(after_later, "the later call ended as the block ended");
}

/// The provider's throttling on every try of a run with one route is no content filter: the ladder stops after the resumes, and the stage
/// records no such stop.
#[tokio::test(start_paused = true)]
async fn i1397_a_provider_error_that_is_no_content_filter_records_no_content_filter_stop() {
    let plan = PromptPlan {
        failover: None,
        ..loop_plan()
    };
    let (after_first, _, sent) = two_calls(vec![Turn::Throttled; 8], plan).await;
    assert_eq!(sent, 8, "four tries of each call, all throttled");
    assert!(!after_first);
}
