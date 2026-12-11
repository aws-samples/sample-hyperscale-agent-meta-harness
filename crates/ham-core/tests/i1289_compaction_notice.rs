//! Issue 1289: the client shows the worker's notice about a compaction of the conversation (`turn.progress`, kind `notify`, reason
//! `compaction`) in the worker's own sentence, without "Notice from the run (...)" in front of it.
#![allow(clippy::unwrap_used)]

use ham_core::notice::{self, NOTICE_MAX_CHARS, NoticeKind, notice_of};
use harness_protocol::envelope::Envelope;
use serde_json::json;

const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";
/// The worker's sentence for the first compaction of prompt 3 of the long test run of issue 23
/// (`crates/agentd/tests/i1289_compaction_run.rs`, `S1`).
const S1: &str = "Cline compacted the conversation at its trigger in the last prompt: an estimated 83,795 to 40,236 tokens, 89 to 34 messages; trigger 0.1 of 920,000 tokens.";

fn notify(reason: &str, detail: Option<&str>) -> Envelope {
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": "01M5A2R7K3C9XJ4D8E6F000004", "runId": RUN, "agentId": "direct", "seq": 4,
        "ts": "2026-12-10T08:00:04Z", "type": "turn.progress", "authority": "agent",
        "payload": {"kind": "inline", "value":
            {"turn": 1, "kind": "notify", "reason": reason, "outageMinutes": null, "detail": detail}}
    }))
    .unwrap()
}

/// The worker's sentence alone, whole, as a notice of kind notify.
#[test]
fn i1289_a_compaction_notice_reads_the_workers_sentence_alone() {
    let n = notice_of(&notify("compaction", Some(S1))).unwrap();
    assert_eq!(n.text, S1);
    assert!(!n.text.contains("Notice from the run"), "{}", n.text);
    assert_eq!(n.kind, NoticeKind::Notify);
    assert!(S1.chars().count() <= NOTICE_MAX_CHARS);
}

/// Without a sentence, or with a blank one, the notice reads the fallback, which names no engine.
#[test]
fn i1289_a_compaction_notice_without_a_sentence_reads_the_fallback() {
    for detail in [None, Some(""), Some("   ")] {
        let n = notice_of(&notify("compaction", detail)).unwrap();
        assert_eq!(n.text, notice::COMPACTION_FALLBACK, "{detail:?}");
    }
    assert_eq!(
        notice::COMPACTION_FALLBACK,
        "The run said the conversation was compacted."
    );
}

/// The client's reason word is the worker's: read from the worker's source.
#[test]
fn i1289_the_reason_word_is_the_workers() {
    assert_eq!(notice::COMPACTION, "compaction");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../agentd/src/direct");
    let src = std::fs::read_to_string(root.join("compaction.rs")).unwrap();
    assert!(
        src.contains(&format!(
            "pub const NOTE_REASON: &str = \"{}\";",
            notice::COMPACTION
        )),
        "the worker's reason of the compaction notice"
    );
}
