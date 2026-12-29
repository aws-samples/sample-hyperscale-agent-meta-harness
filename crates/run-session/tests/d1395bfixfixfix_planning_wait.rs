//! Issue 1395 part two, the review of its third round: every answer of `prepare` carries the wait's limit, so the run machine ends a loop of
//! Lambda throttles of `Prepare` from the first answer on, and the first pause is 8 to 10 s on any clock.
//!
//! The first answer of `prepare` (the payloads, before any throttle) writes `waitLimit` too: the deadline it reads from the run and the events
//! of the wait's budget with no try spent, and `answeredAt`, from which a blocked reason counts how long the run was throttled when no
//! decision was ever made. So a Lambda throttle of the `Prepare` right after the first throttle of StageRepo (the burst: CodeCommit throttles
//! the step, then Lambda's concurrency is full) still finds a limit where `PlanningLeft` reads it. The one window left is a Lambda throttle of
//! the very first `Prepare`, before any answer: its loop runs until the execution's history fills, counted here from the definition. The real
//! `statemachines/direct.asl.json` is walked over run-session's real ops; clocks and pauses are the fakes' own. No network.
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

/// The fakes: `stage` answers `Throttled` this many times, then stages; from invoke `prepare_lambda_from` of `prepare` on (1 is the first),
/// Lambda throttles every invoke of run-session for `prepare`.
struct World {
    mem: Mem,
    stage: u32,
    prepare_lambda_from: u32,
    stages: u32,
    prepare_invokes: u32,
    builder: tokio::runtime::Handle,
}

