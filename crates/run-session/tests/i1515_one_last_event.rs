//! Issue 1515: a run has exactly one last event (`run.completed` or `run.aborted`), whatever dies half-way, runs twice or overlaps. The steps
//! that end a run are `plan-delivery`, `finalize`, `mark-blocked` and the clean-up of an ended execution (`run_ended::reap`). The stand-in
//! store suspends an op in front of each of its calls ([`Mem::step_calls`]), so a test stops an op at every call there is, and runs another
//! one at that moment.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::api::v1::StartWhen;
use harness_protocol::direct::{DirectOutcome, s3};
use harness_protocol::envelope::{Envelope, EventType, Payload};
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::messages::{MessageMode, SendMessageRequest};
use harness_protocol::orchestration::ExecutionEnd;
use harness_protocol::store::AgentStatus;
use run_session::compute::ComputePolicy;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use run_session::run_ended::{Reaped, RunEnd, reap};
use serde_json::{Value, json};
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;
use support::fakes::*;

const OWNER_ARN: &str = "arn:aws:sts::444455556666:assumed-role/Admin/exampleuser";
const MESSAGE: &str = "01M5A2R7K3C9XJ4D8E6F000001";
/// The run held with `--after` the run of the tests.
const WAITER: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6C1";

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

fn upload() -> String {
    harness_protocol::store::s3::upload_key(RUN, "data.bin")
}

/// A run on an Instances machine that holds a slot, with an uploaded file, a waiting message and a stored conversation; its session wrote its
/// work. A run of the same caller waits for it.
async fn worked() -> Mem {
    let mem = Mem::default();
    mem.seed_with_members(
        repo_target(),
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"compute": {"mode": "instances"}}),
    );
    mem.instances_stage(ComputePolicy::Microvm, Some(3));
    mem.put_bundle();
    mem.put_summary(&summary(
        DirectOutcome::ReportedDone,
        Some("Added pct."),
        true,
    ));
    let start = json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()});
    call(&mem, start).await.unwrap();
    *mem.0.transcript_supported.lock().unwrap() = true;
    mem.clear_events();
    mem.set_run_uploads(1);
    mem.put_blob(&upload(), vec![1; 16]);
    let m = SendMessageRequest {
        message_id: MESSAGE.into(),
        text: "m".into(),
        mode: MessageMode::Next,
        confirms: None,
        model: None,
        fetch_branch: None,
        check: None,
    };
    mem.ledger().admit(RUN, OWNER_ARN, &m).await.unwrap();
    let mut w = mem.run();
    w.run_id = WAITER.into();
    w.created_at = "2026-10-13T18:05:00Z".into();
    w.uploads = None;
    w.start_when = Some(Box::new(StartWhen {
        at: None,
        after_run: Some(RUN.into()),
    }));
    let mut g = mem.goal();
    g.run_id = WAITER.into();
    mem.0.runs.lock().unwrap().insert(WAITER.into(), w);
    mem.0.goals.lock().unwrap().insert(WAITER.into(), g);
    mem
}

fn plan_op() -> Value {
    json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": turn_output(true), "failure": {}}})
}

fn finalize_op(plan: &Value) -> Value {
    json!({"op": "finalize", "runId": RUN, "plan": plan, "validated": {"pass": true},
        "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
        "prLink": {}, "prFailure": {}})
}

/// What the machine asks when `finalize` failed for good: its state holds the plan.
fn blocked_op(plan: &Value) -> Value {
    json!({"op": "mark-blocked", "runId": RUN, "state": {"plan": {"result": plan},
        "failure": {"Error": "States.Timeout", "Cause": "the step took too long"}}})
}

fn execution_failed() -> RunEnd {
    RunEnd {
        run_id: RUN.into(),
        execution_arn: "arn:aws:states:us-east-1:123456789012:execution:hamh-direct-run:x".into(),
        status: ExecutionEnd::Failed,
        error: Some("RunSessionUnreachable".into()),
        cause: None,
        stopped_at_ms: Some(1_790_000_600_000),
    }
}

async fn clean_up(mem: &Mem) -> Reaped {
    reap(&mem.deps(), &execution_failed()).await.unwrap()
}

fn throttled() -> RunSessionError {
    RunSessionError::Unavailable("throttled".into())
}

/// The payloads of the events of one type that the run has, without those of the run that waits for it.
fn told(mem: &Mem, t: EventType) -> Vec<Value> {
    let mut events = mem.envelopes();
    events.retain(|e| e.run_id == RUN && e.event_type == t);
    let payload = |e: Envelope| match e.payload {
        Payload::Inline { value } => value,
        Payload::ClaimCheck { .. } => json!(null),
    };
    events.into_iter().map(payload).collect()
}

/// The last events the run has: each `run.completed` and `run.aborted`, by the status it ends the run in.
fn last_events(mem: &Mem) -> Vec<Value> {
    let done = told(mem, EventType::RunCompleted);
    let mut ends: Vec<Value> = done.iter().map(|p| p["status"].clone()).collect();
    ends.extend(
        told(mem, EventType::RunAborted)
            .iter()
            .map(|_| json!("cleared")),
    );
    ends
}

