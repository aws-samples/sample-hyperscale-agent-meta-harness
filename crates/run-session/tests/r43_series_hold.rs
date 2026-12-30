//! Row R43: a run that repeats on a clock, on the hold machine of issue 1145. A held run whose Run item carries a schedule is a run of a
//! series. The look that starts it (`hold-check` answers `start`), after the write that launches it, writes the next held run of the series: a new run id, made from the
//! series and the time so that a second look names the same run; the same stored request object, byte for byte; the schedule; `startWhen.at`,
//! the next time on the series' clock after now (`firstAt + k * everyS`); `scheduledFrom`, the series id (the first run's id); and the next
//! run's hold execution. Then the current run starts as before. A missed time (a deploy held the stage) starts once and the next run is
//! still on the clock. A time past `until` writes no next run. A write that fails leaves the start as it is and records one harness event
//! on the current run that the series stopped and why. Every hold test of issue 1145 stays as it is (`tests/i1145_hold.rs`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use control_api::handler::DeployLock;
use harness_protocol::api::v1::{Schedule, StartWhen};
use harness_protocol::common::{parse_utc_unix, rfc3339_of_unix};
use harness_protocol::envelope::{Authority, EventType, Payload};
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::store::{RunItem, s3};
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use run_session::ports::StageLock;
use serde_json::{Value, json};
use support::fakes::*;

/// The series' first start and the clock of its looks.
const FIRST: &str = "2026-12-04T09:00:00Z";
const DAY: u32 = 86_400;
/// The hold machine beside the fake's run machine (`<prefix>-run` and `<prefix>-hold`).
fn hold() -> String {
    let arn = run_session::hold::hold_machine_arn(MACHINE).unwrap();
    assert!(arn.ends_with(":stateMachine:hamh-direct-hold"), "{arn}");
    arn
}

fn at_s(t: &str) -> i64 {
    parse_utc_unix(t).unwrap()
}

async fn look(mem: &Mem, run_id: &str, checks: u32) -> Result<Value, RunSessionError> {
    let op: Op =
        serde_json::from_value(json!({"op": "hold-check", "runId": run_id, "checks": checks}))
            .unwrap();
    handle(&mem.deps(), &op).await
}

/// The seeded run as the first run of a daily series that starts at [`FIRST`], the clock at `now`.
fn series(now: &str, until: Option<&str>) -> Mem {
    set_clock(u64::try_from(at_s(now)).unwrap() * 1_000);
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, "Run the nightly dependency audit", MODEL);
    let mut runs = mem.0.runs.lock().unwrap();
    let r = runs.get_mut(RUN).unwrap();
    r.start_when = Some(Box::new(StartWhen {
        at: Some(FIRST.to_string()),
        after_run: None,
    }));
    r.schedule = Some(Box::new(Schedule {
        first_at: FIRST.to_string(),
        every_s: DAY,
        until: until.map(str::to_string),
    }));
    drop(runs);
    mem
}

/// The runs of the store other than the seeded one.
fn others(mem: &Mem) -> Vec<RunItem> {
    mem.0
        .runs
        .lock()
        .unwrap()
        .values()
        .filter(|r| r.run_id != RUN)
        .cloned()
        .collect()
}

