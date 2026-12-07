//! The moment at which the driver ends a run for its time limit, on a clock the test moves.
//!
//! `golden_deadline` of `direct_golden.rs` runs a whole run on the real clock. It shows that the limit ends a real run and that
//! the run's document is the recorded one, and its bounds are wide enough for a busy host. So it cannot say whether the limit
//! fired a few seconds too soon or too late. This file holds the exact moment. The driver arms the limit as one deadline, its own
//! start and the plan's timeout (`run_direct_stages` in `src/direct/driver.rs`), on tokio's clock, and `acp::watch` sleeps on
//! that clock. Here the clock is paused: it moves only to the next timer that is due, so nothing depends on how fast the host
//! is. The stand-in engine is the in-process one of `b790_support`; it holds the prompt until it reads a `session/cancel`, as
//! the stand-in of the whole run does.
//!
//! What this file does not hold: how the worker gets the plan's timeout from the invocation (`received` and `timeout_s` in
//! `src/direct/mod.rs`). `the_deadline_counts_from_the_invocation_not_from_the_prompt` of `direct_invocation.rs` and the whole
//! run of `golden_deadline` hold that on the real clock.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::b790_support;

use agentd::acp::{Activity, Watched};
use agentd::direct::collector::DirectCollector;
use agentd::direct::driver::{NoProbe, PromptPlan, run_direct_prompt};
use agentd::direct::retry::RetryPolicy;
use agentd::events::EventRecorder;
use b790_support::{MODEL, Received, Script, Step, TOP, engine, methods};
use std::future::Future;
use std::time::Duration;
use tokio::time::Instant;

/// One tick of the clock: the grain of tokio's timers.
const TICK: Duration = Duration::from_millis(1);

/// How often a look lets every task that is ready run before it reads what the stand-in engine got. A look waits on no timer,
/// so the paused clock stands still while it does that.
const TURNS: usize = 2_000;

fn plan(timeout: Duration) -> PromptPlan {
    PromptPlan {
        cwd: TOP.into(),
        model: MODEL.into(),
        prompt: "Add percent_change".into(),
        nudge: None,
        cancel: None,
        timeout,
        // A day: only the run's time limit can end this run.
        silence: Duration::from_secs(86_400),
        retry: RetryPolicy::off(),
        failover: None,
        engine_stop_resumes: 0,
        engine: "opencode".into(),
    }
}

fn got(received: &Received, method: &str) -> bool {
    methods(received).iter().any(|m| m == method)
}

/// Drives the run until the clock reads `until`, or until the run has ended and the clock reads `until`.
async fn run_until<F: Future + Unpin>(driver: &mut F, end: &mut Option<F::Output>, until: Instant) {
    let wait = tokio::time::sleep_until(until);
    tokio::pin!(wait);
    loop {
        if end.is_some() {
            wait.await;
            return;
        }
        tokio::select! {
            biased;
            out = &mut *driver => *end = Some(out),
            () = &mut wait => return,
        }
    }
}

/// Lets the driver and the stand-in engine do everything that is due at this reading of the clock.
async fn settle<F: Future + Unpin>(driver: &mut F, end: &mut Option<F::Output>) {
    for _ in 0..TURNS {
        if end.is_some() {
            tokio::task::yield_now().await;
            continue;
        }
        tokio::select! {
            biased;
            out = &mut *driver => *end = Some(out),
            () = tokio::task::yield_now() => {}
        }
    }
}

