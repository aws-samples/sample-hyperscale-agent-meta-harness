//! Issue 1504: a run whose engine never started delivers nothing. Its first session ends before the prompt (the scan of the attached files
//! found a line, a setup step failed) and leaves the base it checked out as its final bundle. The run ends `blocked` with the label and the
//! reason, never `complete` with a zip of the base, and a run that waits for it with `--after` does not start. A run that did start keeps
//! its end, with changed files or without.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::api::v1::StartWhen;
use harness_protocol::common::Engine;
use harness_protocol::direct::{DirectOutcome, DirectSummary, s3};
use harness_protocol::envelope::EventType;
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::target::RunTarget;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const WAITS: &str = "01M4X3Q7R9S0V1W2X3Y4Z5A6C1";
const SCAN: &str = "the scan of the attached files found 1 line(s) the delivery's secret scan would flag, so the run stopped before the coding agent started; remove them: notes.md line 3 (generic-api-key)";

async fn call(mem: &Mem, v: Value) -> Value {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

/// A run of `engine` whose one session ended as `outcome` with `files` changed files and a final bundle: at the base when it changed none.
async fn ended(engine: Engine, outcome: DirectOutcome, files: u32) -> (Mem, Value) {
    let head = if files == 0 { BASE } else { HEAD };
    ended_at(engine, outcome, |s| {
        s.git.files_changed = files;
        s.git.head_sha = Some(head.into());
    })
    .await
}

/// [`ended`] with the summary as `edit` leaves it, ended as the machine ends it.
async fn ended_at(
    engine: Engine,
    outcome: DirectOutcome,
    edit: impl FnOnce(&mut DirectSummary),
) -> (Mem, Value) {
    let mem = Mem::default();
    let named = (engine != Engine::DEFAULT).then_some(engine);
    let members = named.map_or(json!({}), |e| json!({ "engine": e }));
    mem.seed_with_members(RunTarget::S3Only, "Review the change", MODEL, members);
    if let Some(e) = named {
        mem.set_run_engine(e);
    }
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await;
    let mut s = summary(outcome, None, true);
    s.detail = Some(SCAN.into());
    edit(&mut s);
    let mut turn = turn_output(s.git.head_sha.is_some());
    match &s.git.head_sha {
        Some(head) => {
            mem.put_bundle();
            turn["lastCommitSha"] = json!(head);
        }
        // The bundle was not stored; the last saved copy is there.
        None => mem.put_snapshot_t(1, HEAD),
    }
    mem.put_summary(&s);
    let session = json!({"turn": turn, "failure": {}});
    let plan = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": session}),
    )
    .await;
    let end = if plan["deliver"] == true {
        json!({"op": "finalize", "runId": RUN, "plan": plan, "validated": {"pass": true, "violations": []},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
            "prLink": {}, "prFailure": {}})
    } else {
        json!({"op": "mark-blocked", "runId": RUN, "state": {"runId": RUN, "session": session, "plan": {"result": plan}}})
    };
    call(&mem, end).await;
    (mem, plan)
}

fn completed(mem: &Mem) -> Value {
    let mut all = mem.events();
    all.retain(|(t, _)| t == "run.completed");
    all.pop().unwrap().1
}

/// The phase of the end as the service stored it on the Run item and as its event tells it. `blocked` in `planning` is a run that did not
/// start; every output of `ham` reads one of the two.
fn told(mem: &Mem) -> [GoalPhase; 2] {
    let end = mem.events_of(EventType::GoalStatus).pop().unwrap();
    [
        mem.run().phase,
        serde_json::from_value(end["phase"].clone()).unwrap(),
    ]
}

#[tokio::test]
async fn i1504_a_run_the_attachment_scan_stopped_is_blocked_with_its_reason_and_delivers_nothing() {
    for (engine, name) in [(Engine::CLINE, "Cline"), (Engine::OPENCODE, "OpenCode")] {
        let (mem, plan) = ended(engine, DirectOutcome::StoppedSetupFailed, 0).await;
        assert_eq!(
            plan["deliver"], false,
            "TRIGGER PRESENT: the base is delivered: {plan}"
        );
        let run = mem.run();
        assert_eq!(run.status, GoalStatus::Blocked);
        assert_eq!(told(&mem), [GoalPhase::Planning; 2], "TRIGGER PRESENT");
        let reason = format!("{name} did not start ({SCAN})");
        assert_eq!(run.status_reason, Some(format!("blocked: {reason}")));
        let end = completed(&mem);
        assert_eq!(end["label"], format!("{name} did not start"), "{end}");
        assert_eq!(end["detail"], SCAN, "{end}");
        assert!(!mem.event_types().iter().any(|t| t == "delivery.ready"));
    }
}

