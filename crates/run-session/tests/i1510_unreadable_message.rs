//! Issue 1510: a stored message item that cannot be read keeps no run from ending. Each op that ends a run (`plan-delivery`, `finalize`,
//! `mark-blocked`, the clean-up of an ended execution) goes on with the messages that can be read, stops the session, gives the slot back
//! and names the bad message as not delivered. An error of the ledger itself is asked again, and the session is stopped all the same.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::DirectOutcome;
use harness_protocol::envelope::EventType;
use harness_protocol::goal::GoalStatus;
use harness_protocol::messages::{
    Admission, MessageMode, MessageState, RejectReason, SendMessageRequest,
};
use harness_protocol::orchestration::ExecutionEnd;
use harness_protocol::store::{AgentStatus, keys};
use run_session::compute::ComputePolicy;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use run_session::run_ended::{RunEnd, reap};
use serde_json::{Value, json};
use support::fakes::*;

const OWNER_ARN: &str = "arn:aws:sts::444455556666:assumed-role/Admin/exampleuser";

fn mid(n: u32) -> String {
    format!("01M5A2R7K3C9XJ4D8E6F{n:06}")
}

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// A run on an Instances machine that holds a slot, whose session wrote its work, with messages 1 to 3 waiting; the stored item of message
/// 2 cannot be read.
async fn one_bad() -> Mem {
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
    assert_eq!(mem.slot_holders(), [RUN.to_string()]);
    mem.clear_events();
    for n in 1..=3 {
        let m = SendMessageRequest {
            message_id: mid(n),
            text: "m".into(),
            mode: MessageMode::Next,
            confirms: None,
            model: None,
            fetch_branch: None,
            check: None,
        };
        mem.ledger().admit(RUN, OWNER_ARN, &m).await.unwrap();
    }
    let (pk, sk) = (keys::run_pk(RUN), keys::message_sk(&mid(2)));
    let mut item = mem.0.msgs.item(&pk, &sk).unwrap();
    item.insert("seq".into(), json!("two"));
    mem.0.msgs.put_raw(item);
    mem
}

/// The session is stopped, its slot is free, and the messages that can be read ended with the run.
async fn ended(mem: &Mem) {
    assert_eq!(mem.agent().unwrap().status, AgentStatus::Stopped);
    assert!(mem.slot_holders().is_empty(), "{:?}", mem.slot_holders());
    for n in [1, 3] {
        let m = mem.ledger().get_message(RUN, &mid(n)).await.unwrap();
        let m = m.unwrap();
        let sealed = (MessageState::Rejected, Some(RejectReason::RunSealed));
        assert_eq!((m.state, m.reason), sealed, "{n}");
    }
}

/// What the person reads names each of the three messages once, and says of the bad one that its record cannot be read.
fn names_all(observations: &Value) {
    let named = observations.as_array().cloned().unwrap_or_default();
    for n in 1..=3 {
        let of: Vec<&Value> = named
            .iter()
            .filter(|o| o["messageId"] == json!(mid(n)))
            .collect();
        assert_eq!(of.len(), 1, "message {n}: {observations}");
        assert_eq!(of[0]["kind"], json!("message_not_delivered"));
        let text = of[0]["text"].as_str().unwrap();
        assert_eq!(text.contains("cannot be read"), n == 2, "{text}");
    }
}

fn done() -> Value {
    json!({"turn": turn_output(true), "failure": {}})
}

fn plan_op(session: Value) -> Value {
    json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": session})
}

fn finalize_op(plan: &Value) -> Value {
    json!({"op": "finalize", "runId": RUN, "plan": plan, "validated": {"pass": true},
        "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
        "prLink": {}, "prFailure": {}})
}

fn blocked_op() -> Value {
    json!({"op": "mark-blocked", "runId": RUN,
        "state": {"failure": {"Error": "States.TaskFailed", "Cause": "x"}}})
}

/// The turn of a session that handed the run over: the delivery closes the run.
fn handed_over() -> Value {
    let mut s = done();
    s["turn"]["handoff"] = json!(true);
    s
}

fn lost() -> Value {
    json!({"turn": {}, "failure": {"Error": "States.HeartbeatTimeout", "Cause": "heartbeat"}})
}

