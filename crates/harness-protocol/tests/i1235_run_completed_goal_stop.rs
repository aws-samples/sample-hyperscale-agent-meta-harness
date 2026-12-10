//! Issue 1235 (protocol 1.82.0): `run.completed` names the goal loop's stop.
//!
//! One thing changed on the wire: `RunCompletedPayload` takes the optional member `goalStop` (`DirectGoalStop`: `rule` and, when the
//! tree was counted, `workFiles`), written by run-session from the stop the summary recorded. A run the goal loop did not stop leaves it
//! out, so its event is byte for byte one of 1.81.0, and an event written before the member reads as none.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::export::all_schemas;
use harness_protocol::orchestration::RunCompletedPayload;
use serde_json::{Value, json};

const LABEL: &str = "Cline stopped: the harness ended the run (5 rounds in a row changed no file)";

fn completed() -> Value {
    json!({"status": "complete", "outcome": "stopped_other", "label": LABEL,
           "detail": "The harness ended the run: 5 rounds in a row changed no file. Rule: no-progress."})
}

#[test]
fn i1235_run_completed_carries_the_goal_stop() {
    let mut v = completed();
    v["goalStop"] = json!({"rule": "no-progress", "workFiles": 60});
    let e: RunCompletedPayload = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&e).unwrap(),
        v,
        "TRIGGER PRESENT: run.completed drops goalStop"
    );
}

#[test]
fn i1235_an_event_without_the_stop_is_the_event_of_1_81_0() {
    let e: RunCompletedPayload = serde_json::from_value(completed()).unwrap();
    assert_eq!(serde_json::to_value(&e).unwrap(), completed());
}

#[test]
fn i1235_the_orchestration_schema_names_the_member() {
    let (_, schema) = all_schemas()
        .into_iter()
        .find(|(n, _)| *n == "orchestration.schema.json")
        .unwrap();
    let text = schema.to_string();
    let at = text.find("\"RunCompletedPayload\"").unwrap();
    assert!(
        text[at..].contains("\"goalStop\""),
        "RunCompletedPayload has no goalStop"
    );
}

#[test]
fn i1235_the_protocol_is_1_83_0() {
    assert_eq!(PROTOCOL_VERSION, "1.83.0");
}
