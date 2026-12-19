//! Review of issue 1402, finding 2: the sentence of a lost session after which the run ends says why no new session starts. The service
//! of this release writes `endReason` into such an event: `time` when the run has no time left for another session, `sessionCap` when the
//! run reached the most sessions it may use. An event without the member (a service of an earlier release, and every other end) keeps
//! its sentence.
//!
//! The payloads are JSON as the service writes them, so these tests read the events as a client reads them.
#![allow(clippy::unwrap_used)]

use ham_core::lost_session::SessionLost;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01JQ402ABCDEFGHJKMNPQRSTVW";

fn waiting(payload: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: "01JQ402ZZZ0000000000000009".into(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: 9,
        ts: "2026-12-16T09:14:10Z".into(),
        event_type: EventType::RunWaiting,
        authority: Authority::Harness,
        payload: Payload::Inline { value: payload },
    }
}

/// The word of a service of this release about lost session 4, after which the run ends and delivers the last saved copy.
fn ending(end_reason: Option<&str>) -> SessionLost {
    let mut v = json!({
        "kind": "session-lost", "session": 4, "decidedAt": "2026-12-16T09:14:10Z", "lastHeartbeatAt": "2026-12-16T09:04:05Z",
        "cause": "no-heartbeat", "silenceS": 600, "lostInARow": 2, "then": "end", "delivers": "copy"
    });
    if let Some(r) = end_reason {
        v["endReason"] = json!(r);
    }
    SessionLost::parse(&waiting(v)).expect("the client reads the payload")
}

#[test]
fn d1402fix_an_end_for_no_time_left_says_so_in_both_tenses() {
    let lost = ending(Some("time"));
    let said = lost.sentence();
    assert!(
        said.ends_with(
            "The run has no time left for another session, so it ends and the service delivers the last saved copy."
        ),
        "{said}"
    );
    assert!(!said.contains("in a row"), "{said}");
    let row = lost.card_row();
    assert!(
        row.ends_with("the run had no time left for another session, so it ended"),
        "{row}"
    );
    // The member is written back as it was read.
    let back = serde_json::to_value(&lost).unwrap();
    assert_eq!(back["endReason"], json!("time"), "{back}");
}

#[test]
fn d1402fix_an_end_at_the_most_sessions_says_so_in_both_tenses() {
    let lost = ending(Some("sessionCap"));
    let said = lost.sentence();
    assert!(
        said.ends_with(
            "The run reached its most sessions, so it ends and the service delivers the last saved copy."
        ),
        "{said}"
    );
    let row = lost.card_row();
    assert!(
        row.ends_with("the run reached its most sessions, so it ended"),
        "{row}"
    );
}

#[test]
fn d1402fix_an_event_without_the_member_keeps_its_sentence() {
    let lost = ending(None);
    assert!(
        lost.sentence().ends_with(
            "No new session starts, so the run ends and the service delivers the last saved copy."
        ),
        "{}",
        lost.sentence()
    );
    assert!(
        lost.card_row()
            .ends_with("no new session started, so the run ended"),
        "{}",
        lost.card_row()
    );
    let back = serde_json::to_value(&lost).unwrap();
    assert!(back.get("endReason").is_none(), "{back}");
}

#[test]
fn d1402fix_a_word_the_client_does_not_know_keeps_the_sentence_without_a_reason() {
    let lost = ending(Some("another-reason"));
    assert!(
        lost.sentence().ends_with(
            "No new session starts, so the run ends and the service delivers the last saved copy."
        ),
        "{}",
        lost.sentence()
    );
}
