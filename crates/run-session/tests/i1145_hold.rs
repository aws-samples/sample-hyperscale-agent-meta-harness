//! Issue 1145: one look of the stage's hold machine at a held run (`hold-check`). The op answers `wait` with the time of the next look,
//! `start` after the one conditional write that takes the condition off the Run item (the machine then starts the run machine), or `done`.
//! A run that waits for another starts when that run has delivered (complete, paused or stalled, with no cancel recorded on it) with the
//! outcome that its engine reported done (issue 1213, `tests/i1213_after_done.rs`); when that run ends without delivering, the held run is
//! blocked with the reason and never starts. `prepare` refuses a run that still waits.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::api::v1::StartWhen;
use harness_protocol::common::parse_utc_unix;
use harness_protocol::direct::HOLD_LOOK_AGAIN_S;
use harness_protocol::goal::GoalStatus;
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

/// A made-up id of the run the held run waits for.
const A: &str = "01K6A0000000000000000000S7";
const NOW: &str = "2026-12-04T00:00:00Z";

fn now_s() -> i64 {
    parse_utc_unix(NOW).unwrap()
}

fn utc(s: i64) -> String {
    let t = harness_protocol::common::rfc3339_of_unix(s);
    assert_eq!(parse_utc_unix(&t), Some(s));
    t
}

async fn look(mem: &Mem, checks: u32) -> Result<Value, RunSessionError> {
    let op: Op =
        serde_json::from_value(json!({"op": "hold-check", "runId": RUN, "checks": checks}))
            .unwrap();
    handle(&mem.deps(), &op).await
}

/// The seeded run, held with `cond`, the clock at [`NOW`].
fn held(cond: StartWhen) -> Mem {
    set_clock(u64::try_from(now_s()).unwrap() * 1_000);
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, "Build a market terminal", MODEL);
    mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().start_when = Some(Box::new(cond));
    mem
}

fn at(t: &str) -> StartWhen {
    StartWhen {
        at: Some(t.to_string()),
        after_run: None,
    }
}

fn after() -> StartWhen {
    StartWhen {
        at: None,
        after_run: Some(A.to_string()),
    }
}

/// Run A beside the held run, with `status`, `cancel` recorded or not, and its own condition. A run A that delivered with no cancel also
/// gets the harness's end event with the outcome that its engine reported done (issue 1213: only that outcome starts the held run).
fn add_a(mem: &Mem, status: GoalStatus, cancel: bool, cond: Option<StartWhen>) {
    let mut a = mem.run();
    a.run_id = A.to_string();
    a.status = status;
    a.start_when = cond.map(Box::new);
    a.cancel_requested_at = cancel.then(|| "2026-12-03T23:00:00Z".to_string());
    mem.0.runs.lock().unwrap().insert(A.to_string(), a);
    if status.is_delivered() && !cancel {
        reported_done(mem, A, status);
    }
}

/// The harness's `run.completed` of run `id`: delivered with `status` and the outcome that its engine reported done (issue 1213).
fn reported_done(mem: &Mem, id: &str, status: GoalStatus) {
    let outcome = harness_protocol::direct::DirectOutcome::ReportedDone;
    let e = run_session::events::run_completed_as(
        id,
        1_000,
        status,
        outcome,
        outcome.label_for(None),
        None,
        Vec::new(),
    );
    mem.0.events.lock().unwrap().insert(e.event_id.clone(), e);
}

#[tokio::test]
async fn i1145_a_run_whose_time_has_not_come_waits_until_its_time() {
    let when = utc(now_s() + 3_600);
    let mem = held(at(&when));
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out, json!({"state": "wait", "next": when, "checks": 1}));
    assert!(mem.run().start_when.is_some(), "it still waits");
}

#[tokio::test]
async fn i1145_a_run_whose_time_has_come_is_launched_by_one_write_and_a_second_look_launches_it_again()
 {
    let mem = held(at("2026-12-03T23:59:59Z"));
    let before = mem.run().version;
    let out = look(&mem, 4).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    assert_eq!(out["checks"], 5);
    let run = mem.run();
    assert_eq!(
        run.start_when, None,
        "the condition is taken off in the write that launches the run"
    );
    assert_eq!(run.version, before + 1);
    assert_eq!(run.status, GoalStatus::Active);
    // The machine's start of the run machine failed and it looks again: the run is active without a condition, so it is started again.
    let out = look(&mem, 5).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    assert_eq!(mem.run().version, before + 1, "nothing more is written");
}