fn execution_failed() -> RunEnd {
    RunEnd {
        run_id: RUN.into(),
        execution_arn: "arn:aws:states:us-east-1:123456789012:execution:hamh-direct-run:x".into(),
        status: ExecutionEnd::Failed,
        error: Some("States.TaskFailed".into()),
        cause: None,
        stopped_at_ms: Some(1_790_000_600_000),
    }
}

fn throttled() -> RunSessionError {
    RunSessionError::Unavailable("throttled".into())
}

#[tokio::test]
async fn i1510_plan_delivery_delivers_the_work_and_names_the_bad_message() {
    let mem = one_bad().await;
    let p = call(&mem, plan_op(handed_over())).await;
    let p = p.expect("finished work is delivered");
    assert_eq!(p["deliver"], json!(true), "{p}");
    names_all(&p["observations"]);
}

#[tokio::test]
async fn i1510_plan_delivery_stops_a_lost_session_and_delivers_its_copy() {
    let mem = one_bad().await;
    mem.put_snapshot(HEAD);
    let p = call(&mem, plan_op(lost()))
        .await
        .expect("the copy goes out");
    assert_eq!(p["deliver"], json!(true), "{p}");
    ended(&mem).await;
    names_all(&p["observations"]);
}

#[tokio::test]
async fn i1510_finalize_completes_the_run_and_stops_its_session() {
    let mem = one_bad().await;
    let p = call(&mem, plan_op(done())).await.unwrap();
    let out = call(&mem, finalize_op(&p)).await;
    assert_eq!(out.expect("the run ends")["status"], json!("complete"));
    ended(&mem).await;
}

#[tokio::test]
async fn i1510_mark_blocked_ends_the_run_and_names_the_bad_message() {
    let mem = one_bad().await;
    let out = call(&mem, blocked_op()).await.expect("the run ends");
    assert_eq!(out["status"], json!("blocked"));
    ended(&mem).await;
    let told = mem.events_of(EventType::RunCompleted).pop().unwrap();
    names_all(&told["observations"]);
}

#[tokio::test]
async fn i1510_the_clean_up_of_an_ended_run_stops_its_session() {
    let mem = one_bad().await;
    let out = reap(&mem.deps(), &execution_failed()).await;
    assert!(out.expect("the clean-up ends").session_stopped);
    ended(&mem).await;
}

// ---- an error of the ledger itself ---------------------------------------------------------------------------------------------------

/// The ledger answers nothing: the op fails, so it is asked again, and the session is stopped at every try.
#[tokio::test]
async fn i1510_mark_blocked_stops_the_session_when_the_ledger_fails_and_is_asked_again() {
    let mem = one_bad().await;
    for _ in 0..2 {
        mem.fail("close_messages", throttled());
    }
    let e = call(&mem, blocked_op()).await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable");
    assert_eq!(mem.agent().unwrap().status, AgentStatus::Stopped);
    assert!(mem.slot_holders().is_empty());
    call(&mem, blocked_op()).await.unwrap();
    ended(&mem).await;
}

/// `finalize` failed at the ledger on its last try, and the machine asks `mark-blocked`: the run is complete and its session is stopped.
#[tokio::test]
async fn i1510_a_completed_run_whose_finalize_met_a_failing_ledger_still_loses_its_session() {
    let mem = one_bad().await;
    let p = call(&mem, plan_op(done())).await.unwrap();
    for _ in 0..2 {
        mem.fail("close_messages", throttled());
    }
    let e = call(&mem, finalize_op(&p)).await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable");
    let _ = call(&mem, blocked_op()).await;
    assert_eq!(mem.agent().unwrap().status, AgentStatus::Stopped);
    assert!(mem.slot_holders().is_empty());
    assert_eq!(mem.run().status, GoalStatus::Complete);
}

#[tokio::test]
async fn i1510_the_clean_up_stops_the_session_when_the_ledger_fails_and_is_asked_again() {
    let mem = one_bad().await;
    mem.fail("close_messages", throttled());
    let e = reap(&mem.deps(), &execution_failed()).await.unwrap_err();
    assert_eq!(e.error_type(), "RunSessionUnavailable");
    assert_eq!(mem.agent().unwrap().status, AgentStatus::Stopped);
    reap(&mem.deps(), &execution_failed()).await.unwrap();
    ended(&mem).await;
}

