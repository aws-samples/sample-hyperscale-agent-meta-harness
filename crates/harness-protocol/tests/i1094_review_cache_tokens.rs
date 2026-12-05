//! The review round's record keeps the cache reads and writes of the round, and its sentence says which input count is not cached.
//!
//! A run had "it used 58 input and 19095 output tokens" under `Review round` in EVIDENCE.md, beside a Tokens row that says
//! "input 290 (not cached) + output 332890 + cache read 31379958 + cache write 610542", and `summary.review` had no cache counts at all.
//! Protocol 1.73.0 adds `cacheReadInputTokens` and `cacheWriteInputTokens` to `DirectReview`; the sentence names all four counts.
// Issue 1094.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{DirectReview, REVIEW_SKIP_OFF};
use serde_json::{Value, json};

fn record(v: Value) -> DirectReview {
    serde_json::from_value(v).unwrap()
}

fn ran(tokens: Value) -> DirectReview {
    let mut v = json!({"status": "ran", "seconds": 530, "result": "completed"});
    for (k, x) in tokens.as_object().unwrap() {
        v[k] = x.clone();
    }
    record(v)
}

#[test]
fn i1094_the_record_keeps_the_rounds_cache_reads_and_writes() {
    let r = ran(json!({
        "inputTokens": 58,
        "outputTokens": 19095,
        "cacheReadInputTokens": 31379958u64,
        "cacheWriteInputTokens": 610542
    }));
    println!("I1094 TRIGGER PRESENT: a round with cache reads and writes: {r:?}");
    assert_eq!(r.cache_read_input_tokens, Some(31_379_958));
    assert_eq!(r.cache_write_input_tokens, Some(610_542));
    let back = serde_json::to_value(&r).unwrap();
    assert_eq!(back["cacheReadInputTokens"], 31_379_958);
    assert_eq!(back["cacheWriteInputTokens"], 610_542);
    assert!(r.is_valid());
}

#[test]
fn i1094_the_sentence_names_the_input_not_cached_and_both_cache_counts() {
    let r = ran(json!({
        "inputTokens": 58,
        "outputTokens": 19095,
        "cacheReadInputTokens": 31379958u64,
        "cacheWriteInputTokens": 610542
    }));
    let s = r.sentence();
    assert!(
        s.contains("it used 58 input (not cached), 19095 output, 31379958 cache read and 610542 cache write tokens"),
        "{s}"
    );
}

#[test]
fn i1094_a_record_without_cache_counts_labels_its_input_as_not_cached() {
    let s = ran(json!({"inputTokens": 58, "outputTokens": 19095})).sentence();
    assert!(
        s.contains("it used 58 input (not cached) and 19095 output tokens"),
        "{s}"
    );
    let s = ran(json!({"outputTokens": 19095})).sentence();
    assert!(s.contains("it used 19095 output tokens"), "{s}");
    let s = ran(json!({})).sentence();
    assert!(!s.contains("tokens"), "{s}");
}

#[test]
fn i1094_a_skipped_round_and_an_older_record_carry_no_cache_counts() {
    let skipped = DirectReview::skipped(REVIEW_SKIP_OFF);
    assert_eq!(skipped.cache_read_input_tokens, None);
    assert_eq!(skipped.cache_write_input_tokens, None);
    let v = serde_json::to_value(&skipped).unwrap();
    assert!(v.get("cacheReadInputTokens").is_none(), "{v}");
    assert!(v.get("cacheWriteInputTokens").is_none(), "{v}");
    // A record an older worker wrote reads as before.
    let old = ran(json!({"inputTokens": 30, "outputTokens": 18226}));
    assert_eq!(
        (old.cache_read_input_tokens, old.cache_write_input_tokens),
        (None, None)
    );
}
