//! Issue 277: the step to the next vendor's model, end to end in process, with the fake engine. The first and the second prompt are blocked by
//! the provider's content filter (the scenarios `content_filter_twice_then_done` for Cline, whose block is an error, and
//! `oc_refusal_twice_then_done` for OpenCode, whose block is the stop reason `refusal`): Claude Opus 5.5 moves to Claude Sonnet 5.5 as it always
//! did, and the second block moves the session to GPT-6.2 Sol, which answers. The switch is in the `provider-switch` event and in
//! `summary.json`, with from, to, the class `content_filter` and the words that say why. The request's switch off keeps today's stop.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::failover::vendor_of;
use direct_support::{Direct, Opts};
use harness_protocol::direct::{
    DirectChainRoute, DirectModelSpec, DirectOutcome, DirectSwitchKind,
};
use harness_protocol::envelope::EventType;
use harness_protocol::runtime::TurnOutcome;
use std::time::Duration;

const OPUS_US: &str = "us.anthropic.claude-opus-5-5";
const OPUS_GL: &str = "global.anthropic.claude-opus-5-5";
const SONNET_GL: &str = "global.anthropic.claude-sonnet-5-5";
const SONNET_US: &str = "us.anthropic.claude-sonnet-5-5";
const SOL61_US: &str = "us.openai.gpt-6.1-sol";
const SOL2_US: &str = "us.openai.gpt-6.2-sol";
const SOL2_GL: &str = "global.openai.gpt-6.2-sol";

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

/// The chain of the run: GPT-6.2 Sol, its own route first and its other profile after it.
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

fn opts(scenario: &'static str, engine: &'static str) -> Opts {
    Opts {
        scenario,
        engine,
        edit_cfg: Some(quick()),
        failover: failover(),
        content_filter_chain: chain(),
        // OpenCode's runs ask the goal question after a round that ended; these tests are about the block, so the loop is off.
        goal: Some(serde_json::json!({"enabled": false})),
        ..Opts::default()
    }
}

fn models_asked(d: &Direct) -> Vec<String> {
    d.model_switches()
        .iter()
        .map(|m| agentd::engine::config::catalog_model_id("opencode", m))
        .collect()
}

fn switch_events(d: &Direct) -> Vec<serde_json::Value> {
    d.events_of(EventType::TurnProgress)
        .into_iter()
        .filter(|v| v["kind"] == "provider-switch")
        .collect()
}

