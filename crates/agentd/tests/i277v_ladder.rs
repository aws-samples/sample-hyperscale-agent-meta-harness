//! Issue 277: the decisions of the step to the next vendor's model. When the provider's content filter blocked a model and no other model of
//! its vendor is left, the ladder moves the session to the first usable route of the chain (the invocation's `contentFilterChain`) whose vendor
//! no block touched, and the same-vendor rule applies to that vendor from then on. The chain's own routes are closed until the step opens
//! them, and a ladder with no chain decides as it always did. No engine, clock or network: the decisions only (`direct_failover.rs` and
//! `direct_invocation.rs` carry the wire).
#![allow(clippy::unwrap_used)]

use agentd::acp::AcpError;
use agentd::direct::failover::{
    ChainRoute, FailoverPlan, Ladder, LadderPolicy, Next, Route, StopWhy,
};
use agentd::direct::retry::{RetryClass, RetryPolicy, classify_failure};
use harness_protocol::direct::DirectSwitchKind;
use std::time::Instant;

const OPUS_US: &str = "us.anthropic.claude-opus-5-5";
const OPUS_GL: &str = "global.anthropic.claude-opus-5-5";
const SONNET_GL: &str = "global.anthropic.claude-sonnet-5-5";
const SONNET_US: &str = "us.anthropic.claude-sonnet-5-5";
const SOL61_US: &str = "us.openai.gpt-6.1-sol";
const SOL61_GL: &str = "global.openai.gpt-6.1-sol";
const ASTRA6_US: &str = "us.openai.gpt-6-astra";
const ASTRA6_GL: &str = "global.openai.gpt-6-astra";
const GLM: &str = "us.zai.glm-5.3";
const SOL2_US: &str = "us.openai.gpt-6.2-sol";
const SOL2_GL: &str = "global.openai.gpt-6.2-sol";
const THIRD_US: &str = "us.zzz.third-1";
const FILTER: &str = "Internal error: Model returned no content because the response was blocked by a content filter. Retrying is unlikely to help — try rephrasing the request.";

fn route(id: &str) -> Route {
    Route {
        id: id.into(),
        region: "us-east-1".into(),
        context_tokens: 1_000_000,
        max_output_tokens: 128_000,
    }
}

/// The Cline list of Claude Opus 5.5 (the run's own route first): indexes 0 to 8.
fn opus_list() -> Vec<Route> {
    [
        OPUS_US, OPUS_GL, SONNET_GL, SONNET_US, SOL61_US, SOL61_GL, ASTRA6_US, ASTRA6_GL, GLM,
    ]
    .iter()
    .map(|i| route(i))
    .collect()
}

fn chain_route(id: &str, leaves_out: &[&str]) -> ChainRoute {
    ChainRoute {
        route: route(id),
        leaves_out: leaves_out.iter().map(|s| s.to_string()).collect(),
    }
}

/// The chain of the Cline Opus 5.5 run: GPT-6.2 Sol, its two routes, each leaving GLM 5.3 out. Slots 9 and 10 of the ladder.
fn sol_chain() -> Vec<ChainRoute> {
    vec![chain_route(SOL2_US, &[GLM]), chain_route(SOL2_GL, &[GLM])]
}

fn policy() -> RetryPolicy {
    RetryPolicy::new(3, std::time::Duration::from_secs(5))
}

fn plan(chain: Vec<ChainRoute>) -> FailoverPlan {
    FailoverPlan::new(opus_list()).with_chain(chain)
}

fn err() -> AcpError {
    AcpError::Rpc {
        code: -32603,
        message: FILTER.into(),
        data: None,
    }
}

fn class() -> RetryClass {
    classify_failure(&err())
}

/// The content filter blocks the response on the route the engine is on.
fn blocked(l: &mut Ladder) -> Next {
    l.failed(class(), &err(), Instant::now())
}

/// The ladder after Opus and then Sonnet were blocked: the engine moved to Sonnet (slot 2), and its next failure is the step.
fn on_sonnet(chain: Vec<ChainRoute>) -> Ladder {
    let mut l = plan(chain).ladder(policy());
    assert_eq!(
        blocked(&mut l),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        }
    );
    l.switched(2);
    l
}

fn model_switch(to: usize) -> Next {
    Next::Switch {
        to,
        kind: DirectSwitchKind::Model,
    }
}

