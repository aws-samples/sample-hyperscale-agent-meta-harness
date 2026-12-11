//! Issue 1286: a run whose last session sent its turn-complete without the record of the files it saved at its end
//! is not shown as finished work. The plan says so as a typed fact (`noEndRecord`), and `finalize` ends the run
//! `stalled` with the reason code `no_end_record` and the resume mode `follow_up`. When the turn's error holds agentd's words for a full disk
//! (`no space left on device`, `os error 28`), the detail's first sentence, and so the label, names the disk. A turn with no such words keeps
//! the sentence. The last saved copy is still delivered (invariant 9). A recorded cancel and a run with a valid summary keep
//! their end.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectOutcome, banned_claim_word};
use harness_protocol::goal::{GoalStatus, ResumeMode};
use run_session::error::RunSessionError;
use run_session::finalize::run_stop;
use run_session::ops::{Op, handle};
use run_session::plan_delivery::PlannedDelivery;
use serde_json::{Value, json};
use support::fakes::*;

/// What the turn of one of the runs of issue 1286 could have said: an upload error with the system's words.
const DISK_ERROR: &str = "summary.json was not written: No space left on device (os error 28)";
/// The label, which a turn with no disk words keeps.
const NO_RECORD_LABEL: &str = "Cline stopped: the harness ended the run (the session sent no record of the files it saved at its end)";
const NO_RECORD_HEAD: &str = "The harness ended the run: the session sent no record of the files it saved at its end. They were not used";
const PR: &str = "https://us-east-1.console.aws.amazon.com/codesuite/codecommit/repositories/hamh-e2e-python-calc/pull-requests/1/details";

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// A run that requires the records, with a saved snapshot and no final objects; `compute` is the machine its Agent item records.
fn seeded(compute: Option<&str>) -> Mem {
    let mem = Mem::default();
    mem.seed(repo_target(), "Build the crate and run its tests", MODEL);
    mem.put_pinned_agent();
    if let Some(c) = compute {
        mem.0
            .agents
            .lock()
            .unwrap()
            .get_mut("direct")
            .unwrap()
            .compute = Some(c.to_string());
    }
    mem.put_snapshot(HEAD);
    mem
}

/// The turn-complete of a session that sent no output records, with `error` when given.
fn turn_without_records(error: Option<&str>) -> Value {
    let mut turn = turn_output(true);
    if let Some(e) = error {
        turn["error"] = json!(e);
    }
    turn
}

async fn plan(mem: &Mem, turn: Value) -> Value {
    call(
        mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": turn, "failure": {}}}),
    )
    .await
    .unwrap()
}

async fn finalize(mem: &Mem, p: &Value) {
    call(
        mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": {"pass": true},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096, "prUrl": PR},
            "prLink": {"prUrl": PR}, "prFailure": {}}),
    )
    .await
    .unwrap();
}

fn planned(v: Value) -> PlannedDelivery {
    serde_json::from_value(v).unwrap()
}

#[tokio::test]
async fn i1286_a_run_whose_session_sent_no_end_record_ends_stalled_and_delivers_its_snapshot() {
    let mem = seeded(None);
    let p = plan(&mem, turn_without_records(None)).await;
    assert_eq!(
        p["noEndRecord"],
        json!(true),
        "TRIGGER PRESENT: the plan carries no typed fact of the missing end record: {p}"
    );
    // Invariant 9: the last saved copy is delivered.
    assert_eq!(p["deliver"], json!(true), "{p}");
    assert_eq!(p["headSource"], json!("snapshot"), "{p}");
    assert_eq!(p["outcome"], json!("stopped_other"), "{p}");
    // No disk words in the turn: the label as it was.
    assert_eq!(p["label"], json!(NO_RECORD_LABEL), "{p}");
    assert!(
        p["detail"].as_str().unwrap().starts_with(NO_RECORD_HEAD),
        "{p}"
    );

    finalize(&mem, &p).await;
    let run = mem.run();
    assert_eq!(
        run.status,
        GoalStatus::Stalled,
        "TRIGGER PRESENT: the run with no end record ends {:?}",
        run.status
    );
    assert_eq!(run.resume_mode, Some(ResumeMode::FollowUp));
    let reason = run.status_reason.clone().unwrap();
    assert!(reason.starts_with("no_end_record: "), "{reason}");
    assert_eq!(banned_claim_word(&reason), None, "{reason}");
    assert_eq!(
        mem.event_types()
            .iter()
            .filter(|t| *t == "delivery.ready")
            .count(),
        1,
        "the zip is still delivered"
    );
}

#[tokio::test]
async fn i1286_a_turn_error_with_no_space_left_puts_the_disk_in_the_label() {
    for error in [
        DISK_ERROR,
        "the checkout could not be committed: error: unable to write file (OS ERROR 28)",
        "write failed: NO SPACE LEFT ON DEVICE",
    ] {
        let mem = seeded(None);
        let p = plan(&mem, turn_without_records(Some(error))).await;
        let label = p["label"].as_str().unwrap();
        assert!(
            label.starts_with("Cline stopped: the harness ended the run (")
                && label.contains("disk"),
            "TRIGGER PRESENT: the label names no disk for {error:?}: {label}"
        );
        assert!(label.contains("no record of the files"), "{label}");
        assert_eq!(banned_claim_word(label), None, "{label}");
        // An Agent item from before the member is a microVM run: the detail names the larger disk of --compute instances.
        let detail = p["detail"].as_str().unwrap();
        assert!(detail.contains("--compute instances"), "{detail}");
        assert_eq!(p["noEndRecord"], json!(true), "{p}");
        assert_eq!(p["outcome"], json!("stopped_other"), "{p}");
        assert_eq!(
            DirectOutcome::StoppedOther.label_for(Some(detail)),
            label,
            "the label is built from the detail"
        );
    }
    // A run on Instances compute is told nothing about another machine.
    let mem = seeded(Some("instances"));
    let p = plan(&mem, turn_without_records(Some(DISK_ERROR))).await;
    assert!(p["label"].as_str().unwrap().contains("disk"), "{p}");
    assert!(
        !p["detail"]
            .as_str()
            .unwrap()
            .contains("--compute instances"),
        "{p}"
    );
}

