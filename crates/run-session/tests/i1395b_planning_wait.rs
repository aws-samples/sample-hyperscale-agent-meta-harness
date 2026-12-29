//! Issue 1395, part two: a CodeCommit throttle at planning never blocks a run. The real `statemachines/direct.asl.json` is walked over
//! run-session's real ops and a repo-gateway fake that answers `Throttled` (the error type of `delivery::error::DeliveryError::Throttled`)
//! a given number of times before it stages. A throttled `StageRepo` or `CreateRepo` goes back to `Prepare`, whose op writes the run's
//! `statusReason` (the throttled call and the time of the next try), waits a full-jitter pause that grows from about 10 s by doubling to
//! at most 300 s, and prepares again; the run starts once the gateway answers. A throttle that lasts until the run's own time limit ends the
//! run blocked with a reason that names the call and how long it was throttled. A refusal, an access denial and an `Invalid` still block at
//! once. The walker counts the history events, and a throttle to the end stays under the 25,000 events an execution may hold.
//! Clocks and pauses are the fakes' own: a pause moves the clock and takes no time. No network.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::gateway::GatewayRequest;
use harness_protocol::common::parse_utc_unix;
use harness_protocol::direct::DirectOutcome;
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::target::RunTarget;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::asl::{EXECUTION_START, Lambdas, Wait, direct_definition, walk};
use support::fakes::*;

const NEW: &str = "hamh-e2e-new-20261216";
/// Review of D1395b: the tries the history of one execution holds for a wait (25,000 events less 23,882 for the rest of a run and 110
/// for planning once, at 72 events a try); `tests/d1395bfix_planning_wait.rs` holds `planning_wait::WAIT_TRIES_MAX` to it.
const WAIT_TRIES: u64 = (25_000 - 23_882 - 110) / 72;

