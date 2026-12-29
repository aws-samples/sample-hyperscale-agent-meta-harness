//! Issue 1395 part two, the review of its second round: the planning wait keeps a fast first retry and ends at the deadline on every path.
//!
//! The tries are slots anchored at the first throttle (`since`) and the deadline D, H = D - since: nominal ceilings of 10 s doubling to
//! 240 s, their sums B_i, and the rest of the time spread over the later slots by a cube, T_i = min(H, B_i + E x (max(i - 6, 0) / (N - 6))^3)
//! with E = max(H - B_N, 0). A try wakes inside its slot, at 3/4 to all of its gap, drawn from the run id and the try, so the same inputs
//! give the same schedule; a try that finds its slot past takes the first future one. A Lambda throttle of `Prepare` that outlasts its
//! Retry loops through `PlanningPause`, and the machine itself ends that loop at the deadline or when the history has no room for another.
//! A run cleared while it waited keeps no wait reason. The real `statemachines/direct.asl.json` is walked over run-session's real ops;
//! clocks and pauses are the fakes' own. No network.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::gateway::GatewayRequest;
use harness_protocol::common::{parse_utc_unix, rfc3339_of_unix};
use harness_protocol::direct::DirectOutcome;
use harness_protocol::goal::GoalStatus;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::asl::{EXECUTION_START, Lambdas, Wait, direct_definition, walk};
use support::fakes::*;

const LAMBDA_THROTTLE: (&str, &str) = ("Lambda.TooManyRequestsException", "Rate Exceeded.");
const THROTTLED: &str = "throttled: CodeCommit GetRepository of hamh-e2e-python-calc: service error: ThrottlingException: Rate exceeded";
const H_MS: u64 = 3_600_000;

/// What the fakes throttle.
#[derive(Default)]
struct Throttles {
    /// `stage` answers `Throttled` this many times (`u32::MAX`: always), then stages.
    stage: u32,
    /// The invoke of repo-gateway for `stage` is throttled by Lambda this many times.
    stage_lambda: u32,
    /// From this invoke of run-session for `prepare` on (1 is the first), Lambda throttles every one; 0: none.
    prepare_lambda_from: u32,
}

struct World {
    mem: Mem,
    t: Throttles,
    /// The clock in ms at every `stage` call that reached repo-gateway.
    stages: Vec<u64>,
    stage_invokes: u32,
    prepare_invokes: u32,
    builder: tokio::runtime::Handle,
}

impl World {
    fn new(mem: &Mem, t: Throttles) -> World {
        World {
            mem: mem.clone(),
            t,
            stages: vec![],
            stage_invokes: 0,
            prepare_invokes: 0,
            builder: tokio::runtime::Handle::current(),
        }
    }
}

fn lambda_throttle() -> Result<Value, (String, String)> {
    Err((LAMBDA_THROTTLE.0.to_string(), LAMBDA_THROTTLE.1.to_string()))
}

impl Lambdas for World {
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)> {
        match function {
            "run-session" => {
                let op: Op = serde_json::from_value(payload.clone())
                    .map_err(|e| ("RunSessionInvalid".into(), e.to_string()))?;
                if matches!(op, Op::Prepare { .. }) {
                    self.prepare_invokes += 1;
                    if self.t.prepare_lambda_from > 0
                        && self.prepare_invokes >= self.t.prepare_lambda_from
                    {
                        return lambda_throttle();
                    }
                }
                let deps = self.mem.deps();
                let h = self.builder.clone();
                tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)))
                    .map_err(|e| (e.error_type().to_string(), e.to_string()))
            }
            "repo-gateway" => match serde_json::from_value(payload.clone()).unwrap() {
                GatewayRequest::Stage(_) => {
                    self.stage_invokes += 1;
                    if self.stage_invokes <= self.t.stage_lambda {
                        return lambda_throttle();
                    }
                    self.stages.push(self.mem.config().now_ms());
                    if u32::try_from(self.stages.len()).unwrap() <= self.t.stage {
                        Err(("Throttled".into(), THROTTLED.into()))
                    } else {
                        Ok(staged())
                    }
                }
                GatewayRequest::NewRepo(_) => Ok(json!({"repo": "hamh-e2e-new-20261217"})),
                GatewayRequest::PushPr(_) => Ok(json!({"url": "https://example.invalid/pr/1"})),
                // Issues 1336 and 1393: control-api invokes these three; the run machine never does.
                GatewayRequest::BaseExists(_)
                | GatewayRequest::FetchBranch(_)
                | GatewayRequest::StageMessageBranch(_)
                | GatewayRequest::PostReport(_) => {
                    panic!("the run machine invokes no base-exists or fetch-branch")
                }
                // Issue 1471: the pull request check machine asks pr-check; the run machine never does.
                GatewayRequest::PrCheck(_) => panic!("the run machine invokes no pr-check"),
            },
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
        self.mem.put_bundle_t(1);
        self.mem.put_summary_t(
            1,
            &summary(DirectOutcome::ReportedDone, Some("Added pct(a, b)."), true),
        );
        Wait::Success(turn_output(true))
    }
}

