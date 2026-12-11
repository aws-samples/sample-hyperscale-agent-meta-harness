//! Issue 135 and the maintainers' plan of 2026-12-09: a vendor whose encrypted reasoning is bound to the Region that wrote it
//! (`crates/agentd/src/direct/region_bound.json`, [`region_rules`], [`region_bound_vendors`]) never has its session moved mid-session to a route that may serve from another Region (another `region`,
//! or a `global.` profile on either side). The ladder leaves such a target out for the session, goes on to the next usable route, and
//! the switch record says why. A fresh session may start on any route, and every other vendor switches as before.
//!
//! The pure decisions are driven on [`Ladder`]; the last tests run the loop over a stand-in engine that speaks ACP over in-memory pipes.
#![allow(clippy::unwrap_used)]

use agentd::acp::{AcpClient, AcpError, Activity};
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::{NoProbe, PromptPlan, run_direct_prompt};
use agentd::direct::failover::{
    FailoverPlan, Ladder, LadderPolicy, Next, PairKind, REGION_BOUND_JSON, RegionRule, Route,
    StopWhy, Verdict, crosses_region, pair_kinds, parse_region_bound, region_bound_vendors,
    region_bound_vendors_of, region_rules,
};
use agentd::direct::retry::{RetryClass, RetryPolicy};
use agentd::events::EventRecorder;
use harness_protocol::direct::DirectSwitchKind;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const SOL_US: &str = "us.openai.gpt-6.1-sol";
const SOL_GLOBAL: &str = "global.openai.gpt-6.1-sol";
const ASTRA_US: &str = "us.openai.gpt-6-astra";
const SOL62_US: &str = "us.openai.gpt-6.2-sol";
const OPUS_US: &str = "us.anthropic.claude-opus-5-5";
const OPUS_GLOBAL: &str = "global.anthropic.claude-opus-5-5";
const SONNET_US: &str = "us.anthropic.claude-sonnet-5-5";
const SONNET_GLOBAL: &str = "global.anthropic.claude-sonnet-5-5";
const EAST: &str = "us-east-1";
const WEST: &str = "us-west-2";

fn at(id: &str, region: &str) -> Route {
    Route {
        id: id.into(),
        region: region.into(),
        context_tokens: 1_000_000,
        max_output_tokens: 128_000,
    }
}

/// No resume on the preferred route: its first failure is answered with the ladder's next move.
fn policy(bound: &[&str]) -> LadderPolicy {
    let mut p = LadderPolicy::new(RetryPolicy::new(0, Duration::from_secs(5)));
    p.region_bound_vendors = bound.iter().map(|v| v.to_string()).collect();
    p
}

fn ladder(routes: Vec<Route>, bound: &[&str]) -> Ladder {
    Ladder::new(routes, policy(bound))
}

fn boom() -> AcpError {
    AcpError::Closed
}

/// The user's GPT-6.1 Sol in us-east-1, its global profile, GPT-6 Astra in us-west-2, GPT-6.2 Sol in us-east-1.
fn openai_four() -> Vec<Route> {
    vec![
        at(SOL_US, EAST),
        at(SOL_GLOBAL, EAST),
        at(ASTRA_US, WEST),
        at(SOL62_US, EAST),
    ]
}

/// A decision as a short word, so a walk can be compared whole.
fn word(n: &Next) -> String {
    match n {
        Next::Switch { to, kind } => format!("switch {to} {kind:?}"),
        Next::Retry { .. } => "retry".into(),
        Next::AllDown { pass, .. } => format!("all down {pass}"),
        Next::Effort { level } => format!("effort {level}"),
        Next::Stop(why) => format!("stop {why:?}"),
    }
}

#[test]
fn i135_with_no_record_only_openai_is_listed_and_the_default_policy_lists_it() {
    assert_eq!(
        region_bound_vendors(),
        ["openai"],
        "openai is listed on the earlier measurement; no other vendor without a record"
    );
    let p = LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5)));
    assert_eq!(p.region_bound_vendors, ["openai"]);
    assert_eq!(
        FailoverPlan::new(openai_four()).region_bound_vendors,
        ["openai"]
    );
}

#[test]
fn i135_a_route_may_serve_from_another_region_when_its_region_differs_or_either_side_is_global() {
    assert!(!crosses_region(&at(SOL_US, EAST), &at(SOL62_US, EAST)));
    assert!(crosses_region(&at(SOL_US, EAST), &at(ASTRA_US, WEST)));
    assert!(crosses_region(&at(SOL_US, EAST), &at(SOL_GLOBAL, EAST)));
    assert!(crosses_region(&at(SOL_GLOBAL, EAST), &at(SOL62_US, EAST)));
    assert!(!crosses_region(&at(SOL_US, EAST), &at(SOL_US, EAST)));
}

