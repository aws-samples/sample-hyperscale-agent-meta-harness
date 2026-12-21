//! Issue 295 (the run recovery ladder, phase 3): spent-aware resumes. Cline's own retry chain sends a failed model request up to 6 times
//! on the same route (2, 4, 8, 16, 32 s) and fork patch 0009 then puts `attempts` in the JSON-RPC error data. Each agentd resume replays
//! the whole history through that chain again, so on a run with another usable route a route the engine already spent
//! (`attempts` 2 or more) gets `AGENTD_DIRECT_SPENT_RETRIES` resumes (default 0) before the next route, never more than its own budget.
//! A run with one route, a route with no other route left and an error without `attempts` keep the counts they had.
//! The helpers and the ladder are pure; the run goes through the real driver over in-memory streams with a scripted engine and a
//! paused clock.
#![allow(clippy::unwrap_used)]

use agentd::acp::{AcpClient, AcpError, Activity};
use agentd::config::DirectConfig;
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::{DriverEnd, NoProbe, PromptPlan, run_direct_prompt};
use agentd::direct::failover::{
    ChainRoute, DEFAULT_SPENT_RETRIES, FailoverPlan, Ladder, LadderPolicy, Next, RegionRule, Route,
    StopWhy,
};
use agentd::direct::retry::{RetryClass, RetryPolicy, engine_attempts, is_throttle, route_spent};
use agentd::events::EventRecorder;
use agentd::logging::MemoryLog;
use harness_protocol::direct::DirectSwitchKind;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const OPUS_US: &str = "us.anthropic.claude-opus-5-5";
const OPUS_GLOBAL: &str = "global.anthropic.claude-opus-5-5";
const SONNET_GLOBAL: &str = "global.anthropic.claude-sonnet-5-5";
const SOL_US: &str = "us.openai.gpt-6.1-sol";
const SOL_GLOBAL: &str = "global.openai.gpt-6.1-sol";
const SOL62_US: &str = "us.openai.gpt-6.2-sol";
const TOP: &str = "/mnt/workspace/run1/direct/repo";
const PROMPT: &str = "Add percent_change with tests";
const UNAVAILABLE_TEXT: &str = "Internal error: Service unavailable";
const THROTTLE_TEXT: &str = "Internal error: Too many requests, please wait before trying again.";

// ---- the errors ------------------------------------------------------------------------------------------------------------------

fn rpc(code: i64, message: &str, data: Value) -> AcpError {
    AcpError::Rpc {
        code,
        message: message.into(),
        data: Some(data),
    }
}

/// A 503 as patch 0009 carries it, with `attempts` set to `attempts` (any JSON value).
fn unavailable_with(attempts: Value) -> AcpError {
    rpc(
        -32603,
        UNAVAILABLE_TEXT,
        json!({"errorName": "ServiceUnavailableException", "statusCode": 503, "isRetryable": true, "attempts": attempts, "phase": "request"}),
    )
}

/// A 503 whose data has no `attempts`: the engine reported no exhausted chain.
fn unavailable() -> AcpError {
    rpc(-32603, UNAVAILABLE_TEXT, plain_503_data())
}

/// The 503 after Cline's six tries.
fn spent() -> AcpError {
    rpc(-32603, UNAVAILABLE_TEXT, spent_503_data())
}

fn spent_503_data() -> Value {
    json!({"errorName": "ServiceUnavailableException", "statusCode": 503, "isRetryable": true, "attempts": 6, "phase": "request"})
}

fn plain_503_data() -> Value {
    json!({"errorName": "ServiceUnavailableException", "statusCode": 503, "isRetryable": true, "phase": "request"})
}

/// A throttle with no `attempts`.
fn throttle() -> AcpError {
    rpc(
        -32603,
        THROTTLE_TEXT,
        json!({"errorName": "ThrottlingException", "statusCode": 429, "isRetryable": true}),
    )
}

fn spent_throttle_data() -> Value {
    json!({"errorName": "ThrottlingException", "statusCode": 429, "isRetryable": true, "attempts": 6})
}

