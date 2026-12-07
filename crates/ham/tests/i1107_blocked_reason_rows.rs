//! Issue 1107: the run listings say why a paused, stalled or blocked run stopped. The `ham runs` line ends with `<status>: <sentence>`,
//! the sentence of the service's `statusReason` (`code: sentence`), and the note of the terminal app's Runs screen says the same for the
//! selected run. A run without the member (an older stage, every other status) shows nothing new.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;

use chatfx::*;
use ham::cli::runs_line;
use ham::tui::{App, DirectSettings, Msg};
use harness_protocol::api::v1::RunSummary;
use serde_json::{Value, json};

const RUN: &str = "01K6A0000000000000000000S7";
const BLOCKED_WHY: &str = "blocked: the session ended before any work was saved (no heartbeat for 600 s). The run has no snapshot to download.";

fn row(status: &str, extra: Value) -> Value {
    let mut v = json!({
        "runId": RUN, "status": status, "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-02T23:10:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test"
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

fn summary(status: &str, extra: Value) -> RunSummary {
    serde_json::from_value(row(status, extra)).unwrap()
}

#[test]
fn i1107_the_runs_line_of_a_blocked_run_ends_with_its_reason() {
    let line = runs_line(&summary(
        "blocked",
        json!({"statusReason": BLOCKED_WHY, "resumeMode": "none"}),
    ));
    assert!(
        line.ends_with("  blocked: the session ended before any work was saved (no heartbeat for 600 s). The run has no snapshot to download."),
        "{line}"
    );
    assert!(
        line.starts_with(RUN),
        "the id stays the first field: {line}"
    );
}

#[test]
fn i1107_the_runs_line_of_a_paused_or_stalled_run_ends_with_the_sentence_of_its_reason() {
    let line = runs_line(&summary(
        "stalled",
        json!({"statusReason": "session_lost: the session stopped answering before it finished", "resumeMode": "follow_up"}),
    ));
    assert!(
        line.ends_with("  stalled: the session stopped answering before it finished"),
        "{line}"
    );
    let line = runs_line(&summary(
        "paused",
        json!({"statusReason": "total_time: the run used the total time it was given", "resumeMode": "follow_up"}),
    ));
    assert!(
        line.ends_with("  paused: the run used the total time it was given"),
        "{line}"
    );
}

#[test]
fn i1107_a_run_without_a_stored_reason_keeps_its_line() {
    // A blocked run of an older stage, and an active run, carry no reason: their lines are what they were.
    for status in ["blocked", "active", "complete"] {
        let line = runs_line(&summary(status, json!({})));
        assert_eq!(
            line,
            format!("{RUN}  {status} (green)  s3-only  2026-12-02T23:10:00Z"),
            "{status}"
        );
    }
    // A reason on a status that the contract gives none is not shown.
    let line = runs_line(&summary(
        "complete",
        json!({"statusReason": "x: should not show"}),
    ));
    assert!(!line.contains("should not show"), "{line}");
}

#[test]
fn i1107_the_reason_is_cleaned_like_every_text_of_the_service() {
    let line = runs_line(&summary(
        "blocked",
        json!({"statusReason": "blocked: a \u{1b}[31mred\u{1b}[0m word\nand a second line"}),
    ));
    assert!(!line.contains('\u{1b}'), "{line:?}");
    assert!(!line.contains('\n'), "{line:?}");
    assert!(line.contains("  blocked: a "), "{line}");
}

fn runs_app(runs: Vec<Value>) -> App {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    let runs: Vec<RunSummary> = serde_json::from_value(Value::Array(runs)).unwrap();
    app.update(Msg::Runs(Ok(runs)));
    app
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn i1107_the_note_of_the_runs_screen_says_why_the_selected_blocked_run_is_blocked() {
    let app = runs_app(vec![row(
        "blocked",
        json!({"statusReason": "blocked: the session ended before any work was saved (no heartbeat for 600 s)", "resumeMode": "none"}),
    )]);
    let text = flat(&screen(&app, 200, 30));
    assert!(
        text.contains(
            "blocked: the session ended before any work was saved (no heartbeat for 600 s)"
        ),
        "{text}"
    );
    assert!(
        !text.contains("to resume (R)"),
        "a blocked run is not resumed: {text}"
    );
}
