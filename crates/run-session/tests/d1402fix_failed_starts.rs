//! Review of issue 1402, finding 1: a start that fails the same way every time must not restart the run with no pause until `MAX_SLICES`.
//!
//! * A start the service refuses before any invoke (the slice's Turn item has no `invokedAt`, the failure is `RunSessionInvalid`) is a
//!   refused start: the run ends at once, as the compute refusal of issue 1206 does, with the refusal's own words, and it delivers what the
//!   loop left.
//! * Every other slice that never ran (a throttle, a service error of the start) and every failed restore is followed by a new session only
//!   after a pause: 30 s after the first such slice, doubling each time, at most 900 s. The pause counts against the run's time, so the
//!   run ends on time. A slice whose session was invoked resets the pause, and an invoked session that was lost restarts at once.
//!
//! The real `statemachines/direct.asl.json` is walked over the in-memory ports; the fake clock moves by what each session takes and by
//! every pause of the machine's Wait state.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::gateway::GatewayRequest;
use delivery::packager::PackageRequest;
use delivery::validator::ValidateRequest;
use harness_protocol::direct::{DirectOutcome, MAX_SLICES, s3};
use harness_protocol::goal::GoalStatus;
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use std::collections::VecDeque;
use support::asl::{Lambdas, Wait, Walked, direct_definition, walk};
use support::fakes::*;

/// The time control-api writes for a keep-the-work cancel (the fake records it at a time of the clock).
const CANCEL_AT: &str = "2026-12-16T14:20:00Z";
/// The short session limit of a live proof (`HAMH_SLICE_DEADLINE_S`).
const SLICE_S: u32 = 600;
/// The words of a runtime that refused the invocation itself, as AgentCore reports a 4xx.
const REFUSAL: &str =
    "Received error (400) from runtime: the invocation names a member this worker does not read";

fn sha(c: char) -> String {
    c.to_string().repeat(40)
}

/// How the scripted worker ends a session that was invoked.
#[derive(Clone, Debug)]
enum Ends {
    /// The session's deadline with time left: it hands over at `head`.
    Handoff(String),
    /// Reported done at `head`.
    Done(String),
    /// The heartbeat stops after a copy at `head` was saved.
    Lost(String),
    /// The new session could not restore the work: a minute of the run's time.
    SetupFailed,
    /// Issue 1504: the session checked out the base and ended before the prompt (the scan of the attached files found a line).
    StoppedBeforeThePrompt,
}

struct World {
    mem: Mem,
    script: VecDeque<Ends>,
    builder: tokio::runtime::Handle,
    /// Issue 1420: the pause (seconds) in whose middle the user's keep-the-work cancel is recorded, once.
    cancel_in_pause: Option<u64>,
    /// The clock (ms) at which that cancel was recorded.
    cancel_ms: Option<u64>,
    /// The clock (ms) when the machine asked `plan-delivery` first: the loop had ended.
    plan_at: Option<u64>,
}

impl World {
    fn new(mem: &Mem, script: Vec<Ends>) -> World {
        World {
            mem: mem.clone(),
            script: script.into(),
            builder: tokio::runtime::Handle::current(),
            cancel_in_pause: None,
            cancel_ms: None,
            plan_at: None,
        }
    }
}

fn summary_n(
    n: u32,
    outcome: DirectOutcome,
    head: &str,
) -> harness_protocol::direct::DirectSummary {
    let mut v = serde_json::to_value(summary(outcome, Some("Worked on pct(a, b)."), true)).unwrap();
    v["turn"] = json!(n);
    v["git"]["headSha"] = json!(head);
    v["git"]["bundleUri"] = json!(format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, n)));
    serde_json::from_value(v).unwrap()
}

fn turn_complete(n: u32, finish: &str, head: &str, handoff: bool) -> Value {
    let mut v = json!({
        "summary": "Worked on pct(a, b).", "runId": RUN, "agentId": "direct", "turn": n,
        "finishReason": finish, "outcome": "completed",
        "bundleUri": format!("s3://{BUCKET}/{}", s3::bundle_key_t(RUN, n)), "lastCommitSha": head,
    });
    if handoff {
        v["handoff"] = json!(true);
    }
    v
}

