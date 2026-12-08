//! A held run whose own condition holds starts only when no deploy holds the stage.
//!
//! A run the stage queued during an update (a start condition that is the time of its request, and `updateWait`; the empty condition of an
//! earlier build of the change counts too) waits for the update alone. While the stage's
//! deploy lock closes the stage (control-api's judgement: it exists, deploys, is renewed and does not let runs start), every held run whose
//! condition holds looks again at the next shared moment (the next multiple of the stage's pause of Unix time), and a held run whose own
//! condition came true then gets `updateWait` once, so the listing says why it waits. Once the lock is gone (or nobody renews it, or the
//! role may not read it) the run starts, a queued run only after the run queued before it has left the queue: it looks again a second
//! later, up to the next shared moment. A read of the lock that may pass on a retry launches nothing.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use control_api::handler::DeployLock;
use harness_protocol::api::v1::StartWhen;
use harness_protocol::common::{parse_utc_unix, rfc3339_of_unix};
use harness_protocol::direct::{HOLD_LOOK_AGAIN_S, next_update_look};
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::UpdateWait;
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::hold::{LATER_PAUSE_S, LOOKS_AT_THE_STAGES_PAUSE, queued_for_update};
use run_session::ops::{Op, handle};
use run_session::ports::StageLock;
use serde_json::{Value, json};
use support::fakes::*;

/// Made-up ids of two runs queued before the held run.
const A: &str = "01K6A0000000000000000000S7";
const B: &str = "01K6A0000000000000000000S8";
/// A moment of the shared schedule: a whole multiple of the stage's pause.
const NOW: &str = "2026-12-04T00:00:00Z";
const LOCK: &str = "token=tok-b1053\nholder=laptop:4242\nroute=runner";

fn now_s() -> i64 {
    parse_utc_unix(NOW).unwrap()
}

fn utc(s: i64) -> String {
    rfc3339_of_unix(s)
}

fn set_now(s: i64) {
    set_clock(u64::try_from(s).unwrap() * 1_000);
}

async fn look(mem: &Mem, checks: u32) -> Result<Value, RunSessionError> {
    let op: Op =
        serde_json::from_value(json!({"op": "hold-check", "runId": RUN, "checks": checks}))
            .unwrap();
    handle(&mem.deps(), &op).await
}

fn empty() -> StartWhen {
    StartWhen {
        at: None,
        after_run: None,
    }
}

/// The seeded run, held with `cond` and `wait`, the clock at [`NOW`].
fn held(cond: StartWhen, wait: Option<UpdateWait>) -> Mem {
    set_now(now_s());
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, "Build a market terminal", MODEL);
    {
        let mut runs = mem.0.runs.lock().unwrap();
        let run = runs.get_mut(RUN).unwrap();
        run.start_when = Some(Box::new(cond));
        run.update_wait = wait;
    }
    mem
}

fn queued(behind: Option<&str>) -> Mem {
    held(
        empty(),
        Some(UpdateWait {
            since: "2026-12-03T23:50:00Z".into(),
            behind: behind.map(str::to_string),
        }),
    )
}

/// The time of the request of a run control-api queued: its condition is that time (a time already reached), and the wait began then.
const QUEUED_AT: &str = "2026-12-03T23:50:00Z";

/// A run as control-api queues it during an update: its condition is the time of the request, with `updateWait` since that time.
fn queued_now(behind: Option<&str>) -> Mem {
    held(
        StartWhen {
            at: Some(QUEUED_AT.into()),
            after_run: None,
        },
        Some(UpdateWait {
            since: QUEUED_AT.into(),
            behind: behind.map(str::to_string),
        }),
    )
}

/// A deploy holds the stage: its lock, `value`, was written `age_s` seconds before the clock.
fn lock(mem: &Mem, value: &str, age_s: i64) {
    *mem.0.deploy_lock.lock().unwrap() = Some(Ok(StageLock::Held(DeployLock {
        value: value.to_string(),
        written_epoch_s: Some(now_s() - age_s),
    })));
}

