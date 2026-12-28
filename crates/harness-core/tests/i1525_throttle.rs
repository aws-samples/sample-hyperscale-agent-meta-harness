//! The one policy of a throttled call (issue 1525): its pauses, its codes and its words. The ceiling and jitter cases came from control-api
//! (issue 1329) and run-session (issue 1429), whose copies of the policy are gone.

use harness_core::throttle::{
    Tries, asked_to_slow_down, is_throttle_code, jittered, later_status, told_in,
};
use std::time::Duration;

#[test]
fn i1525_the_ceiling_doubles_up_to_its_highest_and_a_pause_stays_under_it() {
    let t = Tries::STANDARD;
    let ceilings: Vec<u128> = (1..t.tries).map(|n| t.ceiling(n).as_millis()).collect();
    assert_eq!(ceilings, [100, 200, 400, 800, 1_600]);
    assert!(ceilings.iter().sum::<u128>() < t.bound.as_millis());
    assert_eq!(t.ceiling(40), t.max_pause);
    for _ in 0..200 {
        assert!(jittered(Duration::from_millis(400)) <= Duration::from_millis(400));
    }
    assert_eq!(jittered(Duration::ZERO), Duration::ZERO);
}

#[test]
fn i1525_a_ceiling_too_long_to_draw_a_pause_from_is_the_pause_itself() {
    assert_eq!(jittered(Duration::MAX), Duration::MAX);
    let at_the_edge = Duration::from_nanos(u64::MAX);
    assert_eq!(jittered(at_the_edge), at_the_edge);
    let under = Duration::from_nanos(u64::MAX - 1);
    assert!(jittered(under) <= under);
}

#[test]
fn i1525_no_pause_follows_the_last_try_or_ends_at_the_bound() {
    let t = Tries::STANDARD;
    assert!(t.pause(1, Duration::ZERO).is_some());
    assert_eq!(t.pause(t.tries, Duration::ZERO), None);
    assert_eq!(t.pause(1, t.bound), None);
    assert_eq!(t.pause(1, Duration::MAX), None);
}

#[test]
fn i1525_a_throttle_is_told_from_a_refusal() {
    for code in [
        "ThrottlingException",
        "TooManyRequestsException",
        "SlowDown",
    ] {
        assert!(is_throttle_code(code), "{code}");
    }
    for code in ["AccessDeniedException", "LimitExceededException", ""] {
        assert!(!is_throttle_code(code), "{code}");
    }
    for (status, later) in [
        (400, false),
        (403, false),
        (428, false),
        (429, true),
        (499, false),
        (500, true),
        (503, true),
    ] {
        assert_eq!(later_status(status), later, "{status}");
    }
}

#[test]
fn i1525_the_sentence_is_found_again_in_a_longer_text() {
    let said = asked_to_slow_down("DynamoDB");
    assert_eq!(
        said,
        "DynamoDB asked to slow down (too many requests at once); wait a minute, then try again"
    );
    assert_eq!(told_in(&said), Some(said.as_str()));
    let longer = format!("the read failed: no answer; {said}, attempt 6");
    assert_eq!(told_in(&longer), Some(said.as_str()));
    assert_eq!(told_in("the read failed"), None);
}

#[test]
fn i1525_the_pauses_are_spread() {
    let ceiling = Duration::from_millis(400);
    let drawn: std::collections::BTreeSet<Duration> = (0..50).map(|_| jittered(ceiling)).collect();
    assert!(drawn.len() > 40, "{drawn:?}");
}