impl Lambdas for World {
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)> {
        match function {
            "run-session" => {
                let op: Op = serde_json::from_value(payload)
                    .map_err(|e| ("RunSessionInvalid".to_string(), e.to_string()))?;
                if matches!(op, Op::PlanDelivery { .. }) && self.plan_at.is_none() {
                    self.plan_at = Some(self.mem.now_ms());
                }
                let deps = self.mem.deps();
                let h = self.builder.clone();
                let answer = tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)))
                    .map_err(|e| (e.error_type().to_string(), e.to_string()))?;
                // Issue 1420: the cancel lands halfway through the pause `next-slice` just planned.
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
        let now = self.mem.now_ms();
        match self
            .script
            .pop_front()
            .unwrap_or_else(|| panic!("the script has no end for session {n}"))
        {
            Ends::Handoff(head) => {
                self.mem.set_now_ms(now + (engine_s + 120) * 1000);
                self.mem.put_bundle_t(n);
                self.mem
                    .put_summary_t(n, &summary_n(n, DirectOutcome::StoppedTimeout, &head));
                Wait::Success(turn_complete(n, "stopped_timeout", &head, true))
            }
            Ends::Done(head) => {
                self.mem.set_now_ms(now + 300_000);
                self.mem.put_bundle_t(n);
                self.mem
                    .put_summary_t(n, &summary_n(n, DirectOutcome::ReportedDone, &head));
                Wait::Success(turn_complete(n, "end_turn", &head, false))
            }
            Ends::Lost(head) => {
                self.mem.set_now_ms(now + (engine_s + 600) * 1000);
                self.mem.put_snapshot_t(n, &head);
                Wait::HeartbeatTimeout
            }
            Ends::StoppedBeforeThePrompt => {
                self.mem.set_now_ms(now + 60_000);
                self.mem.put_bundle_t(n);
                let mut s = summary_n(n, DirectOutcome::StoppedSetupFailed, BASE);
                s.git.files_changed = 0;
                self.mem.put_summary_t(n, &s);
                Wait::Success(turn_complete(n, "stopped_setup_failed", BASE, false))
            }
            Ends::SetupFailed => {
                self.mem.set_now_ms(now + 60_000);
                let mut s = summary_n(n, DirectOutcome::StoppedSetupFailed, &sha('0'));
                s.git.bundle_uri = None;
                s.git.head_sha = None;
                self.mem.put_summary_t(n, &s);
                let mut v = turn_complete(n, "stopped_setup_failed", &sha('0'), false);
                v.as_object_mut().unwrap().remove("bundleUri");
                v.as_object_mut().unwrap().remove("lastCommitSha");
                Wait::Success(v)
            }
        }
    }

    fn sleep(&mut self, seconds: u64) {
        self.mem.set_now_ms(self.mem.now_ms() + seconds * 1000);
    }

    /// Issue 1420 (the review of run D1402fixfix): the pause is a callback task. When the cancel lands inside it, control-api records the
    /// flag and ends the wait of the token the Run item holds with `RunSessionCancelled`; otherwise the task times out after the pause.
    fn wait_timed(&mut self, _function: &str, token: &str, seconds: u64) -> Wait {
        let now = self.mem.now_ms();
        match self.cancel_ms {
            Some(at) if at > now && at <= now + seconds * 1000 => {
                self.mem.set_now_ms(at);
                self.mem.set_cancel(CANCEL_AT);
                let stored =
                    serde_json::to_value(self.mem.run()).unwrap()["pauseWait"]["taskToken"]
                        .as_str()
                        .map(str::to_string);
                assert_eq!(stored.as_deref(), Some(token), "the token of this wait");
                Wait::Fail("RunSessionCancelled".into(), "the run was cancelled".into())
            }
            _ => {
                self.sleep(seconds);
                Wait::Timeout
            }
        }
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

fn count(out: &Walked, state: &str) -> usize {
    out.trace.iter().filter(|s| s.as_str() == state).count()
}

/// The seconds of every pause the machine waited, in order: the pause each decision to go on asked for (issue 1420: the machine waits
/// one pause through `PauseCheck` and `Pause`, so the Wait states alone no longer show it; the clock checks below show the time).
fn pauses(out: &Walked) -> Vec<u64> {
    out.pauses.clone()
}

/// The pause after the k-th slice in a row that never ran or could not restore the work (the first is 1).
fn pause_after(k: u32) -> u64 {
    (30u64 << (k - 1).min(10)).min(900)
}

/// The next `n` calls of the fake runtime fail with `e`.
fn fail_invokes(mem: &Mem, n: usize, e: &RunSessionError) {
    for _ in 0..n {
        mem.fail("invoke", e.clone());
    }
}

fn throttle() -> RunSessionError {
    RunSessionError::Unavailable("Received error (429) from runtime: throttled".into())
}

fn session_lost_events(mem: &Mem) -> Vec<Value> {
    mem.events()
        .into_iter()
        .filter(|(t, v)| t == "run.waiting" && v["kind"] == "session-lost")
        .map(|(_, v)| v)
        .collect()
}

fn goal_blocked_reason(mem: &Mem) -> String {
    mem.events()
        .into_iter()
        .find(|(t, _)| t == "goal.blocked")
        .unwrap_or_else(|| panic!("a goal.blocked event: {:?}", mem.event_types()))
        .1["reason"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fix_a_start_refused_before_any_invoke_ends_the_run_at_once_with_the_refusal_words() {
    // Session 1 runs and hands over. The runtime itself refuses every invocation after it (a 4xx), so no record says session 2 was
    // invoked: the same start would be refused the same way, and the run ends at the first refusal.
    let mem = seeded(8_000);
    mem.pass("invoke");
    fail_invokes(&mem, 300, &RunSessionError::Invalid(REFUSAL.into()));
    let mut w = World::new(&mem, vec![Ends::Handoff(sha('a'))]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(
        count(&out, "StartSession"),
        2,
        "the refused start of session 2 is the last start: {:?}",
        out.trace
    );
    assert!(mem.turn_n(2).unwrap().invoked_at.is_none());
    assert!(mem.turn_n(3).is_none(), "no session 3 is started");
    assert_eq!(
        session_lost_events(&mem),
        Vec::<Value>::new(),
        "a refused start is no lost session"
    );
    // The run delivers the work session 1 left, and its end event carries the refusal's own words.
    assert_eq!(out.trace.last().map(String::as_str), Some("Delivered"));
    let completed = mem.events().pop().unwrap().1;
    // Review of the fix, finding B: session 1 ran, so the run is no start that failed before the prompt ("Cline did not start"): it is
    // the harness's own end of the run, and the label names it with the session whose start was refused.
    assert_eq!(completed["outcome"], json!("stopped_other"), "{completed}");
    assert!(
        completed["label"].as_str().unwrap_or_default().starts_with(
            "Cline stopped: the harness ended the run (the start of session 2 was refused"
        ),
        "{completed}"
    );
    assert!(
        completed["detail"]
            .as_str()
            .unwrap_or_default()
            .contains(REFUSAL),
        "{completed}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fix_a_first_start_refused_before_any_invoke_ends_blocked_with_the_refusal_words() {
    let mem = seeded(8_000);
    fail_invokes(&mem, 300, &RunSessionError::Invalid(REFUSAL.into()));
    let mut w = World::new(&mem, vec![]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(count(&out, "StartSession"), 1, "{:?}", out.trace);
    assert_eq!(session_lost_events(&mem), Vec::<Value>::new());
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    let reason = goal_blocked_reason(&mem);
    assert!(reason.contains(REFUSAL), "{reason}");
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fix_starts_that_never_ran_wait_a_growing_pause_and_the_run_ends_on_time() {
    // Every start fails before any invoke with an error a retry may change (a throttled runtime): the state retries it, catches it, and
    // the run goes on only after a pause, 30 s, then 60, 120 and so on up to 900.
    let total: u64 = 6_000;
    let mem = seeded(u32::try_from(total).unwrap());
    fail_invokes(&mem, 10_000, &throttle());
    let mut w = World::new(&mem, vec![]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert!(mem.invocations().is_empty(), "no session ever ran");
    let starts = count(&out, "StartSession");
    assert!(
        starts < usize::try_from(MAX_SLICES).unwrap(),
        "{starts} starts: the run looped to MAX_SLICES"
    );
    let want: Vec<u64> = (1..u32::try_from(starts).unwrap())
        .map(pause_after)
        .collect();
    assert_eq!(pauses(&out), want, "{:?}", out.trace);
    assert!(want.len() >= 7, "{want:?}");
    assert_eq!(want[..7], [30, 60, 120, 240, 480, 900, 900]);
    // The run ends because its time is used: what it waited fits its time, and one more pause would leave no session worth starting
    // (900 s of reserve and 600 s of engine time on this stage).
    let used_s = (mem.now_ms() - T0) / 1000;
    assert!(used_s <= total, "{used_s} s of {total}");
    assert!(
        used_s + 900 + 900 + 600 > total,
        "{used_s} s used: the run ended early"
    );
    assert_eq!(mem.run().status, GoalStatus::Blocked, "nothing was saved");
    let last = session_lost_events(&mem).pop().unwrap();
    assert_eq!(last["then"], json!("end"), "{last}");
    assert_eq!(last["endReason"], json!("time"), "{last}");
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fix_failed_restores_wait_a_growing_pause_and_the_run_ends_on_time() {
    let total: u64 = 8_000;
    let mem = seeded(u32::try_from(total).unwrap());
    let mut script = vec![Ends::Handoff(sha('a'))];
    script.extend(std::iter::repeat_n(Ends::SetupFailed, 40));
    let mut w = World::new(&mem, script);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    let starts = count(&out, "StartSession");
    assert!(starts < 40, "{starts} starts");
    // No pause after the hand-over; then one after each failed restore but the last.
    let mut want = vec![0];
    want.extend((1..u32::try_from(starts - 1).unwrap()).map(pause_after));
    assert_eq!(pauses(&out), want, "{:?}", out.trace);
    assert!(want.contains(&900), "the pause reached its most: {want:?}");
    let used_s = (mem.now_ms() - T0) / 1000;
    assert!(used_s <= total, "{used_s} s of {total}");
    assert!(
        used_s + 900 + 900 + 600 > total,
        "{used_s} s used: the run ended early"
    );
    let run = mem.run();
    assert_eq!(run.status, GoalStatus::Stalled);
    assert!(
        run.status_reason
            .as_deref()
            .unwrap_or_default()
            .starts_with("restore_failed: "),
        "{:?}",
        run.status_reason
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fix_an_invoked_session_that_was_lost_restarts_with_no_pause() {
    let mem = seeded(8_000);
    let mut w = World::new(
        &mem,
        vec![
            Ends::Lost(sha('a')),
            Ends::Lost(sha('b')),
            Ends::Done(sha('c')),
        ],
    );
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(count(&out, "StartSession"), 3, "{:?}", out.trace);
    assert_eq!(pauses(&out), [0, 0], "{:?}", out.trace);
    assert_eq!(mem.run().status, GoalStatus::Complete);
}

#[tokio::test(flavor = "multi_thread")]
async fn d1402fix_the_pause_resets_after_a_slice_whose_session_was_invoked() {
    // Session 1 never runs (seven throttled tries: the first and the six retries of the state), session 2 runs and is lost, session 3
    // never runs, session 4 reports done. The pause after session 3 is the first one again.
    let mem = seeded(8_000);
    fail_invokes(&mem, 7, &throttle());
    mem.pass("invoke");
    fail_invokes(&mem, 7, &throttle());
    let mut w = World::new(&mem, vec![Ends::Lost(sha('a')), Ends::Done(sha('b'))]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(count(&out, "StartSession"), 4, "{:?}", out.trace);
    assert_eq!(pauses(&out), [30, 0, 30], "{:?}", out.trace);
    assert_eq!(mem.run().status, GoalStatus::Complete);
}

/// Review of the fix, finding A: a run whose first session fails every time before its Turn item exists (here the encryption of its
/// task token is unavailable) still ends on time. The loop measures the time used from the Turn item of session 1; with no such item
/// it must count from the run's own first start, never from each `next-slice`'s own clock, or every pause is free and the run waits
/// 900 s at a time until `MAX_SLICES`.
#[tokio::test(flavor = "multi_thread")]
async fn d1402fix_starts_that_fail_before_any_turn_item_still_end_on_time() {
    let total: u64 = 6_000;
    let mem = seeded(u32::try_from(total).unwrap());
    for _ in 0..10_000 {
        mem.fail(
            "encrypt",
            RunSessionError::Unavailable("KMS is not answering".into()),
        );
    }
    let mut w = World::new(&mem, vec![]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert!(
        mem.turn_n(1).is_none(),
        "TRIGGER PRESENT: no Turn item was ever written"
    );
    let starts = count(&out, "StartSession");
    assert!(
        starts < usize::try_from(MAX_SLICES).unwrap(),
        "{starts} starts: the run looped to MAX_SLICES"
    );
    let used_s = (mem.now_ms() - T0) / 1000;
    assert!(used_s <= total, "{used_s} s used of a run of {total} s");
}

/// The live case of an Instances run whose stage account was at its vCPU limit: AgentCore could not launch the EC2 machine. The words are the ones the AgentCore adapter gives run-session (`AgentCoreSessions::invoke`, a
/// `RuntimeClientError` of the service, `RunSessionUnavailable`). No session was invoked, so the run waits the pause and starts the next
/// slice; it is never blocked for it while it has time left.
const VCPU_LIMIT: &str = "InvokeAgentRuntime: service error: RuntimeClientError: Failed to launch EC2 instance: You have requested more vCPU \
capacity than your current vCPU limit of 1152 allows for the instance bucket that the specified instance type belongs to.";

#[tokio::test(flavor = "multi_thread")]
async fn d1402fix_an_instances_start_at_the_vcpu_limit_waits_and_starts_the_next_slice() {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.set_slice_deadline(SLICE_S);
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"maxRunS": 8_000, "compute": {"mode": "instances"}}),
    );
    mem.instances_stage(run_session::compute::ComputePolicy::Microvm, Some(4));
    fail_invokes(&mem, 7, &RunSessionError::Unavailable(VCPU_LIMIT.into()));
    let mut w = World::new(&mem, vec![Ends::Done(sha('a'))]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert!(
        out.caught
            .iter()
            .any(|(state, error)| state == "StartSession" && error == "RunSessionUnavailable"),
        "TRIGGER PRESENT: the start met the limit: {:?}",
        out.caught
    );
    assert_eq!(count(&out, "StartSession"), 2, "{:?}", out.trace);
    assert_eq!(pauses(&out), [30], "the run waited the first pause");
    assert!(mem.turn_n(1).unwrap().invoked_at.is_none());
    assert!(mem.turn_n(2).unwrap().invoked_at.is_some(), "slice 2 ran");
    assert_eq!(
        mem.run().status,
        GoalStatus::Complete,
        "never blocked for it"
    );
    let word = mem
        .envelopes()
        .into_iter()
        .filter_map(|e| ham_core::lost_session::SessionLost::parse(&e))
        .next_back()
        .expect("the service's word about slice 1");
    assert_eq!((word.session, word.restart()), (1, Some(2)), "{word:?}");
    assert_eq!(word.cause, "no-result", "{word:?}");
    let said = word.sentence();
    eprintln!("WATCH-LINE {said}");
    assert!(said.contains("session 2 starts in 30 s"), "{said}");
}

// ---- the review of run D1402fix (issue 1420) ----------------------------------------------------------------------------------

/// Issue 1420, ruling 1: the service's word about a slice whose start never ran carries the pause before the next start and one short
/// cause from the start's error class, never the error's own text.
#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfix_a_start_that_never_ran_is_told_as_a_pause_with_its_cause() {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.set_slice_deadline(SLICE_S);
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"maxRunS": 8_000, "compute": {"mode": "instances"}}),
    );
    mem.instances_stage(run_session::compute::ComputePolicy::Microvm, Some(4));
    fail_invokes(&mem, 7, &RunSessionError::Unavailable(VCPU_LIMIT.into()));
    fail_invokes(&mem, 7, &throttle());
    let mut w = World::new(&mem, vec![Ends::Done(sha('a'))]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(count(&out, "StartSession"), 3, "{:?}", out.trace);
    let words = session_lost_events(&mem);
    assert_eq!(words.len(), 2, "one word per pause: {words:?}");
    let pick = |w: &Value| {
        (
            w["session"].clone(),
            w["pauseS"].clone(),
            w["startFailure"].clone(),
        )
    };
    assert_eq!(
        words.iter().map(pick).collect::<Vec<_>>(),
        [
            (json!(1), json!(30), json!("no EC2 capacity or vCPU limit")),
            (json!(2), json!(60), json!("throttled")),
        ]
    );
    for w in &words {
        let text = w.to_string();
        assert!(
            !text.contains("vCPU limit of") && !text.contains("Received error"),
            "no raw error text: {text}"
        );
    }
    let said: Vec<String> = mem
        .envelopes()
        .iter()
        .filter_map(ham_core::lost_session::SessionLost::parse)
        .map(|l| l.sentence())
        .collect();
    assert_eq!(
        said,
        [
            "The start of session 1 did not run (no EC2 capacity or vCPU limit); session 2 starts in 30 s.",
            "The start of session 2 did not run (throttled); session 3 starts in 60 s.",
        ]
    );
}

/// Ruling 1: every other loss carries neither member: a session that was invoked and then lost.
#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfix_an_invoked_lost_session_carries_no_pause_members() {
    let mem = seeded(8_000);
    let mut w = World::new(&mem, vec![Ends::Lost(sha('a')), Ends::Done(sha('b'))]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    let words = session_lost_events(&mem);
    assert_eq!(words.len(), 1, "{words:?}");
    assert!(words[0].get("pauseS").is_none(), "{}", words[0]);
    assert!(words[0].get("startFailure").is_none(), "{}", words[0]);
}

/// Issue 1420, ruling 2: a keep-the-work cancel recorded in the middle of a 900 s pause ends the run within one step of 30 s and one
/// check: the run asks for no other session and delivers what it has.
#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfix_a_cancel_in_the_middle_of_a_900_s_pause_ends_the_run_within_one_step() {
    let mem = seeded(20_000);
    mem.pass("invoke");
    fail_invokes(&mem, 10_000, &throttle());
    let mut w = World::new(&mem, vec![Ends::Handoff(sha('a'))]);
    w.cancel_in_pause = Some(900);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    let cancel_ms = w
        .cancel_ms
        .expect("TRIGGER PRESENT: the run reached a pause of 900 s");
    let plan_ms = w.plan_at.expect("the run went on to its delivery");
    assert!(
        plan_ms - cancel_ms <= 30_000,
        "the run ended {} s after the cancel, more than one step of 30 s",
        (plan_ms - cancel_ms) / 1000
    );
    // The pauses the run waited are unchanged: 30, 60 ... 900; the one in whose middle the cancel landed was cut short.
    assert_eq!(
        pauses(&out)[..6],
        [0, 30, 60, 120, 240, 480],
        "{:?}",
        out.trace
    );
    assert_eq!(
        mem.invocations().len(),
        1,
        "only session 1 was ever invoked"
    );
    assert_eq!(
        mem.run().status,
        GoalStatus::Complete,
        "the work of session 1 is delivered"
    );
    let completed = mem.events().pop().unwrap().1;
    assert!(
        completed["label"]
            .as_str()
            .unwrap_or_default()
            .starts_with("Cline stopped: the harness ended the run (you stopped it at "),
        "the end names the cancel: {completed}"
    );
}

/// Issue 1420, ruling 3: the label of a refused later start is chosen by whether an earlier session of the run ran. Sessions 1 and 2
/// never ran (throttled, paused) and the start of session 3 is refused: no session ran, so the label is the one of a start that failed
/// before the prompt, never the harness's end of a run whose engine started.
#[tokio::test(flavor = "multi_thread")]
async fn d1402fixfix_a_refused_start_after_starts_that_never_ran_says_cline_did_not_start() {
    let mem = seeded(8_000);
    fail_invokes(&mem, 14, &throttle());
    fail_invokes(&mem, 300, &RunSessionError::Invalid(REFUSAL.into()));
    let mut w = World::new(&mem, vec![]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(
        count(&out, "StartSession"),
        3,
        "TRIGGER PRESENT: session 3 was refused: {:?}",
        out.trace
    );
    assert!(mem.invocations().is_empty(), "no session ever ran");
    let plan = out
        .entered
        .iter()
        .rev()
        .find_map(|(state, data)| (state == "HasWork").then(|| data["plan"]["result"].clone()))
        .expect("the machine planned the delivery");
    assert_eq!(plan["outcome"], json!("stopped_setup_failed"), "{plan}");
    assert_eq!(plan["label"], json!("Cline did not start"), "{plan}");
    assert!(
        plan["detail"]
            .as_str()
            .unwrap_or_default()
            .contains(REFUSAL),
        "{plan}"
    );
}

/// Issue 1395, the history budget of the planning wait: a pass of the session loop whose session never ran (its start failed every try,
/// so the loop goes through `PauseCheck` or `Pause` before the next start) still counts as one of the `MAX_SLICES` slices. The bound of
/// the rest of a run in `d1395bfix_history_budget.rs` (`worst_rest_of_a_run`, 257 passes) rests on it: a run whose starts never run
/// ends at the slice cap with the end word of the cap, and no slice is planned past it. The run may last 30 days, so its time never ends it
/// first (256 pauses of at most 900 s are 64 hours).
#[tokio::test(flavor = "multi_thread")]
async fn i1395_a_pass_whose_session_never_ran_counts_as_a_slice_toward_max_slices() {
    let mem = seeded(harness_protocol::direct::MAX_MAX_RUN_S);
    fail_invokes(&mem, 100_000, &throttle());
    let mut w = World::new(&mem, vec![]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert!(
        mem.invocations().is_empty(),
        "TRIGGER PRESENT: no session ever ran"
    );
    let cap = usize::try_from(MAX_SLICES).unwrap();
    assert_eq!(
        count(&out, "StartSession"),
        cap,
        "one start per slice, up to the cap"
    );
    let paused = out
        .trace
        .iter()
        .filter(|s| *s == "PauseCheck" || *s == "Pause")
        .count();
    assert_eq!(
        paused,
        cap - 1,
        "every pass between two starts went through PauseCheck or Pause"
    );
    assert!(
        mem.blob(&s3::slice_record_key(RUN, MAX_SLICES + 1))
            .is_none(),
        "no slice is planned past the cap"
    );
    let last = session_lost_events(&mem).pop().unwrap();
    assert_eq!(last["session"], json!(MAX_SLICES), "{last}");
    assert_eq!(
        last["endReason"],
        json!(ham_core::lost_session::END_SESSION_CAP),
        "{last}"
    );
    assert!((mem.now_ms() - T0) / 1000 < u64::from(harness_protocol::direct::MAX_MAX_RUN_S));
}

// ---- issue 1463: the reason of a blocked run says the service's words once ----------------------------------------------------------

use run_session::finalize::CAPACITY_REASON;
use support::agentcore_replay::{VCPU_MESSAGE, adapter_error, error_body};

/// What the SDK's debug view of an error and its raw reply writes; none of it belongs in a reason a person reads.
const I1463_DEBUG_MARKERS: [&str; 7] = [
    "raw",
    "Response",
    "headers",
    "SdkBody",
    "ErrorMetadata",
    "retryable",
    "__type",
];

fn i1463_markers(text: &str) -> Vec<&'static str> {
    I1463_DEBUG_MARKERS
        .iter()
        .copied()
        .filter(|m| text.contains(m))
        .collect()
}

/// An Instances run of `max_run_s` in all, on a stage whose sessions last 600 s.
fn i1463_instances_run(max_run_s: u32) -> Mem {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.set_slice_deadline(SLICE_S);
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"maxRunS": max_run_s, "compute": {"mode": "instances"}}),
    );
    mem.instances_stage(run_session::compute::ComputePolicy::Microvm, Some(4));
    mem
}

/// The Run item's `statusReason`.
fn i1463_status_reason(mem: &Mem) -> String {
    mem.run().status_reason.unwrap_or_default()
}

/// The case of issue 1463: every start of an Instances run meets the account's vCPU limit, with the error the adapter makes of the real
/// reply, until the run's time is used. The run ends blocked; its reason leads with `CAPACITY_REASON` and says the service's words once,
/// and the `goal.blocked` event, the line `ham watch` prints and the Run item say the same.
#[tokio::test(flavor = "multi_thread")]
async fn i1463_a_run_at_the_vcpu_limit_ends_blocked_with_the_service_words_once() {
    let mem = i1463_instances_run(6_000);
    let e = adapter_error(424, &error_body("RuntimeClientError", VCPU_MESSAGE)).await;
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e}");
    fail_invokes(&mem, 10_000, &e);
    let mut w = World::new(&mem, vec![]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert!(
        mem.invocations().is_empty(),
        "TRIGGER PRESENT: no session ever ran"
    );
    assert_eq!(mem.run().status, GoalStatus::Blocked, "nothing was saved");
    let reason = goal_blocked_reason(&mem);
    let stored = i1463_status_reason(&mem);
    eprintln!("BLOCKED-REASON {reason}");
    eprintln!("STATUS-REASON {stored}");
    assert!(reason.starts_with(CAPACITY_REASON), "{reason}");
    assert_eq!(
        reason.matches(VCPU_MESSAGE).count(),
        1,
        "the service's words once: {reason}"
    );
    assert_eq!(i1463_markers(&reason), Vec::<&str>::new(), "{reason}");
    assert_eq!(stored, format!("blocked: {reason}"), "the Run item");
    assert_eq!(
        stored,
        format!("blocked: {}", ham_core::sanitize::sanitize_line(&reason)),
        "the line ham watch prints"
    );
}

/// A refused first start with the adapter's error of a runtime that answered 400: the reason holds the refusal's words once, and the Run
/// item says the same.
#[tokio::test(flavor = "multi_thread")]
async fn i1463_a_refused_first_start_ends_blocked_with_its_words_once() {
    let mem = seeded(8_000);
    let e = adapter_error(400, &error_body("RuntimeClientError", REFUSAL)).await;
    assert_eq!(e.error_type(), "RunSessionInvalid", "{e}");
    fail_invokes(&mem, 300, &e);
    let mut w = World::new(&mem, vec![]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(count(&out, "StartSession"), 1, "{:?}", out.trace);
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    let reason = goal_blocked_reason(&mem);
    assert_eq!(reason.matches(REFUSAL).count(), 1, "{reason}");
    assert_eq!(i1463_markers(&reason), Vec::<&str>::new(), "{reason}");
    assert_eq!(
        i1463_status_reason(&mem).strip_prefix("blocked: "),
        Some(reason.as_str())
    );
}

/// A vCPU-limit message of 3,000 characters: `CAPACITY_REASON` still leads, and the whole reason fits the 1,000 characters the Run item
/// keeps, so the Run item says the same as the `goal.blocked` event.
#[tokio::test(flavor = "multi_thread")]
async fn i1463_a_long_vcpu_limit_message_keeps_the_capacity_sentence_and_fits_the_run_item() {
    let mem = i1463_instances_run(6_000);
    let mut long = format!("{VCPU_MESSAGE} ");
    while long.chars().count() < 3_000 {
        long.push_str("The account has no room left. ");
    }
    let long: String = long.chars().take(3_000).collect();
    let e = adapter_error(424, &error_body("RuntimeClientError", &long)).await;
    fail_invokes(&mem, 10_000, &e);
    let mut w = World::new(&mem, vec![]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    let reason = goal_blocked_reason(&mem);
    assert!(reason.starts_with(CAPACITY_REASON), "{reason}");
    assert!(
        reason.chars().count() <= 1_000,
        "{} characters: {reason}",
        reason.chars().count()
    );
    assert_eq!(
        i1463_status_reason(&mem).strip_prefix("blocked: "),
        Some(reason.as_str())
    );
}

// ---- issue 1464: a run whose starts never ran is a start that failed before the prompt ------------------------------------------

/// The first words of the blocked reason of a run whose starts never ran until its time ended (`plan_delivery::NEVER_STARTED_TIME`).
const NEVER_STARTED_TIME: &str = "no session of the run started within the run's time";
/// The words of the reason of a run that ends with nothing saved after a session that ran: never said of a run whose starts never ran.
const NOTHING_SAVED: &str = "the session ended before any work was saved";

/// The plan `plan-delivery` stored (`runs/<run>/evidence/direct.json`).
fn stored_plan(mem: &Mem) -> Value {
    serde_json::from_slice(&mem.blob(&s3::evidence_key(RUN)).expect("the evidence file")).unwrap()
}

/// The last `run.completed` event of the run.
fn last_completed(mem: &Mem) -> Value {
    mem.events()
        .into_iter()
        .filter(|(t, _)| t == "run.completed")
        .map(|(_, v)| v)
        .next_back()
        .unwrap_or_else(|| panic!("a run.completed event: {:?}", mem.event_types()))
}

/// The trigger of issue 1464: no session was ever invoked, and the loop ended the run after the last start that did not run for `end`.
fn assert_trigger(mem: &Mem, end: &str) {
    assert!(
        mem.invocations().is_empty(),
        "TRIGGER PRESENT: no session ever ran"
    );
    let last = session_lost_events(mem)
        .pop()
        .expect("a word about the last start");
    assert_eq!(last["endReason"], json!(end), "TRIGGER PRESENT: {last}");
}

/// The outcome and label of the stored plan and of the last `run.completed` event.
fn assert_outcome(mem: &Mem, outcome: &str, label: &str) {
    let plan = stored_plan(mem);
    assert_eq!(plan["outcome"], json!(outcome), "{plan}");
    assert_eq!(plan["label"], json!(label), "{plan}");
    let completed = last_completed(mem);
    assert_eq!(completed["outcome"], json!(outcome), "{completed}");
    assert_eq!(completed["label"], json!(label), "{completed}");
}

/// Issue 1504: `blocked` in the phase `planning` is how the service stores a run whose engine never started, and `ham` reads nothing else.
fn assert_stored_as_not_started(mem: &Mem) {
    let run = mem.run();
    let stored = (run.status, run.phase);
    assert_eq!(
        stored,
        (
            GoalStatus::Blocked,
            harness_protocol::goal::GoalPhase::Planning
        ),
        "TRIGGER PRESENT: {:?}",
        run.status_reason
    );
}

/// The detail of the plan of a run whose starts never ran: no session started, and why the start of the last session did not run.
fn assert_never_started_detail(mem: &Mem, session: u32, cause: &str) {
    let want = format!(
        "no session of the run started; the start of session {session} did not run: {cause}"
    );
    let plan = stored_plan(mem);
    assert_eq!(plan["detail"], json!(want), "{plan}");
    assert_eq!(last_completed(mem)["detail"], json!(want));
}

/// The reason of a run whose starts never ran says so and names the cause, never a lost session.
fn assert_never_started_reason(reason: &str, head: &str, cause: &str) {
    assert!(reason.contains(head), "{reason}");
    assert!(
        reason.contains(&format!("did not run: {cause}")),
        "{reason}"
    );
    assert!(!reason.contains(NOTHING_SAVED), "{reason}");
    assert!(!reason.contains("session was lost"), "{reason}");
}

/// Issue 1464: every start of the run is throttled before the runtime is invoked, until the run's time ends. No session ran and the
/// engine never got the prompt: the run is a start that failed before the prompt, and the reason says that no session started and why.
#[tokio::test(flavor = "multi_thread")]
async fn i1464_starts_that_never_ran_until_the_time_ended_say_cline_did_not_start() {
    let mem = seeded(6_000);
    fail_invokes(&mem, 10_000, &throttle());
    let mut w = World::new(&mem, vec![]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_trigger(&mem, ham_core::lost_session::END_TIME);
    assert_outcome(&mem, "stopped_setup_failed", "Cline did not start");
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    assert_stored_as_not_started(&mem);
    let reason = goal_blocked_reason(&mem);
    eprintln!("BLOCKED-REASON {reason}");
    assert!(reason.starts_with(NEVER_STARTED_TIME), "{reason}");
    assert_never_started_reason(&reason, NEVER_STARTED_TIME, "throttled");
    assert_never_started_detail(&mem, 9, "throttled");
}

/// Issue 1464: the same for an OpenCode run, whose label carries its own engine's name.
#[tokio::test(flavor = "multi_thread")]
async fn i1464_an_opencode_run_whose_starts_never_ran_says_opencode_did_not_start() {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.set_slice_deadline(SLICE_S);
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"maxRunS": 6_000, "engine": "opencode"}),
    );
    mem.set_run_engine(harness_protocol::common::Engine::OPENCODE);
    fail_invokes(&mem, 10_000, &throttle());
    let mut w = World::new(&mem, vec![]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_trigger(&mem, ham_core::lost_session::END_TIME);
    assert_outcome(&mem, "stopped_setup_failed", "OpenCode did not start");
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    assert_stored_as_not_started(&mem);
    let reason = goal_blocked_reason(&mem);
    eprintln!("BLOCKED-REASON {reason}");
    assert!(reason.starts_with(NEVER_STARTED_TIME), "{reason}");
    assert_never_started_reason(&reason, NEVER_STARTED_TIME, "throttled");
    assert_never_started_detail(&mem, 9, "throttled");
}

/// Issue 1464: a run of 30 days whose starts never ran ends at the session cap (as
/// `i1395_a_pass_whose_session_never_ran_counts_as_a_slice_toward_max_slices`), and is told as a start that failed before the prompt.
#[tokio::test(flavor = "multi_thread")]
async fn i1464_starts_that_never_ran_until_the_session_cap_say_cline_did_not_start() {
    let mem = seeded(harness_protocol::direct::MAX_MAX_RUN_S);
    fail_invokes(&mem, 100_000, &throttle());
    let mut w = World::new(&mem, vec![]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_trigger(&mem, ham_core::lost_session::END_SESSION_CAP);
    assert_outcome(&mem, "stopped_setup_failed", "Cline did not start");
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    assert_stored_as_not_started(&mem);
    let reason = goal_blocked_reason(&mem);
    eprintln!("BLOCKED-REASON {reason}");
    let head = format!("no session of the run started in its {MAX_SLICES} sessions");
    assert!(reason.starts_with(&head), "{reason}");
    assert!(
        reason.contains(&format!("the start of session {MAX_SLICES} did not run")),
        "{reason}"
    );
    assert_never_started_reason(&reason, &head, "throttled");
    assert_never_started_detail(&mem, MAX_SLICES, "throttled");
}

/// Issue 1464: an Instances run whose every start meets the account's vCPU limit until its time ends: the label is the one of a start
/// that failed before the prompt, and the capacity sentence still leads the reason (`finalize::blocked_reason`).
#[tokio::test(flavor = "multi_thread")]
async fn i1464_an_instances_run_without_ec2_capacity_until_its_time_ended_keeps_the_capacity_sentence_first()
 {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.set_slice_deadline(SLICE_S);
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"maxRunS": 6_000, "compute": {"mode": "instances"}}),
    );
    mem.instances_stage(run_session::compute::ComputePolicy::Microvm, Some(4));
    fail_invokes(
        &mem,
        10_000,
        &RunSessionError::Unavailable(VCPU_LIMIT.into()),
    );
    let mut w = World::new(&mem, vec![]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_trigger(&mem, ham_core::lost_session::END_TIME);
    assert_outcome(&mem, "stopped_setup_failed", "Cline did not start");
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    assert_stored_as_not_started(&mem);
    let reason = goal_blocked_reason(&mem);
    eprintln!("BLOCKED-REASON {reason}");
    assert!(
        reason.starts_with(run_session::finalize::CAPACITY_REASON),
        "{reason}"
    );
    assert_never_started_reason(&reason, NEVER_STARTED_TIME, "no EC2 capacity or vCPU limit");
    assert_never_started_detail(&mem, 9, "no EC2 capacity or vCPU limit");
}

/// Issue 1464, a control: session 1 was invoked and lost, and every later start is throttled until the time ends. A session ran, so the
/// run keeps the end of a lost session.
#[tokio::test(flavor = "multi_thread")]
async fn i1464_a_run_whose_session_ran_and_was_lost_keeps_the_session_was_lost() {
    let mem = seeded(6_000);
    mem.pass("invoke");
    fail_invokes(&mem, 10_000, &throttle());
    let mut w = World::new(&mem, vec![Ends::Lost(sha('a'))]);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(mem.invocations().len(), 1, "TRIGGER PRESENT: session 1 ran");
    let last = session_lost_events(&mem).pop().unwrap();
    assert_eq!(
        last["endReason"],
        json!(ham_core::lost_session::END_TIME),
        "{last}"
    );
    assert_outcome(
        &mem,
        "stopped_session_lost",
        "Cline stopped: the session was lost",
    );
}

/// Issue 1464, a control: `plan-delivery` called with a failed start and no decision of the loop (no Turn item, no end record of the
/// slice) keeps the end of a lost session.
#[tokio::test(flavor = "multi_thread")]
async fn i1464_a_plan_without_the_loops_end_record_keeps_a_lost_session() {
    let mem = seeded(6_000);
    let op: Op = serde_json::from_value(json!({
        "op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"failure": {"Error": "RunSessionUnavailable", "Cause": "Received error (429) from runtime: throttled"}},
    }))
    .unwrap();
    let p = handle(&mem.deps(), &op).await.unwrap();
    assert!(mem.turn_n(1).is_none(), "TRIGGER PRESENT: no Turn item");
    assert!(
        mem.blob(&format!("runs/{RUN}/slices/1-end.json")).is_none(),
        "TRIGGER PRESENT: no end record"
    );
    assert_eq!(p["outcome"], json!("stopped_session_lost"), "{p}");
    assert_eq!(
        p["label"],
        json!("Cline stopped: the session was lost"),
        "{p}"
    );
}

async fn plan_after(error: &str, end: Option<Value>) -> Value {
    let mem = seeded(6_000);
    if let Some(members) = end {
        let mut record = json!({"slice": 1, "kind": "lost", "continue": false, "lost": 1, "empty": 0, "decidedAtMs": T0});
        for (k, v) in members.as_object().unwrap() {
            record[k] = v.clone();
        }
        mem.put_blob(
            &format!("runs/{RUN}/slices/1-end.json"),
            serde_json::to_vec(&record).unwrap(),
        );
    }
    let op: Op = serde_json::from_value(json!({
        "op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"failure": {"Error": error, "Cause": "Received error (429) from runtime: throttled"}},
    }))
    .unwrap();
    assert!(mem.turn_n(1).is_none(), "no session was invoked");
    handle(&mem.deps(), &op).await.unwrap()
}

/// Issue 1464: only the loop's own end of a lost slice at the run's time or its session cap, after a start that failed before the
/// invoke, is a start that failed before the prompt. A missed heartbeat or the task's time limit (names that come only after the
/// invoke), an end record without the loop's end word, and a slice the loop went on from keep their own outcomes.
#[tokio::test]
async fn i1464_only_the_loops_own_end_after_a_start_that_did_not_run_says_cline_did_not_start() {
    for word in [
        ham_core::lost_session::END_TIME,
        ham_core::lost_session::END_SESSION_CAP,
    ] {
        let p = plan_after("RunSessionUnavailable", Some(json!({"loopEnd": word}))).await;
        assert_eq!(
            p["outcome"],
            json!("stopped_setup_failed"),
            "TRIGGER PRESENT ({word}): {p}"
        );
        assert_eq!(p["label"], json!("Cline did not start"), "{p}");
    }
    for (error, end, want) in [
        (
            "States.HeartbeatTimeout",
            json!({"loopEnd": "time"}),
            "stopped_session_lost",
        ),
        (
            "States.Timeout",
            json!({"loopEnd": "time"}),
            "stopped_timeout",
        ),
        ("RunSessionUnavailable", json!({}), "stopped_session_lost"),
        (
            "RunSessionUnavailable",
            json!({"loopEnd": "time", "continue": true}),
            "stopped_session_lost",
        ),
        (
            "RunSessionUnavailable",
            json!({"loopEnd": "time", "kind": "done"}),
            "stopped_session_lost",
        ),
        (
            "RunSessionUnavailable",
            json!({"loopEnd": "time", "refusedStart": true}),
            "stopped_session_lost",
        ),
    ] {
        let p = plan_after(error, Some(end.clone())).await;
        assert_eq!(p["outcome"], json!(want), "{error} with {end}: {p}");
    }
}

/// A heartbeat (`lastHeartbeatAt`) or the worker's notice of its end (`endedAt`) in the slice's end record is the session's own record:
/// the engine may have had the prompt, so the run keeps the end of a lost session, never "Cline did not start".
#[tokio::test]
async fn i1464fix_a_slice_with_a_heartbeat_but_no_invoked_at_keeps_the_session_was_lost() {
    for word in [
        ham_core::lost_session::END_TIME,
        ham_core::lost_session::END_SESSION_CAP,
    ] {
        for own in [
            json!({"lastHeartbeatAt": "2026-12-19T10:00:00Z"}),
            json!({"endedAt": "2026-12-19T10:00:00Z"}),
            json!({"lastHeartbeatAt": "2026-12-19T10:00:00Z", "endedAt": "2026-12-19T10:00:05Z"}),
        ] {
            let mut end = own;
            end["loopEnd"] = json!(word);
            let p = plan_after("RunSessionUnavailable", Some(end.clone())).await;
            assert_eq!(
                p["outcome"],
                json!("stopped_session_lost"),
                "TRIGGER PRESENT (no invokedAt, end record {end}): {p}"
            );
            assert_eq!(
                p["label"],
                json!("Cline stopped: the session was lost"),
                "{end}: {p}"
            );
        }
    }
}

/// The time the fake worker-api records as the last heartbeat of session 1.
const HEARTBEAT_AT: &str = "2026-12-19T10:00:00Z";

/// `op` of the run-session Lambda, from its JSON form.
async fn run_op(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// The session sends a heartbeat, the run's time is then used, and `next-slice` ends the loop at the run's time with the heartbeat in its
/// end record. The engine may have had the prompt, so `plan-delivery` keeps the end of a lost session.
#[tokio::test]
async fn i1464fix_a_start_whose_invoke_ran_unrecorded_and_sent_a_heartbeat_keeps_the_session_was_lost()
 {
    let mem = seeded(6_000);
    for _ in 0..2 {
        mem.fail(
            "mark_turn_invoked",
            RunSessionError::Unavailable("the function ended".into()),
        );
    }
    let e = run_op(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t1", "staged": staged(), "slice": 1}),
    )
    .await
    .expect_err("the start ends in an error");
    assert_eq!(e.error_type(), "RunSessionUnavailable", "{e:?}");
    assert_eq!(mem.invocations().len(), 1, "TRIGGER PRESENT: session 1 ran");
    assert!(
        mem.turn_n(1).unwrap().invoked_at.is_none(),
        "TRIGGER PRESENT: no invokedAt"
    );
    mem.0
        .agents
        .lock()
        .unwrap()
        .get_mut("direct")
        .unwrap()
        .heartbeat_at = Some(HEARTBEAT_AT.into());
    mem.set_now_ms(T0 + 7_000_000);
    let session =
        json!({"failure": {"Error": "RunSessionUnavailable", "Cause": "the function ended"}});
    let answer = run_op(
        &mem,
        json!({"op": "next-slice", "runId": RUN, "staged": staged(), "session": session, "loop": {"slice": 1}}),
    )
    .await
    .unwrap();
    assert_eq!(answer["continue"], json!(false), "{answer}");
    let end: Value = serde_json::from_slice(
        &mem.blob(&format!("runs/{RUN}/slices/1-end.json"))
            .expect("the end record of slice 1"),
    )
    .unwrap();
    assert_eq!(
        end["loopEnd"],
        json!(ham_core::lost_session::END_TIME),
        "TRIGGER PRESENT: {end}"
    );
    assert_eq!(
        end["lastHeartbeatAt"],
        json!(HEARTBEAT_AT),
        "TRIGGER PRESENT: {end}"
    );
    let p = run_op(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": session, "loop": answer}),
    )
    .await
    .unwrap();
    assert_eq!(p["outcome"], json!("stopped_session_lost"), "{p}");
    assert_eq!(
        p["label"],
        json!("Cline stopped: the session was lost"),
        "{p}"
    );
}

/// Issue 1464 and root invariant 1: the not-started outcome reads the end record of EVERY slice of the run, not only the last one's.
/// Session 1 ran unrecorded (no Turn item says it was invoked) and left a heartbeat in its end record, and the loop went on (`continue`
/// true); the later starts are throttled before the runtime is invoked, and the loop ends the last of them at the run's time. The engine
/// may have had the prompt in session 1, so the run keeps the end of a lost session, never "Cline did not start".
#[tokio::test]
async fn i1464_an_earlier_session_with_a_heartbeat_keeps_the_session_was_lost() {
    let control = earlier_slices_plan(false).await;
    assert_eq!(
        control["label"],
        json!("Cline did not start"),
        "the same records without the heartbeat are a run whose starts never ran: {control}"
    );
    let p = earlier_slices_plan(true).await;
    assert_eq!(
        p["outcome"],
        json!("stopped_session_lost"),
        "TRIGGER PRESENT, slice 1 holds a heartbeat: {p}"
    );
    assert_eq!(
        p["label"],
        json!("Cline stopped: the session was lost"),
        "{p}"
    );
}

async fn earlier_slices_plan(heartbeat: bool) -> Value {
    let mem = seeded(6_000);
    let last = 3;
    for k in 1..=last {
        let mut record = json!({"slice": k, "kind": "lost", "continue": k < last, "lost": k, "empty": 0, "decidedAtMs": T0});
        if k == 1 && heartbeat {
            record["lastHeartbeatAt"] = json!(HEARTBEAT_AT);
        } else if k == last {
            record["loopEnd"] = json!(ham_core::lost_session::END_TIME);
        }
        mem.put_blob(
            &format!("runs/{RUN}/slices/{k}-end.json"),
            serde_json::to_vec(&record).unwrap(),
        );
    }
    for k in 1..=last {
        assert!(
            mem.turn_n(k).is_none_or(|t| t.invoked_at.is_none()),
            "TRIGGER PRESENT: no Turn item of slice {k} says it was invoked"
        );
    }
    let session = json!({"failure": {"Error": "RunSessionUnavailable", "Cause": "Received error (429) from runtime: throttled"}});
    run_op(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": session,
               "loop": {"slice": last, "lost": last, "empty": 0, "continue": false, "endReason": null}}),
    )
    .await
    .unwrap()
}

/// Issue 1420 and issue 1464: the label of a refused later start reads the same records. Session 1 ran unrecorded (no Turn item says it
/// was invoked) and left a heartbeat in its end record; the start of session 2 is refused before any invoke (`refusedStart`). Session 1
/// may have had the prompt, so the run is the harness's end of a run whose engine started, never "Cline did not start"; without the
/// heartbeat the same records are a start that failed before the prompt.
#[tokio::test]
async fn i1464_an_earlier_session_with_a_heartbeat_keeps_the_harness_end_of_a_refused_start() {
    let control = refused_after_slice_one(false).await;
    assert_eq!(
        control["outcome"],
        json!("stopped_setup_failed"),
        "{control}"
    );
    let p = refused_after_slice_one(true).await;
    assert_eq!(
        p["outcome"],
        json!("stopped_other"),
        "TRIGGER PRESENT, slice 1 holds a heartbeat: {p}"
    );
    assert!(
        p["label"].as_str().unwrap_or_default().starts_with(
            "Cline stopped: the harness ended the run (the start of session 2 was refused"
        ),
        "{p}"
    );
}

/// No Turn item says a session was invoked.
async fn refused_after_slice_one(heartbeat: bool) -> Value {
    let mem = seeded(8_000);
    let mut first = json!({"slice": 1, "kind": "lost", "continue": true, "lost": 1, "empty": 0, "decidedAtMs": T0});
    if heartbeat {
        first["lastHeartbeatAt"] = json!(HEARTBEAT_AT);
    }
    let second = json!({"slice": 2, "kind": "lost", "continue": false, "lost": 2, "empty": 0, "decidedAtMs": T0, "refusedStart": true});
    for (k, record) in [(1, first), (2, second)] {
        mem.put_blob(
            &format!("runs/{RUN}/slices/{k}-end.json"),
            serde_json::to_vec(&record).unwrap(),
        );
    }
    assert!(
        mem.turn_n(1).is_none() && mem.turn_n(2).is_none(),
        "TRIGGER PRESENT: no Turn item"
    );
    let session = json!({"failure": {"Error": "RunSessionInvalid", "Cause": REFUSAL}});
    run_op(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": session,
               "loop": {"slice": 2, "lost": 2, "empty": 0, "continue": false, "endReason": null}}),
    )
    .await
    .unwrap()
}

/// The `///` lines above `async fn <name>` in `source`, in order: the doc comment of the function, past any attribute between them.
fn doc_block<'a>(source: &'a str, name: &str) -> Vec<&'a str> {
    let lines: Vec<&str> = source.lines().map(str::trim_start).collect();
    let at = lines
        .iter()
        .position(|l| l.contains(&format!("async fn {name}<")) && !l.starts_with("//"))
        .unwrap_or_else(|| panic!("plan_delivery.rs defines async fn {name}"));
    let mut block: Vec<&str> = lines[..at]
        .iter()
        .rev()
        .skip_while(|l| l.starts_with("#["))
        .take_while(|l| l.starts_with("///"))
        .copied()
        .collect();
    block.reverse();
    block
}