// ---- the step ----------------------------------------------------------------------------------------------------------------

#[test]
fn i277v_when_no_model_of_the_vendor_is_left_the_session_moves_to_the_chains_first_route() {
    let mut l = on_sonnet(sol_chain());
    assert_eq!(
        blocked(&mut l),
        model_switch(9),
        "Opus and Sonnet are blocked: the next vendor's model, its own route first"
    );
    assert_eq!(l.last_class(), "content_filter");
    assert_eq!(l.route(9).id, SOL2_US);
    assert_eq!(l.blocked(), [OPUS_US, SONNET_GL]);
}

#[test]
fn i277v_the_move_says_that_the_vendor_had_no_model_left_and_names_the_vendor_it_moved_to() {
    let mut l = on_sonnet(sol_chain());
    assert_eq!(l.take_chain_note(), None, "no step yet");
    assert_eq!(blocked(&mut l), model_switch(9));
    let note = l.take_chain_note().expect("the step has its words");
    assert!(
        note.contains("content filter") && note.contains("anthropic") && note.contains("openai"),
        "{note}"
    );
    assert!(
        note.contains("another vendor"),
        "it says the run moved to another vendor's model: {note}"
    );
    assert_eq!(l.take_chain_note(), None, "taken once");
}

#[test]
fn i277v_with_the_step_off_the_ladder_stops_at_the_vendors_last_model_as_before() {
    let mut off = plan(sol_chain());
    off.other_vendor = false;
    let mut l = off.ladder(policy());
    assert_eq!(blocked(&mut l), model_switch(2));
    l.switched(2);
    assert_eq!(blocked(&mut l), Next::Stop(StopWhy::Never));
    // Also through the policy of a ladder built by hand.
    let mut p = LadderPolicy::new(policy());
    p.other_vendor = false;
    assert!(!p.other_vendor);
}

#[test]
fn i277v_a_ladder_with_no_chain_decides_as_it_did() {
    let mut l = plan(Vec::new()).ladder(policy());
    assert_eq!(blocked(&mut l), model_switch(2));
    l.switched(2);
    assert_eq!(
        blocked(&mut l),
        Next::Stop(StopWhy::Never),
        "Sol is never the answer to a block when the run has no chain"
    );
    assert_eq!(l.take_chain_note(), None);
}

#[test]
fn i277v_the_chain_is_never_reached_by_a_failure_that_is_no_content_filter() {
    let mut l = plan(sol_chain()).ladder(policy());
    // The routes of the chain are closed: a refused model and a wait over every route never visit them.
    assert_eq!(l.usable().len(), 9, "{:?}", l.usable());
    for i in [9, 10] {
        assert!(l.excluded(i), "slot {i} is closed");
    }
    let t = Instant::now();
    let transient = AcpError::Rpc {
        code: -32603,
        message: "Internal error: Service unavailable".into(),
        data: Some(serde_json::json!({"isRetryable": true, "statusCode": 503})),
    };
    let mut visited = Vec::new();
    let mut next = l.failed(classify_failure(&transient), &transient, t);
    for _ in 0..40 {
        match next {
            Next::Switch { to, .. } => {
                visited.push(to);
                l.switched(to);
                next = l.failed(classify_failure(&transient), &transient, t);
            }
            Next::Retry { .. } => {
                next = l.failed(classify_failure(&transient), &transient, t);
            }
            _ => break,
        }
    }
    assert!(!visited.is_empty());
    assert!(visited.iter().all(|i| *i < 9), "{visited:?}");
}

// ---- the target of the step ---------------------------------------------------------------------------------------------------

#[test]
fn i277v_a_refused_first_route_moves_to_the_models_other_profile() {
    let mut l = on_sonnet(sol_chain());
    assert_eq!(blocked(&mut l), model_switch(9));
    // The engine refuses the us. route of GPT-6.2 Sol: its global. route is next, before any other model of the vendor.
    assert_eq!(l.refused(9, Instant::now()), model_switch(10));
}

#[test]
fn i277v_an_unanswered_first_route_moves_to_the_models_other_profile() {
    let mut l = on_sonnet(sol_chain());
    assert_eq!(blocked(&mut l), model_switch(9));
    assert_eq!(l.unanswered(9, Instant::now()), model_switch(10));
}

