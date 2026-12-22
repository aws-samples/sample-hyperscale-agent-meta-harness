//! Issue 1489: `DirectCollector::final_is_closing`, read alone. The final message is closing text only when the engine wrote text after its
//! last tool call: the cleaned text since that call is not blank. Words before the last tool call never count, and a suffix of blanks or
//! control characters is not closing text (the stage-loop tests cannot tell the cleaning apart, because such a suffix also leaves the final
//! message blank; this test can).
#![allow(clippy::unwrap_used)]

use agentd::acp::AcpHandler;
use agentd::direct::collector::DirectCollector;
use agentd::events::EventRecorder;
use serde_json::{Value, json};

fn chunk(text: &str) -> Value {
    json!({"sessionId": "s1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}})
}

fn tool_call(id: &str) -> Value {
    json!({"sessionId": "s1", "update": {"sessionUpdate": "tool_call", "toolCallId": id, "title": "Read README.md", "kind": "read", "status": "pending"}})
}

fn tool_done(id: &str) -> Value {
    json!({"sessionId": "s1", "update": {"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed"}})
}

/// A collector fed `notes`, one tool call with its end, then `after`.
fn fed(notes: &str, after: &[&str]) -> DirectCollector {
    let mut c = DirectCollector::new(EventRecorder::new("run-1", "direct"));
    c.on_notification("session/update", &chunk(notes));
    c.on_notification("session/update", &tool_call("t1"));
    c.on_notification("session/update", &tool_done("t1"));
    for t in after {
        c.on_notification("session/update", &chunk(t));
    }
    c
}

#[tokio::test(start_paused = true)]
async fn i1489_words_before_the_last_tool_call_are_not_closing_text() {
    let c = fed("Next I'll look for defects.", &[]);
    assert!(!c.final_is_closing());
    assert_eq!(c.final_message(), "Next I'll look for defects.");
}

#[tokio::test(start_paused = true)]
async fn i1489_control_characters_or_blanks_after_the_last_tool_call_are_not_closing_text() {
    for after in [&["\u{7}\u{1b}"][..], &[" \u{0}\r\n"][..], &[" \n\t "][..]] {
        let c = fed("Next I'll look for defects.", after);
        assert!(!c.final_is_closing(), "{after:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn i1489_text_after_the_last_tool_call_is_closing_text() {
    let c = fed(
        "Next I'll look for defects.",
        &["Reviewed; ", "no defect found."],
    );
    assert!(c.final_is_closing());
    assert_eq!(c.final_message(), "Reviewed; no defect found.");
    // A message with no tool call at all is text after the last (no) tool call.
    let mut plain = DirectCollector::new(EventRecorder::new("run-1", "direct"));
    plain.on_notification("session/update", &chunk("Done."));
    assert!(plain.final_is_closing());
}