/// The throttle after Cline's six tries.
fn spent_throttle() -> AcpError {
    rpc(-32603, THROTTLE_TEXT, spent_throttle_data())
}

/// A stream cut after the response began: the engine reports no `attempts`.
fn post_stream() -> AcpError {
    rpc(
        -32603,
        "Internal error: Bedrock is unable to process your request.",
        json!({"statusCode": 503, "isRetryable": true, "phase": "stream"}),
    )
}

/// The engine's own idle timeout.
fn idle() -> AcpError {
    rpc(
        -32603,
        "Internal error: The operation timed out.",
        json!({"errorName": "TimeoutError", "isRetryable": true}),
    )
}

// ---- the helpers -----------------------------------------------------------------------------------------------------------------

#[test]
fn i295_spent_engine_attempts_reads_only_a_whole_number_of_a_32603() {
    let rows: [(AcpError, Option<u64>); 9] = [
        (unavailable_with(json!(6)), Some(6)),
        (unavailable_with(json!(2)), Some(2)),
        (unavailable_with(json!(1)), Some(1)),
        (unavailable(), None),
        (unavailable_with(json!("6")), None),
        (unavailable_with(json!(-1)), None),
        (unavailable_with(json!(6.5)), None),
        (
            rpc(-32000, "Authentication required", json!({"attempts": 6})),
            None,
        ),
        (
            AcpError::Rpc {
                code: -32603,
                message: UNAVAILABLE_TEXT.into(),
                data: None,
            },
            None,
        ),
    ];
    for (err, want) in rows {
        assert_eq!(engine_attempts(&err), want, "{err:?}");
    }
    assert_eq!(engine_attempts(&AcpError::Closed), None);
}

#[test]
fn i295_spent_a_route_is_spent_when_the_engine_sent_the_request_more_than_once() {
    assert!(route_spent(&unavailable_with(json!(6))));
    assert!(route_spent(&unavailable_with(json!(2))));
    assert!(!route_spent(&unavailable_with(json!(1))));
    assert!(!route_spent(&unavailable()));
    assert!(!route_spent(&unavailable_with(json!("6"))));
    assert!(!route_spent(&unavailable_with(json!(-1))));
    assert!(!route_spent(&unavailable_with(json!(6.5))));
    assert!(!route_spent(&AcpError::Closed));
}

#[test]
fn i295_spent_a_compaction_call_that_failed_three_times_spent_the_route_too() {
    let compaction = rpc(
        -32603,
        "Internal error: Failed after 3 attempts. Last error: Service unavailable",
        json!({"statusCode": 503, "isRetryable": true, "attempts": 3, "phase": "compaction"}),
    );
    assert_eq!(engine_attempts(&compaction), Some(3));
    assert!(route_spent(&compaction));
}

#[test]
fn i295_spent_a_throttle_is_told_by_its_status_or_its_name() {
    let by_status_code = rpc(-32603, "Internal error: x", json!({"statusCode": 429}));
    let by_status = rpc(-32603, "Internal error: x", json!({"status": 429}));
    let by_name = rpc(
        -32603,
        "Internal error: x",
        json!({"errorName": "ThrottlingException", "statusCode": 400}),
    );
    let too_many = rpc(
        -32603,
        "Internal error: x",
        json!({"errorName": "TooManyRequestsException"}),
    );
    assert!(is_throttle(&by_status_code));
    assert!(is_throttle(&by_status));
    assert!(is_throttle(&by_name));
    assert!(is_throttle(&too_many));
    assert!(is_throttle(&spent_throttle()));
    assert!(!is_throttle(&unavailable()));
    assert!(!is_throttle(&spent()));
    assert!(!is_throttle(&idle()));
    assert!(!is_throttle(&rpc(-32000, "x", json!({"statusCode": 429}))));
    assert!(!is_throttle(&AcpError::Closed));
}

// ---- the ladder ------------------------------------------------------------------------------------------------------------------

fn route(id: &str) -> Route {
    Route {
        id: id.into(),
        region: "us-east-1".into(),
        context_tokens: 1_000_000,
        max_output_tokens: 128_000,
    }
}