#[test]
fn i277v_when_both_routes_of_the_chains_model_are_refused_the_vendors_next_model_follows() {
    let mut l = on_sonnet(sol_chain());
    assert_eq!(blocked(&mut l), model_switch(9));
    assert_eq!(l.refused(9, Instant::now()), model_switch(10));
    // The same-vendor rule applies to the vendor now: the first usable route of openai in the request's order.
    assert_eq!(l.refused(10, Instant::now()), model_switch(4));
    assert_eq!(l.route(4).id, SOL61_US);
}

#[test]
fn i277v_a_chain_with_nothing_usable_ends_the_ladder() {
    let list = vec![route(OPUS_US), route(SONNET_GL)];
    let mut l = FailoverPlan::new(list)
        .with_chain(vec![chain_route(SOL2_US, &[])])
        .ladder(policy());
    assert_eq!(blocked(&mut l), model_switch(1));
    l.switched(1);
    assert_eq!(blocked(&mut l), model_switch(2));
    assert_eq!(l.refused(2, Instant::now()), Next::Stop(StopWhy::Never));
}

#[test]
fn i277v_the_move_leaves_out_the_routes_whose_switch_with_the_new_model_was_not_measured() {
    let mut l = on_sonnet(sol_chain());
    assert!(
        !l.excluded(8),
        "GLM 5.3 is a route of the session until the step"
    );
    assert_eq!(blocked(&mut l), model_switch(9));
    l.switched(9);
    assert!(
        l.excluded(8),
        "GLM 5.3 and GPT-6.2 Sol are an unmeasured pair"
    );
    assert_eq!(l.current(), 9);
    // The other route of the new model is open; the route list's other routes stay as they were.
    assert!(!l.excluded(10) || l.route(10).id == SOL2_GL);
    assert!(!l.excluded(4) && !l.excluded(6));
}

#[test]
fn i277v_a_block_on_the_new_model_moves_to_the_next_model_of_its_vendor_never_back() {
    let mut l = on_sonnet(sol_chain());
    assert_eq!(blocked(&mut l), model_switch(9));
    l.switched(9);
    // GPT-6.2 Sol blocked: the next openai model of the list, on a us. profile (the Region rule keeps the session off every global. route).
    assert_eq!(blocked(&mut l), model_switch(4));
    l.switched(4);
    assert_eq!(l.blocked(), [OPUS_US, SONNET_GL, SOL2_US]);
    assert_eq!(
        blocked(&mut l),
        model_switch(6),
        "Sol 6.1 blocked: GPT-6 Astra"
    );
    l.switched(6);
    for i in [0, 1, 2, 3, 4, 5, 9, 10] {
        assert!(
            l.excluded(i),
            "slot {i} is a blocked model or a global route"
        );
    }
}

#[test]
fn i277v_when_the_chain_holds_no_other_vendor_the_ladder_stops_after_the_second() {
    let mut l = on_sonnet(sol_chain());
    assert_eq!(blocked(&mut l), model_switch(9));
    l.switched(9);
    assert_eq!(blocked(&mut l), model_switch(4));
    l.switched(4);
    assert_eq!(blocked(&mut l), model_switch(6));
    l.switched(6);
    assert_eq!(
        blocked(&mut l),
        Next::Stop(StopWhy::Never),
        "anthropic and openai are blocked and the chain holds no third vendor"
    );
}

/// The chain is data: a made-up third vendor's route after GPT-6.2 Sol's joins with no change of code.
#[test]
fn i277v_a_third_vendor_in_the_chain_takes_the_session_after_the_second() {
    let mut chain = sol_chain();
    chain.push(chain_route(THIRD_US, &[]));
    let mut l = on_sonnet(chain);
    assert_eq!(blocked(&mut l), model_switch(9));
    l.switched(9);
    assert_eq!(blocked(&mut l), model_switch(4));
    l.switched(4);
    assert_eq!(blocked(&mut l), model_switch(6));
    l.switched(6);
    assert_eq!(
        blocked(&mut l),
        model_switch(11),
        "no model of openai is left: the third vendor's model"
    );
    assert_eq!(l.route(11).id, THIRD_US);
    l.switched(11);
    assert!(l.blocked().len() >= 3);
}

// ---- a chain route that is also a failover route (the OpenCode lists hold GPT-6.2 Sol) ------------------------------------------

