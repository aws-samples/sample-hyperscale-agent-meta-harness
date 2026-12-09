//! Issue 1195: every Cline launch of a direct run carries `CLINE_MODEL_IDLE_TIMEOUT_MS` (fork patch 0017), the run's silence limit less
//! 120 s in milliseconds, held to the engine's 60,000..3,600,000. The engine then ends a silent model request before the harness's
//! silence watchdog does, so the idle-timeout ladder of issues 1130 and 1138 handles it and not the silence path that asks a person.
//! No other engine gets the variable. The detail of a try that this limit ended names the value the harness set, and a run that ends on
//! such a try keeps that detail in its summary. The whole runs are in `i1195_model_idle_launch.rs`, which uses nothing the change added.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::acp::{AcpClient, Activity};
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::{NoProbe, PromptPlan, run_direct_prompt};
use agentd::direct::retry::RetryPolicy;
use agentd::engine::direct::{MODEL_IDLE_ENV, model_idle_env, model_idle_limit};
use agentd::engine::launch::{BaseEnv, base_env};
use agentd::engine::user_settings::UserSettings;
use agentd::events::EventRecorder;
use harness_protocol::direct::DirectAttemptResult;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const MODEL: &str = "us.anthropic.claude-opus-5-5";
const TOP: &str = "/mnt/workspace/run1/direct/repo";
const TIMEOUT_TEXT: &str = "Internal error: The operation timed out.";

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

// ---- the value -------------------------------------------------------------------------------------------------------------------

#[test]
fn i1195_the_value_is_the_silence_limit_less_two_minutes_held_to_the_engines_range() {
    for (silence, ms) in [
        (900, 780_000),
        (600, 480_000),
        (3_600, 3_480_000),
        (180, 60_000),
        (179, 60_000),
        (120, 60_000),
        (60, 60_000),
        (1, 60_000),
        (3_720, 3_600_000),
        (10_000, 3_600_000),
    ] {
        let limit = model_idle_limit("cline", secs(silence)).unwrap();
        assert_eq!(limit.ms(), ms, "silence {silence} s");
        assert_eq!(limit.silence_s(), silence, "silence {silence} s");
        assert_eq!(
            model_idle_env("cline", secs(silence)),
            Some((MODEL_IDLE_ENV, ms.to_string())),
            "silence {silence} s"
        );
    }
    assert_eq!(MODEL_IDLE_ENV, "CLINE_MODEL_IDLE_TIMEOUT_MS");
}

/// The engine can end a silent request up to about a minute after its value (patch 0017: 480 s for 420,000), and the watchdog's clock can
/// start a little before the connection's last byte: the value plus that minute stays at or under the silence less another minute.
#[test]
fn i1195_the_engine_ends_a_silent_request_before_the_watchdog_for_every_stage_silence() {
    for silence in 180..=3_600u64 {
        let ms = model_idle_limit("cline", secs(silence)).unwrap().ms();
        assert!(
            (60_000..=3_600_000).contains(&ms),
            "silence {silence} s: {ms}"
        );
        assert_eq!(ms % 1_000, 0, "silence {silence} s: {ms}");
        assert!(
            ms / 1_000 + 60 <= silence - 60,
            "silence {silence} s: the value {ms} ms plus 60 s passes the silence less 60 s"
        );
    }
}

// ---- which engines get it --------------------------------------------------------------------------------------------------------

const RUN_TMP: &str = "/var/lib/agentd/01RUN/direct/tmp";

fn block(engine: &str, silence: Option<Duration>) -> BTreeMap<String, String> {
    base_env(BaseEnv {
        home: Path::new("/var/lib/agentd/01RUN/direct/home"),
        tmp: Path::new(RUN_TMP),
        engine,
        profile_env: &BTreeMap::new(),
        built_in: BTreeMap::new(),
        settings: &UserSettings::default(),
        aws: BTreeMap::new(),
        env_remove: &[],
        silence,
    })
}

#[test]
fn i1195_no_other_engine_gets_the_variable() {
    for engine in ["opencode", "fake-acp"] {
        assert_eq!(model_idle_limit(engine, secs(900)), None, "{engine}");
        assert_eq!(model_idle_env(engine, secs(900)), None, "{engine}");
        assert!(
            !block(engine, Some(secs(900))).contains_key(MODEL_IDLE_ENV),
            "{engine}"
        );
    }
    // The block of a Cline launch carries it when the silence is given; a launch with none does not.
    assert_eq!(
        block("cline", Some(secs(900)))
            .get(MODEL_IDLE_ENV)
            .map(String::as_str),
        Some("780000")
    );
    assert!(!block("cline", None).contains_key(MODEL_IDLE_ENV));
}

