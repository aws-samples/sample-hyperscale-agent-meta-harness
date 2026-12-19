//! Issue 1420, the review of run D1402fixfix: the pause before a new session holds no Lambda, and a cancel ends it at once.
//!
//! * The run machine waits a pause in `PauseCheck`, a `lambda:invoke.waitForTaskToken` task whose timeout is the pause
//!   (`TimeoutSecondsPath: $.loop.pauseS`). Its function, the op `pause-wait`, only stores the task token and the pause id (the session the
//!   pause comes before) on the Run item and returns. `States.Timeout` is the normal end of the pause; the run then goes on to its next start.
//! * The writer stores the token only while the run is active and no cancel is recorded; otherwise it raises `RunSessionCancelled`, which
//!   ends the pause at once. control-api's cancel ends a stored pause with the same error. The next start reads the cancel flag, as it
//!   always did, so a lost signal only delays a cancel.
//! * Each retry of the task issues a new token, and the writer overwrites the stored one. Any other failure of the task leaves the pause to
//!   the Wait state `Pause`, which waits it whole and holds no Lambda either.
//! * Finding 1: the words of an EC2 vCPU limit read as no EC2 capacity, both in the reason of a blocked run and in the cause of a start that
//!   never ran.
//!
//! The real `statemachines/direct.asl.json` is walked over the in-memory ports. The fake clock moves only by what a session takes and by the
//! pause states, so a run-session call that waits shows as clock time inside a call.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::gateway::GatewayRequest;
use delivery::packager::PackageRequest;
use delivery::validator::ValidateRequest;
use harness_protocol::direct::{DirectOutcome, s3};
use harness_protocol::goal::GoalStatus;
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::finalize::{CAPACITY_REASON, blocked_reason};
use run_session::ops::{Op, StatesFailure, handle};
use run_session::slices::start_failure;
use serde_json::{Value, json};
use std::collections::VecDeque;
use support::asl::{Lambdas, Wait, Walked, direct_definition, walk};
use support::fakes::*;

/// The time control-api writes for the keep-the-work cancel.
const CANCEL_AT: &str = "2026-12-17T08:30:00Z";
/// The short session limit of a live proof (`HAMH_SLICE_DEADLINE_S`).
const SLICE_S: u32 = 600;
/// The words AgentCore gave a start on an account at its vCPU limit.
const VCPU: &str = "InvokeAgentRuntime: service error: RuntimeClientError: Failed to launch EC2 instance: You have requested more vCPU \
                    capacity than your current vCPU limit of 1152 allows";

fn sha(c: char) -> String {
    c.to_string().repeat(40)
}

/// One run-session call as the machine made it: the op, the clock when it was asked and when it answered.
#[derive(Clone, Debug)]
struct Call {
    op: String,
    began_ms: u64,
    ended_ms: u64,
}

struct World {
    mem: Mem,
    /// How the sessions that are invoked end: a hand-over at their deadline at this head.
    handoffs: VecDeque<String>,
    builder: tokio::runtime::Handle,
    calls: Vec<Call>,
    /// The seconds the clock moved in the pause states (the Wait state and the wait of a callback task).
    slept_s: u64,
    /// The pause (seconds) in whose middle the user's keep-the-work cancel is recorded, once.
    cancel_in_pause: Option<u64>,
    /// The clock (ms) at which that cancel was recorded.
    cancel_ms: Option<u64>,
    /// control-api ended the pause with the token the Run item held: the token.
    signalled: Option<String>,
    /// The tokens of every wait of `PauseCheck`, in order.
    pause_tokens: Vec<String>,
    /// The next calls of `pause-wait` fail as Lambda's throttle does, before the function runs.
    throttle_pause_writes: u32,
    /// The clock (ms) when the machine asked `plan-delivery` first: the loop had ended.
    plan_at: Option<u64>,
}

impl World {
    fn new(mem: &Mem, handoffs: Vec<String>) -> World {
        World {
            mem: mem.clone(),
            handoffs: handoffs.into(),
            builder: tokio::runtime::Handle::current(),
            calls: vec![],
            slept_s: 0,
            cancel_in_pause: None,
            cancel_ms: None,
            signalled: None,
            pause_tokens: vec![],
            throttle_pause_writes: 0,
            plan_at: None,
        }
    }