fn routes(ids: &[&str]) -> Vec<Route> {
    ids.iter().map(|i| route(i)).collect()
}

/// The chosen route and the other profile of the same model.
fn two() -> Vec<Route> {
    routes(&[OPUS_US, OPUS_GLOBAL])
}

/// 3 resumes on the preferred route, 1 on a fallback; `spent` replaces the spent count when it is given.
fn ladder(r: Vec<Route>, spent: Option<u32>) -> Ladder {
    let mut p = LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5)));
    if let Some(n) = spent {
        p.spent_retries = n;
    }
    Ladder::new(r, p)
}

fn is_retry(n: &Next) -> bool {
    matches!(n, Next::Retry { .. })
}

const TO_GLOBAL: Next = Next::Switch {
    to: 1,
    kind: DirectSwitchKind::Route,
};

#[test]
fn i295_spent_the_default_is_no_resume_on_a_spent_route() {
    assert_eq!(DEFAULT_SPENT_RETRIES, 0);
    let p = LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5)));
    assert_eq!(p.spent_retries, DEFAULT_SPENT_RETRIES);
    assert_eq!(
        FailoverPlan::new(two()).spent_retries,
        DEFAULT_SPENT_RETRIES
    );
}

#[test]
fn i295_spent_a_spent_503_on_the_chosen_route_switches_at_once() {
    let t = Instant::now();
    let mut l = ladder(two(), None);
    assert_eq!(l.failed(RetryClass::Transient, &spent(), t), TO_GLOBAL);
    assert!(l.spent_lowered(), "the rule lowered 3 to 0");
    assert_eq!(l.retry_progress(), (0, 0), "last_allowed is the lowered 0");
}

#[test]
fn i295_spent_a_503_without_attempts_keeps_its_three_resumes() {
    let t = Instant::now();
    let mut l = ladder(two(), None);
    for n in 1..=3u32 {
        assert!(
            is_retry(&l.failed(RetryClass::Transient, &unavailable(), t)),
            "retry {n}"
        );
        assert!(!l.spent_lowered());
        assert_eq!(l.retry_progress(), (n, 3));
    }
    assert_eq!(
        l.failed(RetryClass::Transient, &unavailable(), t),
        TO_GLOBAL
    );
    assert!(!l.spent_lowered());
}

#[test]
fn i295_spent_a_bare_429_keeps_its_three_resumes() {
    let t = Instant::now();
    let mut l = ladder(two(), None);
    for n in 1..=3u32 {
        assert!(
            is_retry(&l.failed(RetryClass::Transient, &throttle(), t)),
            "retry {n}"
        );
        assert!(!l.spent_lowered());
    }
    assert_eq!(l.failed(RetryClass::Transient, &throttle(), t), TO_GLOBAL);
}

#[test]
fn i295_spent_a_spent_429_switches_at_once() {
    let t = Instant::now();
    let mut l = ladder(two(), None);
    assert_eq!(
        l.failed(RetryClass::Transient, &spent_throttle(), t),
        TO_GLOBAL
    );
    assert!(l.spent_lowered());
}

#[test]
fn i295_spent_a_post_stream_failure_without_attempts_keeps_three() {
    let t = Instant::now();
    let mut l = ladder(two(), None);
    for n in 1..=3u32 {
        assert!(
            is_retry(&l.failed(RetryClass::Transient, &post_stream(), t)),
            "retry {n}"
        );
    }
    assert_eq!(
        l.failed(RetryClass::Transient, &post_stream(), t),
        TO_GLOBAL
    );
    assert!(!l.spent_lowered());
}

#[test]
fn i295_spent_a_setting_of_one_gives_one_resume_then_the_switch() {
    let t = Instant::now();
    let mut l = ladder(two(), Some(1));
    assert!(is_retry(&l.failed(RetryClass::Transient, &spent(), t)));
    assert!(l.spent_lowered(), "3 lowered to 1");
    assert_eq!(l.retry_progress(), (1, 1), "try 2 of 2");
    assert_eq!(l.failed(RetryClass::Transient, &spent(), t), TO_GLOBAL);
    assert!(l.spent_lowered());
}

