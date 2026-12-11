//! Issue 1151: the run list of a run the model provider stopped. The `ham runs` line says the provider stopped it and ends with the
//! provider's text, `ham runs --json` carries the text as `providerDetail` (and keeps the phase word `delivered`, with `statusReason`
//! saying why), and the note of the terminal app's Runs screen shows the text for the selected run.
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

/// A made-up run id (the form of a real one, no real run).
const RUN: &str = "01K6A0000000000000000000S7";
const STOPPED: &str = "provider_error: the model provider stopped the run before Cline finished (its content filter blocked a response)";
const TEXT: &str = "engine error -32603: Internal error: Model returned no content because the response was blocked by a content filter. Retrying is unlikely to help - try rephrasing the request.";

fn summary_json(reason: Option<&str>) -> Value {
    let mut v = json!({
        "runId": RUN, "status": "stalled", "phase": "delivering", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-04T07:20:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test", "resumeMode": "follow_up",
    });
    if let Some(r) = reason {
        v["statusReason"] = json!(r);
    }
    v
}

fn row_of(reason: Option<&str>, detail: Option<&str>) -> RunRow {
    let summary: RunSummary = serde_json::from_value(summary_json(reason)).unwrap();
    let item = RunIndexItem {
        run_id: RUN.into(),
        created_at: "2026-12-04T07:20:00Z".into(),
        provider_detail: detail.map(str::to_string),
        ..RunIndexItem::default()
    };
    RunRow::new(summary, Some(&item))
}

#[test]
fn i1151_the_runs_line_says_the_provider_stopped_the_run_and_ends_with_its_text() {
    let line = runs_row_line(&row_of(Some(STOPPED), Some(TEXT)));
    assert!(line.starts_with(RUN), "{line}");
    assert!(
        line.contains("  stalled (provider stopped it; work so far saved)  "),
        "{line}"
    );
    assert!(
        line.ends_with(&format!("  provider detail: {TEXT}")),
        "{line}"
    );
}

#[test]
fn i1151_the_json_row_carries_the_providers_text_and_keeps_the_phase_word() {
    let v = run_json(&row_of(Some(STOPPED), Some(TEXT)));
    assert_eq!(v["providerDetail"], TEXT);
    assert_eq!(v["phase"], "delivered");
    assert_eq!(v["statusReason"], STOPPED);
}