fn close(mem: &Mem) {
    lock(mem, LOCK, 60);
}

/// A run `id` queued before the held run, with `status`, `cond` and the run queued before it.
fn add_queued(
    mem: &Mem,
    id: &str,
    status: GoalStatus,
    cond: Option<StartWhen>,
    behind: Option<&str>,
) {
    let mut r = mem.run();
    r.run_id = id.to_string();
    r.status = status;
    r.start_when = cond.map(Box::new);
    r.update_wait = Some(UpdateWait {
        since: "2026-12-03T23:40:00Z".into(),
        behind: behind.map(str::to_string),
    });
    mem.0.runs.lock().unwrap().insert(id.to_string(), r);
}

#[tokio::test]
async fn b1053_a_queued_run_waits_while_a_deploy_holds_the_stage_at_the_shared_moments() {
    let mem = queued(None);
    close(&mem);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(
        out,
        json!({"state": "wait", "next": utc(now_s() + HOLD_LOOK_AGAIN_S), "checks": 1})
    );
    assert!(mem.run().start_when.is_some(), "it still waits");
    // a look between two moments sleeps to the next one, so every queued run looks at the same moment
    set_now(now_s() + 37);
    let out = look(&mem, 1).await.unwrap();
    assert_eq!(
        out["next"],
        json!(utc(now_s() + HOLD_LOOK_AGAIN_S)),
        "{out}"
    );
}

#[tokio::test]
async fn b1053_a_queued_run_starts_once_the_lock_is_gone() {
    let mem = queued(None);
    let before = mem.run().version;
    let out = look(&mem, 7).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    let run = mem.run();
    assert_eq!(
        run.start_when, None,
        "the launch write takes the condition off"
    );
    assert_eq!(run.version, before + 1);
    assert!(run.update_wait.is_some(), "the record of the wait stays");
}

#[tokio::test]
async fn b1053_a_lock_that_does_not_close_the_stage_lets_the_run_start() {
    for (value, age) in [
        (LOCK.to_string(), 1_801),
        (format!("{LOCK}\ndeploys=no"), 60),
        (format!("{LOCK}\nstarts=yes"), 60),
    ] {
        let mem = queued(None);
        lock(&mem, &value, age);
        let out = look(&mem, 0).await.unwrap();
        assert_eq!(out["state"], "start", "{value:?} {age}: {out}");
    }
    let mem = queued(None);
    *mem.0.deploy_lock.lock().unwrap() =
        Some(Ok(StageLock::Unreadable("AccessDeniedException".into())));
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(
        out["state"], "start",
        "a lock the role may not read leaves the stage open: {out}"
    );
}

#[tokio::test]
async fn b1053_a_lock_read_that_may_pass_on_a_retry_launches_nothing() {
    let mem = queued(None);
    *mem.0.deploy_lock.lock().unwrap() = Some(Err(RunSessionError::Unavailable(
        "ThrottlingException".into(),
    )));
    let err = look(&mem, 0).await.unwrap_err();
    assert!(matches!(err, RunSessionError::Unavailable(_)), "{err:?}");
    assert!(mem.run().start_when.is_some(), "nothing was launched");
}

#[tokio::test]
async fn b1053_a_queued_run_waits_a_second_behind_the_run_queued_before_it() {
    let mem = queued(Some(A));
    add_queued(&mem, A, GoalStatus::Active, Some(empty()), None);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(
        out,
        json!({"state": "wait", "next": utc(now_s() + 1), "checks": 1})
    );
    // at the last second before the next shared moment it starts whatever the run before it does (a hold that died is passed)
    set_now(now_s() + HOLD_LOOK_AGAIN_S - 1);
    let out = look(&mem, 1).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
}

#[tokio::test]
async fn b1053_a_run_before_it_that_started_lets_it_start() {
    let mem = queued(Some(A));
    add_queued(&mem, A, GoalStatus::Active, None, None);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    let mem = queued(Some(A));
    add_queued(&mem, A, GoalStatus::Complete, None, None);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    let mem = queued(Some(A));
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(
        out["state"], "start",
        "a run before it that is not there: {out}"
    );
}