fn start_ms() -> u64 {
    u64::try_from(parse_utc_unix(EXECUTION_START).unwrap()).unwrap() * 1_000
}

fn seeded(extra: Value) -> Mem {
    set_clock(start_ms());
    clear_pauses();
    let mem = Mem::default();
    mem.seed_with_members(
        repo_target(),
        "Add percent_change(a, b) with tests",
        MODEL,
        extra,
    );
    mem
}

fn input() -> Value {
    json!({"runId": RUN})
}

/// The tries one execution's history holds for a wait, from the measured resource (25,000 events), the rest of a run (23,882 kept),
/// planning once (110) and the worst decided try of the definition (72 events: the step, `Prepare` and `NeedsRepo` twice and
/// `PlanningWait`; the Choice and the Pass that bound the loop of a Lambda throttle are not on a decided try's path).
const WAIT_TRIES: u64 = (25_000 - 23_882 - 110) / 72;

/// The slot offsets T_0 .. T_N of ruling 1 in ms, worked out here from its text: c_i = min(10 x 2^(i-1), 240) s, B_i their sums, K = 6,
/// E = max(H - B_N, 0), T_i = min(H, B_i + E x (max(i - K, 0) / (N - K))^3).
fn slots(h_ms: u64) -> Vec<u64> {
    let n = WAIT_TRIES;
    let c = |i: u64| (10_000u64 << (i - 1).min(16)).min(240_000);
    let mut b = vec![0u64];
    for i in 1..=n {
        b.push(b[usize::try_from(i - 1).unwrap()] + c(i));
    }
    let e = h_ms.saturating_sub(b[usize::try_from(n).unwrap()]);
    (0..=n)
        .map(|i| {
            let k = u128::from(i.saturating_sub(6));
            let spread = u128::from(e) * k.pow(3) / u128::from(n - 6).pow(3);
            h_ms.min(b[usize::try_from(i).unwrap()] + u64::try_from(spread).unwrap())
        })
        .collect()
}

/// The history events every state but the planning states can write, each with every retry, the session loop 257 times over.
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
        let token = u64::from(
            st["Resource"]
                .as_str()
                .unwrap()
                .ends_with("waitForTaskToken"),
        );
        support::asl::TASK_EVENTS + (support::asl::ATTEMPT_EVENTS + token) * attempts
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
        .filter(|n| !n.starts_with("Planning"))
        .map(|n| of(n))
        .sum();
    once + 257 * session.iter().map(|n| of(n)).sum::<u64>()
}

/// `prepare` as the machine calls it after a throttle of StageRepo, with `prep` the answer the machine holds (none at the first throttle).
async fn prepare_after_throttle(mem: &Mem, prep: Option<Value>) -> Result<Value, String> {
    let cause = json!({"errorType": "Throttled", "errorMessage": THROTTLED});
    let mut state =
        json!({"runId": RUN, "throttled": {"Error": "Throttled", "Cause": cause.to_string()}});
    if let Some(p) = prep {
        state["prep"] = json!({"result": p});
    }
    let op: Op = serde_json::from_value(
        json!({"op": "prepare", "runId": RUN, "state": state, "startedAt": EXECUTION_START}),
    )
    .unwrap();
    handle(&mem.deps(), &op).await.map_err(|e| e.to_string())
}

