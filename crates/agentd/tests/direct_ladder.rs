//! The failover ladder: the pure decisions of what to do after a prompt failed, without any engine, clock or
//! network. It answers "retry here", "switch to that route", "every route is down: wait" or "stop", from the failure class, the budgets
//! of the route and the history of the pass. The loop that carries the decisions out is covered by `direct_failover.rs`.
#![allow(clippy::unwrap_used)]

use agentd::acp::AcpError;
use agentd::direct::failover::{
    FRUITLESS_PROMPTS_MAX, Ladder, LadderPolicy, Next, Route, StopWhy, same_model,
};
use agentd::direct::retry::{RetryClass, RetryPolicy};
use harness_protocol::direct::DirectSwitchKind;
use std::time::{Duration, Instant};

const OPUS_US: &str = "us.anthropic.claude-opus-5-5";
const OPUS_GLOBAL: &str = "global.anthropic.claude-opus-5-5";
const SONNET_GLOBAL: &str = "global.anthropic.claude-sonnet-5-5";
const SONNET_US: &str = "us.anthropic.claude-sonnet-5-5";
const SOL_US: &str = "us.openai.gpt-6.1-sol";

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

fn five() -> Vec<Route> {
    routes(&[OPUS_US, OPUS_GLOBAL, SONNET_GLOBAL, SONNET_US, SOL_US])
}

/// 3 resumes on the preferred route, 1 on a fallback, a 120 s dwell before the return trial.
fn ladder(r: Vec<Route>) -> Ladder {
    Ladder::new(
        r,
        LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5))),
    )
}

fn boom() -> AcpError {
    AcpError::Closed
}

fn at(base: Instant, secs: u64) -> Instant {
    base + Duration::from_secs(secs)
}

#[test]
fn the_same_model_is_told_from_the_other_by_its_base_id() {
    assert!(same_model(OPUS_US, OPUS_GLOBAL));
    assert!(same_model(SONNET_GLOBAL, SONNET_US));
    assert!(same_model("anthropic.claude-opus-5-5", OPUS_US));
    assert!(!same_model(OPUS_US, SONNET_US));
    assert!(!same_model(SOL_US, "us.openai.gpt-6-astra"));
    assert!(same_model("us.zai.glm-5.3", "global.zai.glm-5.3"));
    assert!(same_model("aws-mantle/zai.glm-5", "zai.glm-5"));
}

#[test]
fn the_preferred_route_keeps_the_three_resumes_of_the_first_slice() {
    let t = Instant::now();
    let mut l = ladder(five());
    for (n, secs) in [(1u32, 5u64), (2, 10), (3, 20)] {
        match l.failed(RetryClass::Transient, &boom(), t) {
            Next::Retry { wait } => assert_eq!(wait, Duration::from_secs(secs), "retry {n}"),
            other => panic!("retry {n}: {other:?}"),
        }
    }
    // The fourth failure spends the budget: the other profile of the same model is next.
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), t),
        Next::Switch {
            to: 1,
            kind: DirectSwitchKind::Route
        }
    );
}

#[test]
fn a_permanent_failure_gets_one_resume_on_the_preferred_route_and_none_on_a_fallback() {
    let t = Instant::now();
    let mut l = ladder(five());
    assert!(matches!(
        l.failed(RetryClass::Permanent, &boom(), t),
        Next::Retry { .. }
    ));
    assert_eq!(
        l.failed(RetryClass::Permanent, &boom(), t),
        Next::Switch {
            to: 1,
            kind: DirectSwitchKind::Route
        }
    );
    l.switched(1);
    // On the fallback the first failure after the switch is also the last: the route is not worth a second try.
    assert_eq!(
        l.failed(RetryClass::Permanent, &boom(), t),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        }
    );
}

#[test]
fn a_fallback_route_gets_one_resume_for_a_transient_failure() {
    let t = Instant::now();
    let mut l = ladder(five());
    for _ in 0..3 {
        let _ = l.failed(RetryClass::Transient, &boom(), t);
    }
    let _ = l.failed(RetryClass::Transient, &boom(), t);
    l.switched(1);
    assert!(matches!(
        l.failed(RetryClass::Transient, &boom(), t),
        Next::Retry { .. }
    ));
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), t),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        }
    );
}

/// Carries a decision out the way the loop does: a switch is confirmed by the engine at once.
fn drive(l: &mut Ladder, class: RetryClass, now: Instant) -> Next {
    let next = l.failed(class, &boom(), now);
    if let Next::Switch { to, .. } = &next {
        l.switched(*to);
    }
    next
}

#[test]
fn a_route_the_provider_refuses_is_left_at_once_and_never_visited_again() {
    let t = Instant::now();
    let mut l = ladder(five());
    assert_eq!(
        drive(&mut l, RetryClass::Unavailable, t),
        Next::Switch {
            to: 1,
            kind: DirectSwitchKind::Route
        }
    );
    // Every other route fails too; the refused preferred route is not in the pass.
    let mut visited = vec![1];
    loop {
        match drive(&mut l, RetryClass::Transient, t) {
            Next::Retry { .. } => {}
            Next::Switch { to, .. } => visited.push(to),
            Next::AllDown { .. } => break,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(visited, vec![1, 2, 3, 4]);
    assert!(l.excluded(0));
    // The next pass begins where the caller says, and the refused route stays out of it.
    assert_eq!(
        l.begin_pass(1, at(t, 400)),
        Some((1, DirectSwitchKind::Model))
    );
    assert!(l.excluded(0));
}

#[test]
fn a_failure_the_work_causes_stops_the_ladder() {
    let mut l = ladder(five());
    assert_eq!(
        l.failed(RetryClass::Never, &boom(), Instant::now()),
        Next::Stop(StopWhy::Never)
    );
}

#[test]
fn a_run_with_one_route_stops_when_its_budget_is_spent_as_in_the_first_slice() {
    let t = Instant::now();
    let mut l = ladder(routes(&[OPUS_US]));
    for _ in 0..3 {
        assert!(matches!(
            l.failed(RetryClass::Transient, &boom(), t),
            Next::Retry { .. }
        ));
    }
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), t),
        Next::Stop(StopWhy::Exhausted)
    );
}