#[tokio::test]
async fn b1053_a_run_before_it_that_never_started_hands_the_place_to_the_run_before_that() {
    // B was cancelled while it waited and A still waits: the held run waits behind A
    let mem = queued(Some(B));
    add_queued(&mem, B, GoalStatus::Cleared, Some(empty()), Some(A));
    add_queued(&mem, A, GoalStatus::Active, Some(empty()), None);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["next"], json!(utc(now_s() + 1)), "{out}");
    // A has started: the held run starts
    mem.0.runs.lock().unwrap().get_mut(A).unwrap().start_when = None;
    let out = look(&mem, 1).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
}

#[tokio::test]
async fn b1053_a_held_run_whose_time_came_during_an_update_waits_and_says_why() {
    let mem = held(
        StartWhen {
            at: Some("2026-12-03T23:59:00Z".into()),
            after_run: None,
        },
        None,
    );
    close(&mem);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(
        out,
        json!({"state": "wait", "next": utc(now_s() + HOLD_LOOK_AGAIN_S), "checks": 1})
    );
    let run = mem.run();
    assert_eq!(
        run.update_wait,
        Some(UpdateWait {
            since: NOW.into(),
            behind: None
        })
    );
    assert_eq!(
        run.start_when
            .as_deref()
            .and_then(|c| c.at.clone())
            .as_deref(),
        Some("2026-12-03T23:59:00Z")
    );
    // a later look writes nothing more; after the update the run starts
    set_now(now_s() + HOLD_LOOK_AGAIN_S);
    let version = mem.run().version;
    let out = look(&mem, 1).await.unwrap();
    assert_eq!(out["state"], "wait");
    assert_eq!(mem.run().version, version, "the wait is recorded once");
    assert_eq!(mem.run().update_wait.unwrap().since, NOW);
    *mem.0.deploy_lock.lock().unwrap() = None;
    let out = look(&mem, 2).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
}

#[tokio::test]
async fn b1053_a_run_after_another_that_delivered_during_an_update_waits_for_the_update() {
    let mem = held(
        StartWhen {
            at: None,
            after_run: Some(A.into()),
        },
        None,
    );
    let mut a = mem.run();
    a.run_id = A.to_string();
    a.status = GoalStatus::Complete;
    a.start_when = None;
    mem.0.runs.lock().unwrap().insert(A.to_string(), a);
    // Issue 1213: run A delivered with the outcome that its engine reported done, as the harness's end event records it.
    let done = harness_protocol::direct::DirectOutcome::ReportedDone;
    let end = run_session::events::run_completed_as(
        A,
        1_000,
        GoalStatus::Complete,
        done,
        done.label_for(None),
        None,
        Vec::new(),
    );
    mem.0
        .events
        .lock()
        .unwrap()
        .insert(end.event_id.clone(), end);
    close(&mem);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["state"], "wait", "{out}");
    assert!(mem.run().update_wait.is_some());
}

#[tokio::test]
async fn b1053_a_condition_that_does_not_hold_reads_no_lock() {
    let when = utc(now_s() + 3_600);
    let mem = held(
        StartWhen {
            at: Some(when.clone()),
            after_run: None,
        },
        None,
    );
    close(&mem);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["next"], json!(when), "{out}");
    assert_eq!(*mem.0.deploy_lock_reads.lock().unwrap(), 0);
    assert!(mem.run().update_wait.is_none());
}

#[tokio::test]
async fn b1053_the_looks_of_a_long_update_keep_the_later_pause_of_the_hold() {
    let mem = queued(None);
    close(&mem);
    let late = u32::try_from(LOOKS_AT_THE_STAGES_PAUSE).unwrap();
    let out = look(&mem, late).await.unwrap();
    assert_eq!(out["next"], json!(utc(now_s() + LATER_PAUSE_S)), "{out}");
}

