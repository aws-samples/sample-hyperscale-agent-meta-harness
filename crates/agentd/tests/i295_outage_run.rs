//! Issue 295: the wait of a run with every route down is equal jitter on the policy of a real run
//! (`RetryPolicy::standard`): a random wait between half and all of the scheduled one, at least 5 s, so runs that failed together do not
//! probe together. A policy without jitter (`RetryPolicy::new`, the tests' policy) waits the scheduled wait itself. What the attempt records
//! (`backoff_s`) stays the plain scheduled wait; the `provider-wait` event and the run's `waited_s` carry the wait that is really waited.
//! The schedule itself (`Ladder::next_wait`) stays deterministic and is capped before it is converted, so a long outage cannot overflow it.
//! The provider resume on a real policy is spread the same way and never waits less than the provider's retry-after.
//! The drive and the scripted engine are those of `direct_failover.rs`.
#![allow(clippy::unwrap_used)]

use crate::direct_failover::{
    Run, Script, Step, all_fail_then, done, drive, events_of, four, plan,
};
use agentd::direct::failover::{Ladder, LadderPolicy, Route};
use agentd::direct::retry::RetryPolicy;
use serde_json::json;
use std::time::Duration;

/// How many runs each case drives: a spread that is right by chance once is not right three times.
const RUNS: usize = 3;

/// One run whose 10 submissions all fail (4 on the user's model, 2 on each of the other three routes) and whose 11th works: one pass
/// of the outage wait, 30 s on the default schedule.
async fn outage_run(retry: RetryPolicy) -> Run {
    let mut p = plan(four());
    p.retry = retry;
    drive(all_fail_then(10, "Back after the wait."), p, None).await
}

/// The `provider-wait` event of the run's one pass: its recorded seconds.
fn the_wait(run: &Run) -> u64 {
    let waits = events_of(run, "provider-wait");
    assert_eq!(waits.len(), 1, "{waits:?}");
    assert_eq!(waits[0]["pass"], 1);
    waits[0]["waitS"].as_u64().unwrap()
}

/// The attempt that ended the pass (the 10th, the last failure) records the plain scheduled wait.
fn the_backoff(run: &Run) -> Option<u64> {
    let a = &run.end.attempts;
    assert_eq!(a.len(), 11, "{a:?}");
    a[9].backoff_s
}