#[test]
fn when_every_route_is_spent_the_ladder_waits_30_s_and_grows_by_half_to_300_s() {
    let t = Instant::now();
    let mut l = ladder(routes(&[OPUS_US, SOL_US]));
    // Spend the preferred route (4 failures) and the fallback (2).
    for _ in 0..3 {
        let _ = l.failed(RetryClass::Transient, &boom(), t);
    }
    assert!(matches!(
        l.failed(RetryClass::Transient, &boom(), t),
        Next::Switch { to: 1, .. }
    ));
    l.switched(1);
    let _ = l.failed(RetryClass::Transient, &boom(), t);
    let mut waits = Vec::new();
    match l.failed(RetryClass::Transient, &boom(), t) {
        Next::AllDown { wait, pass } => {
            assert_eq!(pass, 1);
            waits.push(wait.as_secs_f64());
        }
        other => panic!("{other:?}"),
    }
    // Each further outage wait comes from the schedule.
    for _ in 0..8 {
        waits.push(l.next_wait().as_secs_f64());
    }
    assert_eq!(
        waits,
        vec![
            30.0, 45.0, 67.5, 101.25, 151.875, 227.8125, 300.0, 300.0, 300.0
        ]
    );
}

#[test]
fn a_new_pass_starts_clean_on_the_route_the_caller_picked() {
    let t = Instant::now();
    let mut l = ladder(routes(&[OPUS_US, SOL_US]));
    for _ in 0..3 {
        let _ = l.failed(RetryClass::Transient, &boom(), t);
    }
    let _ = l.failed(RetryClass::Transient, &boom(), t);
    l.switched(1);
    let _ = l.failed(RetryClass::Transient, &boom(), t);
    assert!(matches!(
        l.failed(RetryClass::Transient, &boom(), t),
        Next::AllDown { .. }
    ));
    // The probe found the fallback healthy: the pass begins there, with a fresh budget, and the preferred route is the next one.
    assert_eq!(l.begin_pass(1, at(t, 60)), None);
    assert_eq!(l.pass(), 1);
    assert!(matches!(
        l.failed(RetryClass::Transient, &boom(), at(t, 61)),
        Next::Retry { .. }
    ));
    assert!(matches!(
        l.failed(RetryClass::Transient, &boom(), at(t, 62)),
        Next::Switch { to: 0, .. }
    ));
}

#[test]
fn beginning_a_pass_on_another_route_asks_for_a_switch() {
    let t = Instant::now();
    let mut l = ladder(routes(&[OPUS_US, SOL_US]));
    assert_eq!(
        l.begin_pass(1, t),
        Some((1, DirectSwitchKind::Model)),
        "the engine is on route 0 and must move"
    );
    l.switched(1);
    assert_eq!(l.begin_pass(0, t), Some((0, DirectSwitchKind::Return)));
}

#[test]
fn an_excluded_preferred_route_gets_no_return_trial() {
    let t = Instant::now();
    let mut l = ladder(five());
    // The preferred route fails at t0 and is left; the run settles on the global profile.
    let _ = l.failed(RetryClass::Unavailable, &boom(), t);
    l.switched(1);
    // 30 s later the global profile fails: the dwell of 120 s has not passed, the cursor moves on.
    assert!(matches!(
        l.failed(RetryClass::Transient, &boom(), at(t, 30)),
        Next::Retry { .. }
    ));
    // The preferred route is excluded (refused), so no return trial can happen at all.
    let next = l.failed(RetryClass::Transient, &boom(), at(t, 200));
    assert_eq!(
        next,
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        }
    );
}

#[test]
fn a_transient_failure_of_the_preferred_route_is_retried_after_the_dwell_once_per_pass() {
    let t = Instant::now();
    let mut l = ladder(five());
    for _ in 0..3 {
        let _ = l.failed(RetryClass::Transient, &boom(), t);
    }
    assert!(matches!(
        l.failed(RetryClass::Transient, &boom(), t),
        Next::Switch { to: 1, .. }
    ));
    l.switched(1);
    let _ = l.failed(RetryClass::Transient, &boom(), at(t, 10));
    // Route 1 is spent at t+60: less than 120 s since the preferred route failed, so the cursor goes on to route 2.
    assert!(matches!(
        l.failed(RetryClass::Transient, &boom(), at(t, 60)),
        Next::Switch { to: 2, .. }
    ));
    l.switched(2);
    let _ = l.failed(RetryClass::Transient, &boom(), at(t, 100));
    // Route 2 is spent at t+130: the dwell has passed, the preferred route gets one more try.
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), at(t, 130)),
        Next::Switch {
            to: 0,
            kind: DirectSwitchKind::Return
        }
    );
    l.switched(0);
    // A return trial has no resumes: one submission, then the cursor continues at route 3, not at route 1.
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), at(t, 140)),
        Next::Switch {
            to: 3,
            kind: DirectSwitchKind::Model
        }
    );
    l.switched(3);
    let _ = l.failed(RetryClass::Transient, &boom(), at(t, 200));
    // Route 3 is spent at t+300: the preferred route was already tried again in this pass.
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), at(t, 300)),
        Next::Switch {
            to: 4,
            kind: DirectSwitchKind::Model
        }
    );
}

#[test]
fn a_permanent_failure_right_after_a_switch_excludes_that_route_for_the_session() {
    let t = Instant::now();
    let mut l = ladder(five());
    let _ = l.failed(RetryClass::Unavailable, &boom(), t);
    l.switched(1);
    // The first submission on a fresh route is refused: the history or the settings do not suit it.
    assert_eq!(
        l.failed(RetryClass::Permanent, &boom(), t),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        }
    );
    assert!(l.excluded(1));
    assert!(!l.excluded(2));
}

#[test]
fn a_switch_the_engine_refuses_excludes_the_route_and_picks_another() {
    let t = Instant::now();
    let mut l = ladder(five());
    for _ in 0..4 {
        let _ = l.failed(RetryClass::Transient, &boom(), t);
    }
    assert_eq!(
        l.refused(1, t),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        }
    );
    assert!(l.excluded(1));
}

#[test]
fn when_every_route_is_excluded_nothing_remains() {
    let t = Instant::now();
    let mut l = ladder(routes(&[OPUS_US, OPUS_GLOBAL]));
    assert!(matches!(
        l.failed(RetryClass::Unavailable, &boom(), t),
        Next::Switch { to: 1, .. }
    ));
    l.switched(1);
    assert_eq!(
        l.failed(RetryClass::Unavailable, &boom(), t),
        Next::Stop(StopWhy::NoRouteRemains)
    );
}

#[test]
fn the_effective_limits_are_the_smallest_of_the_routes() {
    let mut r = five();
    r[4].max_output_tokens = 131_072;
    r[2].context_tokens = 1_050_000;
    r[3].context_tokens = 900_000;
    let (out, ctx) = agentd::direct::failover::effective_limits(&r);
    assert_eq!((out, ctx), (128_000, 900_000));
    let one = vec![route(SOL_US)];
    assert_eq!(
        agentd::direct::failover::effective_limits(&one),
        (128_000, 1_000_000)
    );
}