/// The run is over, once: one last event, which names the status of the Run item, no word of a blocked run on a delivered one, no word of
/// a run at work after the end, the session stopped, its slot free and the uploaded file gone. A delivered run is in the run list with its
/// label and can be searched, and the run that waited for it was started once.
fn over_once(mem: &Mem, case: &str) {
    let run = mem.run();
    let status = serde_json::to_value(run.status).unwrap();
    assert_eq!(
        last_events(mem),
        std::slice::from_ref(&status),
        "{case}: the last events"
    );
    if run.status.is_delivered() {
        let told = told(mem, EventType::GoalBlocked);
        assert!(told.is_empty(), "{case}: {told:?}");
    }
    let writes = mem.event_writes();
    let last = writes
        .iter()
        .position(|(_, t)| t == "run.completed" || t == "run.aborted")
        .unwrap();
    let envelopes = mem.envelopes();
    for (id, _) in &writes[last..] {
        let e = envelopes.iter().find(|e| e.event_id == *id).unwrap();
        let v = serde_json::to_value(&e.payload).unwrap();
        let at_work = v["value"]["status"] == json!("active");
        assert!(!at_work, "{case}: a run at work after its end: {v}");
    }
    assert_eq!(mem.agent().unwrap().status, AgentStatus::Stopped, "{case}");
    assert!(mem.slot_holders().is_empty(), "{case}: the slot");
    assert!(mem.blob(&upload()).is_none(), "{case}: the upload stays");
    let completed = told(mem, EventType::RunCompleted).pop();
    if let Some(end) = completed {
        let item = mem.search_item().unwrap_or_default();
        let label = item.get("outcome").map(|l| json!(l));
        assert_eq!(
            label.as_ref(),
            end.get("label"),
            "{case}: the label of the run list"
        );
        let bodies = mem.0.search_writes.lock().unwrap().len();
        assert!(bodies > 0, "{case}: the conversation cannot be searched");
    }
    let starts = mem.run_starts().len() + usize::from(waiter_waits_for_its_hold(mem));
    let want = usize::from(run.status.is_delivered());
    assert_eq!(starts, want, "{case}: the starts of the waiting run");
}

/// The condition of the waiting run is off and its execution was not started: its hold's next look starts it (`hold::decide`).
fn waiter_waits_for_its_hold(mem: &Mem) -> bool {
    let w = mem.0.runs.lock().unwrap().get(WAITER).cloned().unwrap();
    w.status == GoalStatus::Active && w.start_when.is_none() && mem.run_starts().is_empty()
}

// ---- 1: a finalize that is still alive ------------------------------------------------------------------------------------------------

/// `finalize` moved the run to its end while `mark-blocked` worked: the run is delivered, and `mark-blocked` says so.
#[tokio::test]
async fn i1515_a_run_delivered_while_mark_blocked_works_is_not_called_blocked() {
    for status in [
        GoalStatus::Complete,
        GoalStatus::Paused,
        GoalStatus::Stalled,
    ] {
        let mem = worked().await;
        let p = call(&mem, plan_op()).await.unwrap();
        *mem.0.race_status.lock().unwrap() = Some(status);
        let out = call(&mem, blocked_op(&p)).await.unwrap();
        let word = serde_json::to_value(status).unwrap();
        assert_eq!(out["status"], word);
        assert_eq!(last_events(&mem), [word]);
        let told = told(&mem, EventType::GoalBlocked);
        assert!(told.is_empty(), "{told:?}");
    }
}

/// The same for a run that was discarded meanwhile: it stays cleared and gets no `run.completed`.
#[tokio::test]
async fn i1515_a_run_cleared_while_mark_blocked_works_is_not_called_blocked() {
    let mem = worked().await;
    let p = call(&mem, plan_op()).await.unwrap();
    *mem.0.race_status.lock().unwrap() = Some(GoalStatus::Cleared);
    let out = call(&mem, blocked_op(&p)).await.unwrap();
    assert_eq!(out["status"], json!("cleared"));
    assert!(last_events(&mem).is_empty(), "{:?}", last_events(&mem));
    assert_eq!(mem.agent().unwrap().status, AgentStatus::Stopped);
}

/// The other order: the run is blocked with its last event, and a `finalize` that comes late does not deliver it a second end.
#[tokio::test]
async fn i1515_a_late_finalize_does_not_complete_a_blocked_run() {
    let mem = worked().await;
    let p = call(&mem, plan_op()).await.unwrap();
    call(&mem, blocked_op(&p)).await.unwrap();
    let e = call(&mem, finalize_op(&p)).await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionConflict");
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    assert_eq!(last_events(&mem), [json!("blocked")]);
    assert!(told(&mem, EventType::DeliveryReady).is_empty());
}