#[test]
fn i135_a_listed_vendor_skips_the_global_profile_and_the_other_region_and_takes_the_next_route_in_its_region()
 {
    let mut l = ladder(openai_four(), &["openai"]);
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), Instant::now()),
        Next::Switch {
            to: 3,
            kind: DirectSwitchKind::Model
        },
        "the next usable route inside us-east-1"
    );
    assert!(l.excluded(1) && l.excluded(2), "left out for the session");
    let note = l.take_region_note().expect("the switch record says why");
    assert!(
        note.contains(SOL_GLOBAL) && note.contains(ASTRA_US),
        "{note}"
    );
    assert!(note.contains("openai") && note.contains(EAST), "{note}");
    assert!(note.contains("Region"), "{note}");
    assert_eq!(l.take_region_note(), None, "the note is said once");
}

#[test]
fn i135_a_listed_vendor_switches_within_one_region_as_before() {
    let mut l = ladder(vec![at(SOL_US, EAST), at(SOL62_US, EAST)], &["openai"]);
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), Instant::now()),
        Next::Switch {
            to: 1,
            kind: DirectSwitchKind::Model
        }
    );
    assert_eq!(l.take_region_note(), None, "nothing was left out");
}

#[test]
fn i135_a_listed_vendor_never_moves_to_another_vendors_global_route_either() {
    let routes = vec![at(SOL_US, EAST), at(SONNET_GLOBAL, EAST), at(OPUS_US, EAST)];
    let mut l = ladder(routes, &["openai"]);
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), Instant::now()),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        }
    );
}

#[test]
fn i135_any_other_vendor_switches_across_regions_as_before() {
    let routes = vec![
        at(OPUS_US, EAST),
        at(OPUS_GLOBAL, EAST),
        at(SONNET_US, WEST),
    ];
    let mut l = ladder(routes, &["openai"]);
    let now = Instant::now();
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), now),
        Next::Switch {
            to: 1,
            kind: DirectSwitchKind::Route
        }
    );
    l.switched(1);
    assert!(
        matches!(
            l.failed(RetryClass::Transient, &boom(), now),
            Next::Retry { .. }
        ),
        "a fallback route keeps its one resume"
    );
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), now),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        },
        "to us-west-2, as before"
    );
    assert_eq!(l.take_region_note(), None);
}

/// Every decision of a walk over the routes of [`openai_four`], with `bound` listed.
fn walk(bound: &[&str]) -> Vec<String> {
    let mut l = ladder(openai_four(), bound);
    let now = Instant::now();
    let mut seen = Vec::new();
    for _ in 0..8 {
        let next = l.failed(RetryClass::Transient, &boom(), now);
        seen.push(word(&next));
        match next {
            Next::Switch { to, .. } => l.switched(to),
            Next::Retry { .. } => {}
            _ => break,
        }
    }
    seen
}

#[test]
fn i135_with_no_vendor_listed_every_switch_is_as_before() {
    let none = walk(&[]);
    assert_eq!(
        none,
        [
            "switch 1 Route",
            "retry",
            "switch 2 Model",
            "retry",
            "switch 3 Model",
            "retry",
            "all down 1"
        ]
    );
    assert_eq!(
        walk(&["zai"]),
        none,
        "a listed vendor the run never uses changes nothing"
    );
    assert_eq!(
        walk(&["openai"]),
        ["switch 3 Model", "retry", "all down 1"],
        "the same walk with the vendor listed stays in us-east-1"
    );
}

#[test]
fn i135_the_routes_left_out_are_not_asked_by_the_probes_of_a_wait() {
    let mut l = ladder(openai_four(), &["openai"]);
    let now = Instant::now();
    assert!(matches!(
        l.failed(RetryClass::Transient, &boom(), now),
        Next::Switch { to: 3, .. }
    ));
    l.switched(3);
    assert!(matches!(
        l.failed(RetryClass::Transient, &boom(), now),
        Next::Retry { .. }
    ));
    assert!(matches!(
        l.failed(RetryClass::Transient, &boom(), now),
        Next::AllDown { .. }
    ));
    assert_eq!(l.probe_targets(), vec![0, 3]);
}

#[test]
fn i135_after_a_content_filter_the_vendors_next_model_is_taken_only_inside_the_region() {
    let mut l = ladder(openai_four(), &["openai"]);
    assert_eq!(
        l.failed(RetryClass::ContentFilter, &boom(), Instant::now()),
        Next::Switch {
            to: 3,
            kind: DirectSwitchKind::Model
        },
        "not GPT-6 Astra in us-west-2"
    );
}

#[test]
fn i135_a_fresh_session_may_start_on_a_global_route_of_a_listed_vendor() {
    let l = ladder(vec![at(SOL_GLOBAL, EAST), at(SOL_US, EAST)], &["openai"]);
    assert_eq!(l.current(), 0);
    assert!(
        !l.excluded(0),
        "the route a session starts on is never screened"
    );
    assert_eq!(
        l.usable(),
        vec![0, 1],
        "nothing is left out before a failure"
    );
}
// ---- the loop over a stand-in engine ------------------------------------------------------------------------------------------