#[tokio::test(start_paused = true)]
async fn i295_a_real_runs_outage_wait_is_between_half_and_all_of_the_scheduled_one() {
    let mut seen = Vec::new();
    for _ in 0..RUNS {
        let run = outage_run(RetryPolicy::standard(3, Duration::from_secs(5))).await;
        assert_eq!(run.end.raw.message, "Back after the wait.");
        let w = the_wait(&run);
        assert!((15..=30).contains(&w), "the wait of pass 1 was {w} s");
        assert_eq!(
            run.end.failover.as_ref().unwrap().waited_s,
            w,
            "the run's waited seconds are the wait the event names"
        );
        assert_eq!(
            the_backoff(&run),
            Some(30),
            "the attempt keeps the plain scheduled wait"
        );
        seen.push(w);
    }
    // The recorded seconds are whole: a spread wait reads 30 only when the draw lands in the top 1 / 15e9 of its range, so a run of
    // the spread shows a shorter wait at least once in three.
    assert!(
        seen.iter().any(|w| *w < 30),
        "every outage wait was the plain 30 s: {seen:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn i295_a_policy_without_jitter_waits_the_scheduled_outage_wait_itself() {
    for _ in 0..RUNS {
        let t0 = tokio::time::Instant::now();
        let run = outage_run(RetryPolicy::new(3, Duration::from_secs(5))).await;
        assert_eq!(run.end.raw.message, "Back after the wait.");
        assert_eq!(the_wait(&run), 30);
        assert_eq!(run.end.failover.as_ref().unwrap().waited_s, 30);
        assert_eq!(the_backoff(&run), Some(30));
        assert!(t0.elapsed() >= Duration::from_secs(30));
    }
}

#[tokio::test(start_paused = true)]
async fn i295_a_resume_after_a_retry_after_waits_the_ask_and_no_less_on_a_real_policy() {
    // A throttle that asks for 15 s: `pause_before(1)` raises the 5 s pause to 15 s, and the spread may not take any of it back.
    for _ in 0..RUNS {
        let throttle = vec![Step::Fail(
            "Internal error: Too many requests",
            json!({"isRetryable": true, "statusCode": 429, "errorName": "ThrottlingException", "retryAfterS": 15}),
        )];
        let script = Script::new(vec![throttle, done("After the throttle.")]);
        let mut p = plan(four());
        p.retry = RetryPolicy::standard(3, Duration::from_secs(5));
        let t0 = tokio::time::Instant::now();
        let run = drive(script, p, None).await;
        assert_eq!(run.end.raw.message, "After the throttle.");
        let retries = events_of(&run, "provider-retry");
        assert_eq!(retries.len(), 1, "{retries:?}");
        assert_eq!(retries[0]["backoffS"], 15, "{}", retries[0]);
        assert_eq!(run.end.attempts[0].backoff_s, Some(15));
        assert!(
            t0.elapsed() >= Duration::from_secs(15),
            "{:?}",
            t0.elapsed()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn i295_a_resume_without_a_retry_after_is_spread_on_a_real_policy() {
    // A 503 that asks for nothing: the first pause is a random wait between 2.5 s and 5 s, whole seconds 2 to 5.
    let mut seen = Vec::new();
    for _ in 0..RUNS {
        let failed = vec![Step::Fail(
            "Internal error: Service unavailable",
            json!({"isRetryable": true, "statusCode": 503, "errorName": "ServiceUnavailableException"}),
        )];
        let script = Script::new(vec![failed, done("After the 503.")]);
        let mut p = plan(four());
        p.retry = RetryPolicy::standard(3, Duration::from_secs(5));
        let run = drive(script, p, None).await;
        assert_eq!(run.end.raw.message, "After the 503.");
        let retries = events_of(&run, "provider-retry");
        assert_eq!(retries.len(), 1, "{retries:?}");
        let b = retries[0]["backoffS"].as_u64().unwrap();
        assert!((2..=5).contains(&b), "{}", retries[0]);
        assert_eq!(run.end.attempts[0].backoff_s, Some(b));
        seen.push(b);
    }
    assert!(
        seen.iter().any(|b| *b < 5),
        "every pause was the plain 5 s: {seen:?}"
    );
}

fn route(id: &str) -> Route {
    Route {
        id: id.into(),
        region: "us-east-1".into(),
        context_tokens: 1_000_000,
        max_output_tokens: 128_000,
    }
}

#[test]
fn i295_the_outage_schedule_after_5000_waits_is_the_cap_and_does_not_panic() {
    let policy = LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5)));
    let cap = policy.wait_cap;
    let mut l = Ladder::new(
        vec![
            route("us.anthropic.claude-opus-5-5"),
            route("us.openai.gpt-6.1-sol"),
        ],
        policy,
    );
    let mut last = Duration::ZERO;
    for n in 0..5_000 {
        last = l.next_wait();
        assert!(last <= cap, "wait {n} was {last:?}");
    }
    assert_eq!(last, cap);
    assert_eq!(cap, Duration::from_secs(300));
}

/// Issue 295: an operator's cap near u64::MAX seconds (`AGENTD_DIRECT_FAILOVER_WAIT_CAP_S`) is more than a `Duration` built from an `f64`
/// can hold once the schedule has grown past it; the wait stays at the cap and never panics.
#[test]
fn i295_a_wait_cap_of_u64_max_seconds_reaches_the_cap_and_does_not_panic() {
    let mut policy = LadderPolicy::new(RetryPolicy::new(3, Duration::from_secs(5)));
    policy.wait_cap = Duration::from_secs(u64::MAX);
    let cap = policy.wait_cap;
    let mut l = Ladder::new(
        vec![
            route("us.anthropic.claude-opus-5-5"),
            route("us.openai.gpt-6.1-sol"),
        ],
        policy,
    );
    assert_eq!(
        l.next_wait(),
        Duration::from_secs(30),
        "the first wait is the base"
    );
    let mut last = Duration::ZERO;
    for n in 1..5_000 {
        last = l.next_wait();
        assert!(last <= cap, "wait {n} was {last:?}");
    }
    assert_eq!(last, cap);
}
