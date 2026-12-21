//! Issue 295, the review of run D295s: the spent-aware resumes (`AGENTD_DIRECT_SPENT_RETRIES`, `i295_spent_route.rs`) and the equal-jitter
//! slice (`i295_equal_jitter.rs`, `i295_outage_run.rs`) hold together on the policy of a real run (`RetryPolicy::standard`, with jitter).
//! A route the engine spent itself gets no resume while another route is usable, and no wait before the switch; a resume that the
//! setting still allows is a random wait between half and all of the plain one and never shorter than a throttle's retry-after; and a
//! pass in which every route was spent goes straight to the outage wait, spread between half and all of the scheduled 30 s.
//! Each case runs the real driver over in-memory streams with a scripted engine and a paused clock, `RUNS` times, so a spread that is
//! right by chance once is not right three times.
#![allow(clippy::unwrap_used)]

use agentd::acp::{AcpClient, Activity};
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::{DriverEnd, NoProbe, PromptPlan, run_direct_prompt};
use agentd::direct::failover::{FailoverPlan, Route};
use agentd::direct::retry::RetryPolicy;
use agentd::events::EventRecorder;
use agentd::logging::MemoryLog;
use harness_protocol::direct::DirectSwitchKind;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const OPUS_US: &str = "us.anthropic.claude-opus-5-5";
const OPUS_GLOBAL: &str = "global.anthropic.claude-opus-5-5";
const TOP: &str = "/mnt/workspace/run1/direct/repo";
const PROMPT: &str = "Add percent_change with tests";
const UNAVAILABLE_TEXT: &str = "Internal error: Service unavailable";
const THROTTLE_TEXT: &str = "Internal error: Too many requests, please wait before trying again.";
const RUNS: usize = 3;

/// A 503 after Cline's own six tries (fork patch 0009 writes `attempts` from the exhausted chain).
fn spent_503() -> Step {
    Step::Fail(
        UNAVAILABLE_TEXT,
        json!({"errorName": "ServiceUnavailableException", "statusCode": 503, "isRetryable": true, "attempts": 6, "phase": "request"}),
    )
}

/// A throttle after Cline's own six tries that asks for 15 s.
fn spent_throttle_asking_15() -> Step {
    Step::Fail(
        THROTTLE_TEXT,
        json!({"errorName": "ThrottlingException", "statusCode": 429, "isRetryable": true, "attempts": 6, "retryAfterS": 15}),
    )
}