/// What the gateway fake answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gate {
    /// `stage` answers `Throttled` this many times, then stages.
    StageThrottled(u32),
    /// `new-repo` answers `Throttled` this many times, then creates; `stage` stages.
    CreateThrottled(u32),
    /// `stage` answers `Throttled` on every call.
    Forever,
    /// `stage` answers this error type at once.
    Fails(&'static str),
    /// `stage` answers `Throttled` once, then this error type.
    ThrottledThen(&'static str),
}

struct World {
    mem: Mem,
    gate: Gate,
    /// `(operation, the clock in ms)` of every gateway call.
    gateway: Vec<(String, u64)>,
    /// The Run item as each `prepare` that decided a wait left it: its status, phase and `statusReason`.
    seen: Vec<(GoalStatus, GoalPhase, Option<String>)>,
    prepares: u32,
    builder: tokio::runtime::Handle,
}

impl World {
    fn new(mem: &Mem, gate: Gate) -> World {
        World {
            mem: mem.clone(),
            gate,
            gateway: vec![],
            seen: vec![],
            prepares: 0,
            builder: tokio::runtime::Handle::current(),
        }
    }

    fn calls_of(&self, op: &str) -> Vec<u64> {
        self.gateway
            .iter()
            .filter(|(o, _)| o == op)
            .map(|(_, t)| *t)
            .collect()
    }
}

fn throttled(op: &str) -> (String, String) {
    let call = if op == "new-repo" {
        format!(
            "CreateRepository of {NEW}: service error: TooManyRequestsException: Too many requests"
        )
    } else {
        "GetRepository of hamh-e2e-python-calc: service error: ThrottlingException: Rate exceeded"
            .to_string()
    };
    ("Throttled".into(), format!("throttled: CodeCommit {call}"))
}

impl Lambdas for World {
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)> {
        match function {
            "run-session" => {
                let op: Op = serde_json::from_value(payload.clone())
                    .map_err(|e| ("RunSessionInvalid".into(), e.to_string()))?;
                let is_prepare = matches!(op, Op::Prepare { .. });
                let deps = self.mem.deps();
                let h = self.builder.clone();
                let out = tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)))
                    .map_err(|e| (e.error_type().to_string(), e.to_string()));
                // Review of D1395b: the Run item as each `prepare` that decided a wait left it (its answer holds the pause); the `prepare`
                // after the Wait state builds the payloads and changes nothing on the item.
                if is_prepare {
                    self.prepares += 1;
                    if out.as_ref().is_ok_and(|v| v.get("wait").is_some()) {
                        let r = self.mem.run();
                        self.seen.push((r.status, r.phase, r.status_reason.clone()));
                    }
                }
                out
            }
            "repo-gateway" => {
                let req: GatewayRequest = serde_json::from_value(payload.clone())
                    .expect("the gateway parses the payload");
                let op = payload["operation"].as_str().unwrap().to_string();
                let now = self.mem.config().now_ms();
                self.gateway.push((op.clone(), now));
                let tries = u32::try_from(self.calls_of(&op).len()).unwrap();
                match (self.gate, req) {
                    (Gate::StageThrottled(n), GatewayRequest::Stage(_)) if tries <= n => {
                        Err(throttled(&op))
                    }
                    (Gate::CreateThrottled(n), GatewayRequest::NewRepo(_)) if tries <= n => {
                        Err(throttled(&op))
                    }
                    (Gate::Forever, GatewayRequest::Stage(_)) => Err(throttled(&op)),
                    (Gate::ThrottledThen(_), GatewayRequest::Stage(_)) if tries == 1 => {
                        Err(throttled(&op))
                    }
                    (Gate::Fails(kind) | Gate::ThrottledThen(kind), GatewayRequest::Stage(_)) => {
                        Err((kind.into(), format!("{kind}: the gateway's answer")))
                    }
                    (_, GatewayRequest::NewRepo(_)) => Ok(json!({"repo": NEW})),
                    (_, GatewayRequest::Stage(_)) => Ok(staged()),
                    (_, GatewayRequest::PushPr(_)) => {
                        Ok(json!({"url": "https://example.invalid/pr/1"}))
                    }
                    // Issues 1336 and 1393: control-api invokes these three; the run machine never does.
                    (
                        _,
                        GatewayRequest::BaseExists(_)
                        | GatewayRequest::FetchBranch(_)
                        | GatewayRequest::StageMessageBranch(_)
                        | GatewayRequest::PostReport(_),
                    ) => panic!("the run machine invokes no base-exists or fetch-branch"),
                    // Issue 1471: the pull request check machine asks pr-check; the run machine never does.
                    (_, GatewayRequest::PrCheck(_)) => {
                        panic!("the run machine invokes no pr-check")
                    }
                }
            }
            "bundle-validator" => Ok(json!({"pass": true, "violations": []})),
            "packager" => Ok(
                json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096}),
            ),
            other => panic!("unknown function {other}"),
        }
    }

    fn event(&mut self, _function: &str, _payload: Value) -> Result<(), (String, String)> {
        Ok(())
    }

    fn wait(&mut self, _function: &str, _token: &str) -> Wait {
        let n = self
            .mem
            .invocations()
            .last()
            .and_then(|b| b["turn"].as_u64())
            .map_or(1, |t| u32::try_from(t).unwrap());
        self.mem.put_bundle_t(n);
        self.mem.put_summary_t(
            n,
            &summary(DirectOutcome::ReportedDone, Some("Added pct(a, b)."), true),
        );
        Wait::Success(turn_output(true))
    }
}

/// The run seeded with `target` and `extra` request members, the clock at the walk's execution start.
fn seeded(target: RunTarget, extra: Value) -> Mem {
    set_clock(u64::try_from(parse_utc_unix(EXECUTION_START).unwrap()).unwrap() * 1_000);
    clear_pauses();
    let mem = Mem::default();
    mem.seed_with_members(target, "Add percent_change(a, b) with tests", MODEL, extra);
    mem
}