/// The harness events of `run_id` of type `run.waiting` whose payload kind is `kind`.
fn waiting(mem: &Mem, run_id: &str, kind: &str) -> Vec<Value> {
    mem.0
        .events
        .lock()
        .unwrap()
        .values()
        .filter(|e| e.run_id == run_id && e.event_type == EventType::RunWaiting)
        .filter(|e| e.authority == Authority::Harness)
        .filter_map(|e| match &e.payload {
            Payload::Inline { value } if value["kind"] == kind => Some(value.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn r43_the_start_of_a_series_run_writes_exactly_one_next_run_then_starts_the_current_one() {
    let mem = series(FIRST, None);
    let out = look(&mem, RUN, 3).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    let next = others(&mem);
    assert_eq!(next.len(), 1, "exactly one next run: {next:?}");
    let n = &next[0];
    assert_ne!(n.run_id, RUN);
    assert!(harness_protocol::common::is_ulid(&n.run_id), "{}", n.run_id);
    assert_eq!(n.status, GoalStatus::Active);
    assert_eq!(n.owner_principal_arn, OWNER);
    assert_eq!(
        n.start_when.as_deref(),
        Some(&StartWhen {
            at: Some(rfc3339_of_unix(at_s(FIRST) + i64::from(DAY))),
            after_run: None,
        }),
        "the next time on the clock"
    );
    assert_eq!(
        n.scheduled_from.as_deref(),
        Some(RUN),
        "the series id is the first run's id"
    );
    assert_eq!(n.schedule, mem.run().schedule, "the same schedule");
    assert_eq!(n.target, mem.run().target);
    assert_eq!(n.prompt_sha256, mem.run().prompt_sha256);
    // The same stored request, byte for byte, and a `run.created` that names its digest, so `prepare` of the next run takes it.
    let blobs = mem.0.blobs.lock().unwrap().clone();
    assert_eq!(
        blobs[&s3::request_key(&n.run_id)],
        blobs[&s3::request_key(RUN)]
    );
    let goal = mem.0.goals.lock().unwrap()[&n.run_id].clone();
    assert_eq!(goal.status, GoalStatus::Active);
    // The next run's hold, with the input control-api gives a held run.
    assert_eq!(
        mem.hold_starts(),
        vec![(
            hold(),
            n.run_id.clone(),
            json!({"runId": n.run_id, "hold": {"checks": 0}})
        )]
    );
    // Then the current run starts as every held run does: the condition comes off.
    assert_eq!(mem.run().start_when, None);
    assert_eq!(mem.held_launches(), 1);
    assert!(waiting(&mem, RUN, "series-stopped").is_empty());
}

#[tokio::test]
async fn r43_the_next_run_of_a_series_passes_prepare_once_it_has_started() {
    let mem = series(FIRST, None);
    look(&mem, RUN, 1).await.unwrap();
    let next = others(&mem)[0].run_id.clone();
    // The next run waits: `prepare` refuses it as every held run, and takes it once its own look launched it.
    set_clock(u64::try_from(at_s(FIRST) + i64::from(DAY)).unwrap() * 1_000);
    let out = look(&mem, &next, 1).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    let op: Op = serde_json::from_value(json!({"op": "prepare", "runId": next})).unwrap();
    let prepared = handle(&mem.deps(), &op).await;
    assert!(prepared.is_ok(), "{prepared:?}");
    // Its own start wrote the run after it, on the same clock and in the same series.
    let third: Vec<RunItem> = others(&mem)
        .into_iter()
        .filter(|r| r.run_id != next)
        .collect();
    assert_eq!(third.len(), 1, "{third:?}");
    assert_eq!(third[0].scheduled_from.as_deref(), Some(RUN));
    assert_eq!(
        third[0].start_when.as_ref().and_then(|w| w.at.as_deref()),
        Some(rfc3339_of_unix(at_s(FIRST) + 2 * i64::from(DAY)).as_str())
    );
}

#[tokio::test]
async fn r43_a_second_look_at_the_same_time_writes_nothing_more() {
    let mem = series(FIRST, None);
    look(&mem, RUN, 1).await.unwrap();
    let first = others(&mem);
    // The machine retried the task after a lost answer: the condition is off, the run is launched, and the look again answers start.
    let again = look(&mem, RUN, 1).await.unwrap();
    assert_eq!(again["state"], "start", "{again}");
    assert_eq!(others(&mem), first, "no second next run");
    assert_eq!(mem.hold_starts().len(), 1, "{:?}", mem.hold_starts());
    // A retry after a try that failed at the launch write: that try wrote nothing of the series (the run did not start), and the retry
    // writes the next run once.
    let mem = series(FIRST, None);
    mem.fail(
        "launch_held",
        RunSessionError::Unavailable("throttled".into()),
    );
    assert!(look(&mem, RUN, 1).await.is_err());
    assert!(others(&mem).is_empty(), "nothing before the launch");
    let out = look(&mem, RUN, 1).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    let written = others(&mem);
    assert_eq!(written.len(), 1);
    look(&mem, RUN, 1).await.unwrap();
    assert_eq!(others(&mem), written, "the same next run, written once");
    assert_eq!(mem.hold_starts().len(), 1);
}

#[tokio::test]
async fn r43_a_retry_after_the_launch_write_still_holds_the_next_run() {
    // The first try took the condition off and ended before the series write (a Lambda that timed out): the retried look finds the
    // run launched and still writes the next run, once.
    let mem = series(FIRST, None);
    mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().start_when = None;
    let out = look(&mem, RUN, 1).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    assert_eq!(others(&mem).len(), 1, "{:?}", others(&mem));
    assert_eq!(mem.hold_starts().len(), 1);
    look(&mem, RUN, 1).await.unwrap();
    assert_eq!(others(&mem).len(), 1, "written once");
}

#[tokio::test]
async fn r43_a_missed_time_starts_once_and_the_next_run_is_still_on_the_clock() {
    // A deploy held the stage across two times of the series: the look after it starts the run once, and the next run is the next time
    // on the clock after now, not one of the times that passed.
    let late = rfc3339_of_unix(at_s(FIRST) + 2 * i64::from(DAY) + 3_600);
    let mem = series(&late, None);
    let out = look(&mem, RUN, 1).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    let next = others(&mem);
    assert_eq!(next.len(), 1, "{next:?}");
    assert_eq!(
        next[0].start_when.as_ref().and_then(|w| w.at.as_deref()),
        Some(rfc3339_of_unix(at_s(FIRST) + 3 * i64::from(DAY)).as_str())
    );
    assert_eq!(mem.held_launches(), 1, "the missed run starts once");
}

#[tokio::test]
async fn r43_while_a_deploy_holds_the_stage_the_series_writes_nothing() {
    let mem = series(FIRST, None);
    let now = at_s(FIRST);
    *mem.0.deploy_lock.lock().unwrap() = Some(Ok(StageLock::Held(DeployLock {
        value: "token=tok-r43\nholder=laptop:4242\nroute=runner".to_string(),
        written_epoch_s: Some(now - 60),
    })));
    let out = look(&mem, RUN, 1).await.unwrap();
    assert_eq!(out["state"], "wait", "{out}");
    assert!(
        others(&mem).is_empty(),
        "the run did not start, so no next run"
    );
    assert!(mem.hold_starts().is_empty());
}

#[tokio::test]
async fn r43_a_time_past_until_writes_no_next_run() {
    let until = rfc3339_of_unix(at_s(FIRST) + i64::from(DAY) - 1);
    let mem = series(FIRST, Some(&until));
    let out = look(&mem, RUN, 1).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    assert!(others(&mem).is_empty(), "{:?}", others(&mem));
    assert!(mem.hold_starts().is_empty());
    assert_eq!(mem.held_launches(), 1, "the last run of the series starts");
    let ended = waiting(&mem, RUN, "series-ended");
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert!(
        ended[0]["reason"].as_str().unwrap().contains(&until),
        "{ended:?}"
    );
    assert!(waiting(&mem, RUN, "series-stopped").is_empty());
    // A next time exactly at `until` is still a start of the series.
    let until = rfc3339_of_unix(at_s(FIRST) + i64::from(DAY));
    let mem = series(FIRST, Some(&until));
    look(&mem, RUN, 1).await.unwrap();
    assert_eq!(others(&mem).len(), 1);
}

#[tokio::test]
async fn r43_a_write_that_fails_keeps_the_start_and_records_one_event() {
    let mem = series(FIRST, None);
    mem.fail(
        "create_series_run",
        RunSessionError::Unavailable(
            "AccessDeniedException: not authorized to perform dynamodb:PutItem".into(),
        ),
    );
    let out = look(&mem, RUN, 1).await.unwrap();
    assert_eq!(out["state"], "start", "the current run starts: {out}");
    assert_eq!(mem.held_launches(), 1);
    assert!(others(&mem).is_empty());
    assert!(mem.hold_starts().is_empty());
    let stopped = waiting(&mem, RUN, "series-stopped");
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    let reason = stopped[0]["reason"].as_str().unwrap();
    assert!(
        reason.starts_with("the series stopped: the next run could not be written"),
        "{reason}"
    );
    assert!(reason.contains("AccessDeniedException"), "{reason}");
    // A second look writes no second event.
    look(&mem, RUN, 1).await.unwrap();
    assert_eq!(waiting(&mem, RUN, "series-stopped").len(), 1);
}

#[tokio::test]
async fn r43_a_copy_of_the_request_that_fails_keeps_the_start_and_records_one_event() {
    let mem = series(FIRST, None);
    mem.fail(
        "put_if_absent",
        RunSessionError::Unavailable("SlowDown".into()),
    );
    let out = look(&mem, RUN, 1).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    assert!(others(&mem).is_empty());
    let stopped = waiting(&mem, RUN, "series-stopped");
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    assert!(
        stopped[0]["reason"].as_str().unwrap().contains("SlowDown"),
        "{stopped:?}"
    );
}

#[tokio::test]
async fn r43_a_hold_that_cannot_start_blocks_the_next_run_and_keeps_the_start() {
    let mem = series(FIRST, None);
    mem.fail(
        "start_hold",
        RunSessionError::Unavailable("AccessDeniedException: states:StartExecution".into()),
    );
    let out = look(&mem, RUN, 1).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    assert_eq!(mem.held_launches(), 1);
    let next = others(&mem);
    assert_eq!(next.len(), 1);
    // Nothing would start it: it is blocked with the reason, never listed as waiting.
    assert_eq!(next[0].status, GoalStatus::Blocked, "{next:?}");
    // Issue 1504: it is stored as a run that did not start.
    assert_eq!(next[0].phase, GoalPhase::Planning, "{next:?}");
    let stopped = waiting(&mem, RUN, "series-stopped");
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    let reason = stopped[0]["reason"].as_str().unwrap();
    assert!(reason.contains("its hold could not be started"), "{reason}");
    assert!(reason.contains(&next[0].run_id), "{reason}");
}

/// Issue 1515: nothing looks at that next run again, so its block is tried a second time: at the move to `blocked` and at its last event.
#[tokio::test]
async fn i1515_the_block_of_a_next_run_that_nothing_holds_is_tried_twice() {
    for call in ["set_run_status", "put_event"] {
        let mem = series(FIRST, None);
        let down = || RunSessionError::Unavailable("throttled".into());
        mem.fail("start_hold", down());
        mem.fail(call, down());
        look(&mem, RUN, 1).await.unwrap();
        let next = others(&mem);
        assert_eq!(next[0].status, GoalStatus::Blocked, "{call}");
        let mut ends = mem.envelopes();
        ends.retain(|e| {
            e.run_id == next[0].run_id
                && e.event_type == harness_protocol::envelope::EventType::RunCompleted
        });
        assert_eq!(ends.len(), 1, "{call}: its last events");
    }
}

#[tokio::test]
async fn r43_a_run_without_a_schedule_writes_no_next_run() {
    set_clock(u64::try_from(at_s(FIRST)).unwrap() * 1_000);
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, "Build a market terminal", MODEL);
    mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().start_when = Some(Box::new(StartWhen {
        at: Some(FIRST.to_string()),
        after_run: None,
    }));
    let out = look(&mem, RUN, 1).await.unwrap();
    assert_eq!(out["state"], "start", "{out}");
    assert!(others(&mem).is_empty());
    assert!(mem.hold_starts().is_empty());
}

#[tokio::test]
async fn r43_a_cancelled_waiting_run_starts_nothing_and_writes_no_next_run() {
    let mem = series(FIRST, None);
    mem.set_run_status_raw(GoalStatus::Cleared);
    let out = look(&mem, RUN, 1).await.unwrap();
    assert_eq!(out["state"], "done", "{out}");
    assert!(
        others(&mem).is_empty(),
        "the series ends with its waiting run"
    );
    assert!(mem.hold_starts().is_empty());
    assert_eq!(mem.held_launches(), 0);
}

#[tokio::test]
async fn r43_a_cancel_that_lands_before_the_launch_write_holds_no_next_run() {
    // The look read the run while it waited; the user's cancel cleared it before the look's launch write. The run does not start, and
    // the series ends with it: no next run is written and no hold is started.
    let mem = series(FIRST, None);
    *mem.0.race_status.lock().unwrap() = Some(GoalStatus::Cleared);
    let out = look(&mem, RUN, 1).await.unwrap();
    assert_eq!(out["state"], "done", "{out}");
    assert_eq!(mem.held_launches(), 0);
    assert!(
        others(&mem).is_empty(),
        "a cancelled series holds no next run: {:?}",
        others(&mem)
    );
    assert!(mem.hold_starts().is_empty(), "{:?}", mem.hold_starts());
}