#[test]
fn i295_spent_the_setting_is_a_total_for_the_route_not_extra_resumes() {
    let t = Instant::now();
    let mut l = ladder(two(), Some(1));
    // A plain failure took the one resume a spent route gets: the spent failure that follows switches.
    assert!(is_retry(&l.failed(
        RetryClass::Transient,
        &unavailable(),
        t
    )));
    assert!(!l.spent_lowered());
    assert_eq!(l.failed(RetryClass::Transient, &spent(), t), TO_GLOBAL);
    assert!(l.spent_lowered());
}

#[test]
fn i295_spent_a_setting_of_three_keeps_today_s_counts() {
    let t = Instant::now();
    let mut l = ladder(two(), Some(3));
    for n in 1..=3u32 {
        assert!(
            is_retry(&l.failed(RetryClass::Transient, &spent(), t)),
            "retry {n}"
        );
        assert!(!l.spent_lowered(), "min(3, 3) lowers nothing");
        assert_eq!(l.retry_progress(), (n, 3));
    }
    assert_eq!(l.failed(RetryClass::Transient, &spent(), t), TO_GLOBAL);
    l.switched(1);
    // The fallback keeps its one resume: the smaller of 3 and its own budget.
    assert!(is_retry(&l.failed(RetryClass::Transient, &spent(), t)));
    assert!(!l.spent_lowered());
}

#[test]
fn i295_spent_a_spent_fallback_route_gives_the_next_route_with_no_resume() {
    let t = Instant::now();
    let mut l = ladder(routes(&[OPUS_US, OPUS_GLOBAL, SONNET_GLOBAL]), None);
    assert_eq!(l.failed(RetryClass::Transient, &spent(), t), TO_GLOBAL);
    l.switched(1);
    assert_eq!(
        l.failed(RetryClass::Transient, &spent(), t),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        }
    );
    assert!(l.spent_lowered(), "the fallback's 1 lowered to 0");
}

#[test]
fn i295_spent_the_hold_keeps_its_answer_and_lowers_nothing() {
    let t = Instant::now();
    let mut plain = ladder(two(), None);
    plain.force_hold();
    let want = plain.failed(RetryClass::Transient, &unavailable(), t);
    assert!(matches!(want, Next::AllDown { .. }), "{want:?}");
    let mut l = ladder(two(), None);
    l.force_hold();
    assert_eq!(l.failed(RetryClass::Transient, &spent(), t), want);
    assert!(!l.spent_lowered(), "the hold already gives 0");
}

#[test]
fn i295_spent_the_return_trial_keeps_its_answer_and_lowers_nothing() {
    let t = Instant::now();
    let at = |s: u64| t + Duration::from_secs(s);
    let mut l = ladder(two(), None);
    for _ in 0..3 {
        assert!(is_retry(&l.failed(
            RetryClass::Transient,
            &unavailable(),
            t
        )));
    }
    assert_eq!(
        l.failed(RetryClass::Transient, &unavailable(), t),
        TO_GLOBAL
    );
    l.switched(1);
    assert!(is_retry(&l.failed(
        RetryClass::Transient,
        &unavailable(),
        at(60)
    )));
    assert_eq!(
        l.failed(RetryClass::Transient, &unavailable(), at(600)),
        Next::Switch {
            to: 0,
            kind: DirectSwitchKind::Return
        }
    );
    l.switched(0);
    // The return trial has no resume, spent or not.
    let next = l.failed(RetryClass::Transient, &spent(), at(700));
    assert!(matches!(next, Next::AllDown { .. }), "{next:?}");
    assert!(!l.spent_lowered());
}

#[test]
fn i295_spent_the_idle_timeout_keeps_its_one_resume() {
    let t = Instant::now();
    let mut l = ladder(two(), None);
    assert!(is_retry(&l.failed(RetryClass::Transient, &idle(), t)));
    assert!(!l.spent_lowered());
    assert_eq!(l.retry_progress(), (1, 1));
    assert_eq!(l.failed(RetryClass::Transient, &idle(), t), TO_GLOBAL);
    assert!(!l.spent_lowered());
}

