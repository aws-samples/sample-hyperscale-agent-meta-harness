//! Issue 1213: a run queued with `--after` starts only when the run it names delivered with the outcome that its engine reported done
//! (root invariant 1: the outcome is the one the harness recorded in that run's `run.completed` event, never a helper model's text). A run
//! that delivered with any other outcome (the harness ended it, it ran out of time, it changed no file) leaves the held run not started: it
//! ends blocked, and its reason, kept on its Run item as `statusReason`, names the run and the outcome label. A named run that ended
//! without delivering keeps the reason of issue 1145. A delivered run whose end the harness has not recorded yet (`finalize` moves the
//! status before it writes `run.completed`) is looked at again. The named run's own status and phase stay as they are.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::api::v1::StartWhen;
use harness_protocol::common::{Engine, parse_utc_unix};
use harness_protocol::direct::{DirectOutcome, HOLD_LOOK_AGAIN_S};
use harness_protocol::envelope::Payload;
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

/// A made-up id of the run the held run waits for.
const A: &str = "01K6A0000000000000000000S7";
const NOW: &str = "2026-12-04T00:00:00Z";
/// A detail of the form the goal loop's stall rule writes (the stage-5.54 merge run of issue 1213 ended with it).
const HARNESS_ENDED: &str = "The harness ended the run: Cline ended 2 rounds in a row with the same last line. The last line was: Done.";
const HARNESS_ENDED_LABEL: &str = "Cline stopped: the harness ended the run (Cline ended 2 rounds in a row with the same last line)";

fn now_s() -> i64 {
    parse_utc_unix(NOW).unwrap()
}

async fn look(mem: &Mem, checks: u32) -> Result<Value, RunSessionError> {
    let op: Op =
        serde_json::from_value(json!({"op": "hold-check", "runId": RUN, "checks": checks}))
            .unwrap();
    handle(&mem.deps(), &op).await
}

/// The seeded run, held after run A, the clock at [`NOW`].
fn held_after_a() -> Mem {
    set_clock(u64::try_from(now_s()).unwrap() * 1_000);
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, "Write the release notes", MODEL);
    mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().start_when = Some(Box::new(StartWhen {
        at: None,
        after_run: Some(A.to_string()),
    }));
    mem
}

/// Run A beside the held run: `status`, phase `delivering`, no condition, no cancel and no reason, on `engine`.
fn add_a(mem: &Mem, status: GoalStatus, engine: Option<Engine>) {
    let mut a = mem.run();
    a.run_id = A.to_string();
    a.status = status;
    a.phase = GoalPhase::Delivering;
    a.start_when = None;
    a.cancel_requested_at = None;
    a.status_reason = None;
    a.engine = engine;
    mem.0.runs.lock().unwrap().insert(A.to_string(), a);
}

/// The harness's end event of run A as `finalize` writes it: its status, outcome, label and detail.
fn a_ended(
    mem: &Mem,
    status: GoalStatus,
    outcome: DirectOutcome,
    engine: Engine,
    detail: Option<&str>,
) {
    let e = run_session::events::run_completed_as(
        A,
        u64::try_from(now_s() - 600).unwrap() * 1_000,
        status,
        outcome,
        outcome.label_for_engine(engine, detail),
        detail.map(str::to_string),
        Vec::new(),
    );
    mem.0.events.lock().unwrap().insert(e.event_id.clone(), e);
}

/// The events of the held run alone (the world also holds run A's).
fn own_events(mem: &Mem) -> Vec<(String, Value)> {
    mem.envelopes()
        .into_iter()
        .filter(|e| e.run_id == RUN)
        .map(|e| {
            let v = match e.payload {
                Payload::Inline { value } => value,
                Payload::ClaimCheck { .. } => Value::Null,
            };
            (e.event_type.as_str().to_string(), v)
        })
        .collect()
}

#[tokio::test]
async fn i1213_a_run_after_a_run_that_reported_done_starts() {
    for engine in [None, Some(Engine::OPENCODE)] {
        let mem = held_after_a();
        add_a(&mem, GoalStatus::Complete, engine);
        a_ended(
            &mem,
            GoalStatus::Complete,
            DirectOutcome::ReportedDone,
            Engine::or_default(engine),
            None,
        );
        let out = look(&mem, 0).await.unwrap();
        assert_eq!(out["state"], "start", "{engine:?}: {out}");
        let run = mem.run();
        assert_eq!((run.status, run.start_when), (GoalStatus::Active, None));
    }
}