    fn ops(&self) -> Vec<&str> {
        self.calls.iter().map(|c| c.op.as_str()).collect()
    }
}

fn summary_n(n: u32, head: &str) -> harness_protocol::direct::DirectSummary {
    let mut v = serde_json::to_value(summary(
        DirectOutcome::StoppedTimeout,
        Some("Worked on pct(a, b)."),
        true,
    ))
    .unwrap();
    v["turn"] = json!(n);
    v["git"]["headSha"] = json!(head);
    v["git"]["bundleUri"] = json!(format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, n)));
    serde_json::from_value(v).unwrap()
}

impl Lambdas for World {
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)> {
        match function {
            "run-session" => {
                let name = payload["op"].as_str().unwrap_or_default().to_string();
                if name == "pause-wait" && self.throttle_pause_writes > 0 {
                    self.throttle_pause_writes -= 1;
                    return Err((
                        "Lambda.TooManyRequestsException".into(),
                        "Rate Exceeded.".into(),
                    ));
                }
                let op: Op = serde_json::from_value(payload)
                    .map_err(|e| ("RunSessionInvalid".to_string(), e.to_string()))?;
                if matches!(op, Op::PlanDelivery { .. }) && self.plan_at.is_none() {
                    self.plan_at = Some(self.mem.now_ms());
                }
                let deps = self.mem.deps();
                let h = self.builder.clone();
                let began_ms = self.mem.now_ms();
                let answer = tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)));
                self.calls.push(Call {
                    op: name,
                    began_ms,
                    ended_ms: self.mem.now_ms(),
                });
                let answer = answer.map_err(|e| (e.error_type().to_string(), e.to_string()))?;
                // The cancel lands halfway through the pause `next-slice` just planned.
                if matches!(op, Op::NextSlice { .. })
                    && self.cancel_ms.is_none()
                    && let Some(pause) = self.cancel_in_pause
                    && answer["pauseS"].as_u64() == Some(pause)
                {
                    let at = self.mem.now_ms() + pause * 1000 / 2;
                    self.mem.cancel_at_clock(at, CANCEL_AT);
                    self.cancel_ms = Some(at);
                }
                Ok(answer)
            }
            "repo-gateway" => match serde_json::from_value::<GatewayRequest>(payload).unwrap() {
                GatewayRequest::Stage(_) => Ok(staged()),
                other => panic!("an s3-only run asked the gateway for {other:?}"),
            },
            "bundle-validator" => {
                serde_json::from_value::<ValidateRequest>(payload).unwrap();
                Ok(json!({"pass": true, "violations": []}))
            }
            "packager" => {
                let req: PackageRequest = serde_json::from_value(payload).unwrap();
                Ok(
                    json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096, "prUrl": req.pr_url}),
                )
            }
            other => panic!("unknown function {other}"),
        }
    }

    fn event(&mut self, function: &str, payload: Value) -> Result<(), (String, String)> {
        assert_eq!(function, "run-session");
        let op: Op = serde_json::from_value(payload).unwrap();
        let deps = self.mem.deps();
        let h = self.builder.clone();
        let _ = tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)));
        Ok(())
    }

    fn wait(&mut self, _function: &str, _token: &str) -> Wait {
        let bodies = self.mem.invocations();
        let body = bodies.last().expect("start-session invoked the runtime");
        let n = u32::try_from(body["turn"].as_u64().unwrap()).unwrap();
        let engine_s = body["timeoutS"].as_u64().unwrap();
        let head = self
            .handoffs
            .pop_front()
            .unwrap_or_else(|| panic!("the script has no end for session {n}"));
        self.mem
            .set_now_ms(self.mem.now_ms() + (engine_s + 120) * 1000);
        self.mem.put_bundle_t(n);
        self.mem.put_summary_t(n, &summary_n(n, &head));
        Wait::Success(json!({
            "summary": "Worked on pct(a, b).", "runId": RUN, "agentId": "direct", "turn": n,
            "finishReason": "stopped_timeout", "outcome": "completed", "handoff": true,
            "bundleUri": format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, n)), "lastCommitSha": head,
        }))
    }

    /// The wait of the pause task: control-api ends it when the cancel lands inside it, with the token the Run item holds; otherwise no
    /// one sends the callback and the task times out after the pause.
    fn wait_timed(&mut self, _function: &str, token: &str, seconds: u64) -> Wait {
        self.pause_tokens.push(token.to_string());
        let now = self.mem.now_ms();
        if let Some(at) = self.cancel_ms
            && self.signalled.is_none()
            && at > now
            && at <= now + seconds * 1000
        {
            self.mem.set_now_ms(at);
            self.slept_s += (at - now) / 1000;
            self.mem.set_cancel(CANCEL_AT);
            let stored = serde_json::to_value(self.mem.run()).unwrap()["pauseWait"]["taskToken"]
                .as_str()
                .map(str::to_string);
            if stored.as_deref() == Some(token) {
                self.signalled = Some(token.to_string());
                return Wait::Fail(
                    "RunSessionCancelled".into(),
                    "the run was cancelled; the pause before its next session ends now".into(),
                );
            }
            self.mem.set_now_ms(now + seconds * 1000);
            self.slept_s += seconds - (at - now) / 1000;
            return Wait::Timeout;
        }
        self.sleep(seconds);
        Wait::Timeout
    }

    fn sleep(&mut self, seconds: u64) {
        self.slept_s += seconds;
        self.mem.set_now_ms(self.mem.now_ms() + seconds * 1000);
    }
}