#[test]
fn i295_spent_with_the_other_route_refused_the_spent_route_keeps_three() {
    let t = Instant::now();
    let mut l = ladder(two(), None);
    for _ in 0..3 {
        assert!(is_retry(&l.failed(
            RetryClass::Transient,
            &unavailable(),
            t
        )));
    }
    assert_eq!(
        l.failed(RetryClass::Transient, &unavailable(), t),
        TO_GLOBAL
    );
    // The engine refused the other route: it is out for the session, and the next pass starts again on the chosen route.
    let next = l.refused(1, t);
    assert!(matches!(next, Next::AllDown { .. }), "{next:?}");
    assert!(l.excluded(1));
    assert_eq!(l.begin_pass(0, t), None);
    for n in 1..=3u32 {
        assert!(
            is_retry(&l.failed(RetryClass::Transient, &spent(), t)),
            "retry {n}: no other route is left, so the counts stay today's"
        );
        assert!(!l.spent_lowered());
    }
}

#[test]
fn i295_spent_with_the_other_route_unavailable_earlier_the_spent_route_keeps_three() {
    let t = Instant::now();
    let mut l = ladder(two(), None);
    // Route 1 was the provider's refusal (Unavailable) in an earlier walk: the probe found it refused.
    l.exclude(1);
    for n in 1..=3u32 {
        assert!(
            is_retry(&l.failed(RetryClass::Transient, &spent(), t)),
            "retry {n}"
        );
        assert!(!l.spent_lowered());
        assert_eq!(l.retry_progress(), (n, 3));
    }
}

fn openai_ladder(ids: &[&str]) -> Ladder {
    let mut all = vec![SOL_US];
    all.extend_from_slice(ids);
    let mut p = LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5)));
    p.region_bound_vendors = vec!["openai".to_string()];
    p.region_rules = vec![RegionRule::unmeasured("openai")];
    Ladder::new(routes(&all), p)
}

#[test]
fn i295_spent_with_the_only_other_route_out_by_the_region_rule_the_spent_route_keeps_three() {
    // The Region rule leaves the `global.` profile out of a GPT session; it marks the route only when the ladder picks a target, so the
    // spent rule must not count it as another route.
    let t = Instant::now();
    let mut today = openai_ladder(&[SOL_GLOBAL]);
    let mut l = openai_ladder(&[SOL_GLOBAL]);
    for n in 1..=3u32 {
        let want = today.failed(RetryClass::Transient, &unavailable(), t);
        assert!(is_retry(&want), "today: retry {n}");
        assert!(
            is_retry(&l.failed(RetryClass::Transient, &spent(), t)),
            "retry {n}: no other route the session may take"
        );
        assert!(!l.spent_lowered());
        assert_eq!(l.retry_progress(), (n, 3));
    }
    assert_eq!(
        l.failed(RetryClass::Transient, &spent(), t),
        today.failed(RetryClass::Transient, &unavailable(), t)
    );
}

#[test]
fn i295_spent_a_gpt_session_with_a_route_in_its_region_switches_at_once() {
    let t = Instant::now();
    let mut l = openai_ladder(&[SOL_GLOBAL, SOL62_US]);
    assert_eq!(
        l.failed(RetryClass::Transient, &spent(), t),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        }
    );
    assert!(l.spent_lowered());
}

#[test]
fn i295_spent_a_chain_route_not_open_yet_is_no_other_route() {
    // Issue 277: a chain route no failover route stands for is closed until the step to another vendor opens its model; the spent rule does
    // not count it. `excluded` is set beside `closed` there (`with_chain`); the rule reads both.
    let t = Instant::now();
    let chain = vec![ChainRoute {
        route: route(SOL62_US),
        leaves_out: Vec::new(),
    }];
    let mut l = FailoverPlan::new(routes(&[OPUS_US]))
        .with_chain(chain)
        .ladder(RetryPolicy::new(3, Duration::from_secs(5)));
    assert_eq!(l.len(), 2, "the chain route has a slot");
    assert!(l.excluded(1), "closed and out until the chain opens it");
    for n in 1..=3u32 {
        assert!(
            is_retry(&l.failed(RetryClass::Transient, &spent(), t)),
            "retry {n}"
        );
        assert!(!l.spent_lowered());
    }
}