#[test]
fn the_switch_names_the_failure_that_caused_it() {
    let t = Instant::now();
    let mut l = ladder(five());
    let _ = l.failed(RetryClass::Unavailable, &boom(), t);
    assert_eq!(l.last_class(), "unavailable");
    let mut l = ladder(five());
    let _ = l.failed(RetryClass::Permanent, &boom(), t);
    assert_eq!(l.last_class(), "permanent");
    let mut l = ladder(five());
    let _ = l.failed(RetryClass::Transient, &boom(), t);
    assert_eq!(l.last_class(), "transient");
}

// ---- Cline's own stops stay out of the ladder ------------------------------------------------------------------------

#[test]
fn an_engine_stop_is_never_answered_with_a_switch_a_resume_or_an_exclusion() {
    let t = Instant::now();
    let mut l = ladder(five());
    assert_eq!(
        l.failed(RetryClass::EngineStop, &boom(), t),
        Next::Stop(StopWhy::Never)
    );
    assert!(!l.excluded(0));
    assert_eq!(l.current(), 0);
    assert_eq!(RetryClass::EngineStop.as_str(), "engine_stop");
    assert_eq!(
        RetryPolicy::new(3, Duration::from_secs(5)).allowed(RetryClass::EngineStop),
        0
    );
}

#[test]
fn an_engine_stop_on_a_fresh_fallback_route_does_not_make_the_next_permanent_failure_exclude_it() {
    let t = Instant::now();
    let mut l = ladder(five());
    let _ = l.failed(RetryClass::Unavailable, &boom(), t);
    l.switched(1);
    // The route ran a prompt that Cline stopped itself; the route answered, so a later refusal is not "the first submission refused".
    l.engine_stopped();
    let _ = l.failed(RetryClass::Permanent, &boom(), t);
    assert!(!l.excluded(1), "a deliberate stop proved the route works");
}

// ---- the sanity bound on switches: fruitless switches, then hold -----------------------------------------------------------------------

/// A ladder that has switched once and whose first attempt there just ended.
fn after_switch(r: Vec<Route>, to: usize) -> Ladder {
    let mut l = ladder(r);
    l.switched(to);
    l
}

#[test]
fn a_switch_whose_first_attempt_fails_fast_with_no_completed_call_is_fruitless() {
    let mut l = after_switch(five(), 1);
    assert_eq!(l.fruitless(), 0);
    l.attempt_ended(0, Duration::from_secs(60));
    assert_eq!(l.fruitless(), 1, "60 s is within the minute");
    assert!(!l.holding());
}

#[test]
fn a_slow_failure_or_one_with_a_completed_call_is_not_fruitless() {
    let mut l = after_switch(five(), 1);
    l.attempt_ended(0, Duration::from_secs(61));
    assert_eq!(l.fruitless(), 0, "the route held on for more than a minute");
    l.switched(2);
    l.attempt_ended(1, Duration::from_secs(5));
    assert_eq!(l.fruitless(), 0, "the route did a call");
}

#[test]
fn only_the_first_attempt_after_a_switch_counts() {
    let mut l = after_switch(five(), 1);
    l.attempt_ended(0, Duration::from_secs(1));
    l.attempt_ended(0, Duration::from_secs(1));
    l.attempt_ended(0, Duration::from_secs(1));
    assert_eq!(
        l.fruitless(),
        1,
        "the resumes on the route are not new switches"
    );
}

#[test]
fn an_attempt_that_completed_a_call_resets_the_count_even_without_a_switch() {
    let mut l = ladder(five());
    l.switched(1);
    l.attempt_ended(0, Duration::from_secs(1));
    l.switched(2);
    l.attempt_ended(0, Duration::from_secs(1));
    assert_eq!(l.fruitless(), 2);
    l.attempt_ended(3, Duration::from_secs(90));
    assert_eq!(l.fruitless(), 0);
}

#[test]
fn an_engine_stop_is_not_a_fruitless_switch() {
    let mut l = after_switch(five(), 1);
    l.engine_stopped();
    l.attempt_ended(0, Duration::from_secs(1));
    assert_eq!(
        l.fruitless(),
        0,
        "the first attempt after the switch was Cline's own stop, already accounted for"
    );
}

#[test]
fn as_many_fruitless_switches_as_usable_routes_put_the_ladder_on_hold() {
    let mut l = ladder(five());
    for k in 1..=5usize {
        l.switched(k % 5);
        l.attempt_ended(0, Duration::from_secs(1));
        assert_eq!(l.holding(), k == 5, "after {k} fruitless switches");
    }
}

#[test]
fn the_limit_is_the_number_of_usable_routes_and_never_more_than_nine() {
    let twelve: Vec<Route> = (0..12)
        .map(|i| route(&format!("us.vendor{i}.model-{i}")))
        .collect();
    let mut l = ladder(twelve);
    for k in 1..=9usize {
        l.switched(k);
        l.attempt_ended(0, Duration::from_secs(1));
        assert_eq!(l.holding(), k == 9, "after {k}");
    }
    // Routes the provider refused are not usable: three routes left, three fruitless switches.
    let mut l = ladder(five());
    l.exclude(3);
    l.exclude(4);
    for k in 1..=3usize {
        l.switched(k % 3);
        l.attempt_ended(0, Duration::from_secs(1));
        assert_eq!(l.holding(), k == 3, "after {k} with three usable routes");
    }
}