/// The delivery does not wait for a ledger that stays down: the run's end closes it.
#[tokio::test]
async fn i1510_plan_delivery_goes_on_when_the_ledger_stays_down() {
    for session in [handed_over(), lost()] {
        let mem = one_bad().await;
        mem.put_snapshot(HEAD);
        for _ in 0..8 {
            mem.fail("close_messages", throttled());
        }
        let p = call(&mem, plan_op(session.clone())).await;
        assert_eq!(p.expect("delivered")["deliver"], json!(true));
        let stopped = mem.agent().unwrap().status == AgentStatus::Stopped;
        assert_eq!(stopped, session == lost());
    }
}

/// A ledger that fails once is asked again by the same op.
#[tokio::test]
async fn i1510_plan_delivery_asks_a_ledger_that_failed_once_again() {
    let mem = one_bad().await;
    mem.fail("close_messages", throttled());
    call(&mem, plan_op(handed_over())).await.expect("delivered");
    let page = mem.ledger().list(RUN).await.unwrap();
    assert_eq!(page.admission, Admission::Closed);
}

/// `finalize` delivered the work and moved the run to `paused` or `stalled` before it failed at the ledger for the last time: the run keeps
/// that status, is not called blocked, and its session is stopped.
#[tokio::test]
async fn i1510_a_delivered_run_that_is_paused_or_stalled_is_not_turned_into_a_blocked_one() {
    for status in [GoalStatus::Paused, GoalStatus::Stalled] {
        let mem = one_bad().await;
        mem.set_run_status_raw(status);
        mem.fail("close_messages", throttled());
        let e = call(&mem, blocked_op()).await.unwrap_err();
        assert_eq!(e.error_type(), "RunSessionUnavailable");
        assert_eq!(mem.run().status, status);
        call(&mem, blocked_op()).await.unwrap();
        assert_eq!(mem.run().status, status);
        assert!(mem.events_of(EventType::GoalBlocked).is_empty());
        ended(&mem).await;
    }
}

/// The same for the clean-up, which comes when `mark-blocked` failed at the ledger too: a delivered run is not cleared as an aborted one.
#[tokio::test]
async fn i1510_the_clean_up_does_not_clear_a_delivered_run_that_is_paused_or_stalled() {
    for status in [GoalStatus::Paused, GoalStatus::Stalled] {
        let mem = one_bad().await;
        let p = call(&mem, plan_op(done())).await.unwrap();
        call(&mem, finalize_op(&p)).await.unwrap();
        mem.set_run_status_raw(status);
        let out = reap(&mem.deps(), &execution_failed()).await.unwrap();
        assert!(!out.cleared && out.session_stopped);
        assert_eq!(mem.run().status, status);
        ended(&mem).await;
    }
}

/// The run moved to `paused` or `stalled` and its `run.completed` could not be written: a client follows such a run until that event, so
/// `mark-blocked` writes it from the plan.
#[tokio::test]
async fn i1510_a_paused_run_without_its_last_event_gets_it_from_mark_blocked() {
    for status in [GoalStatus::Paused, GoalStatus::Stalled] {
        let mem = one_bad().await;
        let p = call(&mem, plan_op(done())).await.unwrap();
        mem.set_run_status_raw(status);
        let mut ask = blocked_op();
        ask["state"]["plan"] = json!({"result": p});
        call(&mem, ask.clone()).await.unwrap();
        let told = mem.events_of(EventType::RunCompleted);
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["label"], p["label"]);
        assert_eq!(
            told[0]["status"],
            serde_json::to_value(status).unwrap(),
            "{told:?}"
        );
        names_all(&told[0]["observations"]);
        call(&mem, ask).await.unwrap();
        assert_eq!(mem.events_of(EventType::RunCompleted).len(), 1);
        assert_eq!(mem.run().status, status);
    }
}

/// With no such event and nobody left to write it, the clean-up ends the run as it ends every other one, so no client waits for ever.
#[tokio::test]
async fn i1510_the_clean_up_ends_a_paused_run_that_has_no_last_event() {
    let mem = one_bad().await;
    mem.set_run_status_raw(GoalStatus::Paused);
    let out = reap(&mem.deps(), &execution_failed()).await.unwrap();
    assert!(out.cleared && out.session_stopped);
}