/// `finalize` outlives its state: another op comes in front of each of its calls and ends the run, then `finalize` goes on. The run is told to be
/// delivered (the pull request, the zip) once when it ends delivered, and not at all when it ends blocked or cleared.
#[tokio::test]
async fn i1515_the_events_of_the_delivery_stand_only_on_a_delivered_run() {
    const PR: &str = "https://example.invalid/pr/7";
    for (other, total_time) in [
        (Blocked, false),
        (Blocked, true),
        (CleanUp, false),
        (CleanUp, true),
    ] {
        let (mut lost, mut at) = (0, 1);
        loop {
            let (mem, mut plan) = planned(Finalize).await;
            if total_time {
                plan["endReason"] = json!("total_time");
            }
            let mut ask = finalize_op(&plan);
            ask["prLink"] = json!({"prUrl": PR});
            let mut f = Box::pin(call(&mem, ask));
            let ended = polls(&mut f, at).await.is_some();
            until_done(&mem, other, &plan).await;
            if !ended {
                polls(&mut f, usize::MAX).await;
            }
            let delivered = mem.run().status.is_delivered();
            lost += usize::from(!delivered);
            let case = format!("{other:?} at call {at}: {:?}", mem.run().status);
            for t in [EventType::DeliveryPr, EventType::DeliveryReady] {
                let told = told(&mem, t);
                assert_eq!(told.len(), usize::from(delivered), "{case}: {told:?}");
            }
            if ended {
                break;
            }
            at += 1;
        }
        assert!(lost > 0, "TRIGGER PRESENT: {other:?}");
    }
}

/// Issue 1550: the engine did not start, and the run is blocked before `start-session`, which invoked the session, has made its own last calls.
/// From then on nothing says that the run is at work: the store puts a late event behind the end, and `ham` would exit 10 in place of 12.
#[tokio::test]
async fn i1550_a_start_that_outlives_its_run_does_not_say_that_it_is_at_work() {
    let mut late = 0;
    for at in 1.. {
        let mem = Mem::default();
        mem.seed(repo_target(), "Add percent_change(a, b)", MODEL);
        mem.put_summary(&summary(DirectOutcome::StoppedSetupFailed, None, false));
        mem.step_calls();
        let ask =
            json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()});
        let mut start = Box::pin(call(&mem, ask));
        if polls(&mut start, at).await.is_some() {
            break;
        }
        if mem.turn().is_none_or(|t| t.invoked_at.is_none()) {
            continue;
        }
        late += 1;
        let session = json!({"turn": turn_output(false), "failure": {}});
        let plan =
            json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": session});
        let plan = call(&mem, plan).await.unwrap();
        call(&mem, blocked_op(&plan)).await.unwrap();
        let written = mem.event_writes().len();
        polls(&mut start, usize::MAX).await;
        let behind = &mem.event_writes()[written..];
        assert!(behind.is_empty(), "start-session at call {at}: {behind:?}");
        assert_eq!(mem.run().status, GoalStatus::Blocked);
        assert_eq!(mem.agent().unwrap().status, AgentStatus::Stopped);
    }
    assert!(late > 0, "TRIGGER PRESENT");
}

fn start_op() -> Value {
    json!({"op": "start-session", "runId": RUN, "taskToken": "t2", "staged": staged()})
}

/// The run is at work or delivers: its session was not ended, and the two words of the start stand once each.
fn announced_once(mem: &Mem, case: &str) {
    assert!(mem.stops().is_empty(), "{case}: the session was ended");
    assert_eq!(mem.agent().unwrap().status, AgentStatus::Running, "{case}");
    let mut at_work = told(mem, EventType::GoalStatus);
    at_work.retain(|v| v["phase"] == json!("green"));
    assert_eq!(at_work.len(), 1, "{case}: {at_work:?}");
    assert_eq!(told(mem, EventType::SessionStarted).len(), 1, "{case}");
}

/// A run whose session was invoked and wrote its work, and whose start failed at its announcement: the phase is still `planning`.
async fn unannounced() -> Mem {
    let mem = Mem::default();
    mem.seed(repo_target(), "Add percent_change(a, b)", MODEL);
    mem.put_bundle();
    mem.put_summary(&summary(DirectOutcome::ReportedDone, None, true));
    for _ in 0..2 {
        mem.fail("set_active_run_phase", throttled());
    }
    call(&mem, start_op()).await.unwrap_err();
    assert!(mem.turn().unwrap().invoked_at.is_some());
    assert_eq!(mem.run().phase, GoalPhase::Planning, "TRIGGER PRESENT");
    assert!(mem.events().is_empty(), "TRIGGER PRESENT");
    mem
}

/// Issue 1550: a start that is asked again for an invoked session leaves the phase as it is when the run delivers, whether the delivery began
/// before it or comes in front of any of its calls.
#[tokio::test]
async fn i1550_a_repeated_start_leaves_a_delivering_run_as_it_is() {
    for at in 0.. {
        let mem = worked().await;
        mem.step_calls();
        let mut start = Box::pin(call(&mem, start_op()));
        if polls(&mut start, at).await.is_some() {
            assert!(at > 1, "TRIGGER PRESENT");
            break;
        }
        call(&mem, plan_op()).await.unwrap();
        let ack = polls(&mut start, usize::MAX).await.unwrap().unwrap();
        assert_eq!(ack["alreadyInvoked"], true, "at call {at}: {ack}");
        assert_eq!(mem.run().phase, GoalPhase::Delivering, "at call {at}");
    }
}