#[test]
fn a_ladder_on_hold_does_not_switch_or_resume_it_waits_and_probes() {
    let t = Instant::now();
    let mut l = ladder(five());
    l.force_hold();
    assert!(l.holding());
    // A ladder not on hold would resume three times on the preferred route and then switch to the other profile. On hold the first failure
    // goes straight to the wait: one prompt per healthy probe, so a provider whose probes pass while its prompts fail is not fed history.
    match l.failed(RetryClass::Transient, &boom(), t) {
        Next::AllDown { wait, pass } => {
            assert_eq!(wait, Duration::from_secs(30));
            assert_eq!(pass, 1);
        }
        other => panic!("{other:?}"),
    }
    match l.failed(RetryClass::Transient, &boom(), t) {
        Next::AllDown { wait, pass } => {
            assert_eq!(wait, Duration::from_millis(45_000));
            assert_eq!(pass, 2);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn on_hold_the_probe_asks_for_the_preferred_route_and_nothing_else() {
    let mut l = ladder(five());
    assert_eq!(
        l.probe_targets(),
        [0, 1, 2, 3, 4],
        "not on hold: every usable route"
    );
    l.force_hold();
    assert_eq!(l.probe_targets(), [0]);
    l.exclude(0);
    assert_eq!(
        l.probe_targets(),
        [1, 2, 3, 4],
        "the preferred route is refused: the hold has nothing to wait for there"
    );
}

#[test]
fn a_new_pass_keeps_the_count_and_only_a_completed_call_releases_the_hold() {
    let t = Instant::now();
    let mut l = ladder(five());
    for k in 1..=5usize {
        l.switched(k % 5);
        l.attempt_ended(0, Duration::from_secs(1));
    }
    assert!(l.holding());
    // A probe answered and a pass begins again: the count is not cleared by a pass, or a flapping provider would earn nine switches a pass.
    let _ = l.begin_pass(0, t);
    assert!(l.holding());
    assert_eq!(l.fruitless(), 5);
    // The run did real work again: the circuit closes.
    l.attempt_ended(2, Duration::from_secs(40));
    assert!(!l.holding());
    assert_eq!(l.fruitless(), 0);
}

#[test]
fn a_hold_is_not_a_stop_when_a_route_is_still_usable() {
    let t = Instant::now();
    let mut l = ladder(routes(&[OPUS_US, OPUS_GLOBAL]));
    l.force_hold();
    // Only an exclusion of every route stops the ladder.
    l.exclude(1);
    assert!(matches!(
        l.failed(RetryClass::Transient, &boom(), t),
        Next::AllDown { .. }
    ));
    l.exclude(0);
    assert_eq!(
        l.failed(RetryClass::Transient, &boom(), t),
        Next::Stop(StopWhy::NoRouteRemains)
    );
}

// ---- the bound on prompts that achieve nothing ---------------------------------------------------

#[test]
fn twelve_prompts_that_completed_no_tool_call_put_the_ladder_on_hold() {
    let mut l = ladder(five());
    for k in 1..=12u32 {
        // Whatever the prompt took: a timeout of 6 minutes counts like a quick refusal.
        l.attempt_ended(0, Duration::from_secs(if k % 2 == 0 { 400 } else { 2 }));
        assert_eq!(l.fruitless_prompts(), k);
        assert_eq!(l.holding(), k == 12, "after {k} prompts");
    }
    assert_eq!(FRUITLESS_PROMPTS_MAX, 12);
}

#[test]
fn a_completed_tool_call_clears_the_prompt_count_and_the_hold() {
    let mut l = ladder(five());
    for _ in 0..11 {
        l.attempt_ended(0, Duration::from_secs(1));
    }
    l.attempt_ended(1, Duration::from_secs(90));
    assert_eq!(l.fruitless_prompts(), 0);
    for _ in 0..12 {
        l.attempt_ended(0, Duration::from_secs(1));
    }
    assert!(l.holding());
    l.attempt_ended(3, Duration::from_secs(300));
    assert!(!l.holding());
    assert_eq!(l.fruitless_prompts(), 0);
}

#[test]
fn an_engine_stop_is_not_a_fruitless_prompt() {
    let mut l = ladder(five());
    for _ in 0..30 {
        l.engine_stopped();
    }
    assert_eq!(
        l.fruitless_prompts(),
        0,
        "the engine's own stop never reaches attempt_ended"
    );
}

// ---- the probe before a switch -------------------------------------------------------------------------------------------------------

#[test]
fn a_target_that_did_not_answer_its_probe_is_used_up_for_the_pass_and_the_next_is_picked() {
    let t = Instant::now();
    let mut l = ladder(five());
    for _ in 0..3 {
        let _ = l.failed(RetryClass::Transient, &boom(), t);
    }
    let first = l.failed(RetryClass::Transient, &boom(), t);
    assert_eq!(
        first,
        Next::Switch {
            to: 1,
            kind: DirectSwitchKind::Route
        }
    );
    // The caller probed route 1: down. It is not switched to, not excluded, and the pass goes on.
    assert_eq!(
        l.unanswered(1, t),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        }
    );
    assert!(!l.excluded(1));
    assert_eq!(l.current(), 0, "the engine never moved");
}

#[test]
fn when_every_target_is_unanswered_the_ladder_waits() {
    let t = Instant::now();
    let mut l = ladder(routes(&[OPUS_US, OPUS_GLOBAL, SONNET_GLOBAL]));
    for _ in 0..3 {
        let _ = l.failed(RetryClass::Transient, &boom(), t);
    }
    let _ = l.failed(RetryClass::Transient, &boom(), t);
    let next = l.unanswered(1, t);
    assert!(matches!(next, Next::Switch { to: 2, .. }), "{next:?}");
    match l.unanswered(2, t) {
        Next::AllDown { wait, pass } => assert_eq!((wait, pass), (Duration::from_secs(30), 1)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_unanswered_return_trial_starts_the_dwell_again() {
    let t = Instant::now();
    let mut l = ladder(routes(&[OPUS_US, OPUS_GLOBAL, SONNET_GLOBAL]));
    for _ in 0..4 {
        let _ = l.failed(RetryClass::Transient, &boom(), t);
    }
    l.switched(1);
    let _ = l.failed(RetryClass::Transient, &boom(), at(t, 130));
    // A resume was used on route 1; the next failure after the dwell sends the run back to the user's route.
    let back = l.failed(RetryClass::Transient, &boom(), at(t, 131));
    assert_eq!(
        back,
        Next::Switch {
            to: 0,
            kind: DirectSwitchKind::Return
        }
    );
    let next = l.unanswered(0, at(t, 131));
    assert_eq!(
        next,
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        }
    );
    assert!(!l.excluded(0));
}

// ---- a ladder that starts where the engine is -----------------------------------------------------------

#[test]
fn a_ladder_started_on_a_route_begins_there_with_the_budgets_of_a_fallback() {
    let t = Instant::now();
    let mut l = Ladder::new_at(
        five(),
        LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5))),
        2,
    );
    assert_eq!(l.current(), 2);
    // A fallback route: one resume after a transient failure, none after a permanent one, and a permanent failure is not "the first
    // submission after a switch" (the engine was already there), so the route is not excluded.
    assert!(matches!(
        l.failed(RetryClass::Transient, &boom(), t),
        Next::Retry { .. }
    ));
    let next = l.failed(RetryClass::Permanent, &boom(), t);
    assert!(matches!(next, Next::Switch { .. }), "{next:?}");
    assert!(!l.excluded(2));
    // The user's route was not used in this ladder's pass: it is an ordinary candidate, and no return trial is due without a failure of its own.
    match next {
        Next::Switch { to, kind } => {
            assert_eq!(to, 3);
            assert_eq!(kind, DirectSwitchKind::Route);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn new_at_zero_is_new_and_an_index_out_of_range_is_zero() {
    let policy = || LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5)));
    let mut a = Ladder::new(five(), policy());
    let mut b = Ladder::new_at(five(), policy(), 0);
    let mut c = Ladder::new_at(five(), policy(), 99);
    let t = Instant::now();
    for l in [&mut a, &mut b, &mut c] {
        assert_eq!(l.current(), 0);
        for _ in 0..3 {
            assert!(matches!(
                l.failed(RetryClass::Transient, &boom(), t),
                Next::Retry { .. }
            ));
        }
        assert_eq!(
            l.failed(RetryClass::Transient, &boom(), t),
            Next::Switch {
                to: 1,
                kind: DirectSwitchKind::Route
            }
        );
    }
}

// Issues 1130 and 1138: the engine's own idle timeout (error -32603 `The operation timed out.`) gets a shorter ladder on the route the user
// chose: one resume, then the other profile of the same model. Every other class keeps its numbers.

fn idle() -> AcpError {
    AcpError::Rpc {
        code: -32603,
        message: "Internal error: The operation timed out.".into(),
        data: None,
    }
}

/// A transient -32603 that is not the idle timeout.
fn internal() -> AcpError {
    AcpError::Rpc {
        code: -32603,
        message: "Internal error: Bedrock is unable to process your request.".into(),
        data: None,
    }
}

#[test]
fn i1130_the_default_is_one_resume_after_an_idle_timeout() {
    assert_eq!(harness_protocol::direct::DEFAULT_IDLE_TIMEOUT_RETRIES, 1);
    assert_eq!(harness_protocol::direct::MAX_IDLE_TIMEOUT_RETRIES, 6);
    let p = LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5)));
    assert_eq!(p.idle_timeout_retries, 1);
}