#[derive(Clone, Debug)]
enum Step {
    /// The prompt's response is a JSON-RPC error -32603 with this message and `data`.
    Fail(&'static str, Value),
    /// The engine says this and ends its turn.
    Done(&'static str),
}

type Client = AcpClient<tokio::io::DuplexStream, tokio::io::DuplexStream>;
/// The model the session was on at each prompt.
type Prompts = Arc<Mutex<Vec<String>>>;

fn frame(v: &Value) -> String {
    format!("{v}\n")
}

/// A scripted engine: one step per prompt (after the script, `Done`), and every `session/set_config_option` accepted.
fn engine(script: Vec<Step>) -> (Client, Prompts) {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let prompts: Prompts = Arc::default();
    let seen = prompts.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        let mut current = OPUS_US.to_string();
        let mut prompt_no = 0usize;
        while let Ok(Some(raw)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&raw).unwrap();
            let id = msg.get("id").cloned();
            let reply = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
            let options = |m: &str| json!([{"id": "model", "currentValue": m, "options": []}]);
            let answer = match msg["method"].as_str().unwrap_or_default() {
                "initialize" => Some(reply(
                    json!({"protocolVersion": 1, "agentInfo": {"name": "scripted", "version": "9.9.9"}}),
                )),
                "session/new" => Some(reply(
                    json!({"sessionId": "s-1", "configOptions": options(&current)}),
                )),
                "session/set_config_option" => {
                    current = msg["params"]["value"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    Some(reply(json!({"configOptions": options(&current)})))
                }
                "session/prompt" => {
                    seen.lock().unwrap().push(current.clone());
                    let step = script
                        .get(prompt_no)
                        .cloned()
                        .unwrap_or(Step::Done("Done."));
                    prompt_no += 1;
                    match step {
                        Step::Fail(message, data) => Some(
                            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": message, "data": data}}),
                        ),
                        Step::Done(text) => {
                            let chunk = json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s-1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}}});
                            out.write_all(frame(&chunk).as_bytes()).await.unwrap();
                            Some(reply(json!({"stopReason": "end_turn"})))
                        }
                    }
                }
                _ => None,
            };
            if let Some(a) = answer {
                out.write_all(frame(&a).as_bytes()).await.unwrap();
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

struct Run {
    end: DriverEnd,
    models: Vec<String>,
    /// Every `turn.progress` event of the ladder (`provider-retry`, `provider-switch`, `provider-wait`), in order.
    ladder: Vec<Value>,
    log: Arc<MemoryLog>,
}

impl Run {
    fn kinds(&self) -> Vec<&str> {
        self.ladder
            .iter()
            .map(|v| v["kind"].as_str().unwrap())
            .collect()
    }

    fn of(&self, kind: &str) -> Vec<&Value> {
        self.ladder.iter().filter(|v| v["kind"] == kind).collect()
    }

    fn spent_lines(&self) -> Vec<String> {
        self.log
            .lines()
            .into_iter()
            .filter(|l| l.starts_with("direct turn route spent:"))
            .collect()
    }
}

/// The real driver on the chosen route and the other profile of the same model, on the policy of a real run (with jitter), with the
/// spent count `spent_retries` when it is given.
async fn drive(script: Vec<Step>, spent_retries: Option<u32>) -> Run {
    let (client, prompts) = engine(script);
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let log = MemoryLog::new();
    let mut failover = FailoverPlan::new(vec![route(OPUS_US), route(OPUS_GLOBAL)]);
    if let Some(n) = spent_retries {
        failover.spent_retries = n;
    }
    let plan = PromptPlan {
        cwd: TOP.into(),
        engine: "cline".into(),
        model: OPUS_US.into(),
        prompt: PROMPT.into(),
        nudge: None,
        cancel: None,
        timeout: Duration::from_secs(27_900),
        silence: Duration::from_secs(900),
        retry: RetryPolicy::standard(3, Duration::from_secs(5)).with_log(log.clone()),
        failover: Some(failover),
        engine_stop_resumes: 1,
    };
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec.clone());
    let end = run_direct_prompt(&mut client, &mut collector, &activity, &plan, &NoProbe).await;
    let ladder = rec
        .drain()
        .into_iter()
        .filter_map(|e| match e.payload {
            harness_protocol::envelope::Payload::Inline { value } => Some(value),
            _ => None,
        })
        .filter(|v| {
            matches!(
                v["kind"].as_str(),
                Some("provider-retry" | "provider-switch" | "provider-wait")
            )
        })
        .collect();
    let models = prompts.lock().unwrap().clone();
    Run {
        end,
        models,
        ladder,
        log,
    }
}

fn spent_line(throttle: bool, resumes: u32) -> String {
    let t = if throttle { ", a throttle" } else { "" };
    format!(
        "direct turn route spent: the engine sent the request 6 times itself{t}; {resumes} resumes on {OPUS_US} before the next route"
    )
}

#[tokio::test(start_paused = true)]
async fn i295fix_a_spent_route_on_a_real_policy_switches_with_no_resume_and_no_wait() {
    for _ in 0..RUNS {
        let t0 = tokio::time::Instant::now();
        let run = drive(vec![spent_503(), Step::Done("On the other profile.")], None).await;
        assert_eq!(run.end.raw.message, "On the other profile.");
        assert_eq!(run.models, [OPUS_US, OPUS_GLOBAL]);
        assert_eq!(run.kinds(), ["provider-switch"]);
        assert_eq!(run.end.switches.len(), 1);
        assert_eq!(run.end.switches[0].kind, DirectSwitchKind::Route);
        assert_eq!(
            run.end.attempts[0].backoff_s, None,
            "no resume, so no pause"
        );
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "the switch waited {:?}",
            t0.elapsed()
        );
        assert_eq!(run.spent_lines(), [spent_line(false, 0)]);
    }
}