/// Issue 1550: the run is delivered in front of any call of a repeated start. Its machine may still make the test report (issue 1527), and who
/// ends the run ends the session, so the repeated start does not.
#[tokio::test]
async fn i1550_a_repeated_start_does_not_end_the_session_of_a_delivered_run() {
    for announced in [true, false] {
        for at in 1.. {
            let mem = if announced {
                worked().await
            } else {
                unannounced().await
            };
            mem.step_calls();
            let mut start = Box::pin(call(&mem, start_op()));
            if polls(&mut start, at).await.is_some() {
                assert!(at > 1, "TRIGGER PRESENT");
                break;
            }
            mem.set_run_status_raw(GoalStatus::Complete);
            polls(&mut start, usize::MAX).await;
            let case = format!("announced {announced}, at call {at}");
            assert!(mem.stops().is_empty(), "{case}: the session was ended");
        }
    }
}

/// Issue 1550: the same when the announcement of the first attempt failed, so the repeated start reads `planning`. It makes that announcement
/// good, and a delivery in front of any of its calls stays.
#[tokio::test]
async fn i1550_a_repeated_start_that_reads_planning_keeps_a_delivery() {
    for at in 0.. {
        let mem = unannounced().await;
        mem.step_calls();
        let case = format!("at call {at}");
        let mut start = Box::pin(call(&mem, start_op()));
        if polls(&mut start, at).await.is_some() {
            assert!(at > 1, "TRIGGER PRESENT");
            assert_eq!(mem.run().phase, GoalPhase::Green, "no delivery");
            announced_once(&mem, "no delivery");
            break;
        }
        call(&mem, plan_op()).await.unwrap();
        let ack = polls(&mut start, usize::MAX).await.unwrap().unwrap();
        assert_eq!(ack["alreadyInvoked"], true, "{case}: {ack}");
        assert_eq!(mem.run().phase, GoalPhase::Delivering, "{case}");
        announced_once(&mem, &case);
    }
}

/// Issue 1550: the same for the first start, whose session can end as soon as it was invoked.
#[tokio::test]
async fn i1550_a_first_start_keeps_a_delivery_that_came_before_its_announcement() {
    let mut early = 0;
    for at in 1.. {
        let mem = Mem::default();
        mem.seed(repo_target(), "Add percent_change(a, b)", MODEL);
        mem.put_bundle();
        mem.put_summary(&summary(DirectOutcome::ReportedDone, None, true));
        mem.step_calls();
        let mut start = Box::pin(call(&mem, start_op()));
        if polls(&mut start, at).await.is_some() {
            assert_eq!(mem.run().phase, GoalPhase::Green, "no delivery");
            break;
        }
        if mem.invocations().is_empty() {
            continue;
        }
        early += 1;
        let case = format!("at call {at}");
        call(&mem, plan_op()).await.unwrap();
        polls(&mut start, usize::MAX).await.unwrap().unwrap();
        assert_eq!(mem.run().phase, GoalPhase::Delivering, "{case}");
        announced_once(&mem, &case);
    }
    assert!(early > 0, "TRIGGER PRESENT");
}

/// Issue 1550: a repair session starts on the `delivering` of the delivery that was refused and turns it to `green`. A start of it that is asked
/// again leaves the `delivering` of its own delivery.
#[tokio::test]
async fn i1550_a_repair_session_turns_delivering_to_green() {
    let mut start_two = start_op();
    start_two["slice"] = json!(2);
    let mut plan_two = plan_op();
    plan_two["session"]["turn"]["turn"] = json!(2);
    plan_two["loop"] = json!({"slice": 2});
    for at in 0.. {
        let mem = worked().await;
        call(&mem, plan_op()).await.unwrap();
        assert_eq!(mem.run().phase, GoalPhase::Delivering, "TRIGGER PRESENT");
        let plan = json!({"slice": 2, "engineS": 600, "last": true, "baseSha": BASE, "sessionsBefore": 1, "plannedAtMs": T0,
            "restore": {"kind": "bundle", "key": s3::bundle_key_t(RUN, 1), "head": HEAD},
            "secretFindings": [{"ruleId": "generic-api-key", "path": "a.md", "line": 3, "commit": HEAD}]});
        let plan = serde_json::to_vec(&plan).unwrap();
        mem.put_blob(&s3::slice_record_key(RUN, 2), plan);
        call(&mem, start_two.clone()).await.unwrap();
        assert_eq!(mem.run().phase, GoalPhase::Green);
        mem.put_bundle_t(2);
        mem.put_summary_t(2, &summary(DirectOutcome::ReportedDone, None, true));
        mem.step_calls();
        let mut start = Box::pin(call(&mem, start_two.clone()));
        if polls(&mut start, at).await.is_some() {
            assert!(at > 1, "TRIGGER PRESENT");
            break;
        }
        call(&mem, plan_two.clone()).await.unwrap();
        polls(&mut start, usize::MAX).await.unwrap().unwrap();
        assert_eq!(mem.run().phase, GoalPhase::Delivering, "at call {at}");
    }
}

/// Issue 1550: the run delivers without the words of its start, whose announcement failed, and is blocked in front of any call of the repeated
/// start: no word of it lands behind the end.
#[tokio::test]
async fn i1550_a_repeated_start_writes_no_word_behind_the_end() {
    for at in 1.. {
        let mem = unannounced().await;
        let plan = call(&mem, plan_op()).await.unwrap();
        mem.step_calls();
        let mut start = Box::pin(call(&mem, start_op()));
        if polls(&mut start, at).await.is_some() {
            assert!(at > 1, "TRIGGER PRESENT");
            break;
        }
        call(&mem, blocked_op(&plan)).await.unwrap();
        let written = mem.event_writes().len();
        polls(&mut start, usize::MAX).await;
        let behind = &mem.event_writes()[written..];
        assert!(behind.is_empty(), "at call {at}: {behind:?}");
        assert_eq!(mem.run().status, GoalStatus::Blocked);
    }
}