/// Review of issue 1464: each helper of `plan-delivery` that reads the Turn items keeps its own doc comment. The block directly above
/// `started_after_cancel` names its own parameter `cancel_at`; the block above `any_session_invoked` names its own `upto` and no parameter
/// it does not take.
#[test]
fn i1464fix_each_turn_helper_of_plan_delivery_keeps_its_own_doc_comment() {
    let source = repo_text("crates/run-session/src/plan_delivery.rs");
    let cancel = doc_block(&source, "started_after_cancel").join("\n");
    assert!(
        cancel.contains("`cancel_at`"),
        "started_after_cancel has its doc comment: {cancel:?}"
    );
    check_invoked_block(&doc_block(&source, "any_session_invoked").join("\n"));
}

/// What the doc comment of `any_session_invoked` must hold (issue 1464): its own parameter `upto` and no parameter it does not take.
fn check_invoked_block(invoked: &str) {
    assert!(invoked.contains("`upto`"), "{invoked:?}");
    assert!(
        !invoked.contains("`cancel_at`"),
        "any_session_invoked takes no cancel_at: {invoked:?}"
    );
}

/// Whether `sentence` names an issue as the public export finds one in a doc comment, the sentence it drops: the export's own pattern
/// `(?-i:\bissues? #?[0-9]{3}\b)`, written out here: lower case, an
/// optional `s`, one space, an optional `#` and exactly three digits between word boundaries.
fn names_an_issue(sentence: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    sentence.match_indices("issue").any(|(at, _)| {
        if sentence[..at].chars().next_back().is_some_and(word) {
            return false;
        }
        let rest = &sentence[at + "issue".len()..];
        let rest = rest.strip_prefix('s').unwrap_or(rest);
        let Some(rest) = rest.strip_prefix(' ') else {
            return false;
        };
        let rest = rest.strip_prefix('#').unwrap_or(rest);
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        digits == 3 && !rest[3..].chars().next().is_some_and(word)
    })
}