/// The model the session was on at every prompt.
type Prompts = Arc<Mutex<Vec<String>>>;

fn options(model: &str) -> Value {
    json!([{"id": "model", "category": "model", "currentValue": model, "options": []}])
}

/// An engine that starts on `start`, takes every model it is given and answers a prompt with a 503 while it is on one of `down`.
fn engine(
    start: &'static str,
    down: &'static [&'static str],
) -> (
    AcpClient<tokio::io::DuplexStream, tokio::io::DuplexStream>,
    Prompts,
) {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let prompts: Prompts = Arc::default();
    let seen = prompts.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        let mut model = start.to_string();
        while let Ok(Some(raw)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&raw).unwrap();
            let id = msg.get("id").cloned();
            let ok = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
            let reply = match msg["method"].as_str().unwrap_or_default() {
                "initialize" => Some(ok(
                    json!({"protocolVersion": 1, "agentInfo": {"name": "stand-in", "version": "1.0.0"}}),
                )),
                "session/new" => Some(ok(
                    json!({"sessionId": "s-1", "configOptions": options(&model)}),
                )),
                "session/set_config_option" => {
                    model = msg["params"]["value"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    Some(ok(json!({"configOptions": options(&model)})))
                }
                "session/prompt" => {
                    seen.lock().unwrap().push(model.clone());
                    if down.contains(&model.as_str()) {
                        Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603,
                            "message": "Internal error: Service unavailable",
                            "data": {"isRetryable": true, "statusCode": 503, "errorName": "ServiceUnavailableException"}}}))
                    } else {
                        let chunk = json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s-1",
                            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Done."}}}});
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
    (AcpClient::new(client_r, client_w), prompts)
}

fn plan(model: &str, routes: Vec<Route>, bound: &[&str]) -> PromptPlan {
    let mut f = FailoverPlan::new(routes);
    f.region_bound_vendors = bound.iter().map(|v| v.to_string()).collect();
    PromptPlan {
        cwd: "/mnt/workspace/run1/direct/repo".into(),
        engine: "cline".into(),
        model: model.into(),
        prompt: "Add percent_change with tests".into(),
        nudge: None,
        cancel: None,
        timeout: Duration::from_secs(27_900),
        silence: Duration::from_secs(900),
        retry: RetryPolicy::new(0, Duration::from_secs(5)),
        failover: Some(f),
        engine_stop_resumes: 1,
    }
}

async fn drive(
    start: &'static str,
    down: &'static [&'static str],
    p: PromptPlan,
) -> (agentd::direct::driver::DriverEnd, Vec<String>) {
    let (client, prompts) = engine(start, down);
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let mut collector = DirectCollector::new(EventRecorder::new("run1", "direct"));
    let end = run_direct_prompt(&mut client, &mut collector, &activity, &p, &NoProbe).await;
    let seen = prompts.lock().unwrap().clone();
    (end, seen)
}

#[tokio::test(start_paused = true)]
async fn i135_the_loop_moves_a_listed_vendor_inside_its_region_and_the_switch_record_says_why() {
    let (end, seen) = drive(SOL_US, &[SOL_US], plan(SOL_US, openai_four(), &["openai"])).await;
    assert_eq!(seen, [SOL_US, SOL62_US]);
    assert_eq!(end.switches.len(), 1, "{:?}", end.switches);
    let s = &end.switches[0];
    assert_eq!((s.from.as_str(), s.to.as_str()), (SOL_US, SOL62_US));
    let detail = s.detail.as_deref().unwrap_or_default();
    assert!(
        detail.contains("Service unavailable"),
        "the failure stays first: {detail}"
    );
    assert!(
        detail.contains(SOL_GLOBAL) && detail.contains(ASTRA_US) && detail.contains("Region"),
        "{detail}"
    );
}

#[tokio::test(start_paused = true)]
async fn i135_with_no_vendor_listed_the_loop_takes_the_global_profile_and_its_record_is_as_before()
{
    // A plan that lists no vendor (an empty list set on purpose): not the shipped default, which lists openai
    // (`d135fix_by_default_the_loop_keeps_a_gpt_session_in_its_region`).
    let (end, seen) = drive(SOL_US, &[SOL_US], plan(SOL_US, openai_four(), &[])).await;
    assert_eq!(seen, [SOL_US, SOL_GLOBAL]);
    let detail = end.switches[0].detail.as_deref().unwrap_or_default();
    assert!(!detail.contains("Region"), "{detail}");
}