// ---- 2: a complete run without its last event -------------------------------------------------------------------------------------------

/// `finalize` and `mark-blocked` died after the status moved. The clean-up writes the last event from what is stored, once, and the run that
/// waited goes on.
#[tokio::test]
async fn i1515_the_clean_up_gives_a_complete_run_its_last_event_once() {
    let mem = worked().await;
    let p = call(&mem, plan_op()).await.unwrap();
    mem.set_run_status_raw(GoalStatus::Complete);
    for _ in 0..2 {
        let out = clean_up(&mem).await;
        assert!(!out.cleared && out.session_stopped);
        over_once(&mem, "the clean-up");
        assert_eq!(mem.run_starts().len(), 1);
    }
    let told = told(&mem, EventType::RunCompleted).pop().unwrap();
    assert_eq!(told["outcome"], p["outcome"]);
    assert_eq!(told["label"], p["label"]);
    let named = told["observations"].to_string();
    assert!(named.contains(MESSAGE), "the undelivered message: {named}");
}

/// With no stored decision the event says what the Run item knows, and the waiting run no longer waits.
#[tokio::test]
async fn i1515_the_clean_up_ends_a_complete_run_without_a_stored_decision() {
    let mem = worked().await;
    mem.set_run_status_raw(GoalStatus::Complete);
    clean_up(&mem).await;
    clean_up(&mem).await;
    assert_eq!(last_events(&mem), [json!("complete")]);
    let told = told(&mem, EventType::RunCompleted).pop().unwrap();
    assert_eq!(told.get("outcome"), None);
    let w = mem.0.runs.lock().unwrap().get(WAITER).cloned().unwrap();
    assert_eq!(w.status, GoalStatus::Blocked);
}

/// The same for a run that `finalize` ended `paused` or `stalled`: it delivered its work, so it keeps that end and gets its last event.
#[tokio::test]
async fn i1515_the_clean_up_gives_a_paused_or_stalled_run_its_last_event_once() {
    for status in [GoalStatus::Paused, GoalStatus::Stalled] {
        let mem = worked().await;
        let p = call(&mem, plan_op()).await.unwrap();
        mem.set_run_status_raw(status);
        for _ in 0..2 {
            let out = clean_up(&mem).await;
            assert!(!out.cleared && out.session_stopped, "{status:?}");
            assert_eq!(mem.run().status, status);
            over_once(&mem, "the clean-up");
            assert_eq!(mem.run_starts().len(), 1);
        }
        let told = told(&mem, EventType::RunCompleted).pop().unwrap();
        assert_eq!(told["outcome"], p["outcome"]);
        assert_eq!(told["label"], p["label"]);
        let named = told["observations"].to_string();
        assert!(named.contains(MESSAGE), "the undelivered message: {named}");
    }
}

/// The bucket cannot say for a moment whether the delivery decision is stored: the delivered run is not cleared over that.
#[tokio::test]
async fn i1515_a_bucket_that_does_not_answer_clears_no_paused_run() {
    let mem = worked().await;
    call(&mem, plan_op()).await.unwrap();
    mem.set_run_status_raw(GoalStatus::Paused);
    mem.fail("exists", throttled());
    let out = clean_up(&mem).await;
    assert!(!out.cleared && out.session_stopped);
    assert_eq!(mem.run().status, GoalStatus::Paused);
    over_once(&mem, "the clean-up");
}

/// `finalize` ends a run paused and dies in front of each of its later calls; then only the clean-up comes. The run stays paused and keeps why.
#[tokio::test]
async fn i1515_a_paused_run_whose_finalize_died_keeps_its_end_at_the_clean_up() {
    let mut paused = 0;
    for at in 1.. {
        let (mem, mut plan) = planned(Finalize).await;
        plan["endReason"] = json!("total_time");
        let ended = polls(&mut running(&mem, Finalize, &plan), at).await;
        let before = mem.run();
        until_done(&mem, CleanUp, &plan).await;
        over_once(&mem, &format!("finalize died at call {at}"));
        if before.status == GoalStatus::Paused {
            paused += 1;
            assert_eq!(mem.run().status, GoalStatus::Paused, "died at call {at}");
            assert_eq!(mem.run().status_reason, before.status_reason);
        }
        if ended.is_some() {
            break;
        }
    }
    assert!(paused > 3, "TRIGGER PRESENT: {paused}");
}

/// The stored decision cannot be read now: the clean-up fails, so it is asked again, and no event without the outcome is written.
#[tokio::test]
async fn i1515_a_decision_that_cannot_be_read_now_is_asked_again() {
    let mem = worked().await;
    call(&mem, plan_op()).await.unwrap();
    mem.set_run_status_raw(GoalStatus::Complete);
    let key = harness_protocol::direct::s3::evidence_key(RUN);
    mem.0.deny_read.lock().unwrap().insert(key.clone());
    let out = reap(&mem.deps(), &execution_failed()).await;
    assert_eq!(out.unwrap_err().error_type(), "RunSessionUnavailable");
    assert!(last_events(&mem).is_empty());
    assert_eq!(mem.agent().unwrap().status, AgentStatus::Stopped);
    mem.0.deny_read.lock().unwrap().remove(&key);
    clean_up(&mem).await;
    over_once(&mem, "the second clean-up");
}