/// An s3-only run of `max_run_s` in all, on a stage whose sessions last 600 s.
fn seeded(max_run_s: u32) -> Mem {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.set_slice_deadline(SLICE_S);
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"maxRunS": max_run_s}),
    );
    mem
}

fn vcpu() -> RunSessionError {
    RunSessionError::Unavailable(VCPU.into())
}

fn throttle() -> RunSessionError {
    RunSessionError::Unavailable("Received error (429) from runtime: throttled".into())
}

/// The next `n` calls of the fake runtime fail with `e`.
fn fail_invokes(mem: &Mem, n: usize, e: &RunSessionError) {
    for _ in 0..n {
        mem.fail("invoke", e.clone());
    }
}

fn count(out: &Walked, state: &str) -> usize {
    out.trace.iter().filter(|s| s.as_str() == state).count()
}

fn pause_wait(mem: &Mem) -> Value {
    serde_json::to_value(mem.run()).unwrap()["pauseWait"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfixfix_a_pause_holds_no_lambda_while_it_waits() {
    // Every start meets the vCPU limit: the run waits 30, 60, 120 ... 900 s between its starts until its time is used.
    let mem = seeded(6_000);
    fail_invokes(&mem, 10_000, &vcpu());
    let mut w = World::new(&mem, vec![]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert!(
        out.pauses.contains(&900),
        "TRIGGER PRESENT: the run waited the longest pause: {:?}",
        out.pauses
    );
    // No run-session call lasts while the run waits: the clock moves in the pause states alone.
    let longest = w
        .calls
        .iter()
        .max_by_key(|c| c.ended_ms - c.began_ms)
        .unwrap();
    assert_eq!(
        longest.ended_ms - longest.began_ms,
        0,
        "the call {} held a Lambda for {} s",
        longest.op,
        (longest.ended_ms - longest.began_ms) / 1000
    );
    assert!(
        !w.ops().contains(&"pause-check"),
        "no Lambda waits a part of the pause: {:?}",
        w.ops()
    );
    // Each pause is one callback task that stores its token and times out after the pause, and the clock moved by every pause in full.
    let paused: Vec<u64> = out.pauses.iter().copied().filter(|p| *p > 0).collect();
    assert_eq!(count(&out, "PauseCheck"), paused.len(), "{:?}", out.trace);
    assert_eq!(w.pause_tokens.len(), paused.len());
    assert_eq!(
        w.ops().iter().filter(|o| **o == "pause-wait").count(),
        paused.len()
    );
    assert!(
        out.waits.is_empty(),
        "no pause fell back to the Wait state: {:?}",
        out.waits
    );
    assert_eq!(w.slept_s, paused.iter().sum::<u64>());
    // The start that followed each pause took its pause off the Run item.
    assert_eq!(pause_wait(&mem), Value::Null, "{}", pause_wait(&mem));
    assert_eq!(mem.run().status, GoalStatus::Blocked, "nothing was saved");
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfixfix_a_cancel_in_the_middle_of_a_900_s_pause_ends_it_at_once() {
    let mem = seeded(20_000);
    mem.pass("invoke");
    fail_invokes(&mem, 10_000, &throttle());
    let mut w = World::new(&mem, vec![sha('a')]);
    w.cancel_in_pause = Some(900);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    let cancel_ms = w
        .cancel_ms
        .expect("TRIGGER PRESENT: the run reached a pause of 900 s");
    let plan_ms = w.plan_at.expect("the run went on to its delivery");
    assert!(
        plan_ms - cancel_ms < 1_000,
        "the run ended {} s after the cancel, not at once",
        (plan_ms - cancel_ms) / 1000
    );
    assert_eq!(
        w.signalled.as_deref(),
        w.pause_tokens.last().map(String::as_str),
        "control-api ended the pause with the token of its wait"
    );
    assert!(
        out.caught
            .contains(&("PauseCheck".to_string(), "RunSessionCancelled".to_string())),
        "{:?}",
        out.caught
    );
    assert_eq!(
        mem.invocations().len(),
        1,
        "only session 1 was ever invoked"
    );
    assert_eq!(mem.run().status, GoalStatus::Complete);
    let completed = mem.events().pop().unwrap().1;
    assert!(
        completed["label"]
            .as_str()
            .unwrap_or_default()
            .starts_with("Cline stopped: the harness ended the run (you stopped it at "),
        "the end names the cancel: {completed}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfixfix_a_retried_pause_task_stores_its_new_token_and_a_cancel_ends_it() {
    // The first two calls of the writer are throttled by Lambda: the task is tried again, each try with a new token.
    let mem = seeded(20_000);
    mem.pass("invoke");
    fail_invokes(&mem, 10_000, &throttle());
    let mut w = World::new(&mem, vec![sha('a')]);
    w.throttle_pause_writes = 2;
    w.cancel_in_pause = Some(30);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert!(
        out.retries.contains(&("PauseCheck".to_string(), 2)),
        "the throttled task was tried again: {:?}",
        out.retries
    );
    assert!(
        w.signalled.is_some(),
        "the cancel found the token of the try that waits: {:?}",
        w.pause_tokens
    );
    let plan_ms = w.plan_at.unwrap();
    assert!(plan_ms - w.cancel_ms.unwrap() < 1_000);
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfixfix_a_pause_whose_token_cannot_be_stored_is_waited_whole_by_the_wait_state() {
    let mem = seeded(6_000);
    fail_invokes(&mem, 10_000, &vcpu());
    // Issue 1420, ruling 4 of the fourth round of review: the task tries a store failure again (three more tries), so the store of the
    // first pause fails on every try.
    for _ in 0..4 {
        mem.fail(
            "set_pause_wait",
            RunSessionError::Unavailable("the table is throttled".into()),
        );
    }
    let mut w = World::new(&mem, vec![]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(
        out.caught.iter().find(|(state, _)| state == "PauseCheck"),
        Some(&(
            "PauseCheck".to_string(),
            "RunSessionUnavailable".to_string()
        )),
        "{:?}",
        out.caught
    );
    assert_eq!(
        out.waits.first(),
        Some(&("Pause".to_string(), 30)),
        "the Wait state waited the whole first pause: {:?}",
        out.waits
    );
    let paused: u64 = out.pauses.iter().sum();
    assert_eq!(w.slept_s, paused, "every pause was waited in full");
}

/// Issue 1420, the fourth round of review (ruling 4): a store failure of the writer (`RunSessionUnavailable`: the table throttled or
/// answered 5xx) is tried again by the task's Retry, each try with a new token, before the pause falls to the Wait state. Here the
/// first two writes fail; the third stores its token, and a cancel in the middle of the pause ends it at once.
#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfixfixfix_a_pause_whose_store_failed_is_tried_again_and_a_cancel_ends_it() {
    let mem = seeded(20_000);
    mem.pass("invoke");
    fail_invokes(&mem, 10_000, &throttle());
    for _ in 0..2 {
        mem.fail(
            "set_pause_wait",
            RunSessionError::Unavailable("the table is throttled".into()),
        );
    }
    let mut w = World::new(&mem, vec![sha('a')]);
    w.cancel_in_pause = Some(30);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert!(
        out.retries.contains(&("PauseCheck".to_string(), 2)),
        "the writer whose store failed was tried again: {:?}",
        out.retries
    );
    assert!(
        !out.caught.contains(&(
            "PauseCheck".to_string(),
            "RunSessionUnavailable".to_string()
        )),
        "the store failure fell to Pause: {:?}",
        out.caught
    );
    // Session 1 was invoked and handed over, so its next start passes `Pause` with 0 s; no pause above 0 s fell back to it.
    assert!(
        out.waits.iter().all(|(_, s)| *s == 0),
        "a pause fell back to the Wait state: {:?}",
        out.waits
    );
    assert_eq!(w.pause_tokens.len(), 1, "only the stored try waits");
    assert_eq!(
        w.signalled.as_deref(),
        w.pause_tokens.last().map(String::as_str),
        "the cancel found the token of the try that stored it"
    );
    let plan_ms = w.plan_at.expect("the run went on to its delivery");
    assert!(
        plan_ms - w.cancel_ms.unwrap() < 1_000,
        "the run ended {} s after the cancel, not at once",
        (plan_ms - w.cancel_ms.unwrap()) / 1000
    );
}

/// The op `pause-wait` as the machine sends it: the run's next session is 3, after `pause_s` seconds.
fn pause_wait_op(token: &str, pause_s: u32) -> Op {
    serde_json::from_value(json!({
        "op": "pause-wait", "runId": RUN, "taskToken": token,
        "loop": {"slice": 3, "lost": 2, "empty": 0, "continue": true, "endReason": null, "pauseS": pause_s}
    }))
    .expect("the op pause-wait")
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfixfix_the_writer_stores_the_token_and_the_pause_id_and_returns_at_once() {
    let mem = seeded(8_000);
    let before = mem.now_ms();
    handle(&mem.deps(), &pause_wait_op("token-a", 120))
        .await
        .unwrap();
    assert_eq!(mem.now_ms(), before, "the writer does not wait");
    let stored = pause_wait(&mem);
    assert_eq!(stored["session"], json!(3), "{stored}");
    assert_eq!(stored["taskToken"], json!("token-a"), "{stored}");
    let ends =
        harness_protocol::common::parse_utc_unix(stored["endsAt"].as_str().unwrap()).unwrap();
    assert_eq!(
        u64::try_from(ends).unwrap(),
        before / 1000 + 120,
        "{stored}"
    );
    // A retry of the same pause gets a new token, which replaces the stored one.
    handle(&mem.deps(), &pause_wait_op("token-b", 120))
        .await
        .unwrap();
    assert_eq!(pause_wait(&mem)["taskToken"], json!("token-b"));
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfixfix_the_writer_of_a_cancelled_run_stores_nothing_and_ends_the_pause_with_the_cancel_error()
 {
    let mem = seeded(8_000);
    mem.set_cancel(CANCEL_AT);
    let e = handle(&mem.deps(), &pause_wait_op("token-a", 120))
        .await
        .unwrap_err();
    assert_eq!(e.error_type(), "RunSessionCancelled", "{e}");
    assert_eq!(pause_wait(&mem), Value::Null);
    // A run that is no longer active (a discard) gets the same answer.
    let mem = seeded(8_000);
    mem.set_run_status_raw(GoalStatus::Cleared);
    let e = handle(&mem.deps(), &pause_wait_op("token-a", 120))
        .await
        .unwrap_err();
    assert_eq!(e.error_type(), "RunSessionCancelled", "{e}");
    assert_eq!(pause_wait(&mem), Value::Null);
}

fn lambda_failure(message: &str) -> Value {
    json!({
        "Error": "RunSessionUnavailable",
        "Cause": json!({"errorType": "RunSessionUnavailable", "errorMessage": message}).to_string()
    })
}

fn start(message: &str) -> StatesFailure {
    StatesFailure {
        error: Some("RunSessionUnavailable".into()),
        cause: Some(
            json!({"errorMessage": message, "errorType": "RunSessionUnavailable"}).to_string(),
        ),
    }
}

/// Finding 1: the EC2 code of the limit, with no space in it.
const VCPU_CODE: &str = "CreateCapacityProviderSession: VcpuLimitExceeded";

#[test]
fn d1402fixfixfix_the_ec2_vcpu_code_reads_as_no_ec2_capacity() {
    let reason = blocked_reason(&json!({"failure": lambda_failure(VCPU_CODE)}));
    assert!(reason.starts_with(CAPACITY_REASON), "{reason}");
    assert_eq!(
        start_failure(Some(&start(VCPU_CODE))),
        "no EC2 capacity or vCPU limit"
    );
    // A blocked run whose last start met the limit, with nothing saved, reads the plain sentences first.
    let state = json!({"session": {"failure": lambda_failure(VCPU_CODE)}, "plan": {"result": {"reason": "nothing was delivered"}}});
    assert!(blocked_reason(&state).starts_with(CAPACITY_REASON));
}

#[test]
fn d1402fixfixfix_the_words_vcpu_limit_read_as_no_ec2_capacity() {
    let said = "the account is at its vCPU limit";
    let reason = blocked_reason(&json!({"failure": lambda_failure(said)}));
    assert!(reason.starts_with(CAPACITY_REASON), "{reason}");
    assert_eq!(
        start_failure(Some(&start(said))),
        "no EC2 capacity or vCPU limit"
    );
}

#[test]
fn d1402fixfixfix_a_request_for_more_vcpu_capacity_reads_as_no_ec2_capacity() {
    let said = "You have requested more vCPU capacity than this account allows";
    let reason = blocked_reason(&json!({"failure": lambda_failure(said)}));
    assert!(reason.starts_with(CAPACITY_REASON), "{reason}");
    assert!(
        reason.ends_with(&format!("The service said: {said}")),
        "{reason}"
    );
    assert_eq!(
        start_failure(Some(&start(said))),
        "no EC2 capacity or vCPU limit"
    );
}

/// Review of this change: a start that ended its pause takes the pause off the Run item at once, before anything else of the start can
/// fail. A start that failed early (here the Turn item cannot be written) leaves no stale `pauseWait`, which the run's row would read as a
/// pause still running while the run decides about its next session.
#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfixfix_a_start_that_fails_early_still_takes_its_pause_off_the_run_item() {
    let mem = seeded(8_000);
    handle(&mem.deps(), &pause_wait_op("token-a", 120))
        .await
        .unwrap();
    assert_eq!(
        pause_wait(&mem)["session"],
        json!(3),
        "TRIGGER PRESENT: the pause before session 3 is stored"
    );
    mem.fail(
        "create_turn",
        RunSessionError::Unavailable("the table is throttled".into()),
    );
    let start: Op = serde_json::from_value(json!({
        "op": "start-session", "runId": RUN, "taskToken": "token-s", "staged": staged(), "slice": 1
    }))
    .unwrap();
    // Session 1 is not the session the pause comes before: its pause stays.
    let _ = handle(&mem.deps(), &start).await;
    assert_eq!(
        pause_wait(&mem)["session"],
        json!(3),
        "another session's pause stays"
    );
    assert_eq!(
        mem.pause_clears(),
        0,
        "no write for another session's pause"
    );
    // The pause before session 1 is removed by the start of session 1, even when that start then fails.
    let mem = seeded(8_000);
    let first: Op = serde_json::from_value(json!({
        "op": "pause-wait", "runId": RUN, "taskToken": "token-a",
        "loop": {"slice": 1, "lost": 0, "empty": 0, "continue": true, "endReason": null, "pauseS": 30}
    }))
    .unwrap();
    handle(&mem.deps(), &first).await.unwrap();
    mem.fail(
        "create_turn",
        RunSessionError::Unavailable("the table is throttled".into()),
    );
    let e = handle(&mem.deps(), &start).await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
    assert_eq!(pause_wait(&mem), Value::Null, "{}", pause_wait(&mem));
    assert_eq!(mem.pause_clears(), 1);
}
