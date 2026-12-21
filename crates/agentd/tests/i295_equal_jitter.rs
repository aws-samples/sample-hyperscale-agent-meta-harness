//! Issue 295: agentd's own waits are equal jitter from a random source of the standard library. `equal_jitter(d, draw)`
//! maps a draw over the whole `u64` range onto [d/2, d]; `RetryPolicy::jittered_with` applies it on a policy with jitter (`standard`) and
//! leaves the wait alone on one without (`new`, `off`); `jittered_after_with` never shortens a provider's retry-after (capped at
//! `MAX_RETRY_AFTER`, the ask only, never the whole wait); `outage_wait_with` spreads the wait with every route down and keeps its 5 s floor.
//! The draws are given, so every end is exact; the live forms draw their own.
#![allow(clippy::unwrap_used)]

use agentd::acp::AcpError;
use agentd::direct::retry::{RetryPolicy, equal_jitter, outage_wait_with};
use serde_json::{Value, json};
use std::time::Duration;

fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn ns(n: u64) -> Duration {
    Duration::from_nanos(n)
}

/// A throttle from the provider that asks for `secs` seconds (`data.retryAfterS`).
fn asking(secs: u64) -> AcpError {
    AcpError::Rpc {
        code: -32603,
        message: "Internal error: Too many requests".into(),
        data: Some(json!({"statusCode": 429, "retryAfterS": secs})),
    }
}

/// A failure that asks for nothing.
fn plain_failure() -> AcpError {
    AcpError::Rpc {
        code: -32603,
        message: "Internal error: Service unavailable".into(),
        data: Some(Value::Object(serde_json::Map::new())),
    }
}

#[test]
fn i295_equal_jitter_keeps_zero_and_maps_the_draws_onto_half_to_all() {
    assert_eq!(equal_jitter(Duration::ZERO, 0), Duration::ZERO);
    assert_eq!(equal_jitter(Duration::ZERO, u64::MAX), Duration::ZERO);
    assert_eq!(equal_jitter(ns(1), 0), ns(0));
    assert_eq!(equal_jitter(ns(1), u64::MAX), ns(1));
    // An odd count of nanoseconds keeps its upper end: the lower half is rounded down, the span covers the rest.
    assert_eq!(equal_jitter(ns(5), 0), ns(2));
    assert_eq!(equal_jitter(ns(5), u64::MAX), ns(5));
    assert_eq!(equal_jitter(s(20), u64::MAX / 2), ns(14_999_999_999));
}

#[test]
fn i295_equal_jitter_at_the_largest_count_of_nanoseconds_and_one_more() {
    let top = ns(u64::MAX);
    assert_eq!(equal_jitter(top, 0), ns(u64::MAX / 2));
    assert_eq!(equal_jitter(top, u64::MAX), top);
    // One nanosecond more no longer fits the draw's arithmetic: the wait is left as it is.
    let over = top + ns(1);
    assert_eq!(equal_jitter(over, 0), over);
    assert_eq!(equal_jitter(over, u64::MAX), over);
}

#[test]
fn i295_jittered_with_gives_half_and_all_on_a_real_policy_and_the_wait_itself_without_jitter() {
    let real = RetryPolicy::standard(3, s(5));
    let test = RetryPolicy::new(3, s(5));
    let off = RetryPolicy::off();
    for d in [s(5), s(10), s(20)] {
        assert_eq!(real.jittered_with(d, 0), d / 2, "{d:?}");
        assert_eq!(real.jittered_with(d, u64::MAX), d, "{d:?}");
        for draw in [0, u64::MAX / 3, u64::MAX] {
            assert_eq!(test.jittered_with(d, draw), d, "{d:?} at {draw}");
            assert_eq!(off.jittered_with(d, draw), d, "{d:?} at {draw}");
        }
    }
}

#[test]
fn i295_live_draws_stay_between_half_and_all_and_differ() {
    let real = RetryPolicy::standard(3, s(5));
    for d in [s(5), s(10), s(20)] {
        let got: Vec<Duration> = (0..200).map(|_| real.jittered(d)).collect();
        assert!(got.iter().all(|w| *w >= d / 2 && *w <= d), "{d:?}: {got:?}");
        assert!(
            got.iter().any(|w| *w != got[0]),
            "{d:?}: 200 draws were all {:?}",
            got[0]
        );
    }
    assert_eq!(RetryPolicy::new(3, s(5)).jittered(s(5)), s(5));
}

#[test]
fn i295_a_providers_retry_after_is_never_shortened_by_the_jitter() {
    let real = RetryPolicy::standard(3, s(5));
    // A plain wait of 20 s and an ask of 15 s: the lower end is the ask, the upper end the plain wait.
    assert_eq!(real.jittered_after_with(s(20), &asking(15), 0), s(15));
    assert_eq!(
        real.jittered_after_with(s(20), &asking(15), u64::MAX),
        s(20)
    );
    // An ask of 240 s is capped at 120 s; `pause_before` already raised the plain wait to 120 s.
    let plain = real.pause_before(1, &asking(240));
    assert_eq!(plain, s(120));
    assert_eq!(real.jittered_after_with(plain, &asking(240), 0), s(120));
    assert_eq!(
        real.jittered_after_with(plain, &asking(240), u64::MAX),
        s(120)
    );
    // Only the ask is capped, never the whole wait: a base of 300 s at draw 0 waits its lower half, 150 s, not 120 s.
    assert_eq!(real.jittered_after_with(s(300), &asking(240), 0), s(150));
    // No ask: the jittered wait alone.
    assert_eq!(real.jittered_after_with(s(20), &plain_failure(), 0), s(10));
    assert_eq!(real.jittered_after_with(s(20), &AcpError::Closed, 0), s(10));
    // A policy without jitter waits the plain wait, which already holds the ask.
    let test = RetryPolicy::new(3, s(5));
    assert_eq!(test.jittered_after_with(s(20), &asking(15), 0), s(20));
    let live = real.jittered_after(s(20), &asking(15));
    assert!(live >= s(15) && live <= s(20), "{live:?}");
}

#[test]
fn i295_the_outage_wait_is_between_half_and_all_of_the_scheduled_one_and_at_least_5_s() {
    assert_eq!(outage_wait_with(s(4), 0), s(5));
    assert_eq!(outage_wait_with(s(4), u64::MAX), s(5));
    assert_eq!(outage_wait_with(s(8), 0), s(5));
    assert_eq!(outage_wait_with(s(8), u64::MAX), s(8));
    assert_eq!(outage_wait_with(s(30), 0), s(15));
    assert_eq!(outage_wait_with(s(30), u64::MAX), s(30));
}