// ---- 3: a blocked run with its last event ------------------------------------------------------------------------------------------------

/// `mark-blocked` wrote the end and then could not stop the session. The clean-up keeps the run blocked with its reason and stops the session.
#[tokio::test]
async fn i1515_the_clean_up_keeps_a_blocked_run_that_has_its_last_event() {
    let mem = worked().await;
    let p = call(&mem, plan_op()).await.unwrap();
    mem.fail("stop", throttled());
    call(&mem, blocked_op(&p)).await.unwrap_err();
    let reason = mem.run().status_reason.unwrap();
    assert_eq!(mem.slot_holders(), [RUN.to_string()], "TRIGGER PRESENT");
    for _ in 0..2 {
        let out = clean_up(&mem).await;
        assert!(!out.cleared && out.session_stopped);
        assert_eq!(mem.run().status, GoalStatus::Blocked);
        assert_eq!(mem.run().status_reason.as_deref(), Some(reason.as_str()));
        over_once(&mem, "the clean-up");
    }
}

/// What stays: a blocked run without its last event is cleared, which gives it one.
#[tokio::test]
async fn i1515_the_clean_up_still_clears_a_blocked_run_that_has_no_last_event() {
    let mem = worked().await;
    mem.set_run_status_raw(GoalStatus::Blocked);
    let out = clean_up(&mem).await;
    assert!(out.cleared && out.session_stopped);
    assert_eq!(last_events(&mem), [json!("cleared")]);
}

// ---- 4: the steps behind the last event -------------------------------------------------------------------------------------------------

/// A delivered run whose last event is there and whose steps behind it are not: `finalize` died right after the event.
async fn told_and_nothing_more(p: &mut Value) -> Mem {
    let mem = worked().await;
    *p = call(&mem, plan_op()).await.unwrap();
    let deps = mem.deps();
    let op: Op = serde_json::from_value(finalize_op(p)).unwrap();
    let mut f = Box::pin(handle(&deps, &op));
    mem.step_calls();
    while last_events(&mem).is_empty() {
        assert!(polls(&mut f, 1).await.is_none(), "finalize ended");
    }
    drop(f);
    *mem.0.stepped.lock().unwrap() = false;
    mem
}

#[tokio::test]
async fn i1515_mark_blocked_does_the_steps_behind_a_last_event_that_exists() {
    let mut p = json!(null);
    let mem = told_and_nothing_more(&mut p).await;
    assert!(mem.blob(&upload()).is_some(), "TRIGGER PRESENT");
    assert!(mem.index_touches().is_empty(), "TRIGGER PRESENT");
    call(&mem, blocked_op(&p)).await.unwrap();
    over_once(&mem, "mark-blocked");
    assert_eq!(mem.run_starts().len(), 1);
}

/// Each step is safe to repeat: with every record of it gone, a second `mark-blocked` does all four again and nothing is different.
#[tokio::test]
async fn i1515_each_step_behind_the_last_event_can_be_repeated() {
    let mut p = json!(null);
    let mem = told_and_nothing_more(&mut p).await;
    call(&mem, blocked_op(&p)).await.unwrap();
    let item = mem.search_item().unwrap();
    let body = |mem: &Mem| {
        let writes = mem.0.search_writes.lock().unwrap();
        let w = writes.last().unwrap();
        (writes.len(), w.sk.clone(), format!("{:?}", w.body))
    };
    let first = body(&mem);
    let touches = mem.index_touches().len();
    let looks = mem.0.wake_calls.lock().unwrap().len();
    mem.remove_blob(&format!("runs/{RUN}/slices/run-end.json"));
    call(&mem, blocked_op(&p)).await.unwrap();
    // The run list: written again, the same item.
    assert_eq!(mem.index_touches().len(), touches + 1);
    assert_eq!(mem.search_item().unwrap(), item);
    // The uploads: nothing is left to delete.
    assert!(mem.blob(&upload()).is_none());
    // The wake: asked again, and nobody is started twice.
    assert!(mem.0.wake_calls.lock().unwrap().len() > looks);
    assert_eq!(mem.run_starts().len(), 1);
    // The chat index: written again, the same item.
    let again = body(&mem);
    assert_eq!(
        (again.0, &again.1, &again.2),
        (first.0 + 1, &first.1, &first.2)
    );
    over_once(&mem, "the repeat");
}

/// A step that failed is done by the next `mark-blocked`.
#[tokio::test]
async fn i1515_a_step_that_failed_is_done_by_the_next_try() {
    for step in [
        "touch_run_index",
        "delete",
        "waiting_for",
        "put_search_body",
    ] {
        let mut p = json!(null);
        let mem = told_and_nothing_more(&mut p).await;
        mem.fail(step, throttled());
        mem.fail("stop", throttled());
        call(&mem, blocked_op(&p)).await.unwrap_err();
        call(&mem, blocked_op(&p)).await.unwrap();
        call(&mem, blocked_op(&p)).await.unwrap();
        over_once(&mem, step);
        assert_eq!(mem.run_starts().len(), 1, "{step}");
    }
}

