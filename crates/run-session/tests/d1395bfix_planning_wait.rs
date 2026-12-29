//! Issue 1395, the review of run D1395b: the planning wait costs no Lambda time and only the run's deadline ends it.
//!
//! `prepare` answers the pause it computed (whole seconds, `wait.pauseS`) and sleeps nothing; the run machine sleeps it in its one Wait
//! state, `PlanningWait`, and goes back to `Prepare`, which builds the payloads again. No count of tries ends a wait: the history budget of
//! one execution only spaces the tries, and a throttle that lasts ends the run at its deadline with a reason that names the time limit.
//! A Lambda throttle (`Lambda.TooManyRequestsException`) of `Prepare`, `StageRepo` or `CreateRepo` that outlasts the state's own Retry
//! waits the stage's pause in the same Wait state instead of blocking the run. The deadline is read from the Run item on every try.
//! The real `statemachines/direct.asl.json` is walked over run-session's real ops; clocks and pauses are the fakes' own. No network.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::gateway::GatewayRequest;
use harness_protocol::common::parse_utc_unix;
use harness_protocol::direct::DirectOutcome;
use harness_protocol::goal::GoalStatus;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::asl::{EXECUTION_START, Lambdas, Wait, direct_definition, walk};
use support::fakes::*;

const LAMBDA_THROTTLE: (&str, &str) = ("Lambda.TooManyRequestsException", "Rate Exceeded.");
const THROTTLED: &str = "throttled: CodeCommit GetRepository of hamh-e2e-python-calc: service error: ThrottlingException: Rate exceeded";

/// What the fakes throttle.
#[derive(Default)]
struct Throttles {
    /// `stage` answers `Throttled` this many times (`u32::MAX`: always), then stages.
    stage: u32,
    /// The invoke of repo-gateway for `stage` is throttled by Lambda this many times.
    stage_lambda: u32,
    /// The invoke of run-session for `prepare` is throttled by Lambda this many times.
    prepare_lambda: u32,
    /// At this `stage` call (1 is the first), the Run item's `maxRunS` becomes the second number.
    record_at: Option<(usize, u32)>,
}