#[tokio::test]
async fn i1145_a_run_after_another_waits_while_that_run_works_and_sleeps_through_its_time() {
    let mem = held(after());
    add_a(&mem, GoalStatus::Active, false, None);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["state"], "wait", "{out}");
    assert_eq!(out["next"], utc(now_s() + HOLD_LOOK_AGAIN_S));
    // Run A itself waits for a time: the held run sleeps until then.
    let later = utc(now_s() + 86_400);
    add_a(&mem, GoalStatus::Active, false, Some(at(&later)));
    assert_eq!(look(&mem, 1).await.unwrap()["next"], later);
    // A time of A's sooner than the next look: the next look.
    add_a(
        &mem,
        GoalStatus::Active,
        false,
        Some(at(&utc(now_s() + 30))),
    );
    assert_eq!(
        look(&mem, 2).await.unwrap()["next"],
        utc(now_s() + HOLD_LOOK_AGAIN_S)
    );
    assert!(mem.run().start_when.is_some());
    assert_eq!(HOLD_LOOK_AGAIN_S, 120);
}

#[tokio::test]
async fn i1145_a_run_after_another_starts_when_that_run_has_delivered() {
    for status in [
        GoalStatus::Complete,
        GoalStatus::Paused,
        GoalStatus::Stalled,
    ] {
        let mem = held(after());
        add_a(&mem, status, false, None);
        let out = look(&mem, 0).await.unwrap();
        assert_eq!(out["state"], "start", "{status:?}: {out}");
        assert_eq!(mem.run().start_when, None, "{status:?}");
    }
}

#[tokio::test]
async fn i1145_a_run_after_another_never_starts_when_that_run_ends_without_delivering() {
    for (status, cancel, words) in [
        (GoalStatus::Blocked, false, "blocked"),
        (GoalStatus::Cleared, false, "cleared"),
        (GoalStatus::UsageLimited, false, "usage_limited"),
        (GoalStatus::BudgetLimited, false, "budget_limited"),
        (GoalStatus::Complete, true, "cancelled"),
        (GoalStatus::Paused, true, "cancelled"),
    ] {
        let mem = held(after());
        add_a(&mem, status, cancel, None);
        let out = look(&mem, 0).await.unwrap();
        assert_eq!(out["state"], "done", "{status:?}: {out}");
        let run = mem.run();
        assert_eq!(run.status, GoalStatus::Blocked, "{status:?}");
        let reason = out["reason"].as_str().unwrap();
        assert!(reason.starts_with("did not start:"), "{reason}");
        assert!(
            reason.contains(A) && reason.contains(words),
            "{status:?}: {reason}"
        );
        let events = mem.events();
        let blocked = events.iter().find(|(t, _)| t == "goal.blocked").unwrap();
        assert!(
            blocked.1["reason"].as_str().unwrap().contains(A),
            "{blocked:?}"
        );
        // The harness's end event of the run: blocked, with the frozen label of a run that ended before its prompt.
        let card = events.iter().find(|(t, _)| t == "run.completed").unwrap();
        assert_eq!(card.1["status"], "blocked", "{card:?}");
        assert_eq!(card.1["outcome"], "stopped_setup_failed", "{card:?}");
        assert!(
            card.1["label"]
                .as_str()
                .unwrap()
                .starts_with("Cline did not start"),
            "{card:?}"
        );
    }
}

#[tokio::test]
async fn i1145_a_look_at_a_run_that_no_longer_waits_writes_nothing() {
    let mem = held(at("2026-12-03T23:59:59Z"));
    mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().status = GoalStatus::Cleared;
    let (before, events) = (mem.run().version, mem.events().len());
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["state"], "done", "{out}");
    assert_eq!(mem.run().version, before);
    assert_eq!(mem.events().len(), events, "no event is written");
}

#[tokio::test]
async fn i1145_a_cancel_that_lands_before_the_launch_write_wins() {
    let mem = held(at("2026-12-03T23:59:59Z"));
    *mem.0.race_status.lock().unwrap() = Some(GoalStatus::Cleared);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["state"], "done", "{out}");
    assert_eq!(mem.run().status, GoalStatus::Cleared);
}