#[test]
fn i1130_an_idle_timeout_on_the_chosen_route_gets_one_resume_then_the_other_profile() {
    let t = Instant::now();
    let mut l = ladder(five());
    match l.failed(RetryClass::Transient, &idle(), t) {
        Next::Retry { wait } => assert_eq!(wait, Duration::from_secs(5)),
        other => panic!("{other:?}"),
    }
    // The words of the progress event: try 2 of 2.
    assert_eq!(l.retry_progress(), (1, 1));
    assert_eq!(
        l.failed(RetryClass::Transient, &idle(), t),
        Next::Switch {
            to: 1,
            kind: DirectSwitchKind::Route
        }
    );
}

#[test]
fn i1130_another_transient_failure_on_the_chosen_route_keeps_its_three_resumes() {
    let t = Instant::now();
    let mut l = ladder(five());
    for n in 1..=3u32 {
        assert!(
            matches!(
                l.failed(RetryClass::Transient, &internal(), t),
                Next::Retry { .. }
            ),
            "retry {n}"
        );
        assert_eq!(l.retry_progress(), (n, 3));
    }
    assert_eq!(
        l.failed(RetryClass::Transient, &internal(), t),
        Next::Switch {
            to: 1,
            kind: DirectSwitchKind::Route
        }
    );
}

#[test]
fn i1130_an_idle_timeout_after_the_resumes_are_spent_switches_at_once() {
    // One other failure took the resume the idle timeout would have had: the timeout that follows switches.
    let t = Instant::now();
    let mut l = ladder(five());
    assert!(matches!(
        l.failed(RetryClass::Transient, &internal(), t),
        Next::Retry { .. }
    ));
    assert_eq!(
        l.failed(RetryClass::Transient, &idle(), t),
        Next::Switch {
            to: 1,
            kind: DirectSwitchKind::Route
        }
    );
}

#[test]
fn i1130_the_other_profile_and_the_return_trial_keep_their_numbers_after_idle_timeouts() {
    let t = Instant::now();
    let mut l = ladder(five());
    let _ = l.failed(RetryClass::Transient, &idle(), t);
    assert_eq!(
        l.failed(RetryClass::Transient, &idle(), t),
        Next::Switch {
            to: 1,
            kind: DirectSwitchKind::Route
        }
    );
    l.switched(1);
    // The fallback's one resume.
    assert!(matches!(
        l.failed(RetryClass::Transient, &idle(), at(t, 60)),
        Next::Retry { .. }
    ));
    // The return trial once the chosen route failed at least 120 s ago.
    assert_eq!(
        l.failed(RetryClass::Transient, &idle(), at(t, 600)),
        Next::Switch {
            to: 0,
            kind: DirectSwitchKind::Return
        }
    );
    l.switched(0);
    // The return trial has no resume; the next model follows.
    assert_eq!(
        l.failed(RetryClass::Transient, &idle(), at(t, 900)),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        }
    );
}

#[test]
fn i1130_a_run_with_one_route_keeps_its_three_resumes_after_idle_timeouts() {
    let t = Instant::now();
    let mut l = ladder(routes(&[OPUS_US]));
    for n in 1..=3u32 {
        assert!(
            matches!(
                l.failed(RetryClass::Transient, &idle(), t),
                Next::Retry { .. }
            ),
            "retry {n}"
        );
    }
    assert_eq!(
        l.failed(RetryClass::Transient, &idle(), t),
        Next::Stop(StopWhy::Exhausted)
    );
}

#[test]
fn i1130_the_count_is_the_smaller_of_the_setting_and_the_stage_retries() {
    let t = Instant::now();
    // Zero: the first idle timeout switches.
    let mut p = LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5)));
    p.idle_timeout_retries = 0;
    let mut l = Ladder::new(five(), p);
    assert_eq!(
        l.failed(RetryClass::Transient, &idle(), t),
        Next::Switch {
            to: 1,
            kind: DirectSwitchKind::Route
        }
    );
    // Five asked, three allowed by the stage: three resumes.
    let mut p = LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5)));
    p.idle_timeout_retries = 5;
    let mut l = Ladder::new(five(), p);
    for _ in 0..3 {
        assert!(matches!(
            l.failed(RetryClass::Transient, &idle(), t),
            Next::Retry { .. }
        ));
    }
    assert!(matches!(
        l.failed(RetryClass::Transient, &idle(), t),
        Next::Switch { to: 1, .. }
    ));
    // The stage's retries off: no resume after an idle timeout either.
    let mut l = Ladder::new(
        five(),
        LadderPolicy::new(RetryPolicy::new(0, Duration::from_secs(5))),
    );
    assert!(matches!(
        l.failed(RetryClass::Transient, &idle(), t),
        Next::Switch { to: 1, .. }
    ));
}