// ---- the detail of a try ---------------------------------------------------------------------------------------------------------

/// What the in-process engine does after a `session/prompt`.
#[derive(Clone)]
enum Step {
    Say(&'static str),
    Sleep(u64),
    Fail(&'static str),
    Done,
}

type Client = AcpClient<tokio::io::DuplexStream, tokio::io::DuplexStream>;

fn line_of(id: &Option<Value>, step: &Step) -> Value {
    match step {
        Step::Say(text) => {
            json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s-1",
            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}}})
        }
        Step::Fail(message) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": message}})
        }
        Step::Done => json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}}),
        Step::Sleep(_) => unreachable!("a sleep sends no line"),
    }
}

/// A client wired to an in-process engine that answers `initialize` and `session/new` and plays one list of steps per prompt.
fn engine(prompts: Vec<Vec<Step>>) -> Client {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        let mut n = 0usize;
        while let Ok(Some(raw)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&raw).unwrap();
            let id = msg.get("id").cloned();
            let result = match msg["method"].as_str().unwrap_or_default() {
                "initialize" => {
                    json!({"protocolVersion": 1, "agentInfo": {"name": "scripted", "version": "9.9.9"}})
                }
                "session/new" => {
                    json!({"sessionId": "s-1", "configOptions": [{"id": "model", "currentValue": MODEL, "options": []}]})
                }
                "session/prompt" => {
                    let steps = prompts.get(n).cloned().unwrap_or_default();
                    n += 1;
                    for step in steps {
                        if let Step::Sleep(s) = step {
                            tokio::time::sleep(secs(s)).await;
                            continue;
                        }
                        let line = line_of(&id, &step);
                        out.write_all(format!("{line}\n").as_bytes()).await.unwrap();
                        out.flush().await.unwrap();
                    }
                    continue;
                }
                _ => continue,
            };
            let reply = json!({"jsonrpc": "2.0", "id": id, "result": result});
            out.write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
            out.flush().await.unwrap();
        }
    });
    AcpClient::new(client_r, client_w)
}

fn plan(retry: RetryPolicy) -> PromptPlan {
    PromptPlan {
        cwd: TOP.into(),
        engine: "cline".into(),
        model: MODEL.into(),
        prompt: "Add percent_change with tests".into(),
        nudge: None,
        cancel: None,
        timeout: secs(27_900),
        silence: secs(900),
        retry,
        failover: None,
        engine_stop_resumes: 1,
    }
}

/// The detail of the try that the engine's limit ended, on a plan that carries the value the launch wrote: it names the limit the harness
/// set (780 s) and the silence limit it came from (900 s), keeps the silence and the try's length, and drops the words of a launch that set
/// none and the 360 s measured on another case.
#[tokio::test(start_paused = true)]
async fn i1195_the_detail_of_an_idle_timeout_names_the_limit_the_harness_set() {
    let limit = model_idle_limit("cline", secs(900));
    let retry = RetryPolicy::new(3, secs(5)).with_model_idle_limit(limit);
    let client = engine(vec![
        vec![
            Step::Say("partial"),
            Step::Sleep(20),
            Step::Say("more"),
            Step::Sleep(780),
            Step::Fail(TIMEOUT_TEXT),
        ],
        vec![Step::Say("Done."), Step::Done],
    ]);
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let mut collector = DirectCollector::new(EventRecorder::new("run1", "direct"));
    let end = run_direct_prompt(
        &mut client,
        &mut collector,
        &activity,
        &plan(retry),
        &NoProbe,
    )
    .await;
    let want = "engine error -32603: Internal error: The operation timed out. The engine gives this text when its own time limit ends one \
                model request; the harness set this limit to 780 s for this run (its silence limit, 900 s, less 120 s), and the provider \
                returned no error. The engine sent nothing for the last 780 s of this attempt, which ran 800 s; the files it changed stay \
                in the work tree.";
    assert_eq!(end.attempts[0].detail.as_deref(), Some(want));
    assert_eq!(end.attempts[1].result, DirectAttemptResult::Ok);
    let detail = end.attempts[0].detail.clone().unwrap();
    assert!(
        !detail.contains("the harness set no such limit"),
        "{detail}"
    );
    assert!(!detail.contains("360 s"), "{detail}");
}