#[tokio::test]
async fn i1145_prepare_refuses_a_run_that_still_waits() {
    let mem = held(at("2026-12-04T09:00:00Z"));
    let op: Op = serde_json::from_value(json!({"op": "prepare", "runId": RUN})).unwrap();
    let err = handle(&mem.deps(), &op).await.unwrap_err();
    assert!(matches!(err, RunSessionError::Invalid(_)), "{err:?}");
    assert!(
        err.to_string().contains("waits for its start condition"),
        "{err}"
    );
}

// Issue 1145: the backstop. The run-ended rule also sends the hold machine's executions that end FAILED, TIMED_OUT or ABORTED (the
// history quota, the year, a stop from outside). A run that still waits then never starts and says why; a run that already left its wait
// (cancelled, or launched) is not touched.
fn hold_end(mem: &Mem, status: &str) -> Value {
    let hold = run_session::hold::hold_machine_arn(&mem.config().run_state_machine_arn).unwrap();
    json!({
        "source": "aws.states",
        "detail-type": "Step Functions Execution Status Change",
        "detail": {"stateMachineArn": hold, "name": RUN, "status": status, "executionArn": format!("{hold}:{RUN}")},
    })
}

#[tokio::test]
async fn i1145_a_hold_that_ends_without_a_decision_blocks_the_run_that_still_waits() {
    for status in ["FAILED", "TIMED_OUT", "ABORTED"] {
        let mem = held(at("2026-12-05T09:00:00Z"));
        let (out, _) = run_session::lambda::serve_event(&mem.deps(), hold_end(&mem, status)).await;
        let out = out.unwrap();
        assert_eq!(out["blocked"], true, "{status}: {out}");
        assert_eq!(mem.run().status, GoalStatus::Blocked, "{status}");
        let events = mem.events();
        let blocked = events.iter().find(|(t, _)| t == "goal.blocked").unwrap();
        let reason = blocked.1["reason"].as_str().unwrap();
        assert!(
            reason.starts_with("did not start:") && reason.contains(status),
            "{status}: {reason}"
        );
    }
}

#[tokio::test]
async fn i1145_a_hold_end_after_the_run_left_its_wait_changes_nothing() {
    // Cancelled: the cancel stopped the hold.
    let mem = held(at("2026-12-05T09:00:00Z"));
    mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().status = GoalStatus::Cleared;
    let (out, _) = run_session::lambda::serve_event(&mem.deps(), hold_end(&mem, "ABORTED")).await;
    assert_eq!(out.unwrap()["blocked"], false);
    assert_eq!(mem.run().status, GoalStatus::Cleared);
    // Launched: the condition is off and the run machine has it.
    let mem = held(at("2026-12-03T23:59:59Z"));
    look(&mem, 0).await.unwrap();
    let (out, _) = run_session::lambda::serve_event(&mem.deps(), hold_end(&mem, "FAILED")).await;
    assert_eq!(out.unwrap()["blocked"], false);
    assert_eq!(mem.run().status, GoalStatus::Active);
}

#[test]
fn i1145_the_hold_machine_is_named_beside_the_run_machine() {
    assert_eq!(
        run_session::hold::hold_machine_arn(
            "arn:aws:states:us-east-1:123456789012:stateMachine:hamh-direct-run"
        )
        .as_deref(),
        Some("arn:aws:states:us-east-1:123456789012:stateMachine:hamh-direct-hold")
    );
    assert_eq!(
        run_session::hold::hold_machine_arn(
            "arn:aws:states:us-east-1:123456789012:stateMachine:other"
        ),
        None
    );
}

// Issue 1145: the odd ends of a look: a run with no Run item is refused; a run after a run nobody has never starts; a run whose condition
// names neither member never starts; the backstop of a hold whose run has no item changes nothing.
#[tokio::test]
async fn i1145_the_odd_ends_of_a_look() {
    let mem = held(after());
    let op: Op =
        serde_json::from_value(json!({"op": "hold-check", "runId": A, "checks": 0})).unwrap();
    let err = handle(&mem.deps(), &op).await.unwrap_err();
    assert!(matches!(err, RunSessionError::Invalid(_)), "{err:?}");
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["state"], "done", "{out}");
    assert!(
        out["reason"].as_str().unwrap().contains("was not found"),
        "{out}"
    );
    let mem = held(StartWhen {
        at: None,
        after_run: None,
    });
    let out = look(&mem, 0).await.unwrap();
    assert!(
        out["reason"].as_str().unwrap().contains("names neither"),
        "{out}"
    );
    let mem = held(after());
    let mut end = hold_end(&mem, "FAILED");
    end["detail"]["name"] = json!(A);
    let (out, _) = run_session::lambda::serve_event(&mem.deps(), end).await;
    assert_eq!(out.unwrap()["blocked"], false);
}

