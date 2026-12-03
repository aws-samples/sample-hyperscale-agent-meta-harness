//! A lost session whose storage the service reads back nearly full: the worker's answer to the read says how full the storage is, as
//! its own disk rule measures it. The service then starts no further session on the same files (`run-session`, `next-slice`).
//!
//! Item: issue 1101.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::RecoveryAnswer;
use serde_json::{Value, json};

/// An answer of a read that stored no copy, with `storage` as its reading of the storage (absent when `None`).
fn answer(storage: Option<Value>) -> Value {
    let mut v = json!({
        "attemptId": "01K6A0000000000000000000S7-attempt", "runId": "01K6A0000000000000000000S7", "session": 1,
        "recovered": false, "reason": "budget", "tookMs": 1200, "agentdVersion": "0.1.0"
    });
    if let Some(s) = storage {
        v["storage"] = s;
    }
    v
}

#[test]
fn i1101_the_answer_carries_the_reading_of_the_storage_whole() {
    let v = answer(Some(json!({
        "usedMib": 944, "partial": false, "stopMarkMib": 960, "nearlyFull": true
    })));
    let parsed: RecoveryAnswer = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(serde_json::to_value(&parsed).unwrap(), v);
    // A walk cut short says so: the number is then the least the storage holds.
    let v = answer(Some(json!({
        "usedMib": 870, "partial": true, "stopMarkMib": 960, "nearlyFull": true
    })));
    let parsed: RecoveryAnswer = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(serde_json::to_value(&parsed).unwrap(), v);
}

#[test]
fn i1101_an_answer_without_a_reading_has_no_member_and_reads_as_before() {
    let v = answer(None);
    let parsed: RecoveryAnswer = serde_json::from_value(v.clone()).unwrap();
    let back = serde_json::to_value(&parsed).unwrap();
    assert!(back.get("storage").is_none(), "{back}");
    assert_eq!(back, v);
}
