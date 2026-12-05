//! Issue 1142 (protocol 1.71.0): the summary's timing names the seconds of the tries that the engine's own time limit on one model
//! request ended.
//!
//! One thing changed on the wire: `DirectTiming` takes the member `timedOutS`, the whole length of those tries, summed. A run with no such
//! try leaves it out, so its summary is byte for byte one of protocol 1.70.0, and a summary written before the member reads as none.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::direct::DirectTiming;
use serde_json::json;

fn timing(timed_out_s: Option<u64>) -> DirectTiming {
    DirectTiming {
        started_at: "2026-12-03T17:02:20Z".into(),
        ended_at: "2026-12-03T18:39:14Z".into(),
        wall_s: 5814,
        prompt_s: Some(5790),
        max_silent_gap_s: Some(360),
        timed_out_s,
    }
}

#[test]
fn i1142_the_timing_names_the_seconds_of_the_timed_out_tries() {
    let v = serde_json::to_value(timing(Some(3523))).unwrap();
    assert_eq!(v["timedOutS"], json!(3523));
    let back: DirectTiming = serde_json::from_value(v).unwrap();
    assert_eq!(back.timed_out_s, Some(3523));
}

#[test]
fn i1142_a_run_with_no_timed_out_try_leaves_the_member_out() {
    let v = serde_json::to_value(timing(None)).unwrap();
    assert!(v.get("timedOutS").is_none(), "{v}");
    let before: DirectTiming =
        serde_json::from_value(json!({"startedAt": "a", "endedAt": "b", "wallS": 1})).unwrap();
    assert_eq!(before.timed_out_s, None);
}

#[test]
fn i1142_the_protocol_is_1_75_0() {
    assert_eq!(PROTOCOL_VERSION, "1.75.0");
}

#[test]
fn i1142_a_schema_of_the_contract_names_the_member() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let named = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .any(|e| {
            std::fs::read_to_string(e.path())
                .unwrap()
                .contains("\"timedOutS\"")
        });
    assert!(named, "no schema under {} names timedOutS", dir.display());
}