// The fix round of the review: a hold stays inside the history a Standard execution may hold, and a run behind a chain sleeps until
// the chain's head can start.

/// A made-up id of the run between the held run and the head of its chain.
const B: &str = "01K6A0000000000000000000S8";

/// A run `id` beside the held run, with `status`, its own condition and no cancel recorded.
fn add(mem: &Mem, id: &str, status: GoalStatus, cond: Option<StartWhen>) {
    let mut r = mem.run();
    r.run_id = id.to_string();
    r.status = status;
    r.start_when = cond.map(Box::new);
    r.cancel_requested_at = None;
    mem.0.runs.lock().unwrap().insert(id.to_string(), r);
}

fn after_run(id: &str) -> StartWhen {
    StartWhen {
        at: None,
        after_run: Some(id.to_string()),
    }
}

/// The longest one run may work: the run machine's own `TimeoutSeconds` (more than the 720 hours `--max-run-hours` allows).
fn run_machine_timeout_s() -> i64 {
    let asl: Value =
        serde_json::from_str(include_str!("../../../statemachines/direct.asl.json")).unwrap();
    asl["TimeoutSeconds"].as_i64().unwrap()
}

/// The third run of a chain whose head waits five days for its time: nothing can change before the head starts, so it sleeps until then.
#[tokio::test]
async fn r1145_a_run_behind_a_run_that_waits_for_another_sleeps_until_the_head_can_start() {
    let head_at = now_s() + 5 * 86_400;
    let mem = held(after_run(B));
    add(&mem, A, GoalStatus::Active, Some(at(&utc(head_at))));
    add(&mem, B, GoalStatus::Active, Some(after_run(A)));
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["state"], "wait", "{out}");
    let next = parse_utc_unix(out["next"].as_str().unwrap()).unwrap();
    assert!(
        next >= head_at,
        "the third run looks again at {} (in {} s), though nothing can change before the head starts at {}",
        out["next"],
        next - now_s(),
        utc(head_at)
    );
}

/// A run behind a run that works as long as the run machine lets one run work is still held when that run delivers: its looks and the
/// execution's own events fit in half the 25,000 history events of a Standard execution, so the other half is left for looks that fail.
#[tokio::test]
async fn i1145_a_hold_outlives_a_run_before_it_that_works_the_run_machines_whole_timeout() {
    let mem = held(after());
    add_a(&mem, GoalStatus::Active, false, None);
    let end = now_s() + run_machine_timeout_s();
    let budget = 25_000 / 2;
    // The execution's start; each look that answers `wait` is Check (5 events), Decide (2) and Sleep (2).
    let (mut t, mut checks, mut events) = (now_s(), 0_u32, 1_u32);
    while t < end {
        set_clock(u64::try_from(t).unwrap() * 1_000);
        let out = look(&mem, checks).await.unwrap();
        assert_eq!(out["state"], "wait", "{out}");
        checks = u32::try_from(out["checks"].as_u64().unwrap()).unwrap();
        events += 9;
        assert!(
            events <= budget,
            "{checks} looks, {events} events, after {} s of the {} s the run before may work",
            t - now_s(),
            end - now_s()
        );
        let next = parse_utc_unix(out["next"].as_str().unwrap()).unwrap();
        assert!(next > t, "{out}");
        t = next;
    }
    // The run before delivers: the last look (Check 5, Decide 2), Launch (5) and the end (Succeed 2, the execution's end 1).
    add_a(&mem, GoalStatus::Complete, false, None);
    set_clock(u64::try_from(t).unwrap() * 1_000);
    let out = look(&mem, checks).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    events += 7 + 5 + 3;
    assert!(events <= budget, "{checks} looks, {events} events in all");
}