impl Lambdas for World {
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)> {
        match function {
            "run-session" => {
                let op: Op = serde_json::from_value(payload.clone())
                    .map_err(|e| ("RunSessionInvalid".into(), e.to_string()))?;
                if matches!(op, Op::Prepare { .. }) {
                    self.prepare_invokes += 1;
                    if self.prepare_invokes >= self.prepare_lambda_from {
                        return Err((LAMBDA_THROTTLE.0.into(), LAMBDA_THROTTLE.1.into()));
                    }
                }
                let deps = self.mem.deps();
                let h = self.builder.clone();
                tokio::task::block_in_place(|| h.block_on(handle(&deps, &op)))
                    .map_err(|e| (e.error_type().to_string(), e.to_string()))
            }
            "repo-gateway" => match serde_json::from_value(payload.clone()).unwrap() {
                GatewayRequest::Stage(_) => {
                    self.stages += 1;
                    if self.stages <= self.stage {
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

/// The walk of a run whose StageRepo CodeCommit throttles once and whose `Prepare` Lambda throttles from invoke 2 on: right after the
/// first answer of `prepare` (the payloads), before any decision.
fn walk_throttled_from_the_second_prepare(extra: Value) -> (Mem, World, support::asl::Walked) {
    let mem = seeded(extra);
    let mut w = World {
        mem: mem.clone(),
        stage: 1,
        prepare_lambda_from: 2,
        stages: 0,
        prepare_invokes: 0,
        builder: tokio::runtime::Handle::current(),
    };
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    (mem, w, out)
}

/// The run ended blocked by the machine itself (`PlanningLeft` right before `Blocked`), and its reason is `want`.
fn blocked_by_the_machine(mem: &Mem, out: &support::asl::Walked, want: &str) {
    let last = &out.trace[out.trace.len().saturating_sub(6)..];
    assert_eq!(
        out.trace.last().map(String::as_str),
        Some("Blocked"),
        "{last:?}"
    );
    assert_eq!(out.trace[out.trace.len() - 2], "PlanningLeft", "{last:?}");
    assert!(out.trace.contains(&"PlanningCount".to_string()), "{last:?}");
    assert_eq!(mem.run().status, GoalStatus::Blocked, "{last:?}");
    let got = mem.run().status_reason.unwrap();
    assert!(got.starts_with(&format!("blocked: {want}")), "{got}");
}

// ---- ruling 1: every answer carries the wait's limit ---------------------------------------------------------------------------------

#[tokio::test]
async fn d1395bfixfixfix_the_first_answer_of_prepare_carries_the_wait_limit_with_no_try_spent() {
    use run_session::planning_wait::{EVENTS_PER_UNREACHABLE_LOOP, WAIT_BUDGET_EVENTS};
    // A run of 2 hours that nothing throttled yet: the answer the machine keeps at `$.prep.result` holds the deadline and the whole
    // budget, less the one loop held back for the loop that `PlanningLeft` ends; no wait and no count of tries.
    let mem = seeded(json!({"maxRunS": 7_200}));
    let op: Op = serde_json::from_value(
        json!({"op": "prepare", "runId": RUN, "state": {"runId": RUN}, "startedAt": EXECUTION_START}),
    )
    .unwrap();
    let out = handle(&mem.deps(), &op).await.unwrap();
    assert_eq!(out["stage"]["operation"], "stage", "{out}");
    let deadline = rfc3339_of_unix(i64::try_from((start_ms() + 2 * H_MS) / 1000).unwrap());
    assert_eq!(
        out["waitLimit"],
        json!({"deadline": deadline, "eventsLeft": WAIT_BUDGET_EVENTS - EVENTS_PER_UNREACHABLE_LOOP}),
        "{out}"
    );
    assert!(out.get("planningWait").is_none(), "{out}");
    assert!(out.get("wait").is_none(), "{out}");
}

#[tokio::test]
async fn d1395bfixfixfix_the_first_answers_deadline_counts_from_the_executions_start_not_from_the_answer()
 {
    // The first `Prepare` answers 5 minutes after the execution started (a held start, a slow `Name`): the deadline is the execution's
    // start plus the run's 2 hours, as every later try reads it, and `answeredAt` is the answer's own time.
    let mem = seeded(json!({"maxRunS": 7_200}));
    set_clock(start_ms() + 300_000);
    let op: Op = serde_json::from_value(
        json!({"op": "prepare", "runId": RUN, "state": {"runId": RUN}, "startedAt": EXECUTION_START}),
    )
    .unwrap();
    let out = handle(&mem.deps(), &op).await.unwrap();
    let at = |ms: u64| rfc3339_of_unix(i64::try_from(ms / 1000).unwrap());
    assert_eq!(
        out["waitLimit"]["deadline"],
        at(start_ms() + 2 * H_MS),
        "{out}"
    );
    assert_eq!(out["answeredAt"], at(start_ms() + 300_000), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfixfixfix_a_lambda_throttle_from_the_second_prepare_ends_blocked_at_the_deadline() {
    // The run may last 30 minutes, the shortest run (with 14 tries the history holds about 31 loops of 120 s, so a longer run would end on
    // the history first). CodeCommit throttles the first StageRepo; from then on Lambda throttles every invoke of `Prepare`, so no
    // decision is ever made: the limit of the first answer is all the machine has.
    let deadline = start_ms() + H_MS / 2;
    let (mem, w, out) = walk_throttled_from_the_second_prepare(json!({"maxRunS": 1_800}));
    assert_eq!(w.stages, 1);
    blocked_by_the_machine(
        &mem,
        &out,
        "Lambda Invoke of run-session throttled for 30 min 0 s until the run's time limit",
    );
    let now = mem.config().now_ms();
    assert!(
        now >= deadline && now < deadline + 120_000,
        "blocked at +{} s",
        (now - start_ms()) / 1000
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfixfixfix_a_lambda_throttle_from_the_second_prepare_ends_blocked_when_the_history_is_full()
 {
    use run_session::planning_wait::{
        EVENTS_PER_UNREACHABLE_LOOP, STAGE_PAUSE_S, WAIT_BUDGET_EVENTS, length_words,
    };
    // A run of 24 hours: loops of 120 s fill the wait's budget long before the deadline. The budget less the loop held back, at one
    // loop's events each, is 31 loops of 120 s (the states behind the delivery, issue 1527, took one): 1 h 2 min since the first answer (14 tries since the review of the merged planning wait).
    let (mem, _, out) = walk_throttled_from_the_second_prepare(json!({}));
    let loops = (WAIT_BUDGET_EVENTS - EVENTS_PER_UNREACHABLE_LOOP) / EVENTS_PER_UNREACHABLE_LOOP;
    assert_eq!(loops, 31);
    assert_eq!(
        out.wait_seconds().len(),
        usize::try_from(loops).unwrap(),
        "loops slept"
    );
    assert!(
        out.wait_seconds().iter().all(|s| *s == STAGE_PAUSE_S),
        "{:?}",
        out.wait_seconds()
    );
    blocked_by_the_machine(
        &mem,
        &out,
        &format!(
            "Lambda Invoke of run-session throttled for {}; the run's Step Functions history (25,000 events) has no room for another try",
            length_words(loops * STAGE_PAUSE_S)
        ),
    );
    assert!(mem.config().now_ms() < start_ms() + 24 * H_MS);
    // The whole wait and the most the rest of a run can add stay inside the history of one execution.
    let rest = worst_rest_of_a_run();
    assert!(out.events + rest <= 25_000, "{} + {rest}", out.events);
}

#[test]
fn d1395bfixfixfix_the_one_window_left_fills_the_history_after_861_loops_of_at_least_120_s() {
    // A Lambda throttle of the very first `Prepare`, before any answer: the state holds no limit, `PlanningLeft` takes its Default, and the
    // loop is `Prepare` with every attempt of its Retry, `PlanningPause`, `PlanningLeft` and `PlanningWait`. Counted from the definition, the
    // history of one execution (25,000 events) holds 861 such loops after the execution's start and `Name`: at least 28 h 42 min of pauses.
    let def = direct_definition();
    let st = &def["States"];
    let task = |n: &str| -> u64 {
        let attempts = 1 + st[n]["Retry"].as_array().map_or(0, |rs| {
            rs.iter()
                .map(|r| r["MaxAttempts"].as_u64().unwrap())
                .sum::<u64>()
        });
        support::asl::TASK_EVENTS + support::asl::ATTEMPT_EVENTS * attempts
    };
    assert_eq!(def["StartAt"], "Name");
    assert_eq!(st["Name"]["Next"], "Prepare");
    assert_eq!(st["PlanningLeft"]["Default"], "PlanningWait");
    assert_eq!(st["PlanningPause"]["Result"]["pauseS"], 120);
    let other = support::asl::OTHER_STATE_EVENTS;
    let before = 1 + task("Name");
    let one_loop = task("Prepare") + 3 * other;
    assert_eq!(one_loop, 29);
    let loops = (25_000 - before) / one_loop;
    assert_eq!(loops, 861);
    assert_eq!(
        run_session::planning_wait::length_words(loops * 120),
        "1 d 4 h 42 min"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn d1395bfixfixfix_the_one_window_left_is_walked_without_an_end_until_the_history_is_full() {
    // Lambda throttles the very first `Prepare` and every one after it: no answer ever reaches the state, so `PlanningLeft` finds no
    // limit and takes its Default each time. The walk (capped by the walker at 4,000 states) never reaches `Blocked` or `PlanningCount`,
    // sleeps the stage's pause in every loop, and writes more than the 25,000 events of one execution's history: the execution fails
    // there, after the 861 loops of the count above.
    let mem = seeded(json!({}));
    let mut w = World {
        mem: mem.clone(),
        stage: 0,
        prepare_lambda_from: 1,
        stages: 0,
        prepare_invokes: 0,
        builder: tokio::runtime::Handle::current(),
    };
    let out = walk(&direct_definition(), json!({"runId": RUN}), &mut w);
    assert_eq!(w.stages, 0);
    assert!(
        !out.trace
            .iter()
            .any(|n| n == "Blocked" || n == "PlanningCount"),
        "the machine ended the loop"
    );
    let loops = out.trace.iter().filter(|n| *n == "PlanningWait").count();
    assert!(loops > 861, "{loops} loops walked");
    assert!(
        out.wait_seconds().iter().all(|s| *s == 120),
        "{:?}",
        out.wait_seconds()
    );
    assert!(out.events > 25_000, "{} events", out.events);
    assert_eq!(mem.run().status, GoalStatus::Active);
}

// ---- ruling 3: the first pause on a clock that is not a whole second --------------------------------------------------------------------

#[test]
fn d1395bfixfixfix_the_first_pause_is_8_to_10_s_on_a_clock_that_is_not_a_whole_second() {
    use run_session::planning_wait::{Decision, decide};
    // A real throttle comes at any millisecond: the schedule is anchored at the first throttle itself, so its first pause is 3/4 to all of
    // its 10 s slot, rounded up to whole seconds.
    let mut seen = std::collections::BTreeSet::new();
    for k in 0..2_000u64 {
        let now = start_ms() + 1 + (k * 37) % 999;
        let run = format!("01M4X3Q7R9S0V1W2X3Y4Z{k:05}");
        let Decision::Wait { wait, .. } = decide(&run, "c", None, now, now + 24 * H_MS, false)
        else {
            panic!("no wait")
        };
        assert!(
            (8..=10).contains(&wait.pause_s),
            "{run} at +{} ms: {} s",
            now - start_ms(),
            wait.pause_s
        );
        seen.insert(wait.pause_s);
    }
    assert_eq!(seen.len(), 3, "the runs of a burst draw apart: {seen:?}");
}
