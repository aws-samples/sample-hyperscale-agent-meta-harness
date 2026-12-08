//! Issue 1182: every field that the collector copies from the engine into an event passes the run's secret filter. A tool call id is
//! the engine's text: a session value in it, in plain text or in base64, is hidden in `tool.summary`, in the `turn.progress` of a
//! call update and in `permission.requested`, as a title is. The stand-in value is made at run time from ordinary words and the
//! process id; it is no secret.
#![allow(clippy::unwrap_used)]

use agentd::acp::AcpHandler;
use agentd::direct::collector::DirectCollector;
use agentd::events::EventRecorder;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use harness_protocol::envelope::{EventType, Payload};
use serde_json::{Value, json};

/// A stand-in session value made now: ordinary words and the process id.
fn stand_in() -> String {
    format!("harbor-lantern-{}-meadow", std::process::id())
}

fn update(u: Value) -> Value {
    json!({"sessionId": "s1", "update": u})
}

fn events(rec: &EventRecorder) -> Vec<(EventType, Value)> {
    rec.drain()
        .into_iter()
        .map(|e| match e.payload {
            Payload::Inline { value } => (e.event_type, value),
            other => panic!("not inline: {other:?}"),
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn i1182_a_session_value_in_a_tool_call_id_is_hidden_in_plain_text_and_in_base64() {
    let value = stand_in();
    let encoded = STANDARD.encode(value.as_bytes());
    let id = format!("call-{value}-{encoded}");
    let rec = EventRecorder::new("run-1", "direct");
    let mut c = DirectCollector::new(rec.clone()).with_secrets(vec![value.clone()]);
    c.on_notification(
        "session/update",
        &update(json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "Run tests", "kind": "execute", "status": "pending"})),
    );
    c.on_notification(
        "session/update",
        &update(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed"}),
        ),
    );
    let asked = c.on_request(
        "session/request_permission",
        &json!({"toolCall": {"toolCallId": id, "title": "Edit a file"}, "options": [{"kind": "allow_once", "optionId": "yes"}]}),
    );
    assert!(asked.is_ok());
    // The collector still counts the call by the engine's own id: the call that started is the call that ended.
    assert_eq!(c.attempt_facts().tool_calls, 1);
    assert_eq!(c.attempt_facts().completed, 1);

    let all = events(&rec);
    let text = serde_json::to_string(&all).unwrap();
    assert!(
        !text.contains(&value),
        "the plain value reached an event: {text}"
    );
    assert!(
        !text.contains(&encoded),
        "the base64 form reached an event: {text}"
    );
    let want = "call-<redacted>-<redacted>";
    let summary = all
        .iter()
        .find(|(t, _)| *t == EventType::ToolSummary)
        .expect("a tool.summary");
    assert_eq!(summary.1["toolCallId"], want, "{text}");
    let progress = all
        .iter()
        .find(|(t, v)| *t == EventType::TurnProgress && v.get("status").is_some())
        .expect("the turn.progress of the call update");
    assert_eq!(progress.1["toolCallId"], want, "{text}");
    let permission = all
        .iter()
        .find(|(t, _)| *t == EventType::PermissionRequested)
        .expect("a permission.requested");
    assert_eq!(permission.1["toolCallId"], want, "{text}");
}

#[tokio::test(start_paused = true)]
async fn i1182_a_session_value_in_the_kind_or_status_the_engine_sent_is_hidden_too() {
    let value = stand_in();
    let encoded = STANDARD.encode(value.as_bytes());
    let rec = EventRecorder::new("run-1", "direct");
    let mut c = DirectCollector::new(rec.clone()).with_secrets(vec![value.clone()]);
    c.on_notification(
        "session/update",
        &update(json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run", "kind": format!("kind {value}"), "status": format!("pending {encoded}")})),
    );
    c.on_notification(
        "session/update",
        &update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": format!("done {value}")})),
    );
    let text = serde_json::to_string(&events(&rec)).unwrap();
    assert!(!text.contains(&value), "{text}");
    assert!(!text.contains(&encoded), "{text}");
    assert!(text.contains("kind <redacted>"), "{text}");
    assert!(text.contains("pending <redacted>"), "{text}");
    assert!(text.contains("done <redacted>"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn i1182_a_tool_call_id_that_is_no_text_is_recorded_as_the_engine_sent_it() {
    // A number holds no text the engine chose: it goes into the events as it came, and a field the engine left out stays null.
    let rec = EventRecorder::new("run-1", "direct");
    let mut c = DirectCollector::new(rec.clone()).with_secrets(vec![stand_in()]);
    c.on_notification(
        "session/update",
        &update(json!({"sessionUpdate": "tool_call", "toolCallId": 7, "title": "Run"})),
    );
    let all = events(&rec);
    let summary = &all
        .iter()
        .find(|(t, _)| *t == EventType::ToolSummary)
        .unwrap()
        .1;
    assert_eq!(summary["toolCallId"], 7);
    assert_eq!(summary["kind"], Value::Null);
    assert_eq!(summary["status"], Value::Null);
}