#[tokio::test(start_paused = true)]
async fn i135_a_fresh_session_starts_on_the_global_route_of_a_listed_vendor() {
    let routes = vec![at(SOL_GLOBAL, EAST), at(SOL_US, EAST)];
    let (end, seen) = drive(SOL_GLOBAL, &[], plan(SOL_GLOBAL, routes, &["openai"])).await;
    assert_eq!(seen, [SOL_GLOBAL]);
    assert!(end.switches.is_empty());
}

#[test]
fn i135_a_later_prompts_ladder_on_a_listed_vendors_route_screens_again() {
    // A later prompt builds a new ladder that starts on the route the engine is on (GPT-6.2 Sol, us-east-1): its first move leaves the
    // global profile and the other Region out again, and returns to the user's route in the same Region.
    let mut l = Ladder::new_at(openai_four(), policy(&["openai"]), 3);
    assert_eq!(l.current(), 3);
    assert!(
        l.usable().len() == 4,
        "nothing is left out before a failure"
    );
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), Instant::now()),
        Next::Retry {
            wait: Duration::from_secs(5)
        },
        "a fallback route keeps its one resume"
    );
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), Instant::now()),
        Next::Switch {
            to: 0,
            kind: DirectSwitchKind::Return
        }
    );
    assert!(l.excluded(1) && l.excluded(2));
}

// ---- the shipped default, the rule as data, the stop that names the rule ------------------------------------

/// The plan with the default list of Region-bound vendors: what a run gets when no test sets the words.
fn default_plan(model: &str, routes: Vec<Route>) -> PromptPlan {
    let mut p = plan(model, routes, &[]);
    p.failover = Some(FailoverPlan::new(p.failover.take().unwrap().routes));
    p
}

#[test]
fn d135fix_the_default_lists_openai_as_region_bound() {
    // openai stays listed until a record of the probe shows every kind safe; a measurement may add other vendors to the file.
    let p = LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5)));
    assert!(
        p.region_bound_vendors.iter().any(|v| v == "openai"),
        "{:?}",
        p.region_bound_vendors
    );
    let f = FailoverPlan::new(openai_four());
    assert!(
        f.region_bound_vendors.iter().any(|v| v == "openai"),
        "{:?}",
        f.region_bound_vendors
    );
}

#[test]
fn d135fix_by_default_a_gpt_session_skips_the_global_profile_and_the_other_region() {
    let mut l = Ladder::new(
        openai_four(),
        LadderPolicy::new(RetryPolicy::new(0, Duration::from_secs(5))),
    );
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), Instant::now()),
        Next::Switch {
            to: 3,
            kind: DirectSwitchKind::Model
        },
        "GPT-6.2 Sol in us-east-1, not the global profile"
    );
    assert!(l.excluded(1) && l.excluded(2));
}

#[tokio::test(start_paused = true)]
async fn d135fix_by_default_the_loop_keeps_a_gpt_session_in_its_region() {
    let (end, seen) = drive(SOL_US, &[SOL_US], default_plan(SOL_US, openai_four())).await;
    assert_eq!(seen, [SOL_US, SOL62_US]);
    let detail = end.switches[0].detail.as_deref().unwrap_or_default();
    assert!(
        detail.contains(SOL_GLOBAL) && detail.contains("Region"),
        "{detail}"
    );
}

#[tokio::test(start_paused = true)]
async fn d135fix_by_default_an_anthropic_session_still_moves_to_its_global_profile() {
    let routes = vec![
        at(OPUS_US, EAST),
        at(OPUS_GLOBAL, EAST),
        at(SONNET_US, WEST),
    ];
    let (end, seen) = drive(OPUS_US, &[OPUS_US], default_plan(OPUS_US, routes)).await;
    assert_eq!(seen, [OPUS_US, OPUS_GLOBAL]);
    let detail = end.switches[0].detail.as_deref().unwrap_or_default();
    assert!(!detail.contains("Region"), "{detail}");
}

#[test]
fn d135fix_by_default_a_session_that_fell_to_gpt_does_not_go_back_to_a_global_profile() {
    // An Opus run whose ladder reached GPT-6.1 Sol (us-east-1): from there the default leaves the global profiles out, so the next
    // pass may begin only on a route that keeps the session in us-east-1 (the user's us. route here).
    let routes = vec![
        at(OPUS_US, EAST),
        at(OPUS_GLOBAL, EAST),
        at(SONNET_GLOBAL, EAST),
        at(SOL_US, EAST),
    ];
    let mut l = Ladder::new_at(
        routes,
        LadderPolicy::new(RetryPolicy::new(0, Duration::from_secs(5))),
        3,
    );
    let now = Instant::now();
    assert!(matches!(
        l.failed(RetryClass::Transient, &boom(), now),
        Next::Retry { .. }
    ));
    let next = l.failed(RetryClass::Transient, &boom(), now);
    assert!(l.excluded(1) && l.excluded(2), "{next:?}");
    assert_eq!(l.usable(), vec![0, 3]);
}

