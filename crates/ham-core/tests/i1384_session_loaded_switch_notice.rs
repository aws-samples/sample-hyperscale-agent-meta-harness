//! Issue 1384: agentd records the load of a saved conversation on another route as a switch of class `session_loaded` (the same word as
//! the notice of the load, `crates/agentd/src/direct/fresh.rs`). No failure caused that switch: the client's line of it says why the run is
//! on the route, never "after a failure".
#![allow(clippy::unwrap_used)]

use ham_core::notice::{NoticeKind, notice_of};
use harness_protocol::envelope::Envelope;
use serde_json::json;

const RUN: &str = "01M9TQ0000000000000000AB84";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const SONNET: &str = "us.anthropic.claude-sonnet-5-5";
const OPUS_G: &str = "global.anthropic.claude-opus-5-5";

fn loaded_switch(kind: &str, to: &str) -> Envelope {
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": "01M9TQ0000000000000000AB85", "runId": RUN, "agentId": "direct", "seq": 9,
        "ts": "2026-12-14T15:00:09Z", "type": "turn.progress", "authority": "agent",
        "payload": {"kind": "inline", "value":
            {"turn": 1, "kind": "provider-switch", "n": 1, "from": OPUS, "to": to, "switchKind": kind,
             "class": "session_loaded",
             "detail": format!("The engine stopped and was started again; the restarted engine loaded its saved conversation on {to}.")}}
    }))
    .unwrap()
}

#[test]
fn i1384_a_session_loaded_switch_line_names_no_failure() {
    let n = notice_of(&loaded_switch("model", SONNET)).unwrap();
    assert_eq!(n.kind, NoticeKind::ProviderSwitch);
    assert!(
        !n.text.contains("failure"),
        "TRIGGER PRESENT: the line of a load calls it a failure: {}",
        n.text
    );
    assert_eq!(
        n.text,
        "Switched to another model (switch 1): Claude Opus 5.5 to Claude Sonnet 5.5, because the restarted engine loaded the saved conversation on it."
    );
}

#[test]
fn i1384_a_session_loaded_route_switch_line_names_no_failure() {
    let n = notice_of(&loaded_switch("route", OPUS_G)).unwrap();
    assert!(!n.text.contains("failure"), "TRIGGER PRESENT: {}", n.text);
    assert_eq!(
        n.text,
        format!(
            "Switched route (switch 1): {OPUS} to {OPUS_G}, because the restarted engine loaded the saved conversation on it."
        )
    );
}

/// Issue 1538: the model the person picked in the answer to a question (class `user`) was told as "after a failure (user)".
#[test]
fn i1538_a_switch_to_the_model_the_person_picked_names_no_failure() {
    let mut e = serde_json::to_value(loaded_switch("model", SONNET)).unwrap();
    e["payload"]["value"]["class"] = json!("user");
    let n = notice_of(&serde_json::from_value(e).unwrap()).unwrap();
    assert_eq!(
        n.text,
        "Switched to another model (switch 1): Claude Opus 5.5 to Claude Sonnet 5.5, as you asked."
    );
}

/// The client's class word is the worker's: read from the worker's source.
#[test]
fn i1384_the_class_word_is_the_workers() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let worker = std::fs::read_to_string(root.join("../agentd/src/direct/fresh.rs")).unwrap();
    assert!(
        worker.contains("pub const SESSION_LOADED_CLASS: &str = \"session_loaded\";"),
        "TRIGGER PRESENT: the worker names no class of the switch a load records"
    );
    let client = std::fs::read_to_string(root.join("src/notice.rs")).unwrap();
    assert!(
        client.contains("Some(\"session_loaded\") =>"),
        "the client words the class"
    );
}
