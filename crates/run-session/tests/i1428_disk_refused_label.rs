//! Issue 1428: a run whose last session sent no end record because the session's disk refused writes (the root volume went read-only with
//! space left: `Read-only file system (os error 30)`, `Input/output error (os error 5)`) names the disk in its label, as a run whose disk had
//! no space left does since issue 1286, and a microVM run is told of the larger disk of `--compute instances`. agentd's own disk-stop
//! sentences (`agentd::direct::disk::TITLE` and its kin) name the disk too. A refused write reads "refused writes"; no space left keeps the
//! sentence of issue 1286 word for word. The new codes count as whole words: `os error 50` names no disk. The outcome stays `stopped_other`,
//! the plan carries `noEndRecord`, and the last saved copy is delivered.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{DirectOutcome, banned_claim_word};
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const RUN_A_ERROR: &str = "agentd could not write summary.json: Read-only file system (os error 30); bundle: workspace I/O: Read-only file system (os error 30)";
const RUN_B_ERROR: &str = "write: summary.json: Read-only file system (os error 30); final copy: snapshot: Read-only file system (os error 30); bundle: workspace I/O: Read-only file system (os error 30)";
/// agentd's disk stop of run A (`TITLE_READ_ONLY` with its numbers).
const RUN_A_STOP: &str = "The session disk is read-only or full, workspace 181 MiB against a stop mark of 960 MiB, root 97 MiB free";
/// agentd's disk stop of run B (`TITLE` with its numbers).
const RUN_B_STOP: &str = "The session disk is full, workspace 182 MiB against a stop mark of 960 MiB, root 507 MiB free.";
/// An I/O error in the system's words.
const IO_ERROR: &str = "Input/output error (os error 5)";

/// The label, which a turn with no disk words keeps.
const NO_RECORD_LABEL: &str = "Cline stopped: the harness ended the run (the session sent no record of the files it saved at its end)";
/// The label of issue 1286, which a turn whose error says no space was left keeps.
const FULL_LABEL: &str = "Cline stopped: the harness ended the run (the session sent no record of the files it saved at its end, and its error says the session's disk was full)";
/// The label of a turn whose error says the disk refused writes.
const REFUSED_LABEL: &str = "Cline stopped: the harness ended the run (the session sent no record of the files it saved at its end, and its error says the session's disk refused writes)";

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

/// The turn-complete of a session that sent no output records, with `error`.
fn turn_without_records(error: &str) -> Value {
    let mut turn = turn_output(true);
    turn["error"] = json!(error);
    turn
}

async fn plan(mem: &Mem, error: &str) -> Value {
    call(
        mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": turn_without_records(error), "failure": {}}}),
    )
    .await
    .unwrap()
}

/// The plan of `error` for each machine: the label is `want`, and only a microVM run (or an Agent item with no machine) is told of the
/// larger disk.
async fn assert_disk_label(error: &str, want: &str) {
    for compute in [None, Some("microvm"), Some("instances")] {
        let mem = seeded(compute);
        let p = plan(&mem, error).await;
        let label = p["label"].as_str().unwrap();
        assert!(
            label.starts_with("Cline stopped: the harness ended the run (")
                && label.contains("disk"),
            "TRIGGER PRESENT: the label names no disk for {error:?} on {compute:?}: {label}"
        );
        assert_eq!(label, want, "{error:?} on {compute:?}");
        assert_eq!(banned_claim_word(label), None, "{label}");
        let detail = p["detail"].as_str().unwrap();
        assert_eq!(
            detail.contains("--compute instances"),
            compute != Some("instances"),
            "the larger-disk hint for {error:?} on {compute:?}: {detail}"
        );
        assert_eq!(banned_claim_word(detail), None, "{detail}");
        assert_eq!(
            DirectOutcome::StoppedOther.label_for(Some(detail)),
            label,
            "the label is built from the detail"
        );
        assert_eq!(p["noEndRecord"], json!(true), "{p}");
        assert_eq!(p["outcome"], json!("stopped_other"), "{p}");
        assert_eq!(
            p["deliver"],
            json!(true),
            "the last saved copy is delivered: {p}"
        );
        assert_eq!(p["headSource"], json!("snapshot"), "{p}");
    }
}