/// The copy of the end that equals the start adds no second sentence to the reason.
#[tokio::test]
async fn i1504_the_reason_of_a_run_that_did_not_start_is_one_sentence() {
    for session in [1, 3] {
        let mem = Mem::default();
        mem.seed(RunTarget::S3Only, "Review the change", MODEL);
        mem.0.runs.lock().unwrap().get_mut(RUN).unwrap().slice = Some(session);
        mem.put_blob(&s3::snapshot_bundle_key_t(RUN, session), b"SNAP".to_vec());
        let record = json!({"schemaVersion": 1, "headSha": BASE, "baseSha": BASE, "at": "2026-11-12T00:47:40Z", "count": 1, "final": true});
        mem.put_blob(
            &s3::snapshot_json_key_t(RUN, session),
            record.to_string().into_bytes(),
        );
        let plan = json!({"deliver": false, "outcome": "stopped_setup_failed", "label": "Cline did not start",
        "reason": "Cline did not start", "detail": "the rules differ", "plannedAtMs": T0, "neverStarted": true});
        call(
        &mem,
        json!({"op": "mark-blocked", "runId": RUN, "state": {"runId": RUN, "plan": {"result": plan}}}),
    )
    .await;
        assert_eq!(
            mem.run().status_reason.as_deref(),
            Some("blocked: Cline did not start (the rules differ)")
        );
    }
}

/// The repo-gateway refused the base, so no session was planned: the end says that the engine did not start, and why.
#[tokio::test]
async fn i1504_a_run_whose_base_was_refused_has_the_label_and_the_reason() {
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, "Review the change", MODEL);
    let why = "branch main of cc:hamh-e2e-demo is at 111111111111, not at the required 222222222222; the run did not start";
    let cause = json!({ "errorMessage": why }).to_string();
    call(
        &mem,
        json!({"op": "mark-blocked", "runId": RUN, "state": {"runId": RUN, "failure": {"Error": "Invalid", "Cause": cause}}}),
    )
    .await;
    let end = completed(&mem);
    assert_eq!(
        end["label"], "Cline did not start",
        "TRIGGER PRESENT: {end}"
    );
    assert_eq!(end["detail"], why, "{end}");
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    assert_eq!(told(&mem), [GoalPhase::Planning; 2], "TRIGGER PRESENT");
}

#[tokio::test]
async fn i1504_a_run_after_a_run_that_did_not_start_does_not_start_and_names_no_delivery() {
    let (mem, _) = ended(Engine::CLINE, DirectOutcome::StoppedSetupFailed, 0).await;
    let mut w = mem.run();
    w.run_id = WAITS.into();
    w.status = GoalStatus::Active;
    w.status_reason = None;
    w.start_when = Some(Box::new(StartWhen {
        at: None,
        after_run: Some(RUN.into()),
    }));
    mem.0.runs.lock().unwrap().insert(WAITS.into(), w);
    let mut g = mem.goal();
    g.run_id = WAITS.into();
    g.status = GoalStatus::Active;
    mem.0.goals.lock().unwrap().insert(WAITS.into(), g);
    let out = call(
        &mem,
        json!({"op": "hold-check", "runId": WAITS, "checks": 0}),
    )
    .await;
    assert_eq!(out["state"], "done", "{out}");
    assert_eq!(
        out["reason"],
        format!("did not start: run {RUN} ended blocked without delivering")
    );
    let held = mem.0.runs.lock().unwrap().get(WAITS).cloned().unwrap();
    assert_eq!(
        (held.status, held.phase),
        (GoalStatus::Blocked, GoalPhase::Planning)
    );
    assert!(mem.run_starts().is_empty());
}

/// The count is 0 because it could not be read, and the head that was saved is not the base: there is work, so it is delivered. The head is
/// the final bundle's, or the one of the last saved copy when that bundle was not stored.
#[tokio::test]
async fn i1504_work_that_could_not_be_counted_is_delivered() {
    for head in [Some(HEAD), None] {
        let (mem, plan) = ended_at(Engine::CLINE, DirectOutcome::StoppedSetupFailed, |s| {
            s.git.files_changed = 0;
            s.git.head_sha = head.map(str::to_string);
            s.git.bundle_uri = s.git.bundle_uri.take().filter(|_| head.is_some());
        })
        .await;
        assert_eq!(
            plan["deliver"], true,
            "TRIGGER PRESENT: the head {head:?} is dropped: {plan}"
        );
        assert_eq!(plan["headSha"], HEAD, "{plan}");
        assert_eq!(mem.run().status, GoalStatus::Complete);
    }
}