/// Issue 1464 on the public tree: the export drops the sentences of a doc comment that name an issue by its number, and the doc comment of
/// `any_session_invoked` still names its own `upto` without them (release 5.76's export check failed when it did not).
#[test]
fn i1464fix_the_doc_comment_check_holds_on_the_public_shape() {
    let source = repo_text("crates/run-session/src/plan_delivery.rs");
    let block: Vec<String> = doc_block(&source, "any_session_invoked")
        .iter()
        .map(|l| l.trim_start_matches("///").trim().to_string())
        .collect();
    let joined = block.join(" ");
    // In the public copy the sentences that name an issue are gone already, and the check holds there too.
    let public: Vec<&str> = joined.split(". ").filter(|s| !names_an_issue(s)).collect();
    check_invoked_block(&public.join(". "));
    assert!(names_an_issue(
        "These rules come from issue 1420, issue 1464 and issue 864"
    ));
    assert!(!names_an_issue("Issues 1420, 1464 set these rules"));
    assert!(!names_an_issue("issue 1464 alone"));
    assert!(names_an_issue("issue 864: `invokedAt` is written"));
    assert!(!names_an_issue(
        "Every slice is read, not only the last one's (root invariant 1)"
    ));
}

/// Review of issue 1464: the crate's contract of the rule names the two members of the end record that keep a session that ran off the
/// not-started end, each a member of `SliceEnd`, and the family of the review's tests, which exists in the test file.
#[test]
fn i1464fix_the_crate_contract_names_the_end_record_members_of_the_rule() {
    let contract = repo_text("crates/run-session/AGENTS.md");
    let line = contract
        .lines()
        .find(|l| l.contains("issue 1464"))
        .expect("crates/run-session/AGENTS.md names issue 1464");
    let slices = repo_text("crates/run-session/src/slices.rs");
    for (cited, field) in [
        ("`lastHeartbeatAt`", "pub last_heartbeat_at:"),
        ("`endedAt`", "pub ended_at:"),
    ] {
        assert!(line.contains(cited), "the contract cites {cited}: {line}");
        assert!(slices.contains(field), "SliceEnd has {field}");
    }
    assert!(line.contains("`i1464fix_*`"), "{line}");
    assert!(
        repo_text("crates/run-session/tests/d1402fix_failed_starts.rs")
            .contains("async fn i1464fix_"),
        "the family exists"
    );
}