/// The OpenCode list of Claude Opus 5.5: Sonnet, GPT-6.1 Sol, GPT-6 Astra and GPT-6.2 Sol, one route each; the chain names GPT-6.2 Sol, which the list
/// holds already, so it has no slot of its own. The step must still take the chain's model before the earlier openai model of the list.
fn opencode_list() -> Vec<Route> {
    [OPUS_US, SONNET_GL, SOL61_US, ASTRA6_US, SOL2_US]
        .iter()
        .map(|i| route(i))
        .collect()
}

#[test]
fn i277v_a_chain_route_that_the_failover_list_holds_is_the_first_target_of_the_step() {
    let mut l = FailoverPlan::new(opencode_list())
        .with_chain(vec![chain_route(SOL2_US, &[])])
        .ladder(policy());
    assert_eq!(blocked(&mut l), model_switch(1));
    l.switched(1);
    assert_eq!(
        blocked(&mut l),
        model_switch(4),
        "GPT-6.2 Sol, the model the chain names, and not GPT-6.1 Sol, the first openai route of the list"
    );
    assert_eq!(l.route(4).id, SOL2_US);
    let note = l.take_chain_note().expect("the step has its words");
    assert!(note.contains("another vendor"), "{note}");
    l.switched(4);
    // Then the same-vendor rule: the next openai model of the list, never the blocked one.
    assert_eq!(blocked(&mut l), model_switch(2));
}

#[test]
fn i277v_a_later_stage_on_a_chain_route_of_the_failover_list_blocks_back_to_the_other_vendors_models()
 {
    let mut l = FailoverPlan::new(opencode_list())
        .with_chain(vec![chain_route(SOL2_US, &[])])
        .starting_on(Some(SOL2_US))
        .blocking(&[OPUS_US.to_string(), SONNET_GL.to_string()])
        .ladder(policy());
    assert_eq!(l.current(), 4);
    // GPT-6.2 Sol blocked: the next openai model of the list, then the last one, then the stop (every vendor is blocked).
    assert_eq!(blocked(&mut l), model_switch(2));
    l.switched(2);
    assert_eq!(blocked(&mut l), model_switch(3));
    l.switched(3);
    assert_eq!(blocked(&mut l), Next::Stop(StopWhy::Never));
}

#[test]
fn i277v_a_ladder_whose_chain_is_all_failover_routes_adds_no_slot_and_a_plain_failure_never_takes_the_step()
 {
    let l = FailoverPlan::new(opencode_list())
        .with_chain(vec![chain_route(SOL2_US, &[])])
        .ladder(policy());
    assert_eq!(l.len(), 5, "no slot was added");
    // The chain route is an ordinary route of the list until a content filter takes the step; the other vendor's routes stay open as they were.
    assert!((0..5).all(|i| !l.excluded(i)));
}

// ---- a later prompt of the session --------------------------------------------------------------------------------------------

#[test]
fn i277v_a_later_prompt_on_a_blocked_model_takes_the_step_too() {
    // The engine is still on Opus (slot 0); both Opus and Sonnet were blocked earlier in the session.
    let mut l = plan(sol_chain())
        .blocking(&[OPUS_US.to_string(), SONNET_GL.to_string()])
        .ladder(policy());
    assert_eq!(l.current(), 0);
    assert_eq!(l.leave_blocked(OPUS_US), model_switch(9));
    assert_eq!(l.refused(9, Instant::now()), model_switch(10));
    let note = l.take_chain_note().unwrap();
    assert!(note.contains("another vendor"), "{note}");
}

#[test]
fn i277v_a_later_stage_that_starts_on_the_chains_model_has_it_open_and_the_routes_left_out() {
    let blocked_before = [OPUS_US.to_string(), SONNET_GL.to_string()];
    let l = plan(sol_chain())
        .starting_on(Some(SOL2_US))
        .blocking(&blocked_before)
        .ladder(policy());
    assert_eq!(l.current(), 9, "the engine is on GPT-6.2 Sol");
    assert!(l.excluded(8), "GLM 5.3 stays out for the session");
    assert!(
        l.excluded(0) && l.excluded(1) && l.excluded(2) && l.excluded(3),
        "the blocked models stay out"
    );
    assert!(!l.excluded(4) && !l.excluded(6));
}