/// The schedule of the looks comes from the limits: the run machine's timeout as `statemachines/direct.asl.json` writes it, the three
/// states of a look and the states around them in `statemachines/direct-hold.asl.json`, and half the history for the looks that wait.
#[test]
fn i1145_the_schedule_of_the_looks_comes_from_the_limits() {
    use run_session::hold::{
        EVENTS_OUTSIDE_LOOKS, EVENTS_PER_LOOK, HISTORY_EVENTS_MAX, LATER_PAUSE_S,
        LOOKS_AT_THE_STAGES_PAUSE, LOOKS_MAX, RUN_MACHINE_TIMEOUT_S, pause_after_look_s,
    };
    assert_eq!(RUN_MACHINE_TIMEOUT_S, run_machine_timeout_s());
    let hold: Value =
        serde_json::from_str(include_str!("../../../statemachines/direct-hold.asl.json")).unwrap();
    let s = &hold["States"];
    assert_eq!(hold["StartAt"], "Check");
    assert_eq!(
        (&s["Check"]["Type"], &s["Check"]["Next"]),
        (&json!("Task"), &json!("Decide"))
    );
    assert_eq!(s["Decide"]["Type"], "Choice");
    assert_eq!(
        s["Decide"]["Choices"][0],
        json!({"Variable": "$.hold.state", "StringEquals": "wait", "Next": "Sleep"})
    );
    assert_eq!(
        (&s["Sleep"]["Type"], &s["Sleep"]["Next"]),
        (&json!("Wait"), &json!("Check"))
    );
    assert_eq!(s["Sleep"]["TimestampPath"], "$.hold.next");
    assert_eq!(
        (&s["Launch"]["Type"], &s["Done"]["Type"]),
        (&json!("Task"), &json!("Succeed"))
    );
    // A Task writes 5 events (entered, scheduled, started, succeeded, exited), a Choice 2 and a Wait 2; a Succeed 2 and the execution's
    // start and end 1 each.
    assert_eq!(EVENTS_PER_LOOK, 5 + 2 + 2);
    assert_eq!(EVENTS_OUTSIDE_LOOKS, 1 + (5 + 2) + 5 + (2 + 1));
    assert_eq!(HISTORY_EVENTS_MAX, 25_000);
    assert_eq!(LOOKS_MAX * EVENTS_PER_LOOK + EVENTS_OUTSIDE_LOOKS, 12_499);
    assert_eq!(
        (LOOKS_MAX, LOOKS_AT_THE_STAGES_PAUSE, LATER_PAUSE_S),
        (1_387, 693, 3_667)
    );
    assert_eq!(pause_after_look_s(1), HOLD_LOOK_AGAIN_S);
    assert_eq!(pause_after_look_s(693), HOLD_LOOK_AGAIN_S);
    assert_eq!(pause_after_look_s(694), LATER_PAUSE_S);
    assert_eq!(pause_after_look_s(u32::MAX), LATER_PAUSE_S);
    // The later pause is the shortest whose looks cover the run machine's timeout.
    let rest = LOOKS_MAX - LOOKS_AT_THE_STAGES_PAUSE;
    let first = LOOKS_AT_THE_STAGES_PAUSE * HOLD_LOOK_AGAIN_S;
    assert!(first + rest * LATER_PAUSE_S >= RUN_MACHINE_TIMEOUT_S);
    assert!(first + rest * (LATER_PAUSE_S - 1) < RUN_MACHINE_TIMEOUT_S);
}

/// A run behind a chain whose head works looks again at the schedule's pause: 120 seconds at first, the later pause after 693 looks.
#[tokio::test]
async fn i1145_a_run_behind_a_chain_whose_head_works_looks_at_the_schedules_pause() {
    let mem = held(after_run(B));
    add(&mem, A, GoalStatus::Active, None);
    add(&mem, B, GoalStatus::Active, Some(after_run(A)));
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(
        (&out["state"], &out["checks"]),
        (&json!("wait"), &json!(1)),
        "{out}"
    );
    assert_eq!(out["next"], utc(now_s() + HOLD_LOOK_AGAIN_S));
    assert_eq!(
        look(&mem, 692).await.unwrap()["next"],
        utc(now_s() + HOLD_LOOK_AGAIN_S)
    );
    let later = run_session::hold::LATER_PAUSE_S;
    assert_eq!(look(&mem, 693).await.unwrap()["next"], utc(now_s() + later));
    // The head's own time, when it waits for one, wins over the pause only when it is later.
    add(&mem, A, GoalStatus::Active, Some(at(&utc(now_s() + 30))));
    assert_eq!(look(&mem, 693).await.unwrap()["next"], utc(now_s() + later));
    add(
        &mem,
        A,
        GoalStatus::Active,
        Some(at(&utc(now_s() + later + 1))),
    );
    assert_eq!(
        look(&mem, 693).await.unwrap()["next"],
        utc(now_s() + later + 1)
    );
    assert!(mem.run().start_when.is_some());
}

