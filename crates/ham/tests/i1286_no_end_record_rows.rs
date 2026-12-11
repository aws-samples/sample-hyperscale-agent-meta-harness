//! Issue 1286: the run list of a run whose last session sent no record of the files it saved at its end. It is `stalled` with the reason
//! code `no_end_record`. The `ham runs` line never says `delivered`; it says the work so far is in the zip and `ham pull --snapshot`.
//! `ham runs --json` keeps the phase word `delivered` and its `statusReason` names the code (the rule of issue 1151), and the Runs screen
//! of the terminal app shows `no record` in the phase cell.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;

use chatfx::*;
use ham::cli::{run_json, runs_row_line};
use ham::tui::{App, DirectSettings, Msg};
use ham_core::run_index::RunRow;
use ham_core::runfilter::{IndexEntry, IndexedRead, RunsRead};
use harness_protocol::api::v1::RunSummary;
use serde_json::{Value, json};

/// A made-up run id (the form of a real one, no real run).
const RUN: &str = "01K6A0000000000000000000T8";
const NO_RECORD: &str = "no_end_record: the session sent no record of the files it saved at its end, so the run delivers its last saved copy";

fn summary_json(reason: Option<&str>) -> Value {
    let mut v = json!({
        "runId": RUN, "status": "stalled", "phase": "delivering", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-09T20:03:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test", "resumeMode": "follow_up",
    });
    if let Some(r) = reason {
        v["statusReason"] = json!(r);
    }
    v
}

fn row_of(reason: Option<&str>) -> RunRow {
    let summary: RunSummary = serde_json::from_value(summary_json(reason)).unwrap();
    RunRow::new(summary, None)
}

#[test]
fn i1286_the_runs_line_of_a_run_with_no_end_record_never_says_delivered() {
    let line = runs_row_line(&row_of(Some(NO_RECORD)));
    assert!(line.starts_with(RUN), "{line}");
    assert!(
        line.contains(
            "  stalled (no end record; work so far in the zip and ham pull --snapshot)  "
        ),
        "TRIGGER PRESENT: {line}"
    );
    assert!(!line.contains("delivered"), "{line}");
}

#[test]
fn i1286_the_json_row_keeps_the_phase_word_and_names_the_code() {
    let v = run_json(&row_of(Some(NO_RECORD)));
    assert_eq!(v["status"], "stalled");
    assert_eq!(v["phase"], "delivered");
    assert_eq!(v["statusReason"], NO_RECORD);
}

#[test]
fn i1286_a_session_lost_row_keeps_its_line() {
    let line = runs_row_line(&row_of(Some(
        "session_lost: the session stopped answering before it finished",
    )));
    assert!(line.contains("  stalled (delivered)  "), "{line}");
}

#[test]
fn i1286_the_runs_screen_shows_no_record_in_the_phase_cell() {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    let runs: Vec<RunSummary> =
        vec![serde_json::from_value(summary_json(Some(NO_RECORD))).unwrap()];
    let entry = IndexEntry {
        run_id: RUN.into(),
        title: Some("Build the crate".into()),
        model: None,
        name: None,
        name_source: None,
        tags: None,
        provider_detail: None,
        tags_from_parent: Vec::new(),
    };
    app.update(Msg::RunsIndexed(Ok(IndexedRead {
        read: RunsRead::All(runs),
        index: vec![entry],
    })));
    let shown = screen(&app, 400, 30);
    let row = shown
        .lines()
        .find(|l| l.contains("Build the crate"))
        .unwrap_or_default();
    assert!(
        row.contains(" no record "),
        "TRIGGER PRESENT: the phase cell holds the whole word: {shown}"
    );
    assert!(!row.contains("delivering"), "{row}");
}
