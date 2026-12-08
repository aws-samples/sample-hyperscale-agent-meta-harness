//! Issue 885: for about a minute after a stop, the run said "The session was asked to end, and a copy of the work could not be saved."
//! and nothing else, also when the service reads the stopped session's storage back, which keeps the work the copy lacks. When the
//! service said at the start of the run that it reads the storage back, the note of the request to end (run screen) and the lines of
//! `ham watch` say so, with the limit of the read: the files are used only when the service's checks leave no doubt. A run for which
//! the service reads nothing back says nothing of the kind.
#![allow(clippy::unwrap_used)]

use ham::watch::LineMemo;
use ham_core::state::RunState;
use harness_protocol::envelope::Envelope;
use serde_json::{Value, json};

const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";
const STOP: &str = "The session was asked to end, and a copy of the work could not be saved.";
const READS: &str = "The service reads the session's storage back; it uses those files only when its checks leave no doubt.";

fn event(n: u32, kind: &str, authority: &str, payload: Value) -> Envelope {
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": format!("01M5A2R7K3C9XJ4D8E6F{n:06}"), "runId": RUN, "agentId": "direct", "seq": n,
        "ts": format!("2026-11-21T08:00:{:02}Z", n), "type": kind, "authority": authority,
        "payload": {"kind": "inline", "value": payload}
    }))
    .unwrap()
}

fn run(read_back: bool) -> RunState {
    let mut s = RunState::new(RUN);
    s.apply(event(
        1,
        "run.created",
        "harness",
        json!({"target": "s3-only"}),
    ));
    s.apply(event(
        2,
        "session.started",
        "harness",
        json!({"agentId": "direct", "engine": "cline", "modelId": "m", "storageReadBack": read_back}),
    ));
    s.apply(event(
        3,
        "turn.started",
        "agent",
        json!({"turn": 1, "engine": "cline", "model": "m", "role": "direct", "session": 1, "beatS": 60}),
    ));
    s.apply(event(
        4,
        "turn.progress",
        "agent",
        json!({"turn": 1, "kind": "notify", "reason": "copy_not_saved", "detail": STOP}),
    ));
    s
}

#[test]
fn the_note_of_a_request_to_end_says_that_the_storage_is_read_back_when_the_service_said_so() {
    let note = run(true).view().end_request_note().unwrap();
    assert!(note.contains(READS), "{note}");
    // The sentence about the copies stays, and the read comes after it.
    assert!(
        note.contains("No copy of the work had been saved"),
        "{note}"
    );
}

#[test]
fn the_note_says_nothing_of_a_read_when_the_service_makes_none() {
    let note = run(false).view().end_request_note().unwrap();
    assert!(!note.contains("reads the session's storage"), "{note}");
}

#[test]
fn line_mode_prints_the_read_once_after_the_request_to_end_and_only_when_the_service_reads_back() {
    let mut memo = LineMemo::new();
    let lines = memo.lines(&run(true).view(), 0);
    assert_eq!(
        lines.iter().filter(|l| l.as_str() == READS).count(),
        1,
        "{lines:?}"
    );
    assert_eq!(lines[0], STOP, "{lines:?}");
    assert!(
        memo.lines(&run(true).view(), 1).is_empty(),
        "the same view again prints nothing"
    );
    let plain = LineMemo::new().lines(&run(false).view(), 0);
    assert!(!plain.iter().any(|l| l == READS), "{plain:?}");
}