/// GPT-6.2 Sol through Mantle in us-east-1: another kind of route than the runtime's `us.` profile.
const SOL62_MANTLE: &str = "aws-mantle/openai.gpt-6.2-sol";

#[test]
fn d135fix_a_listed_vendor_with_no_record_of_mantle_never_moves_from_the_runtime_to_mantle() {
    // The pair kinds runtime-to-mantle and mantle-to-runtime have no record: they count as Region-bound.
    let routes = vec![at(SOL_US, EAST), at(SOL62_MANTLE, EAST), at(SOL62_US, EAST)];
    let mut l = ladder(routes, &["openai"]);
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), Instant::now()),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        },
        "the us. profile in us-east-1, not the Mantle route"
    );
    assert!(l.excluded(1));
}

/// An engine that starts on `start`, takes every model it is given, and refuses a prompt on one of `refused` as a model the account
/// cannot use (404, not retryable): the ladder leaves that route for the session.
fn refusing_engine(
    start: &'static str,
    refused: &'static [&'static str],
) -> (
    AcpClient<tokio::io::DuplexStream, tokio::io::DuplexStream>,
    Prompts,
) {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let prompts: Prompts = Arc::default();
    let seen = prompts.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        let mut model = start.to_string();
        while let Ok(Some(raw)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&raw).unwrap();
            let id = msg.get("id").cloned();
            let ok = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
            let reply = match msg["method"].as_str().unwrap_or_default() {
                "initialize" => Some(ok(
                    json!({"protocolVersion": 1, "agentInfo": {"name": "stand-in", "version": "1.0.0"}}),
                )),
                "session/new" => Some(ok(
                    json!({"sessionId": "s-1", "configOptions": options(&model)}),
                )),
                "session/set_config_option" => {
                    model = msg["params"]["value"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    Some(ok(json!({"configOptions": options(&model)})))
                }
                "session/prompt" => {
                    seen.lock().unwrap().push(model.clone());
                    if refused.contains(&model.as_str()) {
                        Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603,
                            "message": "Internal error: The provided model identifier is invalid.",
                            "data": {"isRetryable": false, "statusCode": 404, "errorName": "ResourceNotFoundException"}}}))
                    } else {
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
    (AcpClient::new(client_r, client_w), prompts)
}

