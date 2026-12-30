//! Issue 1220: a run the stage holds (`--start-at`, `--after`, or a start queued behind the stage's update) is `active` with the phase it
//! was stored with, `planning`, so `ham runs` read `active (planning)` and `ham runs --json` `"phase": "planning"`, the same as a run that
//! has started planning; only the trailer and `startWhen` said that it waits. An active run that carries `startWhen` or `updateWaitSince`
//! now reads the phase `held`, on the line and in the JSON; the status stays `active` (exit code 10 and scripts that filter active runs
//! read it), the trailer still names what it waits for and the JSON keeps `startWhen`. A run that ended without starting keeps its phase.
#![allow(clippy::unwrap_used)]

use ham::cli::{run_json, runs_line, runs_row_line};
use ham_core::run_index::RunRow;
use harness_protocol::api::v1::RunSummary;
use serde_json::{Value, json};

/// Made-up run ids (the form of a real one, no real run): the held run and the run it waits for.
const RUN: &str = "01K6A0000000000000000000S7";
const BEFORE: &str = "01K6A0000000000000000000S8";

fn summary(status: &str, extra: Value) -> RunSummary {
    let mut v = json!({
        "runId": RUN, "status": status, "phase": "planning", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-08T19:40:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test",
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

fn row(status: &str, extra: Value) -> RunRow {
    RunRow::new(summary(status, extra), None)
}

#[test]
fn i1220_a_run_held_after_another_run_reads_held_on_its_runs_line_and_keeps_the_trailer() {
    let line = runs_line(&summary(
        "active",
        json!({"startWhen": {"afterRun": BEFORE}}),
    ));
    assert!(
        line.starts_with(&format!(
            "{RUN}  active (held) \u{b7} waits to start when run {BEFORE} delivers  s3-only"
        )),
        "{line}"
    );
    assert!(!line.contains("planning"), "{line}");
    let line = runs_row_line(&row("active", json!({"startWhen": {"afterRun": BEFORE}})));
    assert!(line.contains("active (held)"), "{line}");
}

#[test]
fn i1220_a_run_held_for_a_time_or_for_the_update_reads_held() {
    let line = runs_line(&summary(
        "active",
        json!({"startWhen": {"at": "2027-01-05T09:00:00Z"}}),
    ));
    assert!(
        line.contains("active (held) \u{b7} waits to start at 2027-01-05T09:00:00Z"),
        "{line}"
    );
    let line = runs_line(&summary(
        "active",
        json!({"updateWaitSince": "2026-12-05T16:01:00Z"}),
    ));
    assert!(
        line.contains(
            "active (held) \u{b7} waits for the stage's update (since 2026-12-05T16:01:00Z)"
        ),
        "{line}"
    );
}

#[test]
fn i1220_the_json_row_of_a_held_run_reads_held_and_keeps_the_status_and_the_condition() {
    let v = run_json(&row("active", json!({"startWhen": {"afterRun": BEFORE}})));
    assert_eq!(v["phase"], "held", "{v}");
    assert_eq!(v["status"], "active", "{v}");
    assert_eq!(v["startWhen"], json!({"afterRun": BEFORE}), "{v}");
    let v = run_json(&row(
        "active",
        json!({"updateWaitSince": "2026-12-05T16:01:00Z"}),
    ));
    assert_eq!(v["phase"], "held", "{v}");
    assert_eq!(v["status"], "active", "{v}");
    assert_eq!(v["updateWaitSince"], "2026-12-05T16:01:00Z", "{v}");
}

#[test]
fn i1220_a_started_run_keeps_its_phase_and_a_blocked_one_that_never_started_says_so() {
    let line = runs_line(&summary("active", json!({})));
    assert!(line.contains("active (planning)"), "{line}");
    assert_eq!(run_json(&row("active", json!({})))["phase"], "planning");
    // Issue 1504: blocked in the phase of its creation is a run that did not start; a cancelled one keeps its stored phase.
    for (status, phase) in [("blocked", "did not start"), ("cleared", "planning")] {
        let extra = json!({"startWhen": {"afterRun": BEFORE}});
        let line = runs_line(&summary(status, extra.clone()));
        assert!(
            line.contains(&format!(
                "{status} ({phase}) \u{b7} did not start (waited for run {BEFORE})"
            )),
            "{line}"
        );
        let v = run_json(&row(status, extra));
        assert_eq!(v["phase"], phase, "{v}");
        assert_eq!(v["startWhen"], json!({"afterRun": BEFORE}), "{v}");
    }
}