/// A Step Functions status change of the run's execution: it ended ABORTED.
fn aborted() -> Value {
    json!({"version": "0", "id": "e-1", "source": "aws.states", "detail-type": "Step Functions Execution Status Change",
        "detail": {"status": "ABORTED", "name": RUN, "stateMachineArn": MACHINE, "executionArn": format!("{MACHINE}:{RUN}"),
            "stopDate": 1_790_000_100_000u64}})
}

fn throttled_walk(extra: Value, t: Throttles) -> (Mem, World, support::asl::Walked) {
    let mem = seeded(extra);
    let mut w = World::new(&mem, t);
    let out = walk(&direct_definition(), input(), &mut w);
    (mem, w, out)
}

// ---- ruling 1: the schedule ----------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfixfix_a_default_runs_first_pause_is_at_most_10_s_and_its_seventh_at_most_405_s() {
    let (mem, _, out) = throttled_walk(
        json!({}),
        Throttles {
            stage: 7,
            ..Throttles::default()
        },
    );
    assert_eq!(mem.run().status, GoalStatus::Complete, "{:?}", out.caught);
    assert_eq!(out.wait_seconds().len(), 7, "{:?}", out.wait_seconds());
    assert!(
        out.wait_seconds()[0] <= 10,
        "the first pause: {:?}",
        out.wait_seconds()
    );
    assert!(
        // The seventh gap of a 24-hour wait of 14 tries is 403.9 s: at most 404 s once rounded up, and a second for the clock.
        out.wait_seconds()[6] <= 405,
        "the seventh pause: {:?}",
        out.wait_seconds()
    );
    // The doubling phase: each of the first six pauses is at most its ceiling of 10 s doubling to 240 s.
    for (k, s) in out.wait_seconds().iter().take(6).enumerate() {
        assert!(*s <= (10u64 << k).min(240), "pause {}: {s} s", k + 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfixfix_a_wait_of_324_hours_leaves_no_gap_of_an_hour_in_its_first_30_minutes() {
    // A run of 400 hours waits up to 324 hours (`deadline_ms`); CodeCommit throttles every try. With the 14 tries the history holds, the
    // slots of that wait are at 0.15 h (slot 6), 0.85 h (slot 7) and 5.34 h (slot 8): the early tries keep the backoff, and the later ones
    // are hours apart.
    let (_, w, _) = throttled_walk(
        json!({"maxRunS": 1_440_000}),
        Throttles {
            stage: u32::MAX,
            ..Throttles::default()
        },
    );
    let t = &w.stages;
    assert!(t.len() > 10, "{} tries", t.len());
    for k in 1..t.len() {
        if t[k - 1] - t[0] < H_MS / 2 {
            assert!(
                t[k] - t[k - 1] < H_MS,
                "the gap after try {k} at +{} s is {} s",
                (t[k - 1] - t[0]) / 1000,
                (t[k] - t[k - 1]) / 1000
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfixfix_the_tries_to_the_deadline_are_at_most_the_tries_the_history_holds() {
    for (extra, h) in [(json!({}), 24), (json!({"maxRunS": 1_440_000}), 324)] {
        let (mem, w, out) = throttled_walk(
            extra,
            Throttles {
                stage: u32::MAX,
                ..Throttles::default()
            },
        );
        assert_eq!(mem.run().status, GoalStatus::Blocked, "{h} h");
        let tries = u64::try_from(w.stages.len()).unwrap();
        assert!(tries <= WAIT_TRIES, "{h} h: {tries} tries");
        assert!(out.events + worst_rest_of_a_run() <= 25_000, "{h} h");
        // The deadline wake is no try: it ends the wait at the deadline exactly.
        assert_eq!(mem.config().now_ms(), start_ms() + h * H_MS, "{h} h");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfixfix_the_schedule_is_the_same_for_the_same_inputs() {
    // Two waits of the same run, from the same state and the same clock, decide the same pauses, try after try.
    let mut answers: Vec<Vec<(Value, Option<String>)>> = vec![];
    for _ in 0..2 {
        let mem = seeded(json!({}));
        let mut prep: Option<Value> = None;
        let mut seen = vec![];
        for _ in 0..8 {
            let out = prepare_after_throttle(&mem, prep.clone()).await.unwrap();
            let pause_ms = out["wait"]["pauseS"].as_u64().unwrap() * 1000;
            seen.push((out.clone(), mem.run().status_reason));
            set_clock(mem.config().now_ms() + pause_ms);
            // The machine slept the pause, `prepare` built the payloads again (its answer carries the wait so far) and the step was
            // throttled once more.
            prep = Some(json!({"planningWait": out["planningWait"]}));
        }
        answers.push(seen);
    }
    assert_eq!(answers[0], answers[1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfixfix_a_try_that_finds_its_slot_past_takes_the_first_future_slot_and_counts_the_skipped_ones()
 {
    // The first throttle was at the execution's start (try 1); the next decision comes an hour later (time spent in Lambda-throttle loops).
    let mem = seeded(json!({}));
    let since = rfc3339_of_unix(i64::try_from(start_ms() / 1000).unwrap());
    let prep =
        json!({"planningWait": {"since": since, "tries": 1, "nextAtMs": start_ms() + 10_000}});
    let now = start_ms() + H_MS;
    set_clock(now);
    let out = prepare_after_throttle(&mem, Some(prep)).await.unwrap();
    let t = slots(24 * H_MS);
    let first_future = t.iter().position(|o| start_ms() + *o > now).unwrap();
    assert!(first_future > 3, "{first_future}");
    assert_eq!(
        out["planningWait"]["tries"],
        json!(first_future),
        "the slots that passed count as spent tries: {out}"
    );
    let wake = now + out["wait"]["pauseS"].as_u64().unwrap() * 1000;
    assert!(
        wake <= start_ms() + t[first_future] + 999,
        "the wake at +{} s is past its slot at +{} s",
        (wake - start_ms()) / 1000,
        t[first_future] / 1000
    );
}

// ---- ruling 2: the machine ends the Lambda-throttle loop --------------------------------------------------------------------------------

/// The run ended blocked at the end of the Lambda-throttle loop, its reason naming run-session's throttled invoke and `tail`.
fn blocked_by_the_machine(mem: &Mem, out: &support::asl::Walked, tail: &str) {
    let last = &out.trace[out.trace.len().saturating_sub(6)..];
    assert_eq!(out.trace.last().unwrap(), "Blocked", "{last:?}");
    assert!(out.trace.contains(&"PlanningLeft".to_string()), "{last:?}");
    assert_eq!(mem.run().status, GoalStatus::Blocked, "{last:?}");
    let got = mem.run().status_reason.unwrap();
    assert!(
        got.starts_with("blocked: Lambda Invoke of run-session throttled for "),
        "{got}"
    );
    assert!(got.contains(tail), "{got}");
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfixfix_a_lambda_throttle_of_prepare_that_lasts_to_the_deadline_ends_blocked_at_the_deadline()
 {
    // The run may last 2 hours. CodeCommit throttles the first try; from then on Lambda throttles every invoke of `Prepare` (the decision
    // of that try is the first two invokes: the one after the stage, and the one after the wait is the third).
    // The run may last 30 minutes, the shortest run: the history holds about 31 loops of 120 s (about 1 h 2 min), so the deadline
    // comes first (14 tries since the review of the merged planning wait; a 2-hour run would end on the history).
    let deadline = start_ms() + H_MS / 2;
    let (mem, w, out) = throttled_walk(
        json!({"maxRunS": 1_800}),
        Throttles {
            stage: 1,
            prepare_lambda_from: 3,
            ..Throttles::default()
        },
    );
    blocked_by_the_machine(&mem, &out, "until the run's time limit");
    let now = mem.config().now_ms();
    assert!(
        now >= deadline,
        "blocked {} s early",
        (deadline - now) / 1000
    );
    assert!(
        now < deadline + 120_000,
        "blocked {} s after the deadline",
        (now - deadline) / 1000
    );
    assert_eq!(w.stages.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfixfix_a_lambda_throttle_of_prepare_that_outlasts_the_history_ends_blocked_naming_the_25000_events()
 {
    // A run of 24 hours: loops of 120 s fill the history's budget for the wait long before the deadline.
    let deadline = start_ms() + 24 * H_MS;
    let (mem, _, out) = throttled_walk(
        json!({}),
        Throttles {
            stage: 1,
            prepare_lambda_from: 3,
            ..Throttles::default()
        },
    );
    blocked_by_the_machine(
        &mem,
        &out,
        "; the run's Step Functions history (25,000 events) has no room for another try",
    );
    assert!(mem.config().now_ms() < deadline);
    // The whole wait and the most the rest of a run can add stay inside the history of one execution.
    let rest = worst_rest_of_a_run();
    assert!(out.events + rest <= 25_000, "{} + {rest}", out.events);
}

// ---- ruling 4: the deadline's edges -------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfixfix_the_deadline_wake_waits_to_the_deadline_rounded_up_and_says_the_run_waits_until_its_time_limit()
 {
    // The run may last 2 hours; the throttle comes 1.5 s and 0.4 s before the deadline: no try fits, so the run waits to the deadline,
    // rounded up to the whole second.
    let deadline = start_ms() + 2 * H_MS;
    for (before_ms, want_s) in [(1_500u64, 2u64), (400, 1)] {
        let mem = seeded(json!({"maxRunS": 7_200}));
        set_clock(deadline - before_ms);
        let out = prepare_after_throttle(&mem, None)
            .await
            .unwrap_or_else(|e| panic!("{before_ms} ms before the deadline: {e}"));
        assert_eq!(out["wait"]["pauseS"], want_s, "{out}");
        assert_eq!(out["wait"]["last"], true, "{out}");
        let reason = mem.run().status_reason.unwrap();
        assert!(reason.contains("waits until its time limit"), "{reason}");
        assert!(!reason.contains("next try"), "{reason}");
    }
    // At or past the deadline the run is blocked at once, with the time limit named.
    for after_ms in [0u64, 5_000] {
        let mem = seeded(json!({"maxRunS": 7_200}));
        set_clock(deadline + after_ms);
        let e = prepare_after_throttle(&mem, None).await.unwrap_err();
        assert!(e.contains("until the run's time limit"), "{e}");
    }
}

#[test]
fn d1395bfixfix_a_total_at_or_above_724_hours_leaves_no_wait_and_never_underflows() {
    use run_session::planning_wait::{DELIVERY_RESERVE_S, deadline_ms, wait_span_ms};
    let machine_ms = u64::try_from(run_session::hold::RUN_MACHINE_TIMEOUT_S).unwrap() * 1000;
    assert_eq!(machine_ms, 730 * H_MS);
    assert_eq!(DELIVERY_RESERVE_S, 6 * 3600);
    // 730 h - total - 6 h is zero at a total of 724 h and would be negative past it: no time is left for a wait, and nothing wraps.
    for total_h in [724u64, 725, 730, 800, u64::MAX / H_MS] {
        assert_eq!(wait_span_ms(total_h * H_MS, machine_ms), 0, "{total_h} h");
    }
    // Below the edge: the smaller of the total and what the machine leaves.
    assert_eq!(wait_span_ms(723 * H_MS, machine_ms), H_MS);
    assert_eq!(wait_span_ms(720 * H_MS, machine_ms), 4 * H_MS);
    assert_eq!(wait_span_ms(400 * H_MS, machine_ms), 324 * H_MS);
    assert_eq!(wait_span_ms(24 * H_MS, machine_ms), 24 * H_MS);
    // A machine shorter than the reserve leaves no wait either.
    assert_eq!(wait_span_ms(H_MS, 5 * H_MS), 0);
    // A Run item whose total no request may name (above 720 h) is read as the default of 24 hours.
    assert_eq!(
        deadline_ms(Some(EXECUTION_START), Some(725 * 3600), 0),
        start_ms() + 24 * H_MS
    );
}

// ---- ruling 5: the reaper ------------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfixfix_the_reaper_drops_the_wait_reason_of_a_run_cleared_while_it_waited_whatever_its_status()
 {
    // control-api's cancel writes `cleared` and stops the execution; the reaper then sees the ABORTED end of a run that is no longer active.
    // A `blocked` run is not terminal, so the reaper clears it as before; what matters is that no status keeps the reason.
    let reason = "throttled: CodeCommit GetRepository of hamh-e2e-python-calc is throttled since 2026-09-21T14:13:20Z (try 1); the run waits, and the next try is at 2026-09-21T14:13:23Z";
    for status in [
        GoalStatus::Cleared,
        GoalStatus::Blocked,
        GoalStatus::Complete,
    ] {
        let mem = seeded(json!({}));
        {
            let mut runs = mem.0.runs.lock().unwrap();
            let run = runs.get_mut(RUN).unwrap();
            run.status = status;
            run.status_reason = Some(reason.into());
        }
        let (out, _) = run_session::lambda::serve_event(&mem.deps(), aborted()).await;
        assert!(out.is_ok(), "{status:?}: {out:?}");
        let run = mem.run();
        if status.is_terminal() {
            assert_eq!(run.status, status);
        }
        assert_eq!(run.status_reason, None, "{status:?}");
    }
    // A reason that is no wait's stays.
    let mem = seeded(json!({}));
    {
        let mut runs = mem.0.runs.lock().unwrap();
        let run = runs.get_mut(RUN).unwrap();
        run.status = GoalStatus::Blocked;
        run.status_reason = Some("blocked: Refused: the gateway's answer".into());
    }
    let (out, _) = run_session::lambda::serve_event(&mem.deps(), aborted()).await;
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(
        mem.run().status_reason.as_deref(),
        Some("blocked: Refused: the gateway's answer")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfixfix_a_lambda_throttle_of_prepare_after_a_later_try_still_ends_at_the_machines_bound()
 {
    // Review of this change: CodeCommit throttles every try; Lambda throttles `Prepare` from its fourth invoke on, the decision of the
    // second throttle. The state then holds the answer of the `prepare` after the first wait (invoke 3), not a decision: that answer must
    // carry the wait's limit too, or `PlanningLeft` finds none and the loop has no end.
    // The run may last 30 minutes, the shortest run: the history holds about 31 loops of 120 s (about 1 h 2 min), so the deadline
    // comes first (14 tries since the review of the merged planning wait; a 2-hour run would end on the history).
    let deadline = start_ms() + H_MS / 2;
    let (mem, w, out) = throttled_walk(
        json!({"maxRunS": 1_800}),
        Throttles {
            stage: u32::MAX,
            prepare_lambda_from: 4,
            ..Throttles::default()
        },
    );
    assert_eq!(w.stages.len(), 2, "{:?}", w.stages);
    blocked_by_the_machine(&mem, &out, "until the run's time limit");
    let now = mem.config().now_ms();
    assert!(
        now >= deadline && now < deadline + 120_000,
        "blocked at +{} s",
        (now - start_ms()) / 1000
    );
}

#[test]
fn d1395bfixfix_the_figures_the_operating_page_gives_are_the_schedules() {
    use run_session::planning_wait::{Decision, WAIT_TRIES_MAX, decide, slot_ms};
    let now = start_ms();
    let deadline = now + 24 * H_MS;
    // The first pause of any run: 3/4 to all of a 10 s slot, rounded up to whole seconds, 8 to 10 s.
    let mut seen = std::collections::BTreeSet::new();
    for k in 0..2_000u32 {
        let run = format!("01M4X3Q7R9S0V1W2X3Y4Z{k:05}");
        let Decision::Wait { wait, .. } = decide(&run, "c", None, now, deadline, false) else {
            panic!("no wait")
        };
        assert!((8..=10).contains(&wait.pause_s), "{run}: {}", wait.pause_s);
        seen.insert(wait.pause_s);
    }
    assert_eq!(seen.len(), 3, "the runs of a burst draw apart: {seen:?}");
    // A wait of 24 hours: the seventh slot is about 404 s after the sixth, the last gap about 7 h 46 min (14 tries).
    let h = 24 * H_MS;
    assert!((403_000..405_000).contains(&(slot_ms(7, h) - slot_ms(6, h))));
    let last = slot_ms(WAIT_TRIES_MAX, h) - slot_ms(WAIT_TRIES_MAX - 1, h);
    assert!(
        (465 * 60_000..467 * 60_000).contains(&last),
        "{} s",
        last / 1000
    );
}