#[tokio::test]
async fn i1213_a_run_after_a_run_the_harness_ended_does_not_start_and_names_the_run_and_its_outcome()
 {
    let mem = held_after_a();
    add_a(&mem, GoalStatus::Complete, None);
    a_ended(
        &mem,
        GoalStatus::Complete,
        DirectOutcome::StoppedOther,
        Engine::CLINE,
        Some(HARNESS_ENDED),
    );
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["state"], "done", "{out}");
    let want = format!("did not start: run {A} ended with the outcome {HARNESS_ENDED_LABEL}");
    assert_eq!(out["reason"], want, "{out}");
    let run = mem.run();
    assert_eq!(run.status, GoalStatus::Blocked);
    assert!(
        run.start_when.is_some(),
        "the condition stays: the run never started"
    );
    // The record names why: the reason is kept on the Run item, which `ham runs --json` and the run list read as `statusReason`.
    assert_eq!(
        run.status_reason.as_deref(),
        Some(format!("blocked: {want}").as_str())
    );
    let events = own_events(&mem);
    let blocked = events.iter().find(|(t, _)| t == "goal.blocked").unwrap();
    assert_eq!(blocked.1["reason"], want, "{blocked:?}");
    let card = events.iter().find(|(t, _)| t == "run.completed").unwrap();
    assert_eq!(card.1["status"], "blocked", "{card:?}");
    assert_eq!(card.1["outcome"], "stopped_setup_failed", "{card:?}");
    assert_eq!(card.1["label"], "Cline did not start", "{card:?}");
    // The named run's own status and phase words are not touched.
    let a = mem.0.runs.lock().unwrap().get(A).cloned().unwrap();
    assert_eq!(
        (a.status, a.phase),
        (GoalStatus::Complete, GoalPhase::Delivering)
    );
}

/// Every delivered outcome other than "reported done" leaves the held run not started, on every delivered status and engine, and the
/// reason carries the label the harness recorded for that run, with the engine's own name.
#[tokio::test]
async fn i1213_a_run_after_a_run_that_delivered_without_reporting_done_does_not_start() {
    for (status, outcome, engine, detail) in [
        (
            GoalStatus::Paused,
            DirectOutcome::StoppedTimeout,
            Engine::CLINE,
            None,
        ),
        (
            GoalStatus::Stalled,
            DirectOutcome::StoppedSessionLost,
            Engine::CLINE,
            None,
        ),
        (
            GoalStatus::Complete,
            DirectOutcome::StoppedNoChanges,
            Engine::CLINE,
            None,
        ),
        (
            GoalStatus::Complete,
            DirectOutcome::StoppedOther,
            Engine::OPENCODE,
            Some(HARNESS_ENDED),
        ),
    ] {
        let mem = held_after_a();
        add_a(&mem, status, Some(engine));
        a_ended(&mem, status, outcome, engine, detail);
        let out = look(&mem, 0).await.unwrap();
        assert_eq!(out["state"], "done", "{outcome:?}: {out}");
        let label = outcome.label_for_engine(engine, detail);
        assert!(!label.ends_with("reported done"), "{label}");
        assert_eq!(
            out["reason"],
            format!("did not start: run {A} ended with the outcome {label}"),
            "{outcome:?}"
        );
        assert_eq!(mem.run().status, GoalStatus::Blocked, "{outcome:?}");
        let a = mem.0.runs.lock().unwrap().get(A).cloned().unwrap();
        assert_eq!(a.status, status, "{outcome:?}");
    }
}

/// A named run that ended without delivering keeps the reason of issue 1145, and no reason is stored on the held run's item.
#[tokio::test]
async fn i1213_a_run_after_a_run_that_did_not_deliver_keeps_todays_reason() {
    let mem = held_after_a();
    add_a(&mem, GoalStatus::Blocked, None);
    let e = run_session::events::run_blocked(
        A,
        u64::try_from(now_s() - 600).unwrap() * 1_000,
        Engine::CLINE,
        Some(DirectOutcome::StoppedSetupFailed),
        Some("the session could not start".into()),
    );
    mem.0.events.lock().unwrap().insert(e.event_id.clone(), e);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["state"], "done", "{out}");
    assert_eq!(
        out["reason"],
        format!("did not start: run {A} ended blocked without delivering")
    );
    let run = mem.run();
    assert_eq!(run.status, GoalStatus::Blocked);
    assert!(run.status_reason.is_none(), "{:?}", run.status_reason);
}