#[test]
fn i295_spent_a_permanent_failure_with_attempts_keeps_its_budget() {
    let t = Instant::now();
    let mut l = ladder(two(), None);
    let refused = rpc(
        -32603,
        "Internal error: Malformed input request",
        json!({"statusCode": 400, "errorName": "ValidationException", "isRetryable": false, "attempts": 2}),
    );
    assert!(is_retry(&l.failed(RetryClass::Permanent, &refused, t)));
    assert!(!l.spent_lowered(), "only a transient failure is lowered");
}

#[test]
fn i295_spent_a_run_with_one_route_keeps_three_resumes_then_stops() {
    let t = Instant::now();
    let mut l = ladder(routes(&[OPUS_US]), None);
    for n in 1..=3u32 {
        assert!(
            is_retry(&l.failed(RetryClass::Transient, &spent(), t)),
            "retry {n}"
        );
        assert!(!l.spent_lowered());
    }
    assert_eq!(
        l.failed(RetryClass::Transient, &spent(), t),
        Next::Stop(StopWhy::Exhausted)
    );
    assert!(!l.spent_lowered());
}

#[test]
fn i295_spent_the_plan_hands_its_count_to_the_ladder() {
    let t = Instant::now();
    let mut f = FailoverPlan::new(two());
    f.spent_retries = 1;
    let mut l = f.ladder(RetryPolicy::new(3, Duration::from_secs(5)));
    assert!(is_retry(&l.failed(RetryClass::Transient, &spent(), t)));
    assert_eq!(l.failed(RetryClass::Transient, &spent(), t), TO_GLOBAL);
}

// ---- the setting -----------------------------------------------------------------------------------------------------------------

fn config(pairs: &[(&str, &str)]) -> DirectConfig {
    let m: BTreeMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    DirectConfig::from_vars(&|k| m.get(k).cloned())
}

#[test]
fn i295_spent_the_setting_is_a_whole_number_and_anything_else_is_the_default() {
    const VAR: &str = "AGENTD_DIRECT_SPENT_RETRIES";
    assert_eq!(config(&[]).spent_retries, 0);
    assert_eq!(config(&[(VAR, "2")]).spent_retries, 2);
    assert_eq!(
        config(&[(VAR, "9")]).spent_retries,
        9,
        "no clamp of its own"
    );
    assert_eq!(config(&[(VAR, "x")]).spent_retries, 0);
    assert_eq!(config(&[(VAR, "-1")]).spent_retries, 0);
    assert_eq!(DirectConfig::default().spent_retries, 0);
}

// ---- a run through the driver ----------------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Step {
    /// The prompt's response is a JSON-RPC error -32603 with this message and `data`.
    Fail(&'static str, Value),
    /// The engine says this and ends its turn.
    Done(&'static str),
}

type Client = AcpClient<tokio::io::DuplexStream, tokio::io::DuplexStream>;
/// `(prompt text, model the session was on)` of every prompt.
type Prompts = Arc<Mutex<Vec<(String, String)>>>;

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
                    let text = msg["params"]["prompt"][0]["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    seen.lock().unwrap().push((text, current.clone()));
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

struct Run {
    end: DriverEnd,
    prompts: Prompts,
    rec: Arc<EventRecorder>,
    log: Arc<MemoryLog>,
}

impl Run {
    /// The kinds of the ladder's `turn.progress` events, in order.
    fn ladder_kinds(&self) -> Vec<String> {
        self.rec
            .drain()
            .into_iter()
            .filter_map(|e| match e.payload {
                harness_protocol::envelope::Payload::Inline { value } => {
                    value["kind"].as_str().map(str::to_string)
                }
                _ => None,
            })
            .filter(|k| k == "provider-retry" || k == "provider-switch")
            .collect()
    }

    fn models(&self) -> Vec<String> {
        self.prompts
            .lock()
            .unwrap()
            .iter()
            .map(|(_, m)| m.clone())
            .collect()
    }

    fn spent_lines(&self) -> Vec<String> {
        self.log
            .lines()
            .into_iter()
            .filter(|l| l.starts_with("direct turn route spent:"))
            .collect()
    }
}

/// The real driver on the two routes, with the spent count `spent_retries` when it is given.
async fn drive(script: Vec<Step>, spent_retries: Option<u32>) -> Run {
    let (client, prompts) = engine(script);
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let log = MemoryLog::new();
    let mut failover = FailoverPlan::new(two());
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
        retry: RetryPolicy::new(3, Duration::from_secs(5)).with_log(log.clone()),
        failover: Some(failover),
        engine_stop_resumes: 1,
    };
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec.clone());
    let end = run_direct_prompt(&mut client, &mut collector, &activity, &plan, &NoProbe).await;
    Run {
        end,
        prompts,
        rec,
        log,
    }
}

