//! X9: the title model call of codex-acp 2.13.0 is held off. The adapter's `TitleGenerator` asks a fixed model
//! (`gpt-5.6-luna`, no catalog row of the run) for a session title on the first prompt with text, unless the session's title source is
//! `explicit`; `session/set_title` makes it so (read in the pinned bundle). agentd sends `session/set_title` with a fixed title after
//! `session/new` and before the first `session/prompt` of every Codex session, and to no other engine. A scripted engine on a duplex
//! records the methods it is sent.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::acp::{AcpClient, Activity};
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::{NoProbe, PromptPlan, run_direct_prompt};
use agentd::direct::retry::RetryPolicy;
use agentd::engine::config::{acp_model_value, session_title};
use agentd::events::EventRecorder;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

type Wire = Arc<Mutex<Vec<(String, Value)>>>;

/// An engine that reports `value` as its model, answers every request and ends each prompt `end_turn`.
fn scripted(
    value: String,
) -> (
    AcpClient<tokio::io::DuplexStream, tokio::io::DuplexStream>,
    Wire,
) {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let wire: Wire = Arc::default();
    let seen = wire.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        while let Ok(Some(raw)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&raw).unwrap();
            let method = msg["method"].as_str().unwrap_or_default().to_string();
            seen.lock()
                .unwrap()
                .push((method.clone(), msg["params"].clone()));
            let Some(id) = msg.get("id").cloned() else {
                continue;
            };
            let result = match method.as_str() {
                "initialize" => {
                    json!({"protocolVersion": 1, "agentInfo": {"name": "scripted", "version": "9.9.9"}})
                }
                "session/new" => {
                    json!({"sessionId": "s-1", "configOptions": [{"id": "model", "currentValue": value, "options": []}]})
                }
                "session/prompt" => json!({"stopReason": "end_turn"}),
                _ => json!({}),
            };
            let reply = json!({"jsonrpc": "2.0", "id": id, "result": result});
            out.write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
            out.flush().await.unwrap();
        }
    });
    (AcpClient::new(client_r, client_w), wire)
}

async fn methods_of(engine: &str, model: &str) -> Vec<(String, Value)> {
    let (client, wire) = scripted(acp_model_value(engine, model));
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let mut collector =
        DirectCollector::new(EventRecorder::new("run1", "direct")).with_engine(engine);
    let plan = PromptPlan {
        cwd: "/mnt/workspace/run1/direct/repo".into(),
        engine: engine.into(),
        model: model.into(),
        prompt: "Add percent_change(a, b) with tests".into(),
        nudge: None,
        cancel: None,
        timeout: Duration::from_secs(600),
        silence: Duration::from_secs(600),
        retry: RetryPolicy::off(),
        failover: None,
        engine_stop_resumes: 0,
    };
    let _ = run_direct_prompt(&mut client, &mut collector, &activity, &plan, &NoProbe).await;
    wire.lock().unwrap().clone()
}

#[tokio::test]
async fn i524_a_codex_session_gets_its_title_before_the_first_prompt_and_cline_gets_none() {
    let codex = methods_of("codex", "aws-mantle/openai.gpt-6.2-sol").await;
    let names: Vec<&str> = codex.iter().map(|(m, _)| m.as_str()).collect();
    let new = names.iter().position(|m| *m == "session/new").unwrap();
    let title = names
        .iter()
        .position(|m| *m == "session/set_title")
        .unwrap_or_else(|| panic!("no session/set_title: {names:?}"));
    let prompt = names.iter().position(|m| *m == "session/prompt").unwrap();
    assert!(new < title && title < prompt, "{names:?}");
    let params = &codex[title].1;
    assert_eq!(params["sessionId"], "s-1");
    assert_eq!(params["title"], session_title("codex").unwrap());
    let cline = methods_of("cline", "us.anthropic.claude-opus-5-5").await;
    assert!(
        cline.iter().all(|(m, _)| m != "session/set_title"),
        "{cline:?}"
    );
    assert_eq!(session_title("cline"), None);
    assert_eq!(session_title("opencode"), None);
}