/// The `notify` events of the reason `region_bound` that a recorder holds.
fn region_notices(rec: &EventRecorder) -> Vec<Value> {
    rec.drain()
        .into_iter()
        .filter_map(|e| match e.payload {
            harness_protocol::envelope::Payload::Inline { value }
                if value["kind"] == "notify" && value["reason"] == "region_bound" =>
            {
                Some(value)
            }
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn d135fix_a_stop_after_the_region_rule_took_every_route_names_the_rule() {
    // The user's route is refused (left for the session) and every other route may serve from another Region: the ladder stops with no
    // route left, and the run says that the Region rule took those routes out, in a notice and in the detail of the last attempt.
    let routes = vec![at(SOL_US, EAST), at(SOL_GLOBAL, EAST), at(ASTRA_US, WEST)];
    let (client, prompts) = refusing_engine(SOL_US, &[SOL_US]);
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec.clone());
    let p = plan(SOL_US, routes, &["openai"]);
    let end = run_direct_prompt(&mut client, &mut collector, &activity, &p, &NoProbe).await;
    assert_eq!(
        *prompts.lock().unwrap(),
        [SOL_US],
        "no prompt left its Region"
    );
    assert!(end.switches.is_empty(), "{:?}", end.switches);
    let notes = region_notices(&rec);
    assert_eq!(notes.len(), 1, "one notice of the Region rule: {notes:?}");
    let detail = notes[0]["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains(SOL_GLOBAL) && detail.contains(ASTRA_US) && detail.contains("Region"),
        "{detail}"
    );
}

#[tokio::test(start_paused = true)]
async fn d135fix_a_stop_with_no_route_left_by_any_other_cause_raises_no_region_notice() {
    let routes = vec![at(SOL_US, EAST), at(SOL62_US, EAST)];
    let (client, _) = refusing_engine(SOL_US, &[SOL_US, SOL62_US]);
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec.clone());
    let p = plan(SOL_US, routes, &["openai"]);
    let _ = run_direct_prompt(&mut client, &mut collector, &activity, &p, &NoProbe).await;
    assert!(region_notices(&rec).is_empty());
}

/// The `turn.progress` events of kind `provider-wait` that a recorder holds.
fn provider_waits(rec: &EventRecorder) -> Vec<Value> {
    rec.drain()
        .into_iter()
        .filter_map(|e| match e.payload {
            harness_protocol::envelope::Payload::Inline { value }
                if value["kind"] == "provider-wait" =>
            {
                Some(value)
            }
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn d135fix_a_wait_after_the_region_rule_left_routes_out_names_them() {
    let routes = vec![at(SOL_US, EAST), at(SOL_GLOBAL, EAST), at(ASTRA_US, WEST)];
    let (client, _) = engine(SOL_US, &[SOL_US]);
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec.clone());
    let p = plan(SOL_US, routes, &["openai"]);
    let run = run_direct_prompt(&mut client, &mut collector, &activity, &p, &NoProbe);
    // The stand-in answers 503 for ever: the loop waits until the test has read the first wait.
    let _ = tokio::time::timeout(Duration::from_secs(600), run).await;
    let waits = provider_waits(&rec);
    assert!(
        !waits.is_empty(),
        "the run waited with every route of its Region down"
    );
    let detail = waits[0]["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains("Service unavailable"),
        "the failure stays first: {detail}"
    );
    assert!(
        detail.contains(SOL_GLOBAL) && detail.contains(ASTRA_US) && detail.contains("Region"),
        "the wait names the routes the Region rule left out: {detail}"
    );
}

#[tokio::test(start_paused = true)]
async fn d135fix_a_wait_with_no_vendor_listed_is_as_before() {
    let routes = vec![at(SOL_US, EAST), at(SOL_GLOBAL, EAST)];
    let (client, _) = engine(SOL_US, &[SOL_US, SOL_GLOBAL]);
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec.clone());
    let p = plan(SOL_US, routes, &[]);
    let run = run_direct_prompt(&mut client, &mut collector, &activity, &p, &NoProbe);
    let _ = tokio::time::timeout(Duration::from_secs(600), run).await;
    let waits = provider_waits(&rec);
    assert!(!waits.is_empty());
    let detail = waits[0]["detail"].as_str().unwrap_or_default();
    assert!(!detail.contains("left out for this session"), "{detail}");
}

// ---- the rule as data: one row per vendor, one verdict per pair kind of the probe ------------------

fn openai_row(cross_profile: Verdict, cross_region: Verdict) -> RegionRule {
    RegionRule {
        cross_profile,
        cross_region,
        ..RegionRule::unmeasured("openai")
    }
}

fn ladder_with(routes: Vec<Route>, rules: Vec<RegionRule>) -> Ladder {
    let mut p = policy(&[]);
    p.region_bound_vendors = region_bound_vendors_of(&rules);
    p.region_rules = rules;
    Ladder::new(routes, p)
}

#[test]
fn d135fix_the_default_policy_carries_the_rows_of_the_file_and_each_names_its_record() {
    // Holds for every valid region_bound.json: what the file says is what a run's ladder screens with.
    let rules = region_rules();
    let p = LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5)));
    assert_eq!(p.region_rules, rules.to_vec());
    assert_eq!(
        FailoverPlan::new(openai_four()).region_rules,
        rules.to_vec()
    );
    assert_eq!(p.region_bound_vendors, region_bound_vendors_of(rules));
    for row in rules {
        assert!(
            !row.vendor.trim().is_empty() && !row.source.trim().is_empty(),
            "{row:?}"
        );
    }
}

#[test]
fn d135fix_the_kinds_of_a_switch_are_read_from_the_two_routes() {
    use PairKind::*;
    assert_eq!(pair_kinds(&at(SOL_US, EAST), &at(SOL62_US, EAST)), []);
    assert_eq!(
        pair_kinds(&at(SOL_US, EAST), &at(SOL_GLOBAL, EAST)),
        [CrossProfile]
    );
    assert_eq!(
        pair_kinds(&at(SOL_US, EAST), &at(ASTRA_US, WEST)),
        [CrossRegion]
    );
    assert_eq!(
        pair_kinds(&at(SOL_US, EAST), &at(SOL_GLOBAL, WEST)),
        [CrossProfile, CrossRegion]
    );
    assert_eq!(
        pair_kinds(&at(SOL_US, EAST), &at(SOL62_MANTLE, EAST)),
        [RuntimeToMantle]
    );
    assert_eq!(
        pair_kinds(&at(SOL62_MANTLE, EAST), &at(SOL_US, EAST)),
        [MantleToRuntime]
    );
    assert_eq!(
        pair_kinds(&at(SOL_US, EAST), &at(SOL_US, WEST)),
        [CrossRegion],
        "the same id in another Region is another Region"
    );
    assert!(crosses_region(&at(SOL_US, EAST), &at(SOL_US, WEST)));
}

#[test]
fn d135fix_a_record_that_cross_profile_is_safe_lands_as_a_row_and_lets_the_global_profile_in() {
    // The verdict "cross-profile us.->global. ok, cross-region refused" is one row edit, no code edit.
    let mut l = ladder_with(
        openai_four(),
        vec![openai_row(Verdict::Safe, Verdict::Bound)],
    );
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), Instant::now()),
        Next::Switch {
            to: 1,
            kind: DirectSwitchKind::Route
        },
        "the global profile in us-east-1"
    );
    assert!(l.excluded(2), "GPT-6 Astra in us-west-2 stays out");
    assert!(!l.excluded(3));
}

