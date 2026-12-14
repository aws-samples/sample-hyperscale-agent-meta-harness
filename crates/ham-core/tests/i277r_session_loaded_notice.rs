//! Issue 277: when agentd restarted a dead engine and the engine loaded the conversation it had (`session/load`), the worker says so in
//! one `turn.progress` event of kind `notify` with the reason `session_loaded` and its own sentence. The client shows that sentence alone,
//! without "Notice from the run (...)" in front of it, and a sentence that names no engine when the event carries none.
#![allow(clippy::unwrap_used)]

use ham_core::notice::{NOTICE_MAX_CHARS, NoticeKind, notice_of};
use harness_protocol::envelope::Envelope;
use serde_json::json;

const RUN: &str = "01M9QTXJ181ZA2KB979157GXV1";
/// The worker's sentence for a run of the first engine (`crates/agentd/src/direct/fresh.rs`, `loaded_sentence`).
const SAID: &str = "Cline stopped and was started again; it loaded its saved conversation and goes on with the task.";

fn notify(reason: &str, detail: Option<&str>) -> Envelope {
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": "01M9QV0000000000000000000A", "runId": RUN, "agentId": "direct", "seq": 7,
        "ts": "2026-12-13T15:00:07Z", "type": "turn.progress", "authority": "agent",
        "payload": {"kind": "inline", "value":
            {"turn": 1, "kind": "notify", "reason": reason, "outageMinutes": null, "detail": detail}}
    }))
    .unwrap()
}

/// The worker's sentence alone, whole, as a notice of kind notify.
#[test]
fn i277r_a_session_loaded_notice_reads_the_workers_sentence_alone() {
    let n = notice_of(&notify("session_loaded", Some(SAID))).unwrap();
    assert_eq!(n.text, SAID);
    assert!(!n.text.contains("Notice from the run"), "{}", n.text);
    assert_eq!(n.kind, NoticeKind::Notify);
    assert!(SAID.chars().count() <= NOTICE_MAX_CHARS);
}

/// Without a sentence, or with a blank one, the notice reads the client's own sentence, which names no engine.
#[test]
fn i277r_a_session_loaded_notice_without_a_sentence_reads_the_fallback() {
    for detail in [None, Some(""), Some("   ")] {
        let n = notice_of(&notify("session_loaded", detail)).unwrap();
        assert_eq!(
            n.text, "The engine was started again and loaded its saved conversation.",
            "{detail:?}"
        );
        assert!(!n.text.contains("Notice from the run"), "{}", n.text);
    }
}

/// The client's reason word is the worker's: read from the worker's source.
#[test]
fn i277r_the_reason_word_is_the_workers() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../agentd/src/direct");
    let src = std::fs::read_to_string(root.join("fresh.rs")).unwrap();
    assert!(
        src.contains("pub const SESSION_LOADED_REASON: &str = \"session_loaded\";"),
        "the worker's reason of the notice about a loaded session"
    );
    let client = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/notice.rs"),
    )
    .unwrap();
    assert!(
        client.contains("pub const SESSION_LOADED: &str = \"session_loaded\";"),
        "the client's reason word"
    );
}