// ---- every death, every repeat, every overlap ----------------------------------------------------------------------------------------------

type Running<'a> = Pin<Box<dyn Future<Output = bool> + 'a>>;

/// Polls `f` until it was suspended `n` times or ended: its answer, `None` when it did not end.
pub async fn polls<F: Future + Unpin>(f: &mut F, n: usize) -> Option<F::Output> {
    let mut left = n;
    poll_fn(|cx| {
        while left > 0 {
            if let Poll::Ready(v) = Pin::new(&mut *f).poll(cx) {
                return Poll::Ready(Some(v));
            }
            left -= 1;
        }
        Poll::Ready(None)
    })
    .await
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Plan,
    Finalize,
    Blocked,
    CleanUp,
}
use Step::{Blocked, CleanUp, Finalize, Plan};

/// The op, and whether it worked.
fn running<'a>(mem: &'a Mem, step: Step, plan: &'a Value) -> Running<'a> {
    Box::pin(async move {
        let ask = match step {
            Plan => plan_op(),
            Finalize => finalize_op(plan),
            Blocked => blocked_op(plan),
            CleanUp => return reap(&mem.deps(), &execution_failed()).await.is_ok(),
        };
        call(mem, ask).await.is_ok()
    })
}

/// A run whose delivery is planned (not for `plan-delivery` itself), each call of an op one step.
async fn planned(first: Step) -> (Mem, Value) {
    let mem = worked().await;
    let mut plan = json!(null);
    if first != Plan {
        plan = call(&mem, plan_op()).await.unwrap();
    }
    mem.step_calls();
    (mem, plan)
}

/// Asks `step` until it works, as the machine does. A `finalize` that fails every time (the run is blocked) goes to `mark-blocked`.
async fn until_done(mem: &Mem, step: Step, plan: &Value) {
    let then = if step == Finalize { Blocked } else { step };
    for step in [step, then] {
        for _ in 0..6 {
            if running(mem, step, plan).await {
                return;
            }
        }
    }
    panic!("{step:?} never works");
}

/// Stops `first` in front of each of its calls for good; then `next` comes.
async fn dies_everywhere(first: Step, next: &[Step]) {
    let mut at = 1;
    loop {
        let (mem, plan) = planned(first).await;
        let ended = polls(&mut running(&mem, first, &plan), at).await;
        for step in next {
            until_done(&mem, *step, &plan).await;
        }
        over_once(&mem, &format!("{first:?} died at call {at}, then {next:?}"));
        if ended.is_some() {
            break;
        }
        at += 1;
    }
    assert!(at > 5, "{first:?} made {at} calls");
}

#[tokio::test]
async fn i1515_a_finalize_that_dies_anywhere_leaves_one_last_event() {
    for next in [&[Finalize][..], &[Blocked], &[CleanUp], &[Blocked, CleanUp]] {
        dies_everywhere(Finalize, next).await;
    }
}

#[tokio::test]
async fn i1515_a_mark_blocked_that_dies_anywhere_leaves_one_last_event() {
    for next in [&[Blocked][..], &[CleanUp], &[Blocked, CleanUp]] {
        dies_everywhere(Blocked, next).await;
    }
}

#[tokio::test]
async fn i1515_a_clean_up_that_dies_anywhere_leaves_one_last_event() {
    dies_everywhere(CleanUp, &[CleanUp]).await;
}

#[tokio::test]
async fn i1515_a_plan_delivery_that_dies_anywhere_leaves_one_last_event() {
    for next in [&[Blocked][..], &[CleanUp], &[Plan, Blocked]] {
        dies_everywhere(Plan, next).await;
    }
}

/// A clean-up that dies while it finishes a run another op left complete or blocked.
#[tokio::test]
async fn i1515_a_clean_up_that_dies_on_a_run_that_ended_leaves_one_last_event() {
    for (first, status) in [
        (Finalize, GoalStatus::Complete),
        (Blocked, GoalStatus::Blocked),
    ] {
        // The calls of `first` after which its run has the status and one last event is due.
        let mut before = 1;
        loop {
            let (mem, plan) = planned(first).await;
            let ended = polls(&mut running(&mem, first, &plan), before).await;
            if ended.is_some() {
                break;
            }
            if mem.run().status == status {
                let mut at = 1;
                loop {
                    let (mem, plan) = planned(first).await;
                    polls(&mut running(&mem, first, &plan), before).await;
                    let ended = polls(&mut running(&mem, CleanUp, &plan), at).await;
                    until_done(&mem, CleanUp, &plan).await;
                    over_once(&mem, &format!("{first:?} at {before}, clean-up at {at}"));
                    if ended.is_some() {
                        break;
                    }
                    at += 1;
                }
            }
            before += 1;
        }
    }
}

/// `a` is stopped in front of each of its calls, `b` runs from there to each of its own, then `a` ends and then `b`. An op that failed is
/// asked again when it is the one the machine waits for: `b`.
async fn overlap_everywhere(a: Step, b: Step) {
    overlap(a, b, false).await;
}

