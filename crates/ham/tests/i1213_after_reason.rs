//! Issue 1213: a run queued with `--after` whose named run delivered without the outcome that its engine reported done ends blocked and
//! never starts; the service keeps its reason on the Run item (`statusReason`, `blocked: did not start: run <id> ended with the outcome
//! <label>`). The reason reaches `ham runs` (the line says that the run did not start, what it waited for and why), `ham runs --json`
//! (`statusReason`, beside `startWhen`) and the note of the terminal app's Runs screen, as the other reasons of a blocked run do.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;

use chatfx::*;
use ham::cli::{run_json, runs_row_line};
use ham::tui::{App, DirectSettings, Msg};
use ham_core::run_index::{RunIndexItem, RunRow};
use ham_core::runfilter::{IndexEntry, IndexedRead, RunsRead};
use harness_protocol::api::v1::RunSummary;
use serde_json::{Value, json};

/// Made-up run ids (the form of a real one, no real run): the held run and the run it waited for.
const RUN: &str = "01K6A0000000000000000000S7";
const BEFORE: &str = "01K6A0000000000000000000S8";
const WHY: &str = "did not start: run 01K6A0000000000000000000S8 ended with the outcome Cline stopped: the harness ended the run (Cline ended 2 rounds in a row with the same last line)";

fn summary_json() -> Value {
    json!({
        "runId": RUN, "status": "blocked", "phase": "planning", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-04T07:20:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test",
        "startWhen": {"afterRun": BEFORE}, "statusReason": format!("blocked: {WHY}"), "resumeMode": "none",
    })
}

fn row() -> RunRow {
    let summary: RunSummary = serde_json::from_value(summary_json()).unwrap();
    let item = RunIndexItem {
        run_id: RUN.into(),
        created_at: "2026-12-04T07:20:00Z".into(),
        outcome: Some("Cline did not start".into()),
        ..RunIndexItem::default()
    };
    RunRow::new(summary, Some(&item))
}

#[test]
fn i1213_the_runs_line_says_why_a_run_after_a_run_that_did_not_report_done_never_started() {
    let line = runs_row_line(&row());
    assert!(line.starts_with(RUN), "{line}");
    assert!(
        line.contains(&format!(" \u{b7} did not start (waited for run {BEFORE})")),
        "{line}"
    );
    assert!(line.contains(&format!("  blocked: {WHY}")), "{line}");
}

#[test]
fn i1213_the_json_row_carries_the_reason_and_the_condition() {
    let v = run_json(&row());
    assert_eq!(v["status"], "blocked");
    assert_eq!(v["statusReason"], format!("blocked: {WHY}"));
    assert_eq!(v["startWhen"], json!({"afterRun": BEFORE}));
    assert_eq!(v["outcome"], "Cline did not start");
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn i1213_the_runs_screen_says_why_the_selected_run_never_started() {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    let runs: Vec<RunSummary> = vec![serde_json::from_value(summary_json()).unwrap()];
    let entry = IndexEntry {
        run_id: RUN.into(),
        title: Some("Write the release notes".into()),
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
    let text = flat(&screen(&app, 400, 30));
    assert!(text.contains(&format!("blocked: {}", flat(WHY))), "{text}");
}
