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
    assert_eq!(out.trace.last().map(String::as_str), Some("Finalize"));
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