#[test]
fn i1130_the_plan_carries_the_count_into_its_ladder() {
    let t = Instant::now();
    let mut plan = agentd::direct::failover::FailoverPlan::new(five());
    assert_eq!(plan.idle_timeout_retries, 1);
    plan.idle_timeout_retries = 2;
    let mut l = plan.ladder(RetryPolicy::new(3, Duration::from_secs(5)));
    for _ in 0..2 {
        assert!(matches!(
            l.failed(RetryClass::Transient, &idle(), t),
            Next::Retry { .. }
        ));
    }
    assert!(matches!(
        l.failed(RetryClass::Transient, &idle(), t),
        Next::Switch { to: 1, .. }
    ));
}

// ---- issue 1151: a content filter moves the session to the next model of the same vendor -----------------------------------

const FABLE_GLOBAL: &str = "global.anthropic.claude-fable-5-2";
/// The engine's text in the run of issue 1151 (Cline, Claude Opus 5.5).
const I1151_FILTER: &str = "Internal error: Model returned no content because the response was blocked by a content filter. Retrying is unlikely to help — try rephrasing the request.";

fn i1151_err() -> AcpError {
    AcpError::Rpc {
        code: -32603,
        message: I1151_FILTER.into(),
        data: None,
    }
}

fn i1151_class() -> RetryClass {
    agentd::direct::retry::classify_failure(&i1151_err())
}

#[test]
fn i1151_a_content_filter_moves_to_the_first_route_of_the_vendors_next_model() {
    let mut l = ladder(five());
    assert_eq!(
        l.failed(i1151_class(), &i1151_err(), Instant::now()),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        },
        "Sonnet 5.5 global, never the blocked model's other profile"
    );
}

#[test]
fn i1151_the_blocked_model_is_left_for_the_session() {
    let mut l = ladder(five());
    let t = Instant::now();
    assert!(matches!(
        l.failed(i1151_class(), &i1151_err(), t),
        Next::Switch { to: 2, .. }
    ));
    l.switched(2);
    assert!(l.excluded(0) && l.excluded(1), "both Opus routes are out");
    assert!(!l.excluded(2) && !l.excluded(3) && !l.excluded(4));
    // Later failures on Sonnet never go back to Opus, also after the dwell of the return trial.
    let mut targets = Vec::new();
    for k in 0..8u64 {
        match l.failed(RetryClass::Transient, &boom(), at(t, 200 + k * 200)) {
            Next::Switch { to, .. } => {
                targets.push(to);
                l.switched(to);
            }
            Next::AllDown { .. } => {
                let _ = l.begin_pass(l.current(), at(t, 200 + k * 200));
            }
            _ => {}
        }
    }
    assert!(!targets.is_empty());
    assert!(targets.iter().all(|i| *i >= 2), "{targets:?}");
}

#[test]
fn i1151_a_silent_or_refused_target_is_replaced_within_the_vendor() {
    let mut l = ladder(five());
    let t = Instant::now();
    assert!(matches!(
        l.failed(i1151_class(), &i1151_err(), t),
        Next::Switch { to: 2, .. }
    ));
    assert_eq!(
        l.unanswered(2, t),
        Next::Switch {
            to: 3,
            kind: DirectSwitchKind::Model
        },
        "Sonnet's other profile"
    );
    assert_eq!(
        l.refused(3, t),
        Next::Stop(StopWhy::Never),
        "no other model of the vendor: never Sol"
    );
}

#[test]
fn i1151_a_second_block_goes_to_the_vendors_next_model_or_stops() {
    let mut l = ladder(routes(&[
        OPUS_US,
        OPUS_GLOBAL,
        SONNET_GLOBAL,
        FABLE_GLOBAL,
        SOL_US,
    ]));
    let t = Instant::now();
    assert!(matches!(
        l.failed(i1151_class(), &i1151_err(), t),
        Next::Switch { to: 2, .. }
    ));
    l.switched(2);
    assert_eq!(
        l.failed(i1151_class(), &i1151_err(), at(t, 30)),
        Next::Switch {
            to: 3,
            kind: DirectSwitchKind::Model
        }
    );
    l.switched(3);
    assert_eq!(
        l.failed(i1151_class(), &i1151_err(), at(t, 60)),
        Next::Stop(StopWhy::Never)
    );
    // Five routes with Sonnet's two profiles: a block on Sonnet leaves no model of the vendor.
    let mut l = ladder(five());
    assert!(matches!(
        l.failed(i1151_class(), &i1151_err(), t),
        Next::Switch { to: 2, .. }
    ));
    l.switched(2);
    assert_eq!(
        l.failed(i1151_class(), &i1151_err(), at(t, 30)),
        Next::Stop(StopWhy::Never)
    );
}

#[test]
fn i1151_on_hold_with_one_route_or_without_a_vendor_word_a_content_filter_stops() {
    let t = Instant::now();
    let mut held = ladder(five());
    held.force_hold();
    assert_eq!(
        held.failed(i1151_class(), &i1151_err(), t),
        Next::Stop(StopWhy::Never)
    );
    let mut one = ladder(routes(&[OPUS_US]));
    assert_eq!(
        one.failed(i1151_class(), &i1151_err(), t),
        Next::Stop(StopWhy::Never)
    );
    let mut nameless = ladder(routes(&["opus-5-5", "sonnet-5-5", SOL_US]));
    assert_eq!(
        nameless.failed(i1151_class(), &i1151_err(), t),
        Next::Stop(StopWhy::Never)
    );
}

#[test]
fn i1151_the_output_limit_still_stops_the_ladder() {
    let err = AcpError::Rpc {
        code: -32603,
        message: "Internal error: Model reached the maximum output token limit before completing the turn".into(),
        data: None,
    };
    let mut l = ladder(five());
    let class = agentd::direct::retry::classify_failure(&err);
    assert_eq!(
        l.failed(class, &err, Instant::now()),
        Next::Stop(StopWhy::Never)
    );
}

#[test]
fn i1151_with_the_switch_off_a_content_filter_stops_the_ladder() {
    let mut policy = LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5)));
    policy.content_filter_switch = false;
    let mut l = Ladder::new(five(), policy);
    assert_eq!(
        l.failed(i1151_class(), &i1151_err(), Instant::now()),
        Next::Stop(StopWhy::Never)
    );
    assert!(!l.excluded(0) && !l.excluded(1));
}

