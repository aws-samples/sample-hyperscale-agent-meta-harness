//! Issue 1395, the review of run D1395b: the history budget of the planning wait names its measured resource. `planning_wait`'s event
//! counts are the worst case of `statemachines/direct.asl.json` (every attempt of every Retry), the budget is the 25,000 events of one
//! execution less the rest of a run and planning once, and the tries it holds follow from them. The walks of the wait are in
//! `d1395bfix_planning_wait.rs`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use support::asl::direct_definition;

const WAIT_TRIES: u64 = (25_000 - 23_850 - 110) / 72;

/// The states one pass of the session loop goes through, each counted at its worst. Issue 1395, the review of the merged planning wait:
/// since issues 1402 and 1420 a pass also goes through the callback task `PauseCheck` or the Wait state `Pause`, and both are counted per
/// pass, as `crates/harness-protocol/tests/b776w_limits.rs` counts them.
const SESSION_LOOP: [&str; 8] = [
    "StartSession",
    "HasResult",
    "Recover",
    "NextSlice",
    "SliceChoice",
    "PauseCheck",
    "Pause",
    "ResetSession",
];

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
    let session = SESSION_LOOP;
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

#[test]
fn d1395bfix_the_events_of_a_try_and_of_the_rest_of_a_run_are_the_definitions_worst_case() {
    use run_session::planning_wait::{
        EVENTS_PER_TRY, EVENTS_PER_UNREACHABLE_LOOP, REST_OF_A_RUN_EVENTS, WAIT_BUDGET_EVENTS,
    };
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
    let other = support::asl::OTHER_STATE_EVENTS;
    let step = task("StageRepo").max(task("CreateRepo"));
    // The step, Prepare and NeedsRepo to decide, the Wait state, Prepare and NeedsRepo after it: every Retry attempt counted.
    assert_eq!(EVENTS_PER_TRY, step + 2 * (task("Prepare") + other) + other);
    // Issue 1395 part two, ruling 3 of the second review: the loop of a Lambda throttle of Prepare is Prepare and the four states the
    // definition sends it through (PlanningPause, PlanningLeft, PlanningCount, PlanningWait), and the count PlanningCount takes off is it.
    let loop_states = [
        "PlanningPause",
        "PlanningLeft",
        "PlanningCount",
        "PlanningWait",
    ];
    assert_eq!(st["PlanningPause"]["Next"], "PlanningLeft");
    assert_eq!(st["PlanningCount"]["Next"], "PlanningWait");
    assert_eq!(st["PlanningWait"]["Next"], "Prepare");
    for n in loop_states {
        assert_ne!(st[n]["Type"], "Task", "{n}");
    }
    assert_eq!(
        EVENTS_PER_UNREACHABLE_LOOP,
        task("Prepare") + other * u64::try_from(loop_states.len()).unwrap()
    );
    assert_eq!(
        st["PlanningCount"]["Parameters"]["eventsLeft.$"],
        format!(
            "States.MathAdd($.prep.result.waitLimit.eventsLeft, -{EVENTS_PER_UNREACHABLE_LOOP})"
        )
    );
    assert_eq!(
        st["PlanningLeft"]["Choices"][1]["And"][1]["NumericLessThan"],
        EVENTS_PER_UNREACHABLE_LOOP
    );
    assert!(REST_OF_A_RUN_EVENTS >= worst_rest_of_a_run());
    assert_eq!(WAIT_BUDGET_EVENTS, 25_000 - 23_850 - 110);
    assert_eq!(
        u64::from(run_session::planning_wait::WAIT_TRIES_MAX),
        WAIT_TRIES
    );
    assert_eq!(
        u64::try_from(run_session::hold::HISTORY_EVENTS_MAX).unwrap(),
        25_000
    );
}

/// Issue 1395, the review of the merged planning wait: the session list of `worst_rest_of_a_run` is the cycle of the run machine through
/// `StartSession`, computed from `statemachines/direct.asl.json` (every `Next`, `Default`, `Choices` and `Catch` edge, the edge out to `Plan`,
/// the end of the loop, left out), so the next state added to the loop fails here until it is counted.
#[test]
fn i1395_the_session_list_is_the_cycle_of_the_machine_through_start_session() {
    use std::collections::{BTreeMap, BTreeSet};
    let def = direct_definition();
    let states = def["States"].as_object().unwrap();
    let mut next: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (name, st) in states {
        let mut to: Vec<&str> = [&st["Next"], &st["Default"]]
            .into_iter()
            .filter_map(|v| v.as_str())
            .collect();
        for key in ["Choices", "Catch"] {
            to.extend(
                st[key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["Next"].as_str()),
            );
        }
        next.insert(
            name.as_str(),
            to.into_iter().filter(|t| *t != "Plan").collect(),
        );
    }
    let reach = |from: &str| -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut todo = vec![from.to_string()];
        while let Some(x) = todo.pop() {
            for y in next.get(x.as_str()).into_iter().flatten() {
                if seen.insert(y.to_string()) {
                    todo.push(y.to_string());
                }
            }
        }
        seen
    };
    let from_start = reach("StartSession");
    let cycle: BTreeSet<String> = states
        .keys()
        .filter(|n| {
            n.as_str() != "Plan"
                && from_start.contains(n.as_str())
                && reach(n).contains("StartSession")
        })
        .cloned()
        .collect();
    let listed: BTreeSet<String> = SESSION_LOOP.iter().map(|n| n.to_string()).collect();
    assert_eq!(
        listed, cycle,
        "the session list of worst_rest_of_a_run is the machine's loop through StartSession"
    );
}

/// Issue 1395, the review of the merged planning wait: the worst rest of a run, planning once and the most tries of the wait, each try at
/// its worst, fit the history of one execution (25,000 events).
#[test]
fn i1395_the_rest_of_a_run_planning_and_every_try_fit_the_history() {
    use run_session::planning_wait::{EVENTS_PER_TRY, PLANNING_ONCE_EVENTS, WAIT_TRIES_MAX};
    let history = u64::try_from(run_session::hold::HISTORY_EVENTS_MAX).unwrap();
    let total =
        worst_rest_of_a_run() + PLANNING_ONCE_EVENTS + u64::from(WAIT_TRIES_MAX) * EVENTS_PER_TRY;
    assert!(
        total <= history,
        "{total} events of the {history} of one execution"
    );
}