#[test]
fn d135fix_a_row_with_every_kind_safe_takes_the_vendor_off_the_list_and_screens_nothing() {
    let rules = [openai_row(Verdict::Safe, Verdict::Safe)];
    let row = RegionRule {
        mantle_to_runtime: Verdict::Safe,
        runtime_to_mantle: Verdict::Safe,
        ..rules[0]
    };
    assert!(region_bound_vendors_of(&[row]).is_empty());
    let mut l = ladder_with(openai_four(), vec![row]);
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), Instant::now()),
        Next::Switch {
            to: 1,
            kind: DirectSwitchKind::Route
        }
    );
    assert_eq!(l.take_region_note(), None);
}

#[test]
fn d135fix_a_record_that_a_us_profile_moved_region_on_its_own_makes_every_geo_switch_cross() {
    // `control-refused-region`: the us. profile is not one Region, so even GPT-6.2 Sol's us. profile in us-east-1 is out.
    let row = RegionRule {
        control: Verdict::Bound,
        ..RegionRule::unmeasured("openai")
    };
    let mut l = ladder_with(vec![at(SOL_US, EAST), at(SOL62_US, EAST)], vec![row]);
    // The user's route is refused, so nothing but the screened route could take the session.
    assert_eq!(
        l.failed(RetryClass::Unavailable, &boom(), Instant::now()),
        Next::Stop(StopWhy::NoRouteRemains)
    );
    assert!(l.take_region_note().is_some_and(|n| n.contains(SOL62_US)));
}

#[test]
fn d135fix_a_vendor_listed_without_a_row_has_every_switch_kind_bound() {
    // A test (or a later list) that names a vendor with no row: every kind is Region-bound, the us. profile is one Region.
    let mut l = ladder(
        vec![
            at(OPUS_US, EAST),
            at(OPUS_GLOBAL, EAST),
            at(SONNET_US, EAST),
        ],
        &["anthropic"],
    );
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), Instant::now()),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        }
    );
}

// ---- the Region-bound list as one data file: crates/agentd/src/direct/region_bound.json ---------------------------------------------

const REGION_BOUND_FILE: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/src/direct/region_bound.json");

#[test]
fn d135fix_the_region_bound_file_is_what_the_ladder_reads_and_names_the_probe() {
    // Holds for every valid edit of the file that its comment and crates/agentd/AGENTS.md describe (a kind marked safe, the control
    // outcome, a vendor added or removed, a record named in `source`): it parses, failover.rs compiles exactly it, and its comment names
    // the probe and the summary that fill it.
    let text = std::fs::read_to_string(REGION_BOUND_FILE).unwrap();
    assert_eq!(REGION_BOUND_JSON, text, "failover.rs compiles this file in");
    let v: Value = serde_json::from_str(&text).unwrap();
    let comment = v["comment"].as_str().unwrap_or_default();
    assert!(
        comment.contains("probes/region_reasoning.py") && comment.contains("summary.json"),
        "{comment}"
    );
    assert_eq!(parse_region_bound(&text).unwrap(), region_rules().to_vec());
    assert_eq!(
        region_bound_vendors(),
        region_bound_vendors_of(region_rules())
    );
    // The shape every valid file keeps: two members, a list of rows, each row a vendor word as `vendor_of` reads it, once.
    let top: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(top, ["comment", "vendors"]);
    let rows = v["vendors"].as_array().unwrap();
    assert_eq!(rows.len(), region_rules().len());
    for rule in region_rules() {
        assert_eq!(
            agentd::direct::failover::vendor_of(&format!("us.{}.a-model", rule.vendor)),
            Some(rule.vendor),
            "{rule:?}"
        );
        assert_eq!(
            region_rules()
                .iter()
                .filter(|r| r.vendor == rule.vendor)
                .count(),
            1,
            "{rule:?}"
        );
    }
}

#[test]
fn d135fix_a_measurement_lands_as_an_edit_of_the_file_alone() {
    // A record that says "cross-profile us.->global. ok, cross-region refused": the file lists the kind as safe; no code changes.
    let text = r#"{"comment": "a record", "vendors": [{"vendor": "openai", "safe": ["cross-profile"], "source": "summary.json of a run"}]}"#;
    let rules = parse_region_bound(text).unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].cross_profile, Verdict::Safe);
    assert_eq!(rules[0].cross_region, Verdict::Bound);
    assert_eq!(rules[0].control, Verdict::Safe);
    let mut l = ladder_with(openai_four(), rules);
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), Instant::now()),
        Next::Switch {
            to: 1,
            kind: DirectSwitchKind::Route
        },
        "the global profile in us-east-1"
    );
    assert!(l.excluded(2), "GPT-6 Astra in us-west-2 stays out");
}