/// [`overlap_everywhere`]; `paused`: the plan says that the run stopped at its total time, so `finalize` ends it paused.
async fn overlap(a: Step, b: Step, paused: bool) {
    let mut at = 1;
    loop {
        let mut a_ended = false;
        let mut then = 1;
        loop {
            // A late `plan-delivery` beside `finalize` is a second one: the first one answered.
            let first = if b == Finalize { b } else { a };
            let (mem, mut plan) = planned(first).await;
            if paused {
                plan["endReason"] = json!("total_time");
            }
            let case = format!("{a:?} at call {at}, {b:?} at call {then}");
            let (mut fa, mut fb) = (running(&mem, a, &plan), running(&mem, b, &plan));
            a_ended |= polls(&mut fa, at).await.is_some();
            if a_ended {
                break;
            }
            let b_ended = polls(&mut fb, then).await;
            polls(&mut fa, usize::MAX).await;
            let worked = match b_ended {
                Some(worked) => worked,
                None => polls(&mut fb, usize::MAX).await.unwrap(),
            };
            drop((fa, fb));
            if !worked {
                until_done(&mem, b, &plan).await;
            }
            over_once(&mem, &case);
            if b_ended.is_some() {
                break;
            }
            then += 1;
        }
        if a_ended {
            break;
        }
        at += 1;
    }
}

#[tokio::test]
async fn i1515_a_finalize_beside_another_op_leaves_one_last_event() {
    for b in [Finalize, Blocked, CleanUp] {
        overlap_everywhere(Finalize, b).await;
    }
}

#[tokio::test]
async fn i1515_a_mark_blocked_beside_another_op_leaves_one_last_event() {
    for b in [Finalize, Blocked, CleanUp] {
        overlap_everywhere(Blocked, b).await;
    }
}

#[tokio::test]
async fn i1515_a_clean_up_beside_another_op_leaves_one_last_event() {
    for b in [Blocked, CleanUp] {
        overlap_everywhere(CleanUp, b).await;
    }
}

#[tokio::test]
async fn i1515_a_plan_delivery_beside_another_op_leaves_one_last_event() {
    for b in [Finalize, Blocked, CleanUp] {
        overlap_everywhere(Plan, b).await;
    }
}

/// A run that `finalize` ends paused gets one last event too: the clean-up keeps that end once the run has it, and clears the run before.
#[tokio::test]
async fn i1515_a_paused_run_gets_one_last_event_whatever_overlaps() {
    for (a, b) in [
        (Finalize, CleanUp),
        (Finalize, Blocked),
        (Finalize, Finalize),
        (CleanUp, Finalize),
        (Blocked, Finalize),
    ] {
        overlap(a, b, true).await;
    }
}

// ---- a held run that never starts ----------------------------------------------------------------------------------------------------------

/// The waiting run is blocked, because the run before it ended without delivering, by the op `block`; that op dies in front of each of its
/// calls. The hold's next look, or the retry of the op, gives it its one last event and the steps behind it.
async fn held_run_dies_everywhere(by_the_end_of_its_hold: bool) {
    let mut at = 1;
    loop {
        let mem = worked().await;
        mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().status = GoalStatus::Blocked;
        let deps = mem.deps();
        let ended = RunEnd {
            run_id: WAITER.into(),
            ..execution_failed()
        };
        let look = || -> Running<'_> {
            if by_the_end_of_its_hold {
                return Box::pin(async {
                    run_session::hold::hold_ended(&deps, &ended).await.is_ok()
                });
            }
            let ask = json!({"op": "hold-check", "runId": WAITER, "checks": 0});
            Box::pin(async { call(&mem, ask).await.is_ok() })
        };
        mem.step_calls();
        let done = polls(&mut look(), at).await;
        // The user discards the run before it: the reason that was told already stands.
        mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().status = GoalStatus::Cleared;
        for _ in 0..2 {
            assert!(look().await);
        }
        let w = mem.0.runs.lock().unwrap().get(WAITER).cloned().unwrap();
        let case = format!("died at call {at}");
        assert_eq!(w.status, GoalStatus::Blocked, "{case}");
        let mut ends = mem.envelopes();
        ends.retain(|e| e.run_id == WAITER && e.event_type == EventType::RunCompleted);
        assert_eq!(ends.len(), 1, "{case}: the last events of the held run");
        let payload = |e: &Envelope| serde_json::to_value(&e.payload).unwrap()["value"].clone();
        let mut why = mem.envelopes();
        why.retain(|e| e.run_id == WAITER && e.event_type == EventType::GoalBlocked);
        assert_eq!(why.len(), 1, "{case}: the reasons");
        let reason = payload(&why[0])["reason"].clone();
        assert!(reason.as_str().unwrap().starts_with("did not start: "));
        assert_eq!(payload(&ends[0])["detail"], reason, "{case}");
        let listed = mem.index_touches().iter().any(|t| t.2 == WAITER);
        assert!(listed, "{case}: the run list");
        if done.is_some() {
            break;
        }
        at += 1;
    }
    assert!(at > 5, "{at} calls");
}

#[tokio::test]
async fn i1515_a_held_run_whose_block_dies_anywhere_gets_one_last_event() {
    held_run_dies_everywhere(false).await;
    held_run_dies_everywhere(true).await;
}