struct World {
    mem: Mem,
    t: Throttles,
    /// The clock in ms at every `stage` call that reached repo-gateway.
    stages: Vec<u64>,
    stage_invokes: u32,
    prepare_invokes: u32,
    /// Every answer of `prepare` that decided a wait (it holds `wait`).
    prep_answers: Vec<Value>,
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
            prep_answers: vec![],
            builder: tokio::runtime::Handle::current(),
        }
    }

    fn stage(&mut self) -> Result<Value, (String, String)> {
        self.stages.push(self.mem.config().now_ms());
        let tries = self.stages.len();
        if let Some((at, s)) = self.t.record_at
            && tries == at
        {
            self.mem
                .0
                .runs
                .lock()
                .unwrap()
                .get_mut(RUN)
                .unwrap()
                .max_run_s = Some(s);
        }
        if u32::try_from(tries).unwrap() <= self.t.stage {
            Err(("Throttled".into(), THROTTLED.into()))
        } else {
            Ok(staged())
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
                    if self.prepare_invokes <= self.t.prepare_lambda {
                        return lambda_throttle();
                    }
                }
                let deps = self.mem.deps();
                let h = self.builder.clone();
                let out = tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)))
                    .map_err(|e| (e.error_type().to_string(), e.to_string()));
                if let Ok(v) = &out
                    && v.get("wait").is_some()
                {
                    self.prep_answers.push(v.clone());
                }
                out
            }
            "repo-gateway" => match serde_json::from_value(payload.clone()).unwrap() {
                GatewayRequest::Stage(_) => {
                    self.stage_invokes += 1;
                    if self.stage_invokes <= self.t.stage_lambda {
                        return lambda_throttle();
                    }
                    self.stage()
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

/// The tries one execution's history holds for a wait, worked out here from the measured resource (25,000 events) and the definition:
/// the rest of a run (23,882 kept), the planning states that run once (110) and the worst try (72 events).
const WAIT_TRIES: u64 = (25_000 - 23_882 - 110) / 72;

fn input() -> Value {
    json!({"runId": RUN})
}

fn entered(trace: &[String], state: &str) -> usize {
    trace.iter().filter(|s| *s == state).count()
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
    let planning = [
        "Name",
        "Prepare",
        "NeedsRepo",
        "CreateRepo",
        "StageRepo",
        "PlanningWait",
        "PlanningPause",
    ];
    let once: u64 = states
        .keys()
        .filter(|n| !session.contains(&n.as_str()) && !planning.contains(&n.as_str()))
        .map(|n| of(n))
        .sum();
    once + 257 * session.iter().map(|n| of(n)).sum::<u64>()
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfix_prepare_answers_the_pause_in_whole_seconds_and_sleeps_nothing_inside_the_call() {
    let mem = seeded(json!({}));
    let cause = json!({"errorType": "Throttled", "errorMessage": THROTTLED});
    let state =
        json!({"runId": RUN, "throttled": {"Error": "Throttled", "Cause": cause.to_string()}});
    let op: Op = serde_json::from_value(
        json!({"op": "prepare", "runId": RUN, "state": state, "startedAt": EXECUTION_START}),
    )
    .unwrap();
    let out = handle(&mem.deps(), &op).await.unwrap();
    // No pause passed inside the call: a waiting run holds no Lambda concurrency.
    assert_eq!(pauses(), Vec::<u64>::new(), "prepare slept inside the call");
    assert_eq!(mem.config().now_ms(), start_ms());
    // The answer carries the pause for the machine's Wait state, as a whole number of seconds.
    let pause_s = out["wait"]["pauseS"]
        .as_u64()
        .unwrap_or_else(|| panic!("{out}"));
    assert!(pause_s >= 1, "{out}");
    // The reason names the call and the moment the Wait state ends.
    let reason = mem.run().status_reason.unwrap();
    let next = harness_protocol::common::rfc3339_of_unix(
        i64::try_from(start_ms() / 1000 + pause_s).unwrap(),
    );
    assert!(
        reason.contains(&format!("the next try is at {next}")),
        "{reason} / {next}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfix_the_run_machine_sleeps_each_pause_in_its_one_wait_state_and_no_lambda_waits() {
    let mem = seeded(json!({}));
    let mut w = World::new(
        &mem,
        Throttles {
            stage: 3,
            ..Throttles::default()
        },
    );
    let out = walk(&direct_definition(), input(), &mut w);
    assert_eq!(mem.run().status, GoalStatus::Complete, "{:?}", out.trace);
    assert!(!out.trace.contains(&"Blocked".to_string()));
    assert_eq!(entered(&out.trace, "PlanningWait"), 3, "{:?}", out.trace);
    assert_eq!(out.wait_seconds().len(), 3, "{:?}", out.wait_seconds());
    // Every wait of the run was the machine's: no op paused.
    assert_eq!(pauses(), machine_waits());
    // Each try comes when the Wait state before it ended.
    let t = w.stages.clone();
    assert_eq!(t.len(), 4);
    for k in 0..3 {
        assert_eq!(
            t[k + 1] - t[k],
            out.wait_seconds()[k] * 1000,
            "{t:?} {:?}",
            out.wait_seconds()
        );
    }
}

/// The run ended blocked within a second of `deadline` and no later, with the reason of the time limit and no count of tries.
fn blocked_at_the_deadline(mem: &Mem, out: &support::asl::Walked, deadline: u64) {
    let tail = &out.trace[out.trace.len().saturating_sub(4)..];
    assert_eq!(mem.run().status, GoalStatus::Blocked, "{tail:?}");
    let reason = mem.run().status_reason.unwrap();
    assert!(reason.contains("throttled for "), "{reason}");
    assert!(reason.contains("until the run's time limit"), "{reason}");
    assert!(
        !reason.contains("tries"),
        "no count of tries ends the wait: {reason}"
    );
    let now = mem.config().now_ms();
    assert!(
        now <= deadline,
        "blocked {} s after the deadline",
        (now - deadline) / 1000
    );
    assert!(
        now + 1_000 >= deadline,
        "blocked {} s before the deadline",
        (deadline - now) / 1000
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfix_a_throttle_to_the_324_hour_deadline_of_a_400_hour_run_waits_to_it_and_blocks_there_naming_the_time_limit()
 {
    // A run of 400 hours: its wait ends at 324 hours (`deadline_ms`). CodeCommit throttles every try.
    let mem = seeded(json!({"maxRunS": 1_440_000}));
    let deadline = start_ms() + 324 * 3_600_000;
    let mut w = World::new(
        &mem,
        Throttles {
            stage: u32::MAX,
            ..Throttles::default()
        },
    );
    let out = walk(&direct_definition(), input(), &mut w);
    blocked_at_the_deadline(&mem, &out, deadline);
    assert!(w.stages.iter().all(|t| *t < deadline));
    // The whole wait and the most the rest of a run can add stay inside the history of one execution.
    let rest = worst_rest_of_a_run();
    assert!(out.events + rest <= 25_000, "{} + {rest}", out.events);
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfix_a_default_run_throttled_to_its_end_waits_its_24_hours() {
    let mem = seeded(json!({}));
    let mut w = World::new(
        &mem,
        Throttles {
            stage: u32::MAX,
            ..Throttles::default()
        },
    );
    let out = walk(&direct_definition(), input(), &mut w);
    blocked_at_the_deadline(&mem, &out, start_ms() + 24 * 3_600_000);
    assert!(out.events + worst_rest_of_a_run() <= 25_000);
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfix_a_lambda_throttle_of_the_stage_step_waits_the_stages_pause_instead_of_blocking()
{
    // StageRepo's Retry takes 1 + 5 attempts; Lambda throttles all six, then the call goes through.
    let mem = seeded(json!({}));
    let mut w = World::new(
        &mem,
        Throttles {
            stage_lambda: 6,
            ..Throttles::default()
        },
    );
    let out = walk(&direct_definition(), input(), &mut w);
    assert!(
        !out.trace.contains(&"Blocked".to_string()),
        "{:?}",
        out.trace
    );
    assert_eq!(mem.run().status, GoalStatus::Complete, "{:?}", out.caught);
    assert_eq!(entered(&out.trace, "PlanningWait"), 1, "{:?}", out.trace);
    // The stage's pause (120 s): a Lambda throttle waits at least that, and (issue 1395 part two, ruling 1 of the second review) the first
    // try's slot of a 24-hour wait is only 10 s, so the history budget's spacing adds nothing to it.
    assert_eq!(out.wait_seconds().len(), 1, "{:?}", out.wait_seconds());
    assert_eq!(out.wait_seconds(), [120], "{:?}", out.wait_seconds());
    // The tries this file works out from the measured resource are the product's N, from which the slots are made.
    assert_eq!(
        u64::from(run_session::planning_wait::WAIT_TRIES_MAX),
        WAIT_TRIES
    );
    assert_eq!(pauses(), machine_waits());
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfix_a_lambda_throttle_of_prepare_waits_the_stages_pause_and_prepares_again() {
    // Prepare's Retry takes 1 + 6 attempts; Lambda throttles all seven, then run-session answers.
    let mem = seeded(json!({}));
    let mut w = World::new(
        &mem,
        Throttles {
            prepare_lambda: 7,
            ..Throttles::default()
        },
    );
    let out = walk(&direct_definition(), input(), &mut w);
    assert!(
        !out.trace.contains(&"Blocked".to_string()),
        "{:?}",
        out.trace
    );
    assert_eq!(mem.run().status, GoalStatus::Complete, "{:?}", out.caught);
    // No function could compute a pause: PlanningPause wrote the stage's pause, 120 s.
    assert_eq!(out.wait_seconds(), [120], "the stage's pause");
    assert_eq!(w.stages.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfix_the_deadline_is_read_from_the_run_record_on_every_try() {
    // The request names no total (24 hours); at the third try the Run item says 2 hours. The wait ends at 2 hours.
    let mem = seeded(json!({}));
    let t = Throttles {
        stage: u32::MAX,
        record_at: Some((3, 7_200)),
        ..Throttles::default()
    };
    let mut w = World::new(&mem, t);
    let out = walk(&direct_definition(), input(), &mut w);
    blocked_at_the_deadline(&mem, &out, start_ms() + 7_200_000);
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfix_loops_that_lambda_throttled_prepare_are_charged_to_the_history_budget() {
    // Lambda throttles Prepare through its Retry three loops in a row (21 invokes), then CodeCommit throttles the stage once. The `prepare`
    // after the third PlanningPause charges the three loops as tries, so the decision after the throttle reads more than one try.
    let mem = seeded(json!({}));
    let t = Throttles {
        prepare_lambda: 21,
        stage: 1,
        ..Throttles::default()
    };
    let mut w = World::new(&mem, t);
    let out = walk(&direct_definition(), input(), &mut w);
    assert_eq!(mem.run().status, GoalStatus::Complete, "{:?}", out.caught);
    assert_eq!(entered(&out.trace, "PlanningPause"), 3, "{:?}", out.trace);
    assert_eq!(
        &out.wait_seconds()[..3],
        [120, 120, 120],
        "{:?}",
        out.wait_seconds()
    );
    // Three loops of 27 events are two tries of 72; the throttle after them is try 3.
    let last = w.prep_answers.last().cloned().unwrap();
    assert_eq!(last["planningWait"]["tries"], 3, "{last}");
}
