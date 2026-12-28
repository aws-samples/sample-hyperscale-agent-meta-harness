//! The elapsed time, the token counts and the reconnect overlay of the run chat view. `Link` decides when a failing poll shows "connection lost,
//! retrying": after a grace of 1 second, or 5 on the first connect, and it clears on the next good read. Time is passed in, never read,
//! so the tests drive a virtual clock.

#![allow(clippy::unwrap_used)]

use ham_core::meters::{GRACE_FIRST_MS, GRACE_LATER_MS, Link, LinkState, elapsed_s, tokens_text};

// ---- clocks -------------------------------------------------------------------------------------------------------------------------

#[test]
fn elapsed_runs_from_the_start_and_stops_at_the_end() {
    assert_eq!(elapsed_s(Some(1000), None, 1760), Some(760));
    assert_eq!(
        elapsed_s(Some(1000), Some(1500), 1760),
        Some(500),
        "frozen at the end"
    );
    assert_eq!(
        elapsed_s(Some(1000), Some(1500), 1200),
        Some(200),
        "not past now"
    );
    assert_eq!(
        elapsed_s(Some(1000), None, 900),
        Some(0),
        "a clock that runs behind never goes negative"
    );
    assert_eq!(elapsed_s(Some(1000), Some(900), 2000), Some(0));
    assert_eq!(elapsed_s(None, None, 5), None);
    assert_eq!(elapsed_s(None, Some(4), 5), None);
}

#[test]
fn token_counts_are_short() {
    for (n, want) in [
        (0, "0"),
        (999, "999"),
        (1_000, "1k"),
        (1_500, "1.5k"),
        (9_999, "10k"),
        (10_000, "10k"),
        (113_456, "113k"),
        (999_999, "1M"),
        (1_000_000, "1M"),
        (1_300_000, "1.3M"),
        (25_000_000, "25M"),
    ] {
        assert_eq!(tokens_text(n), want, "{n}");
    }
}

// ---- the link -----------------------------------------------------------------------------------------------------------------------

#[test]
fn the_grace_is_one_second_and_five_on_the_first_connect() {
    assert_eq!(GRACE_LATER_MS, 1_000);
    assert_eq!(GRACE_FIRST_MS, 5_000);
}

#[test]
fn after_a_first_good_read_a_failing_poll_shows_the_overlay_after_one_second() {
    let mut l = Link::new();
    l.on_ok(0);
    assert_eq!(l.state(500), LinkState::Connected);
    l.on_err(10_000);
    assert_eq!(l.state(10_000), LinkState::Quiet);
    assert_eq!(l.state(10_999), LinkState::Quiet);
    assert!(l.overlay(10_999).is_none());
    assert_eq!(
        l.state(11_000),
        LinkState::Lost {
            for_ms: 1_000,
            first_connect: false
        }
    );
    assert_eq!(
        l.overlay(11_000).as_deref(),
        Some("Connection lost, retrying (1 s)")
    );
    // More failures do not move the start.
    l.on_err(11_500);
    l.on_err(12_000);
    assert_eq!(
        l.overlay(22_300).as_deref(),
        Some("Connection lost, retrying (12 s)")
    );
    assert_eq!(
        l.overlay(22_300 + 60_000).as_deref(),
        Some("Connection lost, retrying (1 min 12 s)")
    );
}

#[test]
fn before_any_good_read_the_grace_is_five_seconds_and_the_words_say_so() {
    let mut l = Link::new();
    assert_eq!(l.state(0), LinkState::Connected, "nothing has failed yet");
    l.on_err(2_000);
    assert_eq!(l.state(6_999), LinkState::Quiet);
    assert_eq!(
        l.state(7_000),
        LinkState::Lost {
            for_ms: 5_000,
            first_connect: true
        }
    );
    assert_eq!(
        l.overlay(7_000).as_deref(),
        Some("Cannot connect yet, retrying (5 s)")
    );
}

#[test]
fn a_good_read_clears_the_overlay_and_the_next_failure_starts_a_new_grace() {
    let mut l = Link::new();
    l.on_ok(0);
    l.on_err(1_000);
    assert!(l.overlay(3_000).is_some());
    l.on_ok(3_500);
    assert_eq!(l.state(3_500), LinkState::Connected);
    assert!(l.overlay(3_500).is_none());
    l.on_err(4_000);
    assert!(l.overlay(4_500).is_none(), "the grace starts again");
    assert!(l.overlay(5_000).is_some());
}

#[test]
fn a_failure_that_ends_inside_the_grace_never_shows() {
    let mut l = Link::new();
    l.on_ok(0);
    for i in 0..20u64 {
        l.on_err(i * 2_000);
        assert!(l.overlay(i * 2_000 + 900).is_none());
        l.on_ok(i * 2_000 + 900);
    }
}

#[test]
fn the_first_connect_keeps_its_long_grace_until_a_read_succeeds() {
    let mut l = Link::new();
    l.on_err(0);
    l.on_err(30_000);
    assert_eq!(
        l.state(30_000),
        LinkState::Lost {
            for_ms: 30_000,
            first_connect: true
        }
    );
    l.on_ok(31_000);
    l.on_err(40_000);
    assert_eq!(
        l.state(41_000),
        LinkState::Lost {
            for_ms: 1_000,
            first_connect: false
        }
    );
}

#[test]
fn the_age_of_the_last_good_read_follows_the_clock() {
    let mut l = Link::new();
    assert_eq!(l.age_s(5_000), None);
    l.on_ok(2_000);
    assert_eq!(l.age_s(2_000), Some(0));
    assert_eq!(l.age_s(4_999), Some(2));
    l.on_err(5_000);
    assert_eq!(
        l.age_s(12_000),
        Some(10),
        "a failing poll does not reset it"
    );
}

// ---- found by the second-opinion review ----------------------------------------------

#[test]
fn extreme_numbers_do_not_overflow() {
    assert!(tokens_text(u64::MAX).ends_with('M'));
    assert!(tokens_text(u64::MAX - 1).ends_with('M'));
    assert_eq!(elapsed_s(Some(i64::MIN), None, i64::MAX), Some(u64::MAX));
    assert_eq!(elapsed_s(Some(i64::MAX), None, i64::MIN), Some(0));
}