#[tokio::test(start_paused = true)]
async fn i295fix_the_one_resume_a_setting_of_one_allows_is_spread_between_half_and_all() {
    // `AGENTD_DIRECT_SPENT_RETRIES=1`: one resume on the spent route, its pause the first one (5 s) spread to 2.5 s to 5 s, then the switch.
    let mut seen = Vec::new();
    for _ in 0..RUNS {
        let run = drive(
            vec![spent_503(), spent_503(), Step::Done("After one resume.")],
            Some(1),
        )
        .await;
        assert_eq!(run.end.raw.message, "After one resume.");
        assert_eq!(run.models, [OPUS_US, OPUS_US, OPUS_GLOBAL]);
        assert_eq!(run.kinds(), ["provider-retry", "provider-switch"]);
        let retry = run.of("provider-retry")[0];
        assert_eq!(retry["attempt"], 2, "{retry}");
        assert_eq!(retry["of"], 2, "try 2 of 2: the lowered count");
        let b = retry["backoffS"].as_u64().unwrap();
        assert!((2..=5).contains(&b), "{retry}");
        assert_eq!(run.end.attempts[0].backoff_s, Some(b));
        assert_eq!(
            run.spent_lines(),
            [spent_line(false, 1), spent_line(false, 1)]
        );
        seen.push(b);
    }
    assert!(
        seen.iter().any(|b| *b < 5),
        "every pause was the plain 5 s: {seen:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn i295fix_a_spent_throttle_resume_waits_the_retry_after_and_no_less() {
    // A throttle that asks for 15 s raises the 5 s pause to 15 s, and the spread takes none of it back; the log line names a throttle.
    for _ in 0..RUNS {
        let t0 = tokio::time::Instant::now();
        let run = drive(
            vec![
                spent_throttle_asking_15(),
                spent_throttle_asking_15(),
                Step::Done("After the throttle."),
            ],
            Some(1),
        )
        .await;
        assert_eq!(run.end.raw.message, "After the throttle.");
        assert_eq!(run.models, [OPUS_US, OPUS_US, OPUS_GLOBAL]);
        assert_eq!(run.kinds(), ["provider-retry", "provider-switch"]);
        let retry = run.of("provider-retry")[0];
        assert_eq!(retry["backoffS"], 15, "{retry}");
        assert_eq!(retry["class"], "transient", "{retry}");
        assert_eq!(run.end.attempts[0].backoff_s, Some(15));
        assert!(
            t0.elapsed() >= Duration::from_secs(15),
            "{:?}",
            t0.elapsed()
        );
        assert_eq!(
            run.spent_lines(),
            [spent_line(true, 1), spent_line(true, 1)]
        );
    }
}

#[tokio::test(start_paused = true)]
async fn i295fix_a_pass_with_every_route_spent_goes_straight_to_the_spread_outage_wait() {
    // Both routes spent: no resume on either, then the wait with every route down, 30 s scheduled, a random wait of 15 s to 30 s.
    let mut seen = Vec::new();
    for _ in 0..RUNS {
        let run = drive(
            vec![spent_503(), spent_503(), Step::Done("Back after the wait.")],
            None,
        )
        .await;
        assert_eq!(run.end.raw.message, "Back after the wait.");
        assert_eq!(run.models, [OPUS_US, OPUS_GLOBAL, OPUS_US]);
        assert_eq!(
            run.kinds(),
            ["provider-switch", "provider-wait", "provider-switch"],
            "no resume on a spent route"
        );
        let wait = run.of("provider-wait")[0];
        assert_eq!(wait["pass"], 1);
        let w = wait["waitS"].as_u64().unwrap();
        assert!((15..=30).contains(&w), "the wait of pass 1 was {w} s");
        assert_eq!(run.end.failover.as_ref().unwrap().waited_s, w);
        assert_eq!(
            run.end.attempts[1].backoff_s,
            Some(30),
            "the attempt keeps the plain scheduled wait"
        );
        assert_eq!(run.spent_lines().len(), 2, "{:?}", run.spent_lines());
        seen.push(w);
    }
    assert!(
        seen.iter().any(|w| *w < 30),
        "every outage wait was the plain 30 s: {seen:?}"
    );
}
