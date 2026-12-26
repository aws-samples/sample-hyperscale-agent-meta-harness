//! Issue 1205: the delivery of a run starts the runs held with `--after` it at once. `finalize` of run A, once it has written A's
//! `run.completed`, finds every run of A's caller that waits for A (GSI1: A's owner from A's `createdAt` on, active, `startWhen.afterRun`
//! = A) and, for each, takes the hold's own decision (`hold::decide`), its deploy-lock gate (`hold::gate`) and its one conditional write
//! (`Store::launch_held`), then starts the run machine's execution named after the waiter with the input `{"runId": <id>}`, the name and
//! input of the hold's `Launch`. A waiter whose run A delivered with an outcome other than the one its engine reported done is blocked at
//! once with the reason the hold writes. The hold's looks stay as they are and are the fallback for everything the wake misses: no error
//! of the wake changes finalize's answer.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use control_api::handler::DeployLock;
use harness_protocol::api::v1::StartWhen;
use harness_protocol::direct::DirectOutcome;
use harness_protocol::envelope::Payload;
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::RunItem;
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use run_session::ports::StageLock;
use serde_json::{Value, json};
use support::fakes::*;

/// Made-up ids of runs beside run A (the seeded [`RUN`]): the waiter and the runs that must stay untouched.
const W: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6C1";
const OTHER_RUN: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6C2";
const AT_TIME: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6C3";
const OTHER_OWNER: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6C4";
const CANCELLED: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6C5";
/// The run that `OTHER_RUN` waits for: not run A.
const B: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6D9";
const LOCK: &str = "token=tok-b1053\nholder=laptop:4242\nroute=runner";

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// Run A, seeded, started and planned with a summary that records `outcome`; the plan `finalize` gets.
async fn a_planned(mem: &Mem, outcome: DirectOutcome) -> Value {
    mem.seed(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
    );
    mem.put_bundle();
    mem.put_summary(&summary(outcome, Some("Added pct(a, b)."), true));
    call(
        mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    let plan = call(
        mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
            "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .await
    .unwrap();
    assert_eq!(plan["deliver"], true, "run A delivers: {plan}");
    plan
}

async fn finalize(mem: &Mem, plan: &Value) -> Result<Value, RunSessionError> {
    call(
        mem,
        json!({"op": "finalize", "runId": RUN, "plan": plan, "validated": {"pass": true, "violations": []},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
            "prLink": {}, "prFailure": {}}),
    )
    .await
}

async fn look(mem: &Mem, id: &str, checks: u32) -> Value {
    call(
        mem,
        json!({"op": "hold-check", "runId": id, "checks": checks}),
    )
    .await
    .unwrap()
}

fn after(id: &str) -> StartWhen {
    StartWhen {
        at: None,
        after_run: Some(id.to_string()),
    }
}

/// A run `id` of `owner` beside run A, created after it, with `status` and the condition `cond`, and a Goal item of its own.
fn add_run(mem: &Mem, id: &str, owner: &str, status: GoalStatus, cond: StartWhen) {
    let mut r = mem.run();
    r.run_id = id.to_string();
    r.owner_principal_arn = owner.to_string();
    r.created_at = "2026-10-13T18:05:00Z".to_string();
    r.status = status;
    r.start_when = Some(Box::new(cond));
    r.cancel_requested_at = None;
    r.status_reason = None;
    mem.0.runs.lock().unwrap().insert(id.to_string(), r);
    let mut g = mem.goal();
    g.run_id = id.to_string();
    g.status = status;
    mem.0.goals.lock().unwrap().insert(id.to_string(), g);
}

/// The run that waits for run A: same caller, `--after A`.
fn waiter(mem: &Mem) {
    add_run(mem, W, OWNER, GoalStatus::Active, after(RUN));
}

fn run_of(mem: &Mem, id: &str) -> RunItem {
    mem.0.runs.lock().unwrap().get(id).cloned().unwrap()
}

/// The inline payload of the newest event of `event_type` of run `id`.
fn payload_of(mem: &Mem, id: &str, event_type: &str) -> Value {
    let e = mem
        .envelopes()
        .into_iter()
        .rev()
        .find(|e| e.run_id == id && e.event_type.as_str() == event_type)
        .unwrap();
    match e.payload {
        Payload::Inline { value } => value,
        Payload::ClaimCheck { .. } => Value::Null,
    }
}

/// A deploy holds the stage: a lock written a minute ago, which control-api's judgement reads as closing it.
fn close_the_stage(mem: &Mem) {
    let now_s = i64::try_from(mem.config().now_ms() / 1_000).unwrap();
    *mem.0.deploy_lock.lock().unwrap() = Some(Ok(StageLock::Held(DeployLock {
        value: LOCK.to_string(),
        written_epoch_s: Some(now_s - 60),
    })));
}

// (a) the waiter of a run that reported done starts before finalize returns -------------------------------------------------------

#[tokio::test]
async fn i1205_finalize_of_a_run_that_reported_done_starts_its_waiter_before_it_returns() {
    let mem = Mem::default();
    let plan = a_planned(&mem, DirectOutcome::ReportedDone).await;
    waiter(&mem);
    let before = run_of(&mem, W).version;
    let lock_reads = *mem.0.deploy_lock_reads.lock().unwrap();
    let done = finalize(&mem, &plan).await.unwrap();
    assert_eq!(done["status"], "complete", "{done}");
    assert_eq!(
        payload_of(&mem, RUN, "run.completed")["label"],
        "Cline reported done"
    );
    // The hold's one conditional write took the condition off, and the run machine's execution named after the waiter was started with
    // the hold's input, before finalize answered and with no look of the hold.
    let w = run_of(&mem, W);
    assert_eq!((w.status, w.start_when.clone()), (GoalStatus::Active, None));
    assert_eq!(w.version, before + 1, "one write");
    assert_eq!(mem.held_launches(), 1);
    assert_eq!(mem.run_starts(), vec![(W.to_string(), json!({"runId": W}))]);
    assert_eq!(mem.wake_calls(), vec!["waiting_for", "start_run"]);
    assert_eq!(
        *mem.0.deploy_lock_reads.lock().unwrap(),
        lock_reads + 1,
        "the gate read the deploy lock once"
    );
    // A look of the hold that comes later finds the run launched: it answers start (its Launch then meets the running execution) and
    // writes nothing.
    let out = look(&mem, W, 3).await;
    assert_eq!(out["state"], "start", "{out}");
    assert_eq!(mem.held_launches(), 1);
    assert_eq!(run_of(&mem, W).version, before + 1);
}

#[tokio::test]
async fn i1205_a_retried_finalize_wakes_again_harmlessly() {
    let mem = Mem::default();
    let plan = a_planned(&mem, DirectOutcome::ReportedDone).await;
    waiter(&mem);
    finalize(&mem, &plan).await.unwrap();
    let version = run_of(&mem, W).version;
    let again = finalize(&mem, &plan).await.unwrap();
    assert_eq!(again["status"], "complete", "{again}");
    assert_eq!(mem.held_launches(), 1, "the condition came off once");
    assert_eq!(run_of(&mem, W).version, version);
    assert_eq!(
        mem.run_starts(),
        vec![(W.to_string(), json!({"runId": W}))],
        "the waiter no longer waits, so a second finalize starts nothing new"
    );
}

// (b) every other held run stays untouched ---------------------------------------------------------------------------------------

#[tokio::test]
async fn i1205_other_held_runs_stay_untouched() {
    let mem = Mem::default();
    let plan = a_planned(&mem, DirectOutcome::ReportedDone).await;
    waiter(&mem);
    add_run(&mem, OTHER_RUN, OWNER, GoalStatus::Active, after(B));
    let later = StartWhen {
        at: Some("2099-01-01T00:00:00Z".into()),
        after_run: None,
    };
    add_run(&mem, AT_TIME, OWNER, GoalStatus::Active, later);
    let someone = "arn:aws:sts::123456789012:assumed-role/Admin/someone-else";
    add_run(&mem, OTHER_OWNER, someone, GoalStatus::Active, after(RUN));
    add_run(&mem, CANCELLED, OWNER, GoalStatus::Cleared, after(RUN));
    let untouched: Vec<RunItem> = [OTHER_RUN, AT_TIME, OTHER_OWNER, CANCELLED]
        .iter()
        .map(|id| run_of(&mem, id))
        .collect();
    finalize(&mem, &plan).await.unwrap();
    for before in untouched {
        assert_eq!(run_of(&mem, &before.run_id), before, "{}", before.run_id);
        assert!(
            mem.envelopes().iter().all(|e| e.run_id != before.run_id),
            "no event for {}",
            before.run_id
        );
    }
    assert_eq!(mem.run_starts(), vec![(W.to_string(), json!({"runId": W}))]);
    assert_eq!(mem.held_launches(), 1);
}

// (c) a waiter of a run that delivered with another outcome is blocked at once ---------------------------------------------------

#[tokio::test]
async fn i1205_a_waiter_of_a_run_that_delivered_otherwise_is_blocked_at_once_with_the_holds_reason()
{
    let mem = Mem::default();
    let plan = a_planned(&mem, DirectOutcome::StoppedNoChanges).await;
    waiter(&mem);
    let done = finalize(&mem, &plan).await.unwrap();
    assert_eq!(done["status"], "complete", "run A delivered: {done}");
    let label = payload_of(&mem, RUN, "run.completed")["label"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!label.ends_with("reported done"), "{label}");
    let want = format!("did not start: run {RUN} ended with the outcome {label}");
    let w = run_of(&mem, W);
    assert_eq!(w.status, GoalStatus::Blocked);
    assert!(
        w.start_when.is_some(),
        "the condition stays: it never started"
    );
    assert_eq!(
        w.status_reason.as_deref(),
        Some(format!("blocked: {want}").as_str()),
        "the reason is kept on the item, as the hold keeps it"
    );
    assert_eq!(payload_of(&mem, W, "goal.blocked")["reason"], want);
    let card = payload_of(&mem, W, "run.completed");
    assert_eq!(card["outcome"], "stopped_setup_failed", "{card}");
    assert_eq!(card["label"], "Cline did not start", "{card}");
    assert!(mem.run_starts().is_empty());
    assert_eq!(mem.held_launches(), 0);
    // Run A's own end is not touched by its waiter's block.
    assert_eq!(mem.run().status, GoalStatus::Complete);
    // The hold's next look finds the run no longer waiting and ends.
    assert_eq!(look(&mem, W, 0).await["state"], "done");
}

// (d) a deploy that closes the stage leaves the waiter held ----------------------------------------------------------------------

#[tokio::test]
async fn i1205_a_deploy_that_closes_the_stage_leaves_the_waiter_held() {
    let mem = Mem::default();
    let plan = a_planned(&mem, DirectOutcome::ReportedDone).await;
    waiter(&mem);
    close_the_stage(&mem);
    let done = finalize(&mem, &plan).await.unwrap();
    assert_eq!(done["status"], "complete", "{done}");
    let w = run_of(&mem, W);
    assert_eq!(w.status, GoalStatus::Active);
    assert!(w.start_when.is_some(), "still held");
    assert!(
        w.update_wait.is_some(),
        "the look's one write says why it waits"
    );
    assert_eq!(mem.held_launches(), 0);
    assert!(mem.run_starts().is_empty());
    // Once the deploy is gone the hold's look starts it.
    *mem.0.deploy_lock.lock().unwrap() = None;
    assert_eq!(look(&mem, W, 3).await["state"], "start");
    assert_eq!(mem.held_launches(), 1);
}

// (e) a failing wake leaves finalize's answer; the next look starts the waiter ---------------------------------------------------

#[tokio::test]
async fn i1205_a_failing_wake_leaves_finalizes_answer_and_the_next_look_starts_the_waiter() {
    let quiet = Mem::default();
    let quiet_plan = a_planned(&quiet, DirectOutcome::ReportedDone).await;
    let want = finalize(&quiet, &quiet_plan).await.unwrap();
    for failing in ["waiting_for", "deploy_lock", "launch_held", "start_run"] {
        let mem = Mem::default();
        let plan = a_planned(&mem, DirectOutcome::ReportedDone).await;
        waiter(&mem);
        let error = RunSessionError::Unavailable(format!("{failing} failed"));
        if failing == "deploy_lock" {
            *mem.0.deploy_lock.lock().unwrap() = Some(Err(error));
        } else {
            mem.fail(failing, error);
        }
        let done = finalize(&mem, &plan).await.unwrap();
        assert_eq!(
            done, want,
            "{failing}: finalize answers as without a waiter"
        );
        assert_eq!(mem.run().status, GoalStatus::Complete, "{failing}");
        *mem.0.deploy_lock.lock().unwrap() = None;
        // The next look of the hold starts the waiter, with one write in all.
        let out = look(&mem, W, 3).await;
        assert_eq!(out["state"], "start", "{failing}: {out}");
        let w = run_of(&mem, W);
        assert_eq!(
            (w.status, w.start_when.clone()),
            (GoalStatus::Active, None),
            "{failing}"
        );
        assert_eq!(mem.held_launches(), 1, "{failing}: no second write");
        assert!(
            mem.run_starts().is_empty(),
            "{failing}: the start is left to the hold's Launch"
        );
        if failing == "start_run" {
            assert_eq!(
                mem.wake_calls(),
                vec!["waiting_for", "start_run"],
                "the write came before the start"
            );
        }
    }
}

// Review: the wake decides on run A as the table holds it now, as the hold's look does, not on the copy finalize read at its start ----

#[tokio::test]
async fn i1205_a_cancel_recorded_on_the_run_after_finalize_read_it_blocks_its_waiter_as_the_hold_does()
 {
    let mem = Mem::default();
    let plan = a_planned(&mem, DirectOutcome::ReportedDone).await;
    waiter(&mem);
    // The user's cancel lands on run A right after finalize's first read of it: finalize delivers A from the copy it read.
    mem.cancel_run_after_reads(1, "2026-10-13T19:05:00Z");
    let done = finalize(&mem, &plan).await.unwrap();
    assert_eq!(done["status"], "complete", "{done}");
    assert!(
        mem.run().cancel_requested_at.is_some(),
        "the cancel is on run A"
    );
    let w = run_of(&mem, W);
    assert_eq!(
        w.status,
        GoalStatus::Blocked,
        "the hold's look blocks a run whose run before was cancelled; the wake decides the same"
    );
    assert!(mem.run_starts().is_empty(), "{:?}", mem.run_starts());
    assert_eq!(mem.held_launches(), 0);
    let want = format!("did not start: run {RUN} was cancelled before it delivered");
    assert_eq!(payload_of(&mem, W, "goal.blocked")["reason"], want);
}

/// Issue 1510: `finalize` moved run A to its end and failed at every try before it woke anybody. `mark-blocked` finishes that end, so the
/// waiter starts at once and not at its hold's next look.
#[tokio::test]
async fn i1510_mark_blocked_of_a_delivered_run_starts_its_waiter() {
    let mem = Mem::default();
    let plan = a_planned(&mem, DirectOutcome::ReportedDone).await;
    waiter(&mem);
    mem.set_run_status_raw(GoalStatus::Complete);
    assert!(mem.run_starts().is_empty());
    let state = json!({"plan": {"result": plan}, "failure": {"Error": "RunSessionUnavailable", "Cause": "throttled"}});
    let ask = json!({"op": "mark-blocked", "runId": RUN, "state": state});
    call(&mem, ask).await.unwrap();
    let started: Vec<String> = mem.run_starts().into_iter().map(|(id, _)| id).collect();
    assert_eq!(started, [W]);
}