fn input() -> Value {
    json!({"runId": RUN})
}

fn utc_ms(ms: u64) -> String {
    harness_protocol::common::rfc3339_of_unix(i64::try_from(ms / 1000).unwrap())
}

fn entered(trace: &[String], state: &str) -> usize {
    trace.iter().filter(|s| *s == state).count()
}

/// The ceiling of the pause after the `k`th throttle (1 or more): 10 s doubling, at most 240 s (the most run-session waits in one call).
fn ceiling_ms(k: u32) -> u64 {
    (10_000u64 << (k - 1).min(16)).min(240_000)
}

#[tokio::test(flavor = "multi_thread")]
async fn i1395b_get_repository_throttled_three_times_then_answered_waits_then_starts_never_blocked()
{
    let mem = seeded(repo_target(), json!({}));
    let mut w = World::new(&mem, Gate::StageThrottled(3));
    let out = walk(&direct_definition(), input(), &mut w);
    assert!(
        !out.trace.contains(&"Blocked".to_string()),
        "{:?}",
        out.trace
    );
    assert_eq!(mem.run().status, GoalStatus::Complete, "{:?}", out.caught);
    // Review of D1395b, ruling 1: each throttle passes Prepare twice, once to decide the pause and once after the Wait state slept it.
    assert_eq!(entered(&out.trace, "Prepare"), 1 + 2 * 3, "{:?}", out.trace);
    assert_eq!(entered(&out.trace, "PlanningWait"), 3, "{:?}", out.trace);
    assert_eq!(entered(&out.trace, "StageRepo"), 4);
    assert_eq!(w.calls_of("stage").len(), 4);
    let caught: Vec<&(String, String)> = out
        .caught
        .iter()
        .filter(|(_, e)| e == "Throttled")
        .collect();
    assert_eq!(caught.len(), 3, "{:?}", out.caught);
    assert!(caught.iter().all(|(s, _)| s == "StageRepo"));
    // The throttle is not retried by the state's own retry: it goes back to Prepare, which waits.
    assert!(
        !out.retries.iter().any(|(s, _)| s == "StageRepo"),
        "{:?}",
        out.retries
    );
    let p = pauses();
    assert_eq!(p.len(), 3, "{p:?}");
    // Ruling 2: each pause is at most the larger of the backoff's ceiling and the history budget's term, drawn up to one and a half times
    // the time left over the tries the budget still holds; whole seconds.
    let deadline =
        u64::try_from(parse_utc_unix(EXECUTION_START).unwrap()).unwrap() * 1000 + 86_400_000;
    let t = w.calls_of("stage");
    for (k, ms) in p.iter().enumerate() {
        let tries_left = WAIT_TRIES - u64::try_from(k).unwrap();
        let budget = (deadline - t[k]) / tries_left;
        let most = ceiling_ms(u32::try_from(k).unwrap() + 1).max(budget + budget / 2);
        assert!(*ms <= most.div_ceil(1000) * 1000, "pause {k}: {ms} ms");
        assert_eq!(ms % 1000, 0, "pause {k}: whole seconds");
    }
    // The tries are the pauses apart: each try of the stage comes when the pause before it ended.
    for k in 0..3 {
        assert_eq!(t[k + 1] - t[k], p[k], "{t:?} {p:?}");
    }
    // The run that started carries no wait reason any more.
    assert_eq!(mem.run().status_reason, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1395b_a_waiting_run_reads_planning_with_the_call_and_the_time_of_the_next_try() {
    let mem = seeded(repo_target(), json!({}));
    let mut w = World::new(&mem, Gate::StageThrottled(2));
    let out = walk(&direct_definition(), input(), &mut w);
    assert_eq!(mem.run().status, GoalStatus::Complete, "{:?}", out.trace);
    assert_eq!(w.seen.len(), 2, "{:?}", w.seen);
    let t = w.calls_of("stage");
    for (k, (status, phase, reason)) in w.seen.iter().enumerate() {
        assert_eq!(*status, GoalStatus::Active);
        assert_eq!(*phase, GoalPhase::Planning);
        let reason = reason.as_deref().unwrap();
        assert!(reason.starts_with("throttled: "), "{reason}");
        assert!(
            reason.contains("CodeCommit GetRepository of hamh-e2e-python-calc"),
            "{reason}"
        );
        // The time of the next try, which is when the gateway was asked again.
        let next = utc_ms(t[k + 1]);
        assert!(
            reason.contains(&format!("the next try is at {next}")),
            "{reason} / {next}"
        );
        assert!(
            !reason.contains("Rate exceeded") || reason.len() < 300,
            "{reason}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1395b_a_throttled_create_repository_waits_and_the_repository_is_created_once() {
    let target: RunTarget =
        serde_json::from_value(json!({"mode": "new-repo", "repo": format!("cc:{NEW}")})).unwrap();
    let mem = seeded(target, json!({}));
    let mut w = World::new(&mem, Gate::CreateThrottled(2));
    let out = walk(&direct_definition(), input(), &mut w);
    assert!(
        !out.trace.contains(&"Blocked".to_string()),
        "{:?}",
        out.trace
    );
    assert_eq!(mem.run().status, GoalStatus::Complete);
    assert_eq!(w.calls_of("new-repo").len(), 3);
    assert_eq!(w.calls_of("stage").len(), 1);
    assert_eq!(pauses().len(), 2);
    let (_, _, reason) = &w.seen[0];
    assert!(
        reason
            .as_deref()
            .unwrap()
            .contains(&format!("CodeCommit CreateRepository of {NEW}")),
        "{reason:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1395b_a_throttle_past_the_runs_time_limit_ends_the_run_blocked_naming_the_call_and_how_long()
 {
    // The run may last 2 hours (`--max-run-hours 2`); CodeCommit throttles every try.
    let mem = seeded(repo_target(), json!({"maxRunS": 7_200}));
    let start_ms = mem.config().now_ms();
    let mut w = World::new(&mem, Gate::Forever);
    let out = walk(&direct_definition(), input(), &mut w);
    assert_eq!(
        out.trace.last().unwrap(),
        "Blocked",
        "{:?}",
        &out.trace[out.trace.len() - 5..]
    );
    let run = mem.run();
    assert_eq!(run.status, GoalStatus::Blocked);
    let reason = run.status_reason.unwrap();
    assert!(
        reason.starts_with(
            "blocked: CodeCommit GetRepository of hamh-e2e-python-calc throttled for "
        ),
        "{reason}"
    );
    assert!(reason.contains("until the run's time limit"), "{reason}");
    assert!(!reason.contains("unavailable"), "{reason}");
    // Every try came before the time limit, and the run waited for most of it: of the 14 slots of a 2-hour wait the last try's is slot 13
    // at 5,399 s, and its try wakes at least 3/4 of its gap after slot 12 (3,985 s), at 5,045 s, less than 2,400 s before the deadline.
    let tries = w.calls_of("stage");
    assert!(tries.len() > 10, "{}", tries.len());
    let deadline = start_ms + 7_200_000;
    assert!(tries.iter().all(|t| *t < deadline), "{tries:?}");
    assert!(*tries.last().unwrap() > deadline - 2_400_000, "{tries:?}");
    // The goal.blocked event says the same.
    let blocked = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "goal.blocked")
        .unwrap()
        .1;
    assert!(blocked.to_string().contains("throttled for "), "{blocked}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1395b_a_refusal_an_invalid_input_and_an_access_denial_still_block_without_a_wait() {
    for kind in ["Refused", "Invalid", "Unavailable"] {
        let mem = seeded(repo_target(), json!({}));
        let mut w = World::new(&mem, Gate::Fails(kind));
        let out = walk(&direct_definition(), input(), &mut w);
        assert_eq!(
            out.trace.last().unwrap(),
            "Blocked",
            "{kind}: {:?}",
            out.trace
        );
        assert_eq!(entered(&out.trace, "Prepare"), 1, "{kind}: {:?}", out.trace);
        assert!(pauses().is_empty(), "{kind}: {:?}", pauses());
        assert_eq!(mem.run().status, GoalStatus::Blocked, "{kind}");
        let reason = mem.run().status_reason.unwrap();
        assert!(
            reason.contains(&format!("{kind}: the gateway's answer")),
            "{kind}: {reason}"
        );
    }
    // A refusal after a throttle blocks at once too: one wait, then the refusal's reason.
    let mem = seeded(repo_target(), json!({}));
    let mut w = World::new(&mem, Gate::ThrottledThen("Refused"));
    let out = walk(&direct_definition(), input(), &mut w);
    assert_eq!(out.trace.last().unwrap(), "Blocked");
    assert_eq!(w.calls_of("stage").len(), 2);
    assert_eq!(pauses().len(), 1);
    let reason = mem.run().status_reason.unwrap();
    assert!(reason.contains("Refused: the gateway's answer"), "{reason}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1395b_a_throttle_to_the_end_of_the_longest_run_stays_inside_the_history_of_one_execution()
{
    // The longest wait, throttled on every try: a run whose time limit lies past what the history allows (400 hours, which the machine's
    // timeout leaves room for after the run's own time), so the wait ends at its deadline of 324 hours, blocked with the throttle named.
    // A run of 720 hours waits less: the machine's timeout bounds it first (the test below).
    let mem = seeded(repo_target(), json!({"maxRunS": 1_440_000}));
    let mut w = World::new(&mem, Gate::Forever);
    let out = walk(&direct_definition(), input(), &mut w);
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    let reason = mem.run().status_reason.unwrap();
    assert!(
        reason.contains("CodeCommit GetRepository of hamh-e2e-python-calc throttled for "),
        "{reason}"
    );
    // The walk of the wait and the block, and the most the rest of a run can add (every other state with every retry, 256 sessions),
    // fit in the 25,000 events of one execution.
    let rest = worst_rest_of_a_run();
    assert!(out.events + rest <= 25_000, "{} + {rest}", out.events);
    // The wait itself was long: more than a day of tries. Review of D1395b, ruling 2: no count of tries ends it; the history budget spaces
    // the tries (at most the tries it holds) and the run's own deadline, 324 hours, ends the wait.
    let t = w.calls_of("stage");
    assert!(t.last().unwrap() - t[0] > 86_400_000, "{t:?}");
    let most = usize::try_from(WAIT_TRIES).unwrap();
    assert!(t.len() <= most, "{} tries", t.len());
    assert!(reason.contains("until the run's time limit"), "{reason}");
    assert!(!reason.contains("640 tries"), "{reason}");
}

/// The history events every state of the definition but the planning states can write, each with every retry, the session loop 256 times
/// over: an upper bound of what a run adds after its planning.
fn worst_rest_of_a_run() -> u64 {
    let def = direct_definition();
    let states = def["States"].as_object().unwrap();
    let of = |name: &str| -> u64 {
        let st = &states[name];
        if st["Type"] != "Task" {
            return support::asl::OTHER_STATE_EVENTS;
        }
        let attempts = 1 + st["Retry"].as_array().map_or(0, |rs| {
            rs.iter()
                .map(|r| r["MaxAttempts"].as_u64().unwrap_or(3))
                .sum::<u64>()
        });
        let per = support::asl::ATTEMPT_EVENTS
            + u64::from(
                st["Resource"]
                    .as_str()
                    .unwrap()
                    .ends_with("waitForTaskToken"),
            );
        support::asl::TASK_EVENTS + per * attempts
    };
    let session = [
        "StartSession",
        "HasResult",
        "Recover",
        "NextSlice",
        "SliceChoice",
        // Issue 1395, the review of the merged planning wait: every pass also goes through the pause (issues 1402 and 1420).
        "PauseCheck",
        "Pause",
        "ResetSession",
    ];
    let planning = ["Name", "Prepare", "NeedsRepo", "CreateRepo", "StageRepo"];
    let once: u64 = states
        .keys()
        .filter(|n| !session.contains(&n.as_str()) && !planning.contains(&n.as_str()))
        .map(|n| of(n))
        .sum();
    let loop_: u64 = session.iter().map(|n| of(n)).sum();
    once + 257 * loop_
}

/// The run machine's `TimeoutSeconds` (`statemachines/direct.asl.json`), read from the definition.
fn machine_timeout_ms() -> u64 {
    direct_definition()["TimeoutSeconds"].as_u64().unwrap() * 1000
}

/// The most the states after the session loop can take, every Task at its timeout on every attempt plus the retries' waits: the
/// delivery of a run that started after its wait. `planning_wait::DELIVERY_RESERVE_S` keeps at least this.
fn worst_delivery_ms() -> u64 {
    let def = direct_definition();
    [
        "Plan",
        "ValidateBundle",
        "ScoreRisk",
        "PushPullRequest",
        "Package",
        "Finalize",
    ]
    .iter()
    .map(|n| {
        let st = &def["States"][*n];
        let mut attempts = 1;
        let mut waits = 0.0;
        for r in st["Retry"].as_array().into_iter().flatten() {
            let m = r["MaxAttempts"].as_u64().unwrap_or(3);
            let (iv, b) = (
                r["IntervalSeconds"].as_f64().unwrap_or(1.0),
                r["BackoffRate"].as_f64().unwrap_or(2.0),
            );
            attempts += m;
            waits += (0..m)
                .map(|i| iv * b.powi(i32::try_from(i).unwrap()))
                .sum::<f64>();
        }
        (st["TimeoutSeconds"].as_u64().unwrap() * attempts + waits.ceil() as u64) * 1000
    })
    .sum()
}

#[tokio::test(flavor = "multi_thread")]
async fn i1395b_a_wait_leaves_the_runs_whole_time_and_its_delivery_inside_the_run_machines_timeout()
{
    // A run of the longest total, 720 hours: the session time is counted from the first session, so a wait at planning comes on top of
    // it. The wait must end where the whole total and the longest delivery still end before the machine's `TimeoutSeconds`, or the
    // execution times out and the reaper clears the run with its work undelivered.
    let total_ms = 2_592_000_000u64;
    let mem = seeded(repo_target(), json!({"maxRunS": 2_592_000}));
    let start_ms = mem.config().now_ms();
    let mut w = World::new(&mem, Gate::Forever);
    walk(&direct_definition(), input(), &mut w);
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    let latest = start_ms + machine_timeout_ms() - total_ms - worst_delivery_ms();
    let tries = w.calls_of("stage");
    let last = *tries.last().unwrap();
    assert!(
        last < latest,
        "the last try at +{} s; it must come before +{} s",
        (last - start_ms) / 1000,
        (latest - start_ms) / 1000
    );
    // The reason says the run's time is the bound, not a count of tries.
    let reason = mem.run().status_reason.unwrap();
    assert!(
        reason.contains("CodeCommit GetRepository of hamh-e2e-python-calc throttled for "),
        "{reason}"
    );
    assert!(reason.contains("time"), "{reason}");
}

#[test]
fn i1395b_the_delivery_reserve_of_the_wait_covers_the_longest_delivery_of_the_definition() {
    assert!(
        run_session::planning_wait::DELIVERY_RESERVE_S * 1000 >= worst_delivery_ms(),
        "{} s < {} ms",
        run_session::planning_wait::DELIVERY_RESERVE_S,
        worst_delivery_ms()
    );
    assert_eq!(
        u64::try_from(run_session::hold::RUN_MACHINE_TIMEOUT_S).unwrap() * 1000,
        machine_timeout_ms()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1395b_a_run_cleared_while_it_waits_keeps_no_wait_reason() {
    // The execution of a run that waits ends early (the stage is torn down, the execution is stopped): the reaper clears the run, and the
    // reason that promised a next try comes off with it.
    // The Run item as a wait leaves it: active, in planning, with the reason the wait writes.
    let mem = seeded(repo_target(), json!({}));
    let reason = "throttled: CodeCommit GetRepository of hamh-e2e-python-calc is throttled since 2026-09-21T14:13:20Z (try 1); the run waits, and the next try is at 2026-09-21T14:13:23Z";
    mem.0
        .runs
        .lock()
        .unwrap()
        .get_mut(RUN)
        .unwrap()
        .status_reason = Some(reason.into());
    let ended = json!({"version": "0", "id": "e-1", "source": "aws.states", "detail-type": "Step Functions Execution Status Change",
        "detail": {"status": "ABORTED", "name": RUN, "stateMachineArn": MACHINE, "executionArn": format!("{MACHINE}:{RUN}"),
            "stopDate": 1_790_000_100_000u64}});
    let (out, _) = run_session::lambda::serve_event(&mem.deps(), ended).await;
    assert!(out.is_ok(), "{out:?}");
    let run = mem.run();
    assert_eq!(run.status, GoalStatus::Cleared);
    assert_eq!(run.status_reason, None);
}

#[test]
fn i1395b_the_end_of_the_wait_is_the_runs_time_or_less_for_a_long_run() {
    use run_session::planning_wait::deadline_ms;
    let start = "2026-09-21T14:13:20.000Z";
    let start_ms = u64::try_from(parse_utc_unix(EXECUTION_START).unwrap()).unwrap() * 1000;
    let h = 3_600_000u64;
    // The default of 24 hours and a run of 400 hours: their own time; the run of 400 hours ends at 324 hours, where its total and the
    // reserve still fit 730 hours.
    assert_eq!(deadline_ms(Some(start), None, 0) - start_ms, 24 * h);
    assert_eq!(
        deadline_ms(Some(start), Some(1_440_000), 0) - start_ms,
        324 * h
    );
    // 720 hours: 730 - 720 - 6 = 4 hours.
    assert_eq!(
        deadline_ms(Some(start), Some(2_592_000), 0) - start_ms,
        4 * h
    );
}

#[test]
fn i1395b_the_nominal_ceilings_of_the_tries_the_history_holds_add_up_to_41_min_10_s() {
    // Issue 1395 part two (ruling 7 of the second review): the earlier test summed 640 backoff pauses against a count of its own that no
    // product code used. What the product holds now is the schedule's nominal part: 10 s doubling to 240 s for the tries the history holds,
    // the time a wait of up to about 41 minutes spends without spreading the rest of its span over the later tries (14 tries since the
    // review of the merged planning wait counts the pause of the session loop).
    use run_session::planning_wait::{WAIT_TRIES_MAX, ceiling_ms, slot_ms};
    assert_eq!(u64::from(WAIT_TRIES_MAX), WAIT_TRIES);
    let sum: u64 = (1..=WAIT_TRIES_MAX).map(ceiling_ms).sum();
    assert_eq!(sum, (10 + 20 + 40 + 80 + 160 + 9 * 240) * 1000);
    assert_eq!(sum, (41 * 60 + 10) * 1000);
    // A span that long has nothing to spread: every slot is the sum of the ceilings before it, and the last is the span.
    assert_eq!(slot_ms(WAIT_TRIES_MAX, sum), sum);
    assert_eq!(slot_ms(1, sum), 10_000);
    assert_eq!(slot_ms(7, sum), 310_000 + 240_000 + 240_000);
}