#[test]
fn i1151_the_vendor_word_of_an_id() {
    use agentd::direct::failover::vendor_of;
    assert_eq!(vendor_of(OPUS_US), Some("anthropic"));
    assert_eq!(vendor_of(SONNET_GLOBAL), Some("anthropic"));
    assert_eq!(vendor_of("anthropic.claude-opus-5-5"), Some("anthropic"));
    assert_eq!(vendor_of("us.openai.gpt-6.2-sol"), Some("openai"));
    assert_eq!(vendor_of("aws-mantle/openai.gpt-6.2-sol"), Some("openai"));
    assert_eq!(vendor_of("us.zai.glm-5.3"), Some("zai"));
    for none in ["opus-5-5", "us.opus", "", ".x", "Anthropic.claude"] {
        assert_eq!(vendor_of(none), None, "{none:?}");
    }
}

// The check of issue 1151 (major M1): a model the content filter blocked stays out for the session's later prompts. The driver gives each
// later prompt a new ladder that begins on the route the engine is on (`FailoverPlan::starting_on`) and carries the models the filter
// blocked in the session (`FailoverRecord::blocked_models`, `FailoverPlan::blocking`).

fn i1151_policy() -> RetryPolicy {
    RetryPolicy::new(3, Duration::from_secs(5))
}

#[test]
fn i1151_a_later_prompt_of_the_session_does_not_go_back_to_the_blocked_model() {
    use agentd::direct::failover::FailoverPlan;
    let t = Instant::now();
    let mut first = FailoverPlan::new(five()).ladder(i1151_policy());
    assert!(matches!(
        first.failed(i1151_class(), &i1151_err(), t),
        Next::Switch { to: 2, .. }
    ));
    first.switched(2);
    assert_eq!(first.blocked(), [OPUS_US]);
    let plan = FailoverPlan::new(five())
        .starting_on(Some(SONNET_GLOBAL))
        .blocking(first.blocked());
    let mut l = plan.ladder(i1151_policy());
    assert_eq!(l.current(), 2, "the next prompt starts on Sonnet");
    assert!(l.excluded(0) && l.excluded(1), "both Opus routes stay out");
    let next = l.failed(i1151_class(), &i1151_err(), t);
    assert!(
        !matches!(next, Next::Switch { to: 0 | 1, .. }),
        "the blocked Opus 5.5 is tried again in the same session: {next:?}"
    );
    assert_eq!(
        next,
        Next::Stop(StopWhy::Never),
        "no other model of the vendor is left, and Sol is never the answer to a block"
    );
    assert_eq!(l.blocked(), [OPUS_US, SONNET_GLOBAL]);
}

#[test]
fn i1151_a_ladder_keeps_a_blocked_model_only_when_it_left_it() {
    let t = Instant::now();
    // Left: the switch is on, the ladder is not on hold, there are other routes and the id names its vendor.
    let mut l = ladder(five());
    let _ = l.failed(i1151_class(), &i1151_err(), t);
    assert_eq!(l.blocked(), [OPUS_US]);
    // Left also when no route of the vendor remains and the ladder stops: the model stays out for the session's later prompts.
    let mut alone = ladder(routes(&[OPUS_US, OPUS_GLOBAL, SOL_US]));
    assert_eq!(
        alone.failed(i1151_class(), &i1151_err(), t),
        Next::Stop(StopWhy::Never)
    );
    assert_eq!(alone.blocked(), [OPUS_US]);
    // Not left: the switch is off, the ladder is on hold, the run has one route, or the id names no vendor.
    let mut policy = LadderPolicy::new(i1151_policy());
    policy.content_filter_switch = false;
    let mut off = Ladder::new(five(), policy);
    let _ = off.failed(i1151_class(), &i1151_err(), t);
    let mut held = ladder(five());
    held.force_hold();
    let _ = held.failed(i1151_class(), &i1151_err(), t);
    let mut one = ladder(routes(&[OPUS_US]));
    let _ = one.failed(i1151_class(), &i1151_err(), t);
    let mut nameless = ladder(routes(&["opus-5-5", "sonnet-5-5", SOL_US]));
    let _ = nameless.failed(i1151_class(), &i1151_err(), t);
    for (name, l) in [
        ("off", &off),
        ("on hold", &held),
        ("one route", &one),
        ("no vendor", &nameless),
    ] {
        assert!(l.blocked().is_empty(), "{name}: {:?}", l.blocked());
    }
    // A failure of another class blocks nothing.
    let mut other = ladder(five());
    let _ = other.failed(RetryClass::Transient, &boom(), t);
    assert!(other.blocked().is_empty());
}

#[test]
fn i1151_a_carried_block_holds_for_every_later_failure_of_the_prompt() {
    use agentd::direct::failover::FailoverPlan;
    let t = Instant::now();
    let plan = FailoverPlan::new(five())
        .starting_on(Some(SONNET_GLOBAL))
        .blocking(&[OPUS_GLOBAL.to_string()]);
    let mut l = plan.ladder(i1151_policy());
    assert!(
        l.excluded(0) && l.excluded(1),
        "every route of the blocked model, whichever of its ids was recorded"
    );
    assert!(!l.excluded(2) && !l.excluded(3) && !l.excluded(4));
    assert_eq!(l.blocked(), [OPUS_GLOBAL]);
    // Failures on Sonnet that pass by themselves: neither the return trial to the user's route nor any other move goes to Opus, also after
    // the dwell, and no probe asks it.
    let mut targets = Vec::new();
    for k in 0..8u64 {
        match l.failed(RetryClass::Transient, &boom(), at(t, 200 + k * 200)) {
            Next::Switch { to, .. } => {
                targets.push(to);
                l.switched(to);
            }
            Next::AllDown { .. } => {
                assert!(
                    l.probe_targets().iter().all(|i| *i >= 2),
                    "{:?}",
                    l.probe_targets()
                );
                let _ = l.begin_pass(l.current(), at(t, 200 + k * 200));
            }
            _ => {}
        }
    }
    assert!(!targets.is_empty());
    assert!(targets.iter().all(|i| *i >= 2), "{targets:?}");
    l.force_hold();
    assert!(
        l.probe_targets().iter().all(|i| *i >= 2),
        "on hold a blocked user's route is not probed: {:?}",
        l.probe_targets()
    );
    // An id of a model the run does not have changes nothing.
    let none = FailoverPlan::new(five())
        .blocking(&["us.zai.glm-5.3".to_string()])
        .ladder(i1151_policy());
    assert!((0..5).all(|i| !none.excluded(i)));
}