/// The ledger stayed down for the whole plan and answers again at the run's end: the last event names what that end rejected.
#[tokio::test]
async fn i1510_the_end_names_messages_a_plan_without_the_ledger_could_not_name() {
    let mem = one_bad().await;
    for _ in 0..3 {
        mem.fail("close_messages", throttled());
    }
    let p = call(&mem, plan_op(handed_over())).await.unwrap();
    call(&mem, finalize_op(&p)).await.unwrap();
    ended(&mem).await;
    let told = mem.events_of(EventType::RunCompleted).pop().unwrap();
    names_all(&told["observations"]);
}

/// A run whose plan was made while the ledger was down, so the plan names only the bad message, and that plan.
async fn planned_without_the_ledger() -> (Mem, Value) {
    let mem = one_bad().await;
    for _ in 0..3 {
        mem.fail("close_messages", throttled());
    }
    let p = call(&mem, plan_op(handed_over())).await.unwrap();
    (mem, p)
}

/// `finalize` closed the run and then failed to write the last event: the `finalize` that is asked again still names what that close ended.
#[tokio::test]
async fn i1510_a_finalize_that_is_asked_again_names_what_its_first_try_ended() {
    let (mem, p) = planned_without_the_ledger().await;
    // The event of the delivery is written, the one after it is not.
    mem.pass("put_event");
    mem.fail("put_event", throttled());
    call(&mem, finalize_op(&p)).await.unwrap_err();
    assert!(mem.events_of(EventType::RunCompleted).is_empty());
    let page = mem.ledger().list(RUN).await.unwrap();
    assert_eq!(page.admission, Admission::Closed, "TRIGGER PRESENT");
    call(&mem, finalize_op(&p)).await.unwrap();
    let told = mem.events_of(EventType::RunCompleted).pop().unwrap();
    names_all(&told["observations"]);
}

/// The last event is written once and stands, so a `finalize` whose close failed leaves it to the try that closed the run.
#[tokio::test]
async fn i1510_a_finalize_whose_close_failed_leaves_the_last_event_to_the_next_try() {
    let (mem, p) = planned_without_the_ledger().await;
    mem.fail("close_messages", throttled());
    call(&mem, finalize_op(&p)).await.unwrap_err();
    call(&mem, finalize_op(&p)).await.unwrap();
    let told = mem.events_of(EventType::RunCompleted).pop().unwrap();
    names_all(&told["observations"]);
}

/// `finalize` moved the run to its end and failed at every try after that. `mark-blocked` does what is left of that end: the last event, the
/// uploaded files, the entry of the run list, and the session, also when the ledger stays down.
#[tokio::test]
async fn i1510_mark_blocked_finishes_the_end_of_a_delivered_run() {
    for status in [
        GoalStatus::Complete,
        GoalStatus::Paused,
        GoalStatus::Stalled,
    ] {
        for ledger_down in [false, true] {
            let mem = one_bad().await;
            let p = call(&mem, plan_op(done())).await.unwrap();
            mem.set_run_uploads(1);
            let upload = harness_protocol::store::s3::upload_key(RUN, "data.bin");
            mem.put_blob(&upload, vec![1; 16]);
            mem.set_run_status_raw(status);
            if ledger_down {
                mem.fail("close_messages", throttled());
            }
            let mut ask = blocked_op();
            ask["state"]["plan"] = json!({"result": p});
            let out = call(&mem, ask).await;
            let case = format!("{status:?}, ledger down {ledger_down}");
            assert_eq!(out.is_err(), ledger_down, "{case}: {out:?}");
            let told = mem.events_of(EventType::RunCompleted);
            assert_eq!(told.len(), 1, "{case}");
            assert!(mem.blob(&upload).is_none(), "{case}: the upload stays");
            let label = p["label"].as_str().map(str::to_string);
            let touches = mem.index_touches();
            assert_eq!(touches.last().unwrap().3, label, "{case}");
            assert_eq!(mem.agent().unwrap().status, AgentStatus::Stopped, "{case}");
            assert_eq!(mem.run().status, status);
        }
    }
}