/// Pins what stays: the commit the harness made on the base before the prompt is no work.
#[tokio::test]
async fn i1504_the_harness_own_commit_on_the_base_is_no_work() {
    let starter = "3".repeat(40);
    let (mem, plan) = ended_at(Engine::CLINE, DirectOutcome::StoppedSetupFailed, |s| {
        s.git.files_changed = 0;
        s.git.run_base_sha = Some(BASE.into());
        s.git.base_sha = Some(starter.clone());
        s.git.head_sha = Some(starter.clone());
    })
    .await;
    assert_eq!(plan["deliver"], false, "{plan}");
    assert_eq!(mem.run().status, GoalStatus::Blocked);
}

/// Pins what stays: the last session failed before it had a checkout, so its summary names no commit. What is left is the bundle it was to
/// restore, at the harness's own commit that the session before it recorded as its base: no work.
#[tokio::test]
async fn i1504_the_harness_own_commit_of_an_earlier_session_is_no_work() {
    let mem = Mem::default();
    mem.seed(RunTarget::S3Only, "Review the change", MODEL);
    let starter = "3".repeat(40);
    let mut first = summary(DirectOutcome::StoppedSetupFailed, None, true);
    first.git.files_changed = 0;
    first.git.run_base_sha = Some(BASE.into());
    first.git.base_sha = Some(starter.clone());
    first.git.head_sha = Some(starter.clone());
    mem.put_summary_t(1, &first);
    mem.put_bundle_t(1);
    let restore = json!({"kind": "bundle", "key": s3::bundle_key_t(RUN, 1), "head": starter});
    let slice = json!({"slice": 2, "engineS": 600, "last": true, "restore": restore, "sessionsBefore": 1, "plannedAtMs": T0});
    mem.put_blob(
        &s3::slice_record_key(RUN, 2),
        slice.to_string().into_bytes(),
    );
    let mut last = summary(DirectOutcome::StoppedSetupFailed, None, false);
    last.git.base_sha = None;
    mem.put_summary_t(2, &last);
    let plan = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": turn_output(false), "failure": {}},
            "loop": {"slice": 2, "lost": 0, "empty": 0, "continue": false, "endReason": null}}),
    )
    .await;
    assert_eq!(plan["deliver"], false, "{plan}");
    assert_eq!(plan["neverStarted"], true, "{plan}");
}

/// Work whose delivery was refused is blocked, and the service never says that the run did not start, whatever the label.
#[tokio::test]
async fn i1504_refused_work_of_a_hung_session_is_no_run_that_did_not_start() {
    let (mem, plan) = ended(Engine::CLINE, DirectOutcome::StoppedSetupFailed, 2).await;
    {
        let mut runs = mem.0.runs.lock().unwrap();
        let run = runs.get_mut(RUN).unwrap();
        (run.status, run.status_reason) = (GoalStatus::Active, None);
        // The write of `green` after the invoke failed.
        run.phase = GoalPhase::Planning;
    }
    mem.clear_events();
    let refused = json!({"pass": false, "violations": [{"rule": "secret", "path": "a.txt", "detail": "flagged"}]});
    let state = json!({"runId": RUN, "plan": {"result": plan}, "validated": {"result": refused}});
    call(
        &mem,
        json!({"op": "mark-blocked", "runId": RUN, "state": state}),
    )
    .await;
    assert_eq!(mem.run().status, GoalStatus::Blocked);
    assert_eq!(
        told(&mem),
        [GoalPhase::Delivering; 2],
        "TRIGGER PRESENT: the list would say that the run did not start"
    );
}

/// Pins what stays: work is never held back, and a run that started and changed nothing is complete.
#[tokio::test]
async fn i1504_a_run_with_changed_files_or_an_engine_that_started_is_delivered_as_before() {
    for (outcome, files) in [
        (DirectOutcome::StoppedSetupFailed, 2),
        (DirectOutcome::StoppedNoChanges, 0),
    ] {
        let (mem, plan) = ended(Engine::CLINE, outcome, files).await;
        assert_eq!(plan["deliver"], true, "{outcome:?}: {plan}");
        assert_eq!(mem.run().status, GoalStatus::Complete, "{outcome:?}");
    }
}