#[test]
fn i1151_a_row_without_the_text_keeps_its_line() {
    let line = runs_row_line(&row_of(
        Some("session_lost: the session stopped answering before it finished"),
        None,
    ));
    assert!(line.contains("  stalled (delivered)  "), "{line}");
    assert!(!line.contains("provider detail"), "{line}");
    assert!(
        run_json(&row_of(None, None))
            .get("providerDetail")
            .is_none()
    );
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn i1151_the_runs_screen_says_the_provider_stopped_the_run_and_shows_its_text() {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    let runs: Vec<RunSummary> = vec![serde_json::from_value(summary_json(Some(STOPPED))).unwrap()];
    let entry = IndexEntry {
        run_id: RUN.into(),
        title: Some("Repair the parser".into()),
        model: None,
        name: None,
        name_source: None,
        tags: None,
        provider_detail: Some(TEXT.into()),
        tags_from_parent: Vec::new(),
    };
    app.update(Msg::RunsIndexed(Ok(IndexedRead {
        read: RunsRead::All(runs),
        index: vec![entry],
    })));
    let shown = screen(&app, 400, 30);
    let row = shown
        .lines()
        .find(|l| l.contains("Repair the parser"))
        .unwrap_or_default();
    assert!(
        row.contains(" by provider "),
        "the phase cell holds the whole word: {shown}"
    );
    let text = flat(&shown);
    assert!(
        text.contains(&format!("provider detail: {}", flat(TEXT))),
        "{text}"
    );
}

fn harness_event(
    seq: u64,
    event_type: harness_protocol::envelope::EventType,
    value: Value,
) -> harness_protocol::envelope::Envelope {
    harness_protocol::envelope::Envelope {
        schema_version: harness_protocol::envelope::SCHEMA_VERSION,
        event_id: format!("01K6A00000000000000000{seq:04}"),
        run_id: chatfx::RUN.into(),
        task_id: None,
        agent_id: None,
        seq,
        ts: T0.into(),
        event_type,
        authority: harness_protocol::envelope::Authority::Harness,
        payload: harness_protocol::envelope::Payload::Inline { value },
    }
}

#[test]
fn i1151_the_run_screen_of_a_run_the_provider_stopped_says_so() {
    use harness_protocol::envelope::EventType;
    let mut events = base_events();
    events.extend([
        harness_event(20, EventType::GoalStatus, json!({"status": "stalled", "phase": "delivering"})),
        harness_event(
            21,
            EventType::DeliveryReady,
            json!({"artifactId": "01M5A2R7K3C9XJ4D8E6F0000AA", "sha256": "ab".repeat(32), "sizeBytes": 1234}),
        ),
        harness_event(
            22,
            EventType::RunCompleted,
            json!({"status": "stalled", "outcome": "stopped_provider_error", "label": "Cline stopped: the model provider failed", "detail": TEXT}),
        ),
    ]);
    let mut app = ready(events);
    let before = flat(&screen(&app, 160, 40));
    assert!(
        !before.contains("stalled (by provider)"),
        "the reason comes with the detail: {before}"
    );
    let detail: harness_protocol::api::v1::RunDetail = serde_json::from_value(json!({
        "summary": {"runId": chatfx::RUN, "status": "stalled", "phase": "delivering", "target": {"mode": "s3-only"},
                    "createdAt": "2026-10-16T08:15:00Z", "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/A/b",
                    "statusReason": STOPPED, "resumeMode": "follow_up"},
        "objective": "Repair the parser", "tokensUsed": 0, "costUsd": 0.0
    }))
    .unwrap();
    app.update(Msg::Detail(Ok(Box::new(detail))));
    let text = flat(&screen(&app, 160, 40));
    assert!(text.contains("stalled (by provider)"), "{text}");
    // A later event makes the screen build its view again: the reason of the detail stays.
    feed(
        &mut app,
        vec![harness_event(
            23,
            EventType::GoalStatus,
            json!({"status": "stalled", "phase": "delivering"}),
        )],
    );
    let again = flat(&screen(&app, 160, 40));
    assert!(again.contains("stalled (by provider)"), "{again}");
}

/// Issue 1151: a Runs list narrowed by a filter keeps the provider's text of the selected run in its note, after the filter's own words.
#[test]
fn i1151_a_filtered_runs_list_shows_the_providers_text_in_its_note() {
    use crossterm::event::KeyCode;
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    let runs: Vec<RunSummary> = vec![serde_json::from_value(summary_json(Some(STOPPED))).unwrap()];
    let entry = IndexEntry {
        run_id: RUN.into(),
        title: Some("Repair the parser".into()),
        model: None,
        name: None,
        name_source: None,
        tags: None,
        provider_detail: Some(TEXT.into()),
        tags_from_parent: Vec::new(),
    };
    app.update(Msg::RunsIndexed(Ok(IndexedRead {
        read: RunsRead::All(runs),
        index: vec![entry],
    })));
    let mut clock = Clock::new();
    press(&mut app, &mut clock, KeyCode::Char('/'), 10);
    for c in "parser".chars() {
        press(&mut app, &mut clock, KeyCode::Char(c), 50);
    }
    enter(&mut app, &mut clock, 10);
    let text = flat(&screen(&app, 400, 30));
    // The note is the filter's: it quotes the words that narrow the list.
    assert!(text.contains("match \"parser\""), "{text}");
    assert!(
        text.contains(&format!("provider detail: {}", flat(TEXT))),
        "{text}"
    );
}

#[test]
fn i1151_a_narrow_runs_screen_names_the_hidden_phase_of_such_a_run() {
    // A short reason of the same code, so that the note's line holds the hidden columns at 120 columns, where the table has no phase.
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    let runs: Vec<RunSummary> = vec![
        serde_json::from_value(summary_json(Some(
            "provider_error: the model provider stopped the run",
        )))
        .unwrap(),
    ];
    let entry = IndexEntry {
        run_id: RUN.into(),
        title: Some("Repair the parser".into()),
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
    let text = flat(&screen(&app, 120, 30));
    assert!(text.contains("phase by provider"), "{text}");
}