/// A chain whose run is not found, or whose head has ended, gives no time to sleep to: the next look comes at the pause.
#[tokio::test]
async fn i1145_a_chain_with_a_missing_or_ended_run_looks_at_the_pause() {
    let mem = held(after_run(B));
    add(&mem, B, GoalStatus::Active, Some(after_run(A)));
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["next"], utc(now_s() + HOLD_LOOK_AGAIN_S), "{out}");
    // The head ended while it waited for a time: the run between is blocked at its own next look; this one looks at the pause.
    add(
        &mem,
        A,
        GoalStatus::Cleared,
        Some(at(&utc(now_s() + 86_400))),
    );
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["next"], utc(now_s() + HOLD_LOOK_AGAIN_S), "{out}");
}

/// A chain that comes back to a run it has read ends the walk (a guard: no such chain can be queued): the look answers at the pause.
#[test]
fn i1145_a_chain_that_comes_back_to_a_run_it_read_ends_the_walk() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let next = rt.block_on(async {
            let mem = held(after_run(B));
            add(&mem, B, GoalStatus::Active, Some(after_run(A)));
            add(&mem, A, GoalStatus::Active, Some(after_run(B)));
            look(&mem, 0).await.unwrap()["next"].clone()
        });
        tx.send(next).unwrap();
    });
    let next = rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the walk of a chain that comes back did not end");
    assert_eq!(next, utc(now_s() + HOLD_LOOK_AGAIN_S));
}

/// A held run that never started keeps its condition on the Run item, with no status reason: the run list has the fact it needs to say so.
#[tokio::test]
async fn r1145_a_run_that_never_started_keeps_its_condition_on_the_item() {
    let mem = held(after());
    add(&mem, A, GoalStatus::Blocked, None);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["state"], "done", "{out}");
    let run = mem.run();
    assert_eq!(run.status, GoalStatus::Blocked);
    assert!(
        run.start_when.is_some(),
        "the blocked run lost its condition"
    );
    assert!(
        run.status_reason.is_none(),
        "status_reason {:?}",
        run.status_reason
    );
}

/// A look whose launch write finds the condition already off (another look of the same hold launched the run between this look's read
/// and its write) still answers `start`: the machine's launch of an execution that already runs succeeds, and the run must start.
#[tokio::test]
async fn i1145_a_look_whose_launch_write_finds_the_run_launched_still_starts_it() {
    let mem = held(at("2026-12-03T23:59:59Z"));
    *mem.0.race_launched.lock().unwrap() = true;
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    let run = mem.run();
    assert_eq!((run.status, run.start_when), (GoalStatus::Active, None));
}

/// A made-up id of a run between the held run and the head of its chain, cancelled while it waited.
const X: &str = "01K6A0000000000000000000S9";

/// A run between that was cancelled while it waited keeps its own condition on its item and ends the chain's walk: the run behind looks
/// again at the pause, so it learns of the block of the run it waits for at that run's next look, not at the far head's time.
#[tokio::test]
async fn i1145_a_cancelled_run_between_ends_the_walk_and_the_look_comes_at_the_pause() {
    let mem = held(after_run(B));
    add(&mem, B, GoalStatus::Active, Some(after_run(X)));
    add(&mem, X, GoalStatus::Cleared, Some(after_run(A)));
    mem.0
        .runs
        .lock()
        .unwrap()
        .get_mut(X)
        .unwrap()
        .cancel_requested_at = Some("2026-12-03T23:00:00Z".to_string());
    add(
        &mem,
        A,
        GoalStatus::Active,
        Some(at(&utc(now_s() + 5 * 86_400))),
    );
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["state"], "wait", "{out}");
    assert_eq!(out["next"], utc(now_s() + HOLD_LOOK_AGAIN_S), "{out}");
}