/// Opus blocked, Sonnet blocked: the third prompt goes to GPT-6.2 Sol, on its us. route, and the run ends reported done.
async fn two_blocks_then_the_other_vendor(scenario: &'static str, engine: &'static str) {
    let d = Direct::start(opts(scenario, engine)).await;
    let (_, resp) = d.invoke().await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?}\n{}\n{:#?}",
        d.engine_trace(),
        d.log.lines()
    );
    assert_eq!(d.prompts_received().len(), 3, "{}", d.engine_trace());
    assert_eq!(
        models_asked(&d),
        [SONNET_GL, SOL2_US],
        "Opus, then Sonnet as it always was, then GPT-6.2 Sol on its us. route"
    );
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{}", s.label);
    assert_eq!(s.switches.len(), 2, "{:?}", s.switches);
    let first = &s.switches[0];
    assert_eq!(first.to, SONNET_GL);
    assert_eq!(first.class, "content_filter");
    assert!(
        !first
            .detail
            .clone()
            .unwrap_or_default()
            .contains("another vendor"),
        "the same-vendor move is as it was: {first:?}"
    );
    let second = &s.switches[1];
    assert_eq!(second.from, SONNET_GL);
    assert_eq!(second.to, SOL2_US);
    assert_eq!(second.kind, DirectSwitchKind::Model);
    assert_eq!(second.class, "content_filter");
    let detail = second.detail.clone().unwrap_or_default();
    assert!(
        detail.contains("blocked") && detail.contains("content filter"),
        "{detail}"
    );
    assert!(
        detail.contains("no model of anthropic was left")
            && detail.contains("another vendor's model"),
        "{detail}"
    );
    assert_eq!(vendor_of(&second.from), Some("anthropic"));
    assert_eq!(vendor_of(&second.to), Some("openai"));
    // The event the card and `ham watch` show carries the same words.
    let events = switch_events(&d);
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[1]["from"], SONNET_GL);
    assert_eq!(events[1]["to"], SOL2_US);
    assert_eq!(events[1]["switchKind"], "model");
    assert_eq!(events[1]["class"], "content_filter");
    assert!(
        events[1]["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("another vendor's model"),
        "{:?}",
        events[1]
    );
    assert_eq!(s.final_model.as_deref(), Some(SOL2_US));
    // The run's card says where it ended.
    assert!(
        s.detail
            .as_deref()
            .is_some_and(|d| d.starts_with(&format!("Ran on {SOL2_US} after 2 switches."))),
        "{:?}",
        s.detail
    );
    // No prompt went to a blocked model, and no Opus route was asked again.
    assert!(
        !models_asked(&d)
            .iter()
            .any(|m| m == OPUS_GL || m == OPUS_US)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i277v_a_run_whose_opus_and_sonnet_prompts_are_blocked_goes_on_on_gpt_6_2_sol() {
    two_blocks_then_the_other_vendor("content_filter_twice_then_done", "cline").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i277v_opencode_s_refusal_twice_goes_on_on_gpt_6_2_sol_the_same_way() {
    two_blocks_then_the_other_vendor("oc_refusal_twice_then_done", "opencode").await;
}

/// The setting off: today's stop at Sonnet, and no prompt to another vendor's model.
async fn off_stops_at_sonnet(scenario: &'static str, engine: &'static str) {
    let d = Direct::start(Opts {
        content_filter_other_vendor: Some(false),
        ..opts(scenario, engine)
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(d.prompts_received().len(), 2, "{resp:?}");
    assert_eq!(
        models_asked(&d),
        [SONNET_GL],
        "never another vendor's model"
    );
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedProviderError,
        "{}",
        s.label
    );
    assert_eq!(s.switches.len(), 1, "{:?}", s.switches);
    assert_eq!(s.switches[0].to, SONNET_GL);
}

#[tokio::test(flavor = "multi_thread")]
async fn i277v_with_the_setting_off_the_run_stops_at_sonnet_as_today() {
    off_stops_at_sonnet("content_filter_twice_then_done", "cline").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i277v_with_the_setting_off_opencode_s_run_stops_at_sonnet_as_today() {
    off_stops_at_sonnet("oc_refusal_twice_then_done", "opencode").await;
}

/// `contentFilterSwitch: false` ends the run at the first block: it turns both moves off.
#[tokio::test(flavor = "multi_thread")]
async fn i277v_the_filter_switch_off_ends_the_run_at_the_first_block_and_uses_no_chain() {
    let d = Direct::start(Opts {
        content_filter_switch: Some(false),
        ..opts("content_filter_twice_then_done", "cline")
    })
    .await;
    d.invoke().await;
    assert_eq!(d.prompts_received().len(), 1);
    assert!(models_asked(&d).is_empty());
    assert_eq!(d.summary().outcome, DirectOutcome::StoppedProviderError);
}

/// No chain in the invocation (an older stage, a model whose row names none): today's stop.
#[tokio::test(flavor = "multi_thread")]
async fn i277v_a_run_with_no_chain_stops_at_sonnet_as_today() {
    let d = Direct::start(Opts {
        content_filter_chain: Vec::new(),
        ..opts("content_filter_twice_then_done", "cline")
    })
    .await;
    d.invoke().await;
    assert_eq!(d.prompts_received().len(), 2);
    assert_eq!(models_asked(&d), [SONNET_GL]);
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedProviderError);
    assert_eq!(s.switches.len(), 1);
}

/// A refused GPT-6.2 Sol us. route moves to its global. route.
#[tokio::test(flavor = "multi_thread")]
async fn i277v_a_refused_us_route_of_gpt_6_2_sol_moves_to_its_global_route() {
    let d = Direct::start(Opts {
        engine_env: vec![("FAKE_ACP_REFUSE_MODELS", SOL2_US.to_string())],
        ..opts("content_filter_twice_then_done", "cline")
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{}", d.engine_trace());
    assert_eq!(models_asked(&d), [SONNET_GL, SOL2_US, SOL2_GL]);
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone);
    assert_eq!(s.switches.len(), 2);
    assert_eq!(s.switches[1].to, SOL2_GL);
    assert!(
        s.switches[1]
            .detail
            .clone()
            .unwrap_or_default()
            .contains("another vendor's model")
    );
}

/// The newest stop digest the run wrote, as JSON.
fn last_stop_digest(d: &Direct) -> serde_json::Value {
    let bytes = (1..=20)
        .filter_map(|n| {
            d.aws.get(&agentd::direct::audit_key(
                direct_support::RUN,
                &format!("stop-digest-{n}.json"),
            ))
        })
        .next_back()
        .expect("the run wrote a stop digest");
    serde_json::from_slice(&bytes).unwrap()
}

/// The approved list names the other vendor's model: the step happens as it does without a list.
#[tokio::test(flavor = "multi_thread")]
async fn i277v_i1281_the_step_goes_to_the_other_vendors_model_when_the_approved_list_names_it() {
    let d = Direct::start(Opts {
        allowed_models: vec![OPUS_US, SONNET_GL, SOL2_US],
        ..opts("content_filter_twice_then_done", "cline")
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{}", d.engine_trace());
    assert_eq!(models_asked(&d), [SONNET_GL, SOL2_US]);
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{}", s.label);
    assert_eq!(s.final_model.as_deref(), Some(SOL2_US));
}

/// The approved list leaves the other vendor's model out: no step, the run stops as a content filter with no next model does, and the
/// stop digest and the run's detail say that the other vendor's model is not on the approved list.
#[tokio::test(flavor = "multi_thread")]
async fn i277v_i1281_no_step_to_a_model_off_the_approved_list_and_the_stop_says_so() {
    let d = Direct::start(Opts {
        allowed_models: vec![OPUS_US, SONNET_GL],
        ..opts("content_filter_twice_then_done", "cline")
    })
    .await;
    d.invoke().await;
    assert_eq!(
        models_asked(&d),
        [SONNET_GL],
        "never a model off the approved list"
    );
    assert_eq!(d.prompts_received().len(), 2);
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedProviderError,
        "{}",
        s.label
    );
    assert_eq!(s.switches.len(), 1, "{:?}", s.switches);
    let words = "is not on this run's approved model list";
    let detail = s.detail.clone().unwrap_or_default();
    assert!(
        detail.contains(words) && detail.contains(SOL2_US),
        "the run's detail: {detail}"
    );
    let digest = last_stop_digest(&d);
    let said = digest["harness"]["detail"].as_str().unwrap_or_default();
    assert!(
        said.contains(words) && said.contains(SOL2_US),
        "the stop digest: {digest}"
    );
}

/// Issue 1502: automatic fallbacks stay in the Region of the run: a run in us-west-2 whose model is blocked moves to no route of us-east-1.
#[tokio::test(flavor = "multi_thread")]
async fn i1502_a_blocked_model_never_moves_the_run_to_another_region() {
    let mut d = Direct::start(opts("content_filter_twice_then_done", "cline")).await;
    d.req.model.region = "us-west-2".into();
    d.invoke().await;
    assert_eq!(models_asked(&d), [""; 0], "{}", d.engine_trace());
    let starts = d
        .fake_engine_log()
        .matches("\"method\":\"initialize\"")
        .count();
    assert_eq!(starts, 1, "the engine was started again");
    assert!(
        d.summary().switches.is_empty(),
        "{:?}",
        d.summary().switches
    );
}

/// Issue 1502: the step to another vendor stays in the Region of the run as well: with every failover route in us-west-2 too, the run moves to Claude
/// Sonnet 5.5 and no further, because the chain names GPT-6.2 Sol in us-east-1.
#[tokio::test(flavor = "multi_thread")]
async fn i1502_the_step_to_another_vendor_stays_in_the_region_of_the_run() {
    let mut d = Direct::start(opts("content_filter_twice_then_done", "cline")).await;
    for m in std::iter::once(&mut d.req.model).chain(&mut d.req.failover) {
        m.region = "us-west-2".into();
    }
    d.invoke().await;
    assert_eq!(models_asked(&d), [SONNET_GL], "{}", d.engine_trace());
}