#[test]
fn b1053_the_next_shared_moment_is_the_next_multiple_of_the_stages_pause() {
    assert_eq!(next_update_look(0), HOLD_LOOK_AGAIN_S);
    assert_eq!(next_update_look(HOLD_LOOK_AGAIN_S - 1), HOLD_LOOK_AGAIN_S);
    assert_eq!(next_update_look(HOLD_LOOK_AGAIN_S), 2 * HOLD_LOOK_AGAIN_S);
    assert_eq!(next_update_look(now_s()), now_s() + HOLD_LOOK_AGAIN_S);
    assert_eq!(
        now_s() % HOLD_LOOK_AGAIN_S,
        0,
        "the test's clock stands on a shared moment"
    );
}

/// A run queued before the held run as control-api queues it now: its condition is the time of its request, `updateWait` since then.
fn add_queued_now(mem: &Mem, id: &str, status: GoalStatus, behind: Option<&str>) {
    add_queued(
        mem,
        id,
        status,
        Some(StartWhen {
            at: Some("2026-12-03T23:40:00Z".into()),
            after_run: None,
        }),
        behind,
    );
}

#[tokio::test]
async fn b1053_a_run_queued_with_the_time_of_its_request_waits_while_a_deploy_holds_the_stage() {
    let mem = queued_now(None);
    close(&mem);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(
        out,
        json!({"state": "wait", "next": utc(now_s() + HOLD_LOOK_AGAIN_S), "checks": 1})
    );
    let run = mem.run();
    assert!(run.start_when.is_some(), "it still waits");
    assert_eq!(
        run.update_wait.map(|w| w.since).as_deref(),
        Some(QUEUED_AT),
        "the record of the wait is the one control-api wrote"
    );
    // after the update it starts
    *mem.0.deploy_lock.lock().unwrap() = None;
    let out = look(&mem, 1).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    assert_eq!(mem.run().start_when, None);
}

#[tokio::test]
async fn b1053_a_run_queued_with_the_time_of_its_request_keeps_its_place_in_the_queue() {
    // the run queued before it still waits: it looks again a second later, up to the next shared moment
    let mem = queued_now(Some(A));
    add_queued_now(&mem, A, GoalStatus::Active, None);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(
        out,
        json!({"state": "wait", "next": utc(now_s() + 1), "checks": 1}),
        "it waits behind the run queued before it"
    );
    // a run before it that ended while it waited hands its place to the run before that one
    let mem = queued_now(Some(B));
    add_queued_now(&mem, B, GoalStatus::Cleared, Some(A));
    add_queued_now(&mem, A, GoalStatus::Active, None);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["next"], json!(utc(now_s() + 1)), "{out}");
    // once that run has started, the held run starts
    mem.0.runs.lock().unwrap().get_mut(A).unwrap().start_when = None;
    let out = look(&mem, 1).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
}

#[test]
fn b1053_only_a_condition_that_is_the_time_of_the_wait_marks_a_queued_run() {
    let run_with = |at: Option<&str>, since: &str| {
        let mut r = queued_now(None).run();
        r.start_when = Some(Box::new(StartWhen {
            at: at.map(str::to_string),
            after_run: None,
        }));
        r.update_wait = Some(UpdateWait {
            since: since.into(),
            behind: None,
        });
        r
    };
    assert!(queued_for_update(&run_with(Some(QUEUED_AT), QUEUED_AT)));
    assert!(
        queued_for_update(&run_with(None, QUEUED_AT)),
        "the empty condition of an earlier build"
    );
    // a held run with its own time, whose wait began later at a look during the update, is no queued run
    assert!(!queued_for_update(&run_with(
        Some("2026-12-03T23:00:00Z"),
        QUEUED_AT
    )));
    let mut after = run_with(None, QUEUED_AT);
    after.start_when = Some(Box::new(StartWhen {
        at: None,
        after_run: Some(A.into()),
    }));
    assert!(
        !queued_for_update(&after),
        "a run that waits for another run"
    );
    let mut no_wait = run_with(Some(QUEUED_AT), QUEUED_AT);
    no_wait.update_wait = None;
    assert!(!queued_for_update(&no_wait), "no wait for the update");
}