/// A file of the repository, read from the crate's own checkout.
fn repo_text(rel: &str) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// Issue 1464: the user guide's label table says which label a run whose starts never ran gets: its row of "Cline did not start" and
/// of "Cline stopped: the session was lost" each names the issue; the wording is the page's own. The crate's contract names the symbols
/// of the rule, and each exists in `plan_delivery.rs`. The architecture page is not read here: the public export leaves it out.
#[test]
fn i1464_the_label_table_and_the_crate_contract_name_the_rule() {
    let rel = "docs/user-guide.md";
    let text = repo_text(rel);
    for row in [
        "| Cline did not start |",
        "| Cline stopped: the session was lost |",
    ] {
        let line = text
            .lines()
            .find(|l| l.starts_with(row))
            .unwrap_or_else(|| panic!("{rel} has no row {row}"));
        assert!(line.contains("issue 1464"), "{rel}: {line}");
    }
    let contract = repo_text("crates/run-session/AGENTS.md");
    let line = contract
        .lines()
        .find(|l| l.contains("issue 1464"))
        .expect("crates/run-session/AGENTS.md names issue 1464");
    let source = repo_text("crates/run-session/src/plan_delivery.rs");
    for (cited, defined) in [
        ("`plan_delivery::NeverStarted`", "pub struct NeverStarted"),
        ("`NEVER_STARTED_TIME`", "pub const NEVER_STARTED_TIME"),
        ("`never_started_cap`", "pub fn never_started_cap"),
    ] {
        assert!(line.contains(cited), "the contract cites {cited}: {line}");
        assert!(
            source.contains(defined),
            "plan_delivery.rs defines {defined}"
        );
    }
    assert!(line.contains("`tests/d1402fix_failed_starts.rs`"), "{line}");
}