#[test]
fn d135fix_a_vendor_named_alone_in_the_file_has_every_kind_bound_and_control_refused_region_reads_as_bound()
 {
    let rules = parse_region_bound(r#"{"comment": "c", "vendors": [{"vendor": "zai"}, {"vendor": "openai", "controlRefusedRegion": true}]}"#)
        .unwrap();
    assert_eq!(rules[0].vendor, "zai");
    for kind in PairKind::ALL {
        assert_eq!(rules[0].verdict(kind), Verdict::Bound, "{kind:?}");
    }
    assert_eq!(rules[0].control, Verdict::Safe);
    assert_eq!(rules[1].control, Verdict::Bound);
    assert_eq!(region_bound_vendors_of(&rules), ["zai", "openai"]);
}

#[test]
fn d135fix_a_file_with_a_word_that_is_no_pair_kind_or_an_unknown_member_is_refused() {
    let bad_kind = parse_region_bound(
        r#"{"comment": "c", "vendors": [{"vendor": "openai", "safe": ["cross-galaxy"]}]}"#,
    );
    assert!(
        bad_kind.as_ref().is_err_and(|e| e.contains("cross-galaxy")),
        "{bad_kind:?}"
    );
    let bad_member = parse_region_bound(
        r#"{"comment": "c", "vendors": [{"vendor": "openai", "safeKinds": []}]}"#,
    );
    assert!(bad_member.is_err(), "{bad_member:?}");
    assert!(
        parse_region_bound(r#"{"vendors": []}"#).is_err(),
        "the comment is required"
    );
}

/// An engine that starts on `start`, takes every model it is given and answers its prompts in turn with `errors` (one JSON-RPC error
/// message and its `data` each), then with an answer.
fn scripted_engine(
    start: &'static str,
    errors: &'static [(&'static str, &'static str)],
) -> AcpClient<tokio::io::DuplexStream, tokio::io::DuplexStream> {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        let mut model = start.to_string();
        let mut n = 0usize;
        while let Ok(Some(raw)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&raw).unwrap();
            let id = msg.get("id").cloned();
            let ok = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
            let reply = match msg["method"].as_str().unwrap_or_default() {
                "initialize" => Some(ok(
                    json!({"protocolVersion": 1, "agentInfo": {"name": "stand-in", "version": "1.0.0"}}),
                )),
                "session/new" => Some(ok(
                    json!({"sessionId": "s-1", "configOptions": options(&model)}),
                )),
                "session/set_config_option" => {
                    model = msg["params"]["value"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    Some(ok(json!({"configOptions": options(&model)})))
                }
                "session/prompt" => {
                    n += 1;
                    match errors.get(n - 1) {
                        Some((message, data)) => {
                            Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603,
                            "message": message, "data": serde_json::from_str::<Value>(data).unwrap()}}))
                        }
                        None => Some(ok(json!({"stopReason": "end_turn"}))),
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
    AcpClient::new(client_r, client_w)
}

#[tokio::test(start_paused = true)]
async fn d135fix_a_stop_for_another_cause_after_a_screen_no_switch_took_does_not_blame_the_region_rule()
 {
    // GPT-6.1 Sol and its global profile: the first failure screens the global profile out, no route is left in the pass, the run waits
    // and begins the next pass on the same route (no switch takes the note). The next prompt fails on the output limit, which no route
    // answers: that stop is not the Region rule's.
    const ERRORS: &[(&str, &str)] = &[
        (
            "Internal error: Service unavailable",
            r#"{"isRetryable": true, "statusCode": 503, "errorName": "ServiceUnavailableException"}"#,
        ),
        (
            "Internal error: The response hit the maximum output token limit",
            r#"{"isRetryable": false, "statusCode": 400}"#,
        ),
    ];
    let client = scripted_engine(SOL_US, ERRORS);
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let rec = EventRecorder::new("run1", "direct");
    let mut collector = DirectCollector::new(rec.clone());
    let p = plan(
        SOL_US,
        vec![at(SOL_US, EAST), at(SOL_GLOBAL, EAST)],
        &["openai"],
    );
    let end = run_direct_prompt(&mut client, &mut collector, &activity, &p, &NoProbe).await;
    assert!(end.switches.is_empty(), "{:?}", end.switches);
    assert_eq!(end.failover.as_ref().map(|f| f.passes), Some(1), "one wait");
    let notes = region_notices(&rec);
    assert!(notes.is_empty(), "{notes:?}");
    let last = end
        .attempts
        .last()
        .and_then(|a| a.detail.clone())
        .unwrap_or_default();
    assert!(!last.contains("Region"), "{last}");
}
