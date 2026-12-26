//! Issue 1198: after the provider's content filter blocks a response at the reasoning effort `xhigh` or `max`, agentd tries the SAME model
//! once more at `high` (the default level) before it moves to the next model of the same vendor (issue 1151). The engine here is a stand-in
//! that speaks ACP over in-memory pipes: it advertises its effort as a session option of the category `thought_level`, blocks every
//! response while the effort is one of the levels it is given and answers at any other, the way Bedrock answered the counting prompt of
//! the issue at `high`.
#![allow(clippy::unwrap_used)]

use agentd::acp::{AcpClient, Activity};
use agentd::direct::classify::{classify, with_cancel_followed};
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::{DriverEnd, NoProbe, PromptPlan, run_direct_prompt};
use agentd::direct::failover::{FailoverPlan, Route};
use agentd::direct::hooks::{DirectHook, Hooks, Wire};
use agentd::direct::retry::{RESUME_PROMPT, RetryPolicy};
use agentd::events::EventRecorder;
use harness_protocol::direct::DirectOutcome;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const SOL: &str = "us.openai.gpt-6.1-sol";
/// The engine's text of a blocked response (Cline, issue 1151).
const FILTER: &str = "Internal error: Model returned no content because the response was blocked by a content filter. Retrying is unlikely to help — try rephrasing the request.";
const COUNTED: &str = "Counted to ten.";
/// The levels at which the provider of the issue blocked the counting prompt.
const TOP: &[&str] = &["xhigh", "max"];
const EVERY: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// `(prompt text, model, effort)` of every prompt the engine received.
type Prompts = Arc<Mutex<Vec<(String, String, String)>>>;
/// `(configId, value)` of every `session/set_config_option`.
type Sets = Arc<Mutex<Vec<(String, String)>>>;

/// How the stand-in engine starts.
#[derive(Clone, Copy)]
struct Stand {
    model: &'static str,
    effort: &'static str,
    /// It advertises its effort as a session option; false: the level is fixed at its launch.
    effort_option: bool,
    /// The levels at which its provider blocks every response.
    blocks: &'static [&'static str],
}

fn options(m: &str, e: &str, effort_option: bool) -> Value {
    let mut o = vec![json!({"id": "model", "category": "model", "currentValue": m, "options": []})];
    if effort_option {
        let values: Vec<Value> = EVERY
            .iter()
            .map(|v| json!({"value": v, "name": v}))
            .collect();
        o.push(json!({"id": "effort", "name": "Effort", "category": "thought_level", "type": "select", "currentValue": e, "options": values}));
    }
    Value::Array(o)
}

fn engine(
    stand: Stand,
) -> (
    AcpClient<tokio::io::DuplexStream, tokio::io::DuplexStream>,
    Prompts,
    Sets,
) {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let prompts: Prompts = Arc::default();
    let sets: Sets = Arc::default();
    let (seen, set_seen) = (prompts.clone(), sets.clone());
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        let mut model = stand.model.to_string();
        let mut effort = stand.effort.to_string();
        while let Ok(Some(raw)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&raw).unwrap();
            let id = msg.get("id").cloned();
            let ok = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
            let reply = match msg["method"].as_str().unwrap_or_default() {
                "initialize" => Some(ok(
                    json!({"protocolVersion": 1, "agentInfo": {"name": "stand-in", "version": "1.0.0"}}),
                )),
                "session/new" => Some(ok(
                    json!({"sessionId": "s-1", "configOptions": options(&model, &effort, stand.effort_option)}),
                )),
                "session/set_config_option" => {
                    let config = msg["params"]["configId"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    let value = msg["params"]["value"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    set_seen
                        .lock()
                        .unwrap()
                        .push((config.clone(), value.clone()));
                    let known = config == "model" || (config == "effort" && stand.effort_option);
                    if config == "model" {
                        model = value;
                    } else if known {
                        effort = value;
                    }
                    Some(if known {
                        ok(json!({"configOptions": options(&model, &effort, stand.effort_option)}))
                    } else {
                        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": format!("Unknown config option: {config}")}})
                    })
                }
                "session/prompt" => {
                    let text = msg["params"]["prompt"][0]["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    seen.lock()
                        .unwrap()
                        .push((text, model.clone(), effort.clone()));
                    if stand.blocks.contains(&effort.as_str()) {
                        Some(
                            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": FILTER, "data": {}}}),
                        )
                    } else {
                        let chunk = json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s-1",
                            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": COUNTED}}}});
                        out.write_all(format!("{chunk}\n").as_bytes())
                            .await
                            .unwrap();
                        Some(ok(json!({"stopReason": "end_turn"})))
                    }
                }
                _ => None,
            };
            if let Some(r) = reply {
                out.write_all(format!("{r}\n").as_bytes()).await.unwrap();
                out.flush().await.unwrap();
            }
        }
    });
    (AcpClient::new(client_r, client_w), prompts, sets)
}

fn route(id: &str) -> Route {
    Route {
        id: id.into(),
        region: "us-east-1".into(),
        context_tokens: 1_000_000,
        max_output_tokens: 128_000,
    }
}