/// `finalize` moves a run's status before it writes `run.completed`: a look that comes between finds the run delivered and its end not
/// recorded yet, and looks again at the pause without starting the held run.
#[tokio::test]
async fn i1213_a_delivered_run_whose_end_is_not_recorded_yet_is_looked_at_again() {
    let mem = held_after_a();
    add_a(&mem, GoalStatus::Complete, None);
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["state"], "wait", "{out}");
    let next = parse_utc_unix(out["next"].as_str().unwrap()).unwrap();
    assert_eq!(next, now_s() + HOLD_LOOK_AGAIN_S, "{out}");
    let run = mem.run();
    assert_eq!(run.status, GoalStatus::Active);
    assert!(run.start_when.is_some(), "it still waits");
    // The end is recorded: the next look starts the run.
    a_ended(
        &mem,
        GoalStatus::Complete,
        DirectOutcome::ReportedDone,
        Engine::CLINE,
        None,
    );
    assert_eq!(look(&mem, 1).await.unwrap()["state"], "start");
}

/// A look whose read of the named run's end fails fails too (the hold machine waits and looks again): it starts and blocks nothing.
#[tokio::test]
async fn i1213_a_look_whose_read_of_the_end_fails_changes_nothing() {
    let mem = held_after_a();
    add_a(&mem, GoalStatus::Complete, None);
    a_ended(
        &mem,
        GoalStatus::Complete,
        DirectOutcome::ReportedDone,
        Engine::CLINE,
        None,
    );
    let before = mem.run().version;
    mem.fail(
        "run_completed",
        RunSessionError::Unavailable("the table did not answer".into()),
    );
    let err = look(&mem, 0).await.unwrap_err();
    assert!(matches!(err, RunSessionError::Unavailable(_)), "{err:?}");
    let run = mem.run();
    assert_eq!((run.status, run.version), (GoalStatus::Active, before));
    assert!(run.start_when.is_some());
}

/// The harness's end event of run A with the members given and nothing else (an event written by an earlier release, or one whose label
/// was left out).
fn a_ended_raw(mem: &Mem, payload: Value) {
    let mut e = run_session::events::run_completed_as(
        A,
        u64::try_from(now_s() - 600).unwrap() * 1_000,
        GoalStatus::Complete,
        DirectOutcome::ReportedDone,
        String::new(),
        None,
        Vec::new(),
    );
    e.payload = Payload::Inline { value: payload };
    mem.0.events.lock().unwrap().insert(e.event_id.clone(), e);
}

/// An end event without a label: the reason carries the label of its outcome for the named run's own engine.
#[tokio::test]
async fn i1213_an_end_without_a_label_names_the_label_of_its_outcome_for_the_runs_engine() {
    let mem = held_after_a();
    add_a(&mem, GoalStatus::Paused, Some(Engine::OPENCODE));
    a_ended_raw(
        &mem,
        json!({"status": "paused", "outcome": "stopped_timeout"}),
    );
    let out = look(&mem, 0).await.unwrap();
    let label = DirectOutcome::StoppedTimeout.label_for_engine(Engine::OPENCODE, None);
    assert_eq!(
        out["reason"],
        format!("did not start: run {A} ended with the outcome {label}"),
        "{out}"
    );
    assert_eq!(mem.run().status, GoalStatus::Blocked);
}

/// An end event that records no outcome is no outcome the engine reported done: the held run does not start, and the reason says so.
#[tokio::test]
async fn i1213_an_end_that_records_no_outcome_does_not_start_the_run() {
    let mem = held_after_a();
    add_a(&mem, GoalStatus::Complete, None);
    a_ended_raw(&mem, json!({"status": "complete"}));
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(out["state"], "done", "{out}");
    let want = format!("did not start: run {A} ended without a recorded outcome");
    assert_eq!(out["reason"], want, "{out}");
    let run = mem.run();
    assert_eq!(run.status, GoalStatus::Blocked);
    assert_eq!(
        run.status_reason.as_deref(),
        Some(format!("blocked: {want}").as_str())
    );
}

/// The reason quotes the label the harness recorded in the end event, not one made again from its outcome: here the event's detail is
/// left out, so a label made again would read "the engine reported an unknown stop reason" in place of the recorded stop by the harness.
#[tokio::test]
async fn i1213_the_reason_quotes_the_recorded_label() {
    let mem = held_after_a();
    add_a(&mem, GoalStatus::Complete, None);
    a_ended_raw(
        &mem,
        json!({"status": "complete", "outcome": "stopped_other", "label": HARNESS_ENDED_LABEL}),
    );
    let out = look(&mem, 0).await.unwrap();
    assert_eq!(
        out["reason"],
        format!("did not start: run {A} ended with the outcome {HARNESS_ENDED_LABEL}"),
        "{out}"
    );
}