/// The stand-in store answers a second event of one id as the append point of the real store does: it is a duplicate, and the first one
/// stands. The two tests of `finalize` above rest on it.
#[tokio::test]
async fn i1510_the_stand_in_store_keeps_the_first_event_of_an_id() {
    use run_session::ports::Store;
    let mem = one_bad().await;
    let first = run_session::events::messages_closed(RUN, 1_790_000_000_000, 2);
    let mut second = first.clone();
    second.payload = harness_protocol::envelope::Payload::Inline {
        value: json!({"kind": "another"}),
    };
    mem.put_event(&first).await.unwrap();
    mem.put_event(&second).await.unwrap();
    let told = mem.events_of(EventType::RunWaiting);
    assert_eq!(told.len(), 1);
    assert_eq!(told[0]["kind"], json!("messages-closed"));
}

/// The last event that `mark-blocked` writes for a delivered run is the one `finalize` would have written from the same state: the failure of
/// the pull request, the files held back and what the scan of the outgoing texts left out are in its detail.
#[tokio::test]
async fn i1510_mark_blocked_writes_the_last_event_finalize_would_have_written() {
    let failure =
        json!({"Error": "CommitCommentsFailed", "Cause": "the repository did not answer"});
    let validated = json!({"pass": true, "findings": [{"rule": "held-back", "path": ".ham/held-back/ci.yml",
        "detail": "the delivered branch keeps the file"}]});
    let left_out = |field: &str| json!({"count": 1, "fields": [field]});
    let packaged = json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096,
        "leftOut": left_out("evidence/direct.json")});
    let pr_out = json!({"pr": {"leftOut": left_out("pull request description")}});
    let mut told = Vec::new();
    for by_finalize in [true, false] {
        let mem = one_bad().await;
        let p = call(&mem, plan_op(done())).await.unwrap();
        let ask = if by_finalize {
            json!({"op": "finalize", "runId": RUN, "plan": p, "validated": validated, "packaged": packaged,
                "prLink": {}, "prOut": pr_out, "prFailure": failure})
        } else {
            mem.set_run_status_raw(GoalStatus::Complete);
            json!({"op": "mark-blocked", "runId": RUN, "state": {"plan": {"result": p}, "validated": {"result": validated},
                "packaged": {"result": packaged}, "prLink": {}, "prOut": pr_out, "prFailure": failure}})
        };
        call(&mem, ask).await.unwrap();
        told.push(mem.events_of(EventType::RunCompleted).pop().unwrap());
    }
    let detail = told[0]["detail"].as_str().unwrap();
    for part in [
        "the repository did not answer",
        ".ham/held-back/ci.yml",
        "evidence/direct.json",
        "pull request description",
    ] {
        assert!(detail.contains(part), "TRIGGER PRESENT: {part}: {detail}");
    }
    assert_eq!(told[0], told[1]);
}

/// Issue 1544: the same for a repository that was full, whose problem push-pr answered in place of a failure.
#[tokio::test]
async fn i1544_mark_blocked_names_a_full_repository_as_finalize_does() {
    let mem = one_bad().await;
    let p = call(&mem, plan_op(done())).await.unwrap();
    mem.set_run_status_raw(GoalStatus::Complete);
    let mut ask = blocked_op();
    ask["state"]["plan"] = json!({"result": p});
    ask["state"]["prOut"] =
        json!({"pr": {"url": "https://example.invalid/pull-requests", "problem": "cc:x is full"}});
    call(&mem, ask).await.unwrap();
    let told = mem.events_of(EventType::RunCompleted).pop().unwrap();
    let detail = told["detail"].as_str().unwrap_or_default();
    let want = "ull request not opened: cc:x is full";
    assert!(detail.contains(want), "{told}");
}

/// The session of a delivered run could not be stopped: `mark-blocked` fails, so it is asked again, and the retry stops the session.
#[tokio::test]
async fn i1510_mark_blocked_of_a_delivered_run_is_asked_again_when_the_stop_fails() {
    let mem = one_bad().await;
    let p = call(&mem, plan_op(done())).await.unwrap();
    mem.set_run_status_raw(GoalStatus::Complete);
    let mut ask = blocked_op();
    ask["state"]["plan"] = json!({"result": p});
    mem.fail("stop", throttled());
    call(&mem, ask.clone()).await.unwrap_err();
    assert_eq!(mem.events_of(EventType::RunCompleted).len(), 1);
    call(&mem, ask).await.unwrap();
    ended(&mem).await;
}