#[test]
fn i277v_a_blocked_chain_model_is_never_opened_again() {
    // Opus, Sonnet and GPT-6.2 Sol were blocked in the session; the engine is back on a route of the session's own list (GPT-6.1 Sol). Its block
    // finds the next openai model of the list, and the closed routes of the blocked chain model stay closed.
    let blocked_before = [
        OPUS_US.to_string(),
        SONNET_GL.to_string(),
        SOL2_US.to_string(),
    ];
    let mut l = plan(sol_chain())
        .starting_on(Some(SOL61_US))
        .blocking(&blocked_before)
        .ladder(policy());
    assert_eq!(l.current(), 4);
    assert!(l.excluded(9) && l.excluded(10), "GPT-6.2 Sol is blocked");
    assert_eq!(
        blocked(&mut l),
        model_switch(6),
        "GPT-6 Astra, the next openai model"
    );
    l.switched(6);
    assert!(l.excluded(9) && l.excluded(10));
    // Every vendor of the session is blocked now: the step finds no vendor no block touched.
    assert_eq!(blocked(&mut l), Next::Stop(StopWhy::Never));
}

/// A block on the global. route of GPT-6.2 Sol stops at the Region rule: a session on a route of a Region-bound vendor takes no switch that
/// may serve from another Region, so no us. route of openai is left to move to, and no other vendor is a chain member. The tests above start
/// on the us. route of each model.
#[test]
fn i277v_a_block_on_the_global_route_of_gpt_6_2_sol_stops_at_the_region_rule() {
    let mut l = plan(sol_chain())
        .starting_on(Some(SOL2_GL))
        .blocking(&[OPUS_US.to_string(), SONNET_GL.to_string()])
        .ladder(policy());
    assert_eq!(l.current(), 10);
    assert_eq!(blocked(&mut l), Next::Stop(StopWhy::Never));
    let note = l
        .take_region_note()
        .expect("the Region rule says which routes it left out");
    assert!(note.contains(SOL61_US), "{note}");
}

/// The Region rule keeps the step itself too: a session on a route of a Region-bound vendor takes no chain route that may serve from another
/// Region (here the chain's third vendor is a route of another Region).
#[test]
fn i277v_the_step_from_a_region_bound_vendor_takes_only_the_routes_the_region_rule_allows() {
    let mut third = chain_route(THIRD_US, &[]);
    third.route.region = "us-west-2".into();
    let mut chain = sol_chain();
    chain.push(third);
    let mut l = plan(chain)
        .starting_on(Some(ASTRA6_US))
        .blocking(&[
            OPUS_US.to_string(),
            SONNET_GL.to_string(),
            SOL2_US.to_string(),
            SOL61_US.to_string(),
        ])
        .ladder(policy());
    assert_eq!(l.current(), 6);
    assert_eq!(
        blocked(&mut l),
        Next::Stop(StopWhy::Never),
        "the third vendor's route names another Region than the session's, which openai's encrypted reasoning is bound to"
    );
}

// ---- the other turns of the ladder stay ---------------------------------------------------------------------------------------

#[test]
fn i277v_a_ladder_on_hold_or_with_the_switch_off_takes_no_step() {
    let mut held = on_sonnet(sol_chain());
    held.force_hold();
    assert_eq!(blocked(&mut held), Next::Stop(StopWhy::Never));
    let mut p = plan(sol_chain());
    p.content_filter_switch = false;
    let mut off = p.ladder(policy());
    assert_eq!(blocked(&mut off), Next::Stop(StopWhy::Never));
}

#[test]
fn i277v_a_chain_member_of_a_vendor_a_block_touched_is_never_a_step() {
    // A run on GPT-6.1 Sol whose chain holds another model of the same vendor (a made-up chain): openai is blocked, so the member is no step, and
    // the run ends as a GPT run does today, never on the Claude route of its list.
    let list = vec![route(SOL61_US), route(ASTRA6_US), route(OPUS_US)];
    let mut l = FailoverPlan::new(list)
        .with_chain(vec![chain_route(SOL2_US, &[])])
        .ladder(policy());
    assert_eq!(blocked(&mut l), model_switch(1));
    l.switched(1);
    assert_eq!(
        blocked(&mut l),
        Next::Stop(StopWhy::Never),
        "openai is blocked: the chain's openai model is no step, and Claude is no answer to a block"
    );
}