/// The plan of `error` keeps the sentence on every machine.
async fn assert_no_disk(error: &str) {
    for compute in [None, Some("microvm"), Some("instances")] {
        let mem = seeded(compute);
        let p = plan(&mem, error).await;
        assert_eq!(p["label"], json!(NO_RECORD_LABEL), "{error:?}: {p}");
        let detail = p["detail"].as_str().unwrap();
        assert!(
            !detail.contains("disk"),
            "{error:?} names no disk: {detail}"
        );
        assert_eq!(p["noEndRecord"], json!(true), "{p}");
        assert_eq!(p["outcome"], json!("stopped_other"), "{p}");
    }
}

#[tokio::test]
async fn i1428_the_turn_error_of_run_a_names_the_disk_that_refused_writes() {
    assert_disk_label(RUN_A_ERROR, REFUSED_LABEL).await;
}

#[tokio::test]
async fn i1428_the_turn_error_of_run_b_names_the_disk_that_refused_writes() {
    assert_disk_label(RUN_B_ERROR, REFUSED_LABEL).await;
}

#[tokio::test]
async fn i1428_an_input_output_error_names_the_disk_that_refused_writes() {
    for error in [
        IO_ERROR,
        "write failed: INPUT/OUTPUT ERROR",
        "write failed: OS ERROR 5",
        "write failed (EIO)",
        "read-only file system",
        "the mount says EROFS",
    ] {
        assert_disk_label(error, REFUSED_LABEL).await;
    }
}

#[tokio::test]
async fn i1428_the_read_only_disk_stops_of_agentd_name_the_disk_that_refused_writes() {
    assert_disk_label(RUN_A_STOP, REFUSED_LABEL).await;
    assert_disk_label(agentd::direct::disk::TITLE_READ_ONLY, REFUSED_LABEL).await;
    assert_disk_label(
        &agentd::direct::disk::TITLE_STORAGE_REFUSED.to_uppercase(),
        REFUSED_LABEL,
    )
    .await;
}

#[tokio::test]
async fn i1428_the_full_disk_stops_of_agentd_keep_the_sentence_of_issue_1286() {
    assert_disk_label(RUN_B_STOP, FULL_LABEL).await;
    assert_disk_label(agentd::direct::disk::TITLE, FULL_LABEL).await;
    assert_disk_label(agentd::direct::disk::TITLE_ENGINE_NO_SPACE, FULL_LABEL).await;
    assert_disk_label("the copy failed: ENOSPC", FULL_LABEL).await;
}

#[tokio::test]
async fn i1428_an_error_that_names_no_space_and_a_refused_write_is_a_full_disk() {
    // As agentd's `signal_of` decides: a mount that is read-only because it is full is full.
    for error in [
        "bundle: No space left on device (os error 28); write: summary.json: Read-only file system (os error 30)",
        "Input/output error (os error 5); then os error 28",
    ] {
        assert_disk_label(error, FULL_LABEL).await;
    }
}

#[tokio::test]
async fn i1428_other_error_codes_and_the_engine_fault_name_no_disk() {
    for error in [
        "summary.json was not uploaded: os error 50",
        "summary.json was not uploaded: os error 500",
        "the request failed: os error 5_1",
        "the eiomap tool failed",
        // A code stands as a whole word on its left too: `eio` is not in `rodeio`.
        "the crate rodeio failed to build",
        // As agentd's `signal_of` reads its codes: `os error 28` is not in `os error 280`.
        "the request failed: os error 280",
        agentd::direct::disk::TITLE_ENGINE_FAULT,
    ] {
        assert_no_disk(error).await;
    }
}