/// Issue 1504: the first start was throttled and never ran, and every session after it ended before the prompt. No engine of the run ever
/// started, whatever the number of the last session: nothing is delivered.
#[tokio::test(flavor = "multi_thread")]
async fn i1504_a_run_whose_later_sessions_never_reached_the_prompt_did_not_start() {
    let mem = seeded(3_600);
    fail_invokes(&mem, 7, &throttle());
    let script = std::iter::repeat_n(Ends::StoppedBeforeThePrompt, 40).collect();
    let mut w = World::new(&mem, script);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert!(mem.run().slice > Some(2), "{:?}", mem.run().slice);
    let run = mem.run();
    assert_eq!(
        run.status,
        GoalStatus::Blocked,
        "TRIGGER PRESENT: {:?}",
        run.status_reason
    );
    let reason = run.status_reason.unwrap();
    assert!(
        reason.starts_with("blocked: Cline did not start ("),
        "{reason}"
    );
    assert_outcome(&mem, "stopped_setup_failed", "Cline did not start");
    assert_stored_as_not_started(&mem);
}

/// Pins what stays: a session worked and handed over, so the engine did start and its work is delivered.
#[tokio::test(flavor = "multi_thread")]
async fn i1504_work_of_an_earlier_session_is_delivered_when_later_ones_never_reach_the_prompt() {
    let mem = seeded(3_600);
    let mut script = vec![Ends::Handoff(sha('a'))];
    script.extend(std::iter::repeat_n(Ends::StoppedBeforeThePrompt, 40));
    let mut w = World::new(&mem, script);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(mem.run().status, GoalStatus::Stalled);
    assert_eq!(out.trace.last().map(String::as_str), Some("Delivered"));
}

/// Pins what stays: a session that ran and left no summary may have worked, so its saved copy is delivered.
#[tokio::test(flavor = "multi_thread")]
async fn i1504_a_lost_session_before_sessions_that_never_reached_the_prompt_is_delivered() {
    let mem = seeded(3_600);
    let mut script = vec![Ends::Lost(sha('a'))];
    script.extend(std::iter::repeat_n(Ends::StoppedBeforeThePrompt, 40));
    let mut w = World::new(&mem, script);
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert!(out.failed.is_none(), "{:?}", out.failed);
    assert_eq!(mem.run().status, GoalStatus::Stalled);
    assert_eq!(out.trace.last().map(String::as_str), Some("Delivered"));
}