#[test]
fn i1151_the_record_keeps_each_blocked_model_once() {
    use agentd::direct::failover::FailoverRecord;
    let mut r = FailoverRecord::default();
    r.keep_blocked(&[OPUS_US.to_string()]);
    r.keep_blocked(&[OPUS_GLOBAL.to_string(), SONNET_GLOBAL.to_string()]);
    assert_eq!(
        r.blocked_models,
        [OPUS_US, SONNET_GLOBAL],
        "one id of each model, in the order they were blocked"
    );
    assert!(r.blocks(OPUS_GLOBAL) && r.blocks(OPUS_US) && r.blocks(SONNET_US));
    assert!(!r.blocks(SOL_US));
}

// ---- issue 1151, the third round: a later prompt that would go to a blocked model moves first, by the same rule -----------------

#[test]
fn i1151_a_later_prompt_on_a_blocked_model_names_the_vendors_next_route() {
    use agentd::direct::failover::FailoverPlan;
    let t = Instant::now();
    let mut l = FailoverPlan::new(five())
        .blocking(&[OPUS_US.to_string()])
        .ladder(i1151_policy());
    assert_eq!(l.current(), 0, "the engine is still on the blocked Opus");
    assert_eq!(
        l.leave_blocked(OPUS_US),
        Next::Switch {
            to: 2,
            kind: DirectSwitchKind::Model
        },
        "Sonnet 5.5 global, never the blocked model's other profile"
    );
    assert_eq!(l.last_class(), "content_filter");
    assert_eq!(
        l.unanswered(2, t),
        Next::Switch {
            to: 3,
            kind: DirectSwitchKind::Model
        },
        "a silent target is replaced by the vendor's next route"
    );
    assert_eq!(
        l.refused(3, t),
        Next::Stop(StopWhy::Never),
        "Sol is never the answer to a block"
    );
}

#[test]
fn i1151_a_later_prompt_on_a_blocked_model_with_no_move_left_stops() {
    use agentd::direct::failover::FailoverPlan;
    let blocked = [OPUS_US.to_string()];
    let mut l = FailoverPlan::new(routes(&[OPUS_US, OPUS_GLOBAL, SOL_US]))
        .blocking(&blocked)
        .ladder(i1151_policy());
    assert_eq!(
        l.leave_blocked(OPUS_US),
        Next::Stop(StopWhy::Never),
        "no model of the vendor is left"
    );
    let mut off = FailoverPlan::new(five()).blocking(&blocked);
    off.content_filter_switch = false;
    assert_eq!(
        off.ladder(i1151_policy()).leave_blocked(OPUS_US),
        Next::Stop(StopWhy::Never),
        "the switch is off"
    );
    let mut held = FailoverPlan::new(five())
        .blocking(&blocked)
        .ladder(i1151_policy());
    held.force_hold();
    assert_eq!(
        held.leave_blocked(OPUS_US),
        Next::Stop(StopWhy::Never),
        "on hold"
    );
    let mut one = FailoverPlan::new(routes(&[OPUS_US]))
        .blocking(&blocked)
        .ladder(i1151_policy());
    assert_eq!(
        one.leave_blocked(OPUS_US),
        Next::Stop(StopWhy::Never),
        "one route"
    );
}

// ---- issue 1512: what an answer of the model gives back ------------------------------------------------------------------------------------

/// How many resumes the ladder gives from here on for transient failures at `t`.
fn resumes_left(l: &mut Ladder, t: Instant) -> u32 {
    let mut n = 0;
    while matches!(
        l.failed(RetryClass::Transient, &boom(), t),
        Next::Retry { .. }
    ) {
        n += 1;
    }
    n
}

#[test]
fn i1512_an_answer_gives_the_resumes_and_the_wait_schedule_back() {
    let t = Instant::now();
    // Two were spent by the session before. Issue 1517: an answer alone gives them back only in a run with no other route.
    for (routes, left) in [(routes(&[OPUS_US]), 3), (five(), 1)] {
        let mut l = ladder(routes);
        l.count_resumes(agentd::direct::slice::Spent {
            since_answer: 2,
            on_route: 2,
            idle: 0,
        });
        l.answered();
        assert_eq!(resumes_left(&mut l, t), left);
    }
    let mut l = ladder(five());
    let first = l.next_wait();
    assert!(l.next_wait() > first);
    l.answered();
    assert_eq!(l.next_wait(), first);
}

/// The return trial has no resume and comes once per pass. After an answer the preferred route has its resumes again, and a later fallback goes back
/// to it once more after the dwell.
#[test]
fn i1512_an_answer_ends_a_return_trial() {
    let t = Instant::now();
    let back = Next::Switch {
        to: 0,
        kind: DirectSwitchKind::Return,
    };
    let mut l = ladder(five());
    assert_eq!(resumes_left(&mut l, t), 3);
    l.switched(1);
    assert!(matches!(
        l.failed(RetryClass::Transient, &boom(), at(t, 130)),
        Next::Retry { .. }
    ));
    assert_eq!(l.failed(RetryClass::Transient, &boom(), at(t, 130)), back);
    l.switched(0);
    l.answered();
    assert_eq!(resumes_left(&mut l, at(t, 140)), 3);
    l.switched(2);
    let _ = l.failed(RetryClass::Transient, &boom(), at(t, 300));
    assert_eq!(l.failed(RetryClass::Transient, &boom(), at(t, 300)), back);
}

/// A route that worked is no fresh one: a refusal later is not its first submission's, so the route is not out for the session.
#[test]
fn i1512_a_route_that_answered_is_not_left_out_at_a_later_refusal() {
    let t = Instant::now();
    let mut l = ladder(five());
    l.switched(1);
    l.answered();
    let _ = l.failed(RetryClass::Permanent, &boom(), t);
    assert!(!l.excluded(1));
}

/// A message made the fallback the run's own model. It keeps the one resume of a fallback until it answers.
#[test]
fn i1512_an_answer_ends_the_count_of_a_fallback_that_became_the_runs_own_model() {
    let t = Instant::now();
    for (answers, resumes) in [(false, 1), (true, 3)] {
        let mut before = ladder(routes(&[OPUS_US, SONNET_US]));
        before.switched(1);
        let mut l = ladder(routes(&[SONNET_US, OPUS_US])).going_on(before);
        if answers {
            l.answered();
        }
        assert_eq!(resumes_left(&mut l, t), resumes);
    }
}