#[tokio::test(start_paused = true)]
async fn i295_spent_a_run_whose_engine_spent_the_route_switches_with_no_resume() {
    let run = drive(
        vec![
            Step::Fail(UNAVAILABLE_TEXT, spent_503_data()),
            Step::Done("All done on the other profile."),
        ],
        None,
    )
    .await;
    assert_eq!(run.end.raw.message, "All done on the other profile.");
    assert_eq!(run.models(), [OPUS_US, OPUS_GLOBAL]);
    assert_eq!(
        run.ladder_kinds(),
        ["provider-switch"],
        "no provider-retry event, one provider switch"
    );
    assert_eq!(run.end.switches.len(), 1);
    assert_eq!(run.end.switches[0].class, "transient");
    assert_eq!(run.end.switches[0].kind, DirectSwitchKind::Route);
    assert_eq!(
        run.spent_lines(),
        [format!(
            "direct turn route spent: the engine sent the request 6 times itself; 0 resumes on {OPUS_US} before the next route"
        )]
    );
}

#[tokio::test(start_paused = true)]
async fn i295_spent_the_log_line_names_a_throttle() {
    let run = drive(
        vec![
            Step::Fail(THROTTLE_TEXT, spent_throttle_data()),
            Step::Done("ok"),
        ],
        None,
    )
    .await;
    assert_eq!(run.models(), [OPUS_US, OPUS_GLOBAL]);
    assert_eq!(run.ladder_kinds(), ["provider-switch"]);
    assert_eq!(
        run.spent_lines(),
        [format!(
            "direct turn route spent: the engine sent the request 6 times itself, a throttle; 0 resumes on {OPUS_US} before the next route"
        )]
    );
}

#[tokio::test(start_paused = true)]
async fn i295_spent_a_setting_of_three_gives_today_s_run() {
    let four_spent = vec![
        Step::Fail(UNAVAILABLE_TEXT, spent_503_data()),
        Step::Fail(UNAVAILABLE_TEXT, spent_503_data()),
        Step::Fail(UNAVAILABLE_TEXT, spent_503_data()),
        Step::Fail(UNAVAILABLE_TEXT, spent_503_data()),
        Step::Done("ok"),
    ];
    let four_plain = vec![
        Step::Fail(UNAVAILABLE_TEXT, plain_503_data()),
        Step::Fail(UNAVAILABLE_TEXT, plain_503_data()),
        Step::Fail(UNAVAILABLE_TEXT, plain_503_data()),
        Step::Fail(UNAVAILABLE_TEXT, plain_503_data()),
        Step::Done("ok"),
    ];
    let three = drive(four_spent, Some(3)).await;
    let today = drive(four_plain, None).await;
    let kinds = today.ladder_kinds();
    assert_eq!(
        kinds,
        [
            "provider-retry",
            "provider-retry",
            "provider-retry",
            "provider-switch"
        ]
    );
    assert_eq!(three.ladder_kinds(), kinds);
    assert_eq!(three.models(), today.models());
    assert_eq!(
        three.models(),
        [OPUS_US, OPUS_US, OPUS_US, OPUS_US, OPUS_GLOBAL]
    );
    assert!(three.spent_lines().is_empty());
    assert!(today.spent_lines().is_empty());
}
