//! Issue 1420 (the review of the fix of issue 1402): the op `pause-check` waits a pause in steps of at most `pause::STEP_S` seconds with
//! the run's check after each, for at most `pause::CALL_S` seconds a call, and answers the seconds still to wait (0 once the run starts
//! nothing more); and the cause the service gives a start that never ran is one short class of its error.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::goal::GoalStatus;
use harness_protocol::target::RunTarget;
use run_session::ops::{Op, StatesFailure, handle};
use run_session::pause::{CALL_S, STEP_S};
use run_session::slices::start_failure;
use serde_json::{Value, json};
use support::fakes::*;

fn seeded() -> Mem {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.seed(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
    );
    mem
}

/// One call of the op with the loop `next-slice` answered: session 3 follows after `pause_s` seconds.
async fn pause_check(mem: &Mem, pause_s: u32) -> Value {
    let op: Op = serde_json::from_value(json!({
        "op": "pause-check", "runId": RUN,
        "loop": {"slice": 3, "lost": 2, "empty": 0, "continue": true, "endReason": null, "pauseS": pause_s}
    }))
    .unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfix_a_call_waits_at_most_its_time_in_steps_and_answers_the_rest_with_the_loop() {
    let mem = seeded();
    let out = pause_check(&mem, 900).await;
    // 240 s of the pause in steps of 30 s; 660 s are left for the next call and the Wait state.
    assert_eq!((STEP_S, CALL_S), (30, 240));
    assert_eq!(out["pauseS"], json!(660), "{out}");
    assert_eq!((mem.now_ms() - T0) / 1000, 240, "the call waited its time");
    // The loop goes on as next-slice decided it.
    assert_eq!(
        (
            out["slice"].clone(),
            out["lost"].clone(),
            out["continue"].clone()
        ),
        (json!(3), json!(2), json!(true)),
        "{out}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfix_a_call_leaves_the_last_step_to_the_wait_state() {
    let mem = seeded();
    // 60 s: one step of 30 s here, the last 30 s in `Pause`.
    let out = pause_check(&mem, 60).await;
    assert_eq!(out["pauseS"], json!(30), "{out}");
    assert_eq!((mem.now_ms() - T0) / 1000, 30);
    // 45 s: a step of 15 s, so that 30 s are left.
    let mem = seeded();
    assert_eq!(pause_check(&mem, 45).await["pauseS"], json!(30));
    assert_eq!((mem.now_ms() - T0) / 1000, 15);
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfix_a_recorded_cancel_answers_no_pause_left_after_one_step() {
    let mem = seeded();
    mem.cancel_at_clock(T0 + 20_000, "2026-12-16T14:20:00Z");
    let out = pause_check(&mem, 900).await;
    assert_eq!(out["pauseS"], json!(0), "{out}");
    assert_eq!(
        (mem.now_ms() - T0) / 1000,
        30,
        "the cancel is seen after the step it landed in"
    );
    assert_eq!(
        out["continue"],
        json!(true),
        "the next start refuses the cancelled run"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfix_a_discarded_run_answers_no_pause_left_after_one_step() {
    let mem = seeded();
    // The discard lands after the first read of the Run item (that read still sees the run active).
    mem.flip_run_after_reads(1, GoalStatus::Cleared);
    let out = pause_check(&mem, 900).await;
    assert_eq!(out["pauseS"], json!(0), "{out}");
    assert_eq!(
        (mem.now_ms() - T0) / 1000,
        30,
        "one step, then the discard is seen"
    );
}

fn failure(error: &str, message: &str) -> StatesFailure {
    StatesFailure {
        error: Some(error.into()),
        cause: Some(json!({"errorMessage": message, "errorType": error}).to_string()),
    }
}

#[test]
fn d1402fixfix_the_cause_of_a_start_that_never_ran_is_one_class_of_its_error() {
    let vcpu = failure(
        "RunSessionUnavailable",
        "InvokeAgentRuntime: service error: RuntimeClientError: Failed to launch EC2 instance: You have requested more vCPU capacity \
         than your current vCPU limit of 1152 allows",
    );
    assert_eq!(start_failure(Some(&vcpu)), "no EC2 capacity or vCPU limit");
    let capacity = failure(
        "RunSessionUnavailable",
        "Insufficient EC2 capacity in us-west-2b",
    );
    assert_eq!(
        start_failure(Some(&capacity)),
        "no EC2 capacity or vCPU limit"
    );
    let throttled = failure(
        "RunSessionUnavailable",
        "Received error (429) from runtime: throttled",
    );
    assert_eq!(start_failure(Some(&throttled)), "throttled");
    let other = failure("RunSessionUnavailable", "KMS is not answering");
    assert_eq!(start_failure(Some(&other)), "session start failed");
    assert_eq!(start_failure(None), "session start failed");
}
