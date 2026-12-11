//! Issue 135, the review of its delivery: the worker's `notify` event of the reason `region_bound` (`crates/agentd/src/direct/retry.rs`,
//! `REGION_BOUND_REASON`), raised when the ladder stopped with no route left after the Region rule had left routes out. The client
//! shows the worker's own sentence alone, as it does for the other notices that carry one, and a fallback that says the run stopped when
//! the event carries no sentence; the reason word is a wire word and is not printed.
#![allow(clippy::unwrap_used)]

use ham_core::notice::{NoticeKind, notice_of};
use harness_protocol::envelope::Envelope;
use serde_json::{Value, json};

const RUN: &str = "01M88EMAFQ41X2S6X4YFVRNTG2";
/// The reason word on the wire, named here so the test builds against a client without the arm and fails there on an assertion.
const REASON: &str = "region_bound";
const SENTENCE: &str = "No route that keeps the session in its Region was left, so the run stopped switching; left out for this session: \
     global.openai.gpt-6.1-sol, which may serve from another Region than us.openai.gpt-6.1-sol (us-east-1)";

fn notify(detail: Option<&str>) -> Envelope {
    let value: Value = json!({"turn": 1, "kind": "notify", "reason": REASON, "outageMinutes": null, "detail": detail});
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": "01M5A2R7K3C9XJ4D8E6F000001", "runId": RUN, "agentId": "direct", "seq": 1,
        "ts": "2026-12-10T04:20:45Z", "type": "turn.progress", "authority": "agent",
        "payload": {"kind": "inline", "value": value}
    }))
    .unwrap()
}

#[test]
fn d135fix_the_region_notice_reads_the_workers_sentence_alone() {
    let n = notice_of(&notify(Some(SENTENCE))).unwrap();
    assert_eq!(n.kind, NoticeKind::Notify);
    assert!(
        !n.text.contains(REASON) && !n.text.starts_with("Notice from the run"),
        "the reason word is not printed: {}",
        n.text
    );
    assert!(
        n.text
            .starts_with("No route that keeps the session in its Region was left"),
        "{}",
        n.text
    );
}

#[test]
fn d135fix_a_region_notice_without_a_sentence_says_the_run_stopped() {
    let n = notice_of(&notify(None)).unwrap();
    assert!(
        n.text.ends_with("so the run stopped.") && n.text.contains("Region"),
        "{}",
        n.text
    );
    assert!(!n.text.contains(REASON), "{}", n.text);
}

#[test]
fn d135fix_the_reason_word_is_the_workers() {
    let src = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../agentd/src/direct/retry.rs"),
    )
    .unwrap();
    assert!(
        src.contains(&format!(
            "pub const REGION_BOUND_REASON: &str = \"{REASON}\";"
        )),
        "the worker's reason word changed"
    );
}