#[tokio::test]
async fn i1286_a_turn_error_without_disk_words_keeps_the_b759_sentence() {
    let mem = seeded(None);
    let p = plan(
        &mem,
        turn_without_records(Some("summary.json was not uploaded: AccessDenied")),
    )
    .await;
    assert_eq!(p["label"], json!(NO_RECORD_LABEL), "{p}");
    assert!(
        p["detail"].as_str().unwrap().starts_with(NO_RECORD_HEAD),
        "{p}"
    );
    assert!(!p["detail"].as_str().unwrap().contains("disk"), "{p}");
    assert_eq!(p["noEndRecord"], json!(true), "{p}");
}

#[tokio::test]
async fn i1286_a_run_with_a_valid_summary_has_no_such_fact_and_ends_complete() {
    let mem = Mem::default();
    mem.seed(repo_target(), "Build the crate and run its tests", MODEL);
    mem.put_bundle();
    mem.put_summary(&summary(DirectOutcome::ReportedDone, Some("Done."), true));
    let p = plan(&mem, turn_output(true)).await;
    assert!(p.get("noEndRecord").is_none(), "{p}");
    assert_eq!(p["outcome"], json!("reported_done"), "{p}");
    finalize(&mem, &p).await;
    assert_eq!(mem.run().status, GoalStatus::Complete);
}

/// The time of a cancel the user recorded on the Run item.
const CANCEL_AT: &str = "2026-12-10T08:15:00Z";

#[tokio::test]
async fn d1286fix_a_cancel_on_the_run_item_wins_over_the_missing_end_record() {
    // The review of issue 1286: the Run item records the user's keep-the-work cancel, the slice loop ended for another reason (the
    // machine's loop state names none), and the last session sent its turn-complete without the end-of-run records. The cancel wins: the
    // plan holds no `noEndRecord`, so the run does not end `stalled` with `no_end_record`.
    let mem = seeded(None);
    let p = plan(&mem, turn_without_records(None)).await;
    assert_eq!(
        p["noEndRecord"],
        json!(true),
        "TRIGGER PRESENT: without a cancel the fact is set: {p}"
    );

    let mem = seeded(None);
    mem.set_cancel(CANCEL_AT);
    let p = plan(&mem, turn_without_records(None)).await;
    assert_ne!(
        p["endReason"],
        json!("cancelled"),
        "the loop state names no cancel: {p}"
    );
    assert!(
        p.get("noEndRecord").is_none(),
        "a recorded cancel wins over the missing end record: {p}"
    );
    assert_eq!(
        p["deliver"],
        json!(true),
        "the last saved copy is still delivered: {p}"
    );
    finalize(&mem, &p).await;
    let run = mem.run();
    let reason = run.status_reason.clone().unwrap_or_default();
    assert!(
        !reason.starts_with("no_end_record"),
        "{:?} {reason}",
        run.status
    );
    assert_ne!(run.status, GoalStatus::Stalled, "{reason}");
}

#[test]
fn i1286_run_stop_reads_the_typed_fact_and_a_recorded_cancel_keeps_its_end() {
    let base = json!({
        "deliver": true, "outcome": "stopped_other", "label": NO_RECORD_LABEL,
        "detail": format!("{NO_RECORD_HEAD}. The work is the last saved snapshot."), "plannedAtMs": 1,
    });
    // The words alone decide nothing: a plan without the fact (an older machine's) keeps `complete`.
    assert_eq!(run_stop(&planned(base.clone()), "Cline"), None);

    let mut with = base.clone();
    with["noEndRecord"] = json!(true);
    let stop = run_stop(&planned(with.clone()), "Cline").expect("TRIGGER PRESENT: no stop");
    assert_eq!(stop.status, GoalStatus::Stalled);
    assert_eq!(stop.mode, ResumeMode::FollowUp);
    assert!(
        stop.reason.starts_with("no_end_record: "),
        "{}",
        stop.reason
    );

    // A recorded cancel keeps its end.
    let mut cancelled = with.clone();
    cancelled["endReason"] = json!("cancelled");
    assert_eq!(run_stop(&planned(cancelled), "Cline"), None);
    // A run someone else ended keeps its status (finalize reads it).
    let mut ended = with.clone();
    ended["endReason"] = json!("run_ended");
    assert_eq!(run_stop(&planned(ended), "Cline"), None);
    // The fact comes before the loop's other ends: a run with no end record that also used its total time reads stalled.
    let mut timed = with.clone();
    timed["endReason"] = json!("total_time");
    let stop = run_stop(&planned(timed), "Cline").unwrap();
    assert_eq!(stop.status, GoalStatus::Stalled);
    assert!(
        stop.reason.starts_with("no_end_record: "),
        "{}",
        stop.reason
    );

    // The member is left out of the plan when false.
    let mut off = base.clone();
    off["noEndRecord"] = json!(false);
    assert!(
        serde_json::to_value(planned(off))
            .unwrap()
            .get("noEndRecord")
            .is_none(),
        "the member is left out when false"
    );
    assert_eq!(
        serde_json::to_value(planned(with)).unwrap()["noEndRecord"],
        json!(true)
    );
}