fn plan(model: &str, routes: Vec<Route>, retry: RetryPolicy) -> PromptPlan {
    PromptPlan {
        cwd: "/mnt/workspace/run1/direct/repo".into(),
        engine: "cline".into(),
        model: model.into(),
        prompt: "Count to ten.".into(),
        nudge: None,
        cancel: None,
        timeout: Duration::from_secs(27_900),
        silence: Duration::from_secs(900),
        retry,
        failover: (routes.len() > 1).then(|| FailoverPlan::new(routes)),
        engine_stop_resumes: 1,
    }
}

fn retry() -> RetryPolicy {
    RetryPolicy::new(3, Duration::from_secs(5))
}

/// The user's model first, another model of its vendor, then another vendor's.
fn three(first: &str) -> Vec<Route> {
    let other = if first == SONNET { OPUS } else { SONNET };
    vec![route(first), route(other), route(SOL)]
}

struct Run {
    end: DriverEnd,
    prompts: Prompts,
    sets: Sets,
}

async fn drive(plan: PromptPlan, stand: Stand) -> Run {
    let (client, prompts, sets) = engine(stand);
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let mut collector = DirectCollector::new(EventRecorder::new("run1", "direct"));
    let end = run_direct_prompt(&mut client, &mut collector, &activity, &plan, &NoProbe).await;
    Run { end, prompts, sets }
}

fn pair(a: &str, b: &str) -> (String, String) {
    (a.to_string(), b.to_string())
}

/// `(model, effort)` of every prompt.
fn sent(run: &Run) -> Vec<(String, String)> {
    run.prompts
        .lock()
        .unwrap()
        .iter()
        .map(|(_, m, e)| pair(m, e))
        .collect()
}

fn sets(run: &Run) -> Vec<(String, String)> {
    run.sets.lock().unwrap().clone()
}