/// Runs the driver with a plan whose timeout is `timeout` against a stand-in engine that holds the prompt, and looks twice at
/// what the stand-in got: one tick before `limit` has passed since the driver's start, and when `limit` has passed. A run whose
/// limit fires at `limit` shows no cancel at the first look and the cancel at the second, with the clock still at `limit`.
/// Each refusal says what the looks saw.
async fn looks(timeout: Duration, limit: Duration) -> Result<(), String> {
    let (client, received, _) = engine(Script {
        prompts: vec![vec![Step::AwaitCancel]],
        ..Script::default()
    });
    let activity = Activity::new();
    let mut client = client.with_activity(activity.clone());
    let mut collector = DirectCollector::new(EventRecorder::new("run1", "direct"));
    let plan = plan(timeout);
    // The driver reads the clock at its first poll, before any timer: on the paused clock that is this reading.
    let start = Instant::now();
    let driver = run_direct_prompt(&mut client, &mut collector, &activity, &plan, &NoProbe);
    tokio::pin!(driver);
    let mut end = None;
    let limit_s = limit.as_secs_f64();

    run_until(&mut driver, &mut end, start + limit - TICK).await;
    settle(&mut driver, &mut end).await;
    let before = start.elapsed();
    if before >= limit {
        return Err(format!(
            "the look before the limit came {:.3} s after the driver's start, not before the limit of {limit_s} s",
            before.as_secs_f64()
        ));
    }
    if !got(&received, "session/prompt") {
        return Err(format!(
            "the stand-in engine had no prompt {:.3} s after the driver's start: no prompt was held open",
            before.as_secs_f64()
        ));
    }
    if got(&received, "session/cancel") || end.is_some() {
        return Err(format!(
            "one tick before the limit of {limit_s} s ({:.3} s after the driver's start) the stand-in engine had the run's \
             cancel already (the driver had ended: {}): the limit fired too soon",
            before.as_secs_f64(),
            end.is_some()
        ));
    }

    run_until(&mut driver, &mut end, start + limit).await;
    settle(&mut driver, &mut end).await;
    let at = start.elapsed();
    if at >= limit + TICK {
        return Err(format!(
            "the look at the limit came {:.3} s after the driver's start, later than the limit of {limit_s} s",
            at.as_secs_f64()
        ));
    }
    if !got(&received, "session/cancel") {
        return Err(format!(
            "at the limit of {limit_s} s ({:.3} s after the driver's start) the stand-in engine had no cancel: the limit did \
             not fire at its moment",
            at.as_secs_f64()
        ));
    }

    let end = match end {
        Some(end) => end,
        None => driver.await,
    };
    ended_for_its_limit(&end.raw.watched)
}

/// The last look: the driver ended the run for its time limit and for nothing else.
fn ended_for_its_limit<T: std::fmt::Debug>(watched: &Watched<T>) -> Result<(), String> {
    if matches!(watched, Watched::TimedOut) {
        Ok(())
    } else {
        Err(format!(
            "the run did not end for its time limit: {watched:?}"
        ))
    }
}

/// The driver writes the cancel of a run's time limit when the limit has passed since its start, and not one tick sooner: the
/// stand-in engine holds the prompt, has no cancel one millisecond before the limit and has it at the limit, with the clock
/// still there. The first limit is the one `golden_deadline` gives its run; the second shows that the moment follows the plan.
#[tokio::test(start_paused = true)]
async fn b993_the_limit_writes_its_cancel_at_its_moment_and_not_one_tick_sooner() {
    for limit_s in [95, 3600] {
        let limit = Duration::from_secs(limit_s);
        assert_eq!(looks(limit, limit).await, Ok(()), "a limit of {limit_s} s");
    }
}

/// TRIGGER PRESENT for the test above: its two looks refuse a limit that fires at another moment. The plan's timeout stands in
/// for a driver whose limit is wrong: one tick and ten seconds too soon, one tick and ten seconds too late.
#[tokio::test(start_paused = true)]
async fn b993_the_looks_refuse_a_limit_one_tick_or_ten_seconds_from_its_moment() {
    let limit = Duration::from_secs(95);
    for sooner in [TICK, Duration::from_secs(10)] {
        let why = looks(limit - sooner, limit)
            .await
            .expect_err("a limit that fired too soon passed the looks");
        assert!(
            why.ends_with("the limit fired too soon"),
            "{sooner:?}: {why}"
        );
    }
    for later in [TICK, Duration::from_secs(10)] {
        let why = looks(limit + later, limit)
            .await
            .expect_err("a limit that fired too late passed the looks");
        assert!(
            why.ends_with("the limit did not fire at its moment"),
            "{later:?}: {why}"
        );
    }
}

/// TRIGGER PRESENT for the last look of the first test: it refuses a run that ended for a stall and a run that the engine
/// ended itself, each of which is another end than the time limit's.
#[test]
fn b993_the_last_look_refuses_a_run_that_did_not_end_for_its_time_limit() {
    assert_eq!(ended_for_its_limit(&Watched::<()>::TimedOut), Ok(()));
    for other in [
        Watched::Stalled {
            silent: Duration::from_secs(95),
        },
        Watched::Done(()),
    ] {
        let why = ended_for_its_limit(&other)
            .expect_err("a run that did not end for its time limit passed the last look");
        assert!(
            why.starts_with("the run did not end for its time limit: "),
            "{why}"
        );
    }
}
