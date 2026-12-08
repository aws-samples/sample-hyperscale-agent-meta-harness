//! Issue 1163 (protocol 1.78.0): the review round is not sent after the engine answered a message of the user that ended the goal loop
//! (a message that orders a stop). The skipped round's record names that reason with the word `stop_message` of `DirectReview.reason`,
//! and the description of the member in `runtime.schema.json` lists the word. The member stays text: a reader of 1.77.0 reads the word as
//! a reason it has no name for ("the round did not apply").

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::direct::{BANNED_CLAIM_WORDS, DirectReview, REVIEW_SKIPPED};
use serde_json::Value;

const WORD: &str = "stop_message";

fn docs() -> std::collections::BTreeMap<&'static str, Value> {
    harness_protocol::export::all_schemas()
        .into_iter()
        .collect()
}

#[test]
fn i1163_the_protocol_is_1_79_0_in_both_openapi_documents() {
    assert_eq!(PROTOCOL_VERSION, "1.79.0");
    let d = docs();
    assert_eq!(d["openapi-v1.json"]["info"]["version"], "1.79.0");
    assert_eq!(d["openapi-internal.json"]["info"]["version"], "1.79.0");
}

#[test]
fn i1163_the_runtime_schema_lists_the_reason_of_a_round_skipped_after_a_stop_message() {
    let d = docs();
    let reason = &d["runtime.schema.json"]["$defs"]["DirectReview"]["properties"]["reason"];
    let text = reason["description"].as_str().unwrap();
    assert!(text.contains("`stop_message`"), "{text}");
    assert!(text.contains("1.78.0"), "{text}");
    // Still text: a reader of 1.77.0 takes the word.
    assert_eq!(reason["type"], serde_json::json!(["string", "null"]));
}

#[test]
fn i1163_the_skipped_round_says_what_happened_and_claims_nothing() {
    let r = DirectReview::skipped(WORD);
    assert_eq!(r.status, REVIEW_SKIPPED);
    assert!(r.is_valid(), "{r:?}");
    let s = r.sentence_for("OpenCode");
    assert_eq!(
        s,
        "The harness did not ask OpenCode to review its delivery: your message ended the goal loop."
    );
    assert!(
        BANNED_CLAIM_WORDS
            .iter()
            .all(|w| !s.to_lowercase().contains(w)),
        "{s}"
    );
    // The wire form of the record.
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v, serde_json::json!({"status": "skipped", "reason": WORD}));
}