/// The kind word of every recorded switch, as `summary.json` writes it.
fn kinds(run: &Run) -> Vec<String> {
    run.end
        .switches
        .iter()
        .map(|s| {
            serde_json::to_value(s.kind)
                .unwrap()
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn i1198_a_block_at_xhigh_is_tried_again_on_the_same_model_at_high() {
    let stand = Stand {
        model: SONNET,
        effort: "xhigh",
        effort_option: true,
        blocks: TOP,
    };
    let run = drive(plan(SONNET, three(SONNET), retry()), stand).await;
    assert_eq!(
        sent(&run),
        [pair(SONNET, "xhigh"), pair(SONNET, "high")],
        "the same model once more, at high"
    );
    assert_eq!(
        sets(&run),
        [pair("effort", "high")],
        "one change of the effort in the same session, no model switch"
    );
    assert_eq!(run.prompts.lock().unwrap()[1].0, RESUME_PROMPT);
    assert_eq!(
        kinds(&run),
        ["effort"],
        "exactly one recorded effort switch"
    );
    let s = &run.end.switches[0];
    assert_eq!((s.from.as_str(), s.to.as_str()), (SONNET, SONNET));
    assert_eq!(s.class, "content_filter");
    assert!(
        s.detail
            .as_deref()
            .is_some_and(|d| d.contains("blocked by a content filter")),
        "{s:?}"
    );
    assert_eq!(run.end.raw.message, COUNTED);
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
    assert_eq!(
        run.end.final_model.as_deref().unwrap_or(SONNET),
        SONNET,
        "the run finished on the same model"
    );
}

#[tokio::test(start_paused = true)]
async fn i1198_a_block_at_max_is_tried_again_at_high_on_a_run_with_one_route() {
    let stand = Stand {
        model: SONNET,
        effort: "max",
        effort_option: true,
        blocks: TOP,
    };
    let run = drive(plan(SONNET, vec![route(SONNET)], retry()), stand).await;
    assert_eq!(sent(&run), [pair(SONNET, "max"), pair(SONNET, "high")]);
    assert_eq!(sets(&run), [pair("effort", "high")]);
    assert_eq!(kinds(&run), ["effort"]);
    assert_eq!(classify(&run.end.raw).outcome, DirectOutcome::ReportedDone);
}

#[tokio::test(start_paused = true)]
async fn i1198_a_block_at_high_or_lower_moves_to_the_vendors_next_model_with_no_effort_step() {
    for level in ["high", "medium", "low"] {
        // The provider blocks every level here: what follows the block is the model switch of issue 1151, with no effort step first.
        let stand = Stand {
            model: OPUS,
            effort: level,
            effort_option: true,
            blocks: EVERY,
        };
        let run = drive(plan(OPUS, three(OPUS), retry()), stand).await;
        assert_eq!(sent(&run)[0], pair(OPUS, level), "{level}");
        assert_eq!(sent(&run)[1].0, SONNET, "{level}");
        assert!(
            sets(&run).iter().all(|(c, _)| c == "model"),
            "{level}: {:?}",
            sets(&run)
        );
        assert_eq!(kinds(&run), ["model"], "{level}");
    }
}

#[tokio::test(start_paused = true)]
async fn i1198_a_second_block_after_the_step_moves_to_the_vendors_next_model() {
    // The provider blocks at high too: the one effort step is spent, and the block that follows it moves the session as issue 1151 says.
    let stand = Stand {
        model: SONNET,
        effort: "xhigh",
        effort_option: true,
        blocks: &["xhigh", "high"],
    };
    let run = drive(plan(SONNET, three(SONNET), retry()), stand).await;
    assert_eq!(
        sent(&run),
        [
            pair(SONNET, "xhigh"),
            pair(SONNET, "high"),
            pair(OPUS, "high")
        ],
        "one step at high, then the vendor's next model"
    );
    assert_eq!(kinds(&run), ["effort", "model"]);
    // The stand-in's provider blocks at high on every model, so the vendor's next model is blocked too and no model of the vendor is
    // left: the run ends on the provider, as issue 1151 ends it.
    assert_eq!(
        classify(&run.end.raw).outcome,
        DirectOutcome::StoppedProviderError
    );
}

#[tokio::test(start_paused = true)]
async fn i1198_with_the_setting_off_a_block_at_xhigh_moves_to_the_vendors_next_model() {
    // The request's `contentFilterLowerEffort: false` (the user's `run.content_filter_lower_effort = false`): no effort step; the block
    // is answered as issue 1151 says.
    let stand = Stand {
        model: SONNET,
        effort: "xhigh",
        effort_option: true,
        blocks: TOP,
    };
    let run = drive(
        plan(SONNET, three(SONNET), retry().with_lower_effort(false)),
        stand,
    )
    .await;
    assert_eq!(sent(&run), [pair(SONNET, "xhigh"), pair(OPUS, "xhigh")]);
    assert_eq!(sets(&run), [pair("model", OPUS)]);
    assert_eq!(kinds(&run), ["model"]);
}

#[test]
fn i1198_the_stored_request_switches_the_step_off_only_with_false() {
    use agentd::direct::request::content_filter_lower_effort;
    let with = |extra: Value| {
        let mut v =
            json!({"prompt": "Count to ten.", "target": {"mode": "s3-only"}, "model": SONNET});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        serde_json::from_value(v).unwrap()
    };
    assert!(content_filter_lower_effort(&with(json!({}))));
    assert!(content_filter_lower_effort(&with(
        json!({"contentFilterLowerEffort": true})
    )));
    assert!(!content_filter_lower_effort(&with(
        json!({"contentFilterLowerEffort": false})
    )));
}

#[tokio::test(start_paused = true)]
async fn i1198_a_session_without_an_effort_option_gets_the_move_of_issue_1151() {
    // An engine whose level is fixed at its launch and advertises no option: no step, and nothing is asked of it but the model.
    let stand = Stand {
        model: SONNET,
        effort: "xhigh",
        effort_option: false,
        blocks: TOP,
    };
    let run = drive(plan(SONNET, three(SONNET), retry()), stand).await;
    assert_eq!(sets(&run), [pair("model", OPUS)]);
    assert_eq!(kinds(&run), ["model"]);
}

/// Raises the user's cancel when the engine is asked for another reasoning level.
struct CancelsAtTheStep(tokio::sync::watch::Sender<bool>);

impl DirectHook for CancelsAtTheStep {
    fn name(&self) -> &'static str {
        "i1512-cancels-at-the-step"
    }

    fn on_wire(&self, wire: &Wire<'_>) {
        if wire.msg["params"]["configId"] == "effort" {
            self.0.send_replace(true);
        }
    }
}

/// Issue 1512: the user cancels while the engine is asked for the lower level, no prompt goes out, the stop is the user's, and it names the block.
#[tokio::test(start_paused = true)]
async fn i1512_a_cancel_while_the_level_is_switched_names_the_block() {
    let stand = Stand {
        model: SONNET,
        effort: "xhigh",
        effort_option: true,
        blocks: TOP,
    };
    let (client, prompts, _) = engine(stand);
    let (up, signal) = tokio::sync::watch::channel(false);
    let hooks = Hooks::new(vec![Arc::new(CancelsAtTheStep(up))]);
    let activity = Activity::new();
    let mut client = client
        .with_activity(activity.clone())
        .with_cancel(signal.clone(), Duration::from_secs(10))
        .with_tap(hooks.tap().unwrap());
    let mut p = plan(SONNET, three(SONNET), retry());
    p.cancel = Some(signal);
    let mut collector =
        DirectCollector::new(EventRecorder::new("run1", "direct")).with_hooks(hooks);
    let end = run_direct_prompt(&mut client, &mut collector, &activity, &p, &NoProbe).await;
    assert_eq!(prompts.lock().unwrap().len(), 1);
    let c = with_cancel_followed(classify(&end.raw), end.cancel_followed.as_deref());
    assert_eq!(c.outcome, DirectOutcome::StoppedByUser);
    let d = c.detail.unwrap_or_default();
    assert!(
        d.starts_with("the user's cancel followed this failure") && d.contains("content filter"),
        "{d}"
    );
}
