//! Issue 1233 (protocol 1.82.0): the observation that a message of the user was not delivered because the run ended first: its id, the state
//! and the reason the control plane stored, and the sentence the card and EVIDENCE.md show.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    DirectObservation, DirectObservationKind, MAX_OBSERVATION_CHARS, banned_claim_word,
};
use harness_protocol::messages::{MessageState, RejectReason};

const MID: &str = "01M9AWGV9P6RPC7Y1PF66S6JJQ";

#[test]
fn i1233_the_observation_names_the_message_its_state_and_its_reason() {
    let o = DirectObservation::message_not_delivered(
        MID,
        MessageState::Rejected,
        Some(RejectReason::RunSealed),
    );
    assert_eq!(o.kind, DirectObservationKind::MessageNotDelivered);
    assert_eq!(
        o.text,
        format!(
            "Message {MID} was not delivered: the run ended before it went out, and the control plane holds it rejected (run-sealed)."
        )
    );
    assert!(o.is_valid());
    assert!(o.text.chars().count() <= MAX_OBSERVATION_CHARS);
    assert_eq!(banned_claim_word(&o.text), None);
    let v = serde_json::to_value(&o).unwrap();
    assert_eq!(v["kind"], "message_not_delivered");
    assert_eq!(v["messageId"], MID);
    assert_eq!(v["messageState"], "rejected");
    assert_eq!(v["messageReason"], "run-sealed");
    let back: DirectObservation = serde_json::from_value(v).unwrap();
    assert_eq!(back, o);
    assert_eq!(
        o.message_state.as_deref(),
        Some(MessageState::Rejected.word())
    );
    assert_eq!(
        o.message_reason.as_deref(),
        Some(RejectReason::RunSealed.word())
    );
}

#[test]
fn i1233_an_observation_of_another_kind_reads_as_before() {
    let o = DirectObservation::last_log_entry_red("pytest -q", "1", Some("2"));
    let v = serde_json::to_value(&o).unwrap();
    for member in ["messageId", "messageState", "messageReason"] {
        assert!(v.get(member).is_none(), "{member} in {v}");
    }
}

#[test]
fn i1233_a_message_id_that_is_no_plain_word_breaks_the_rules() {
    let mut o = DirectObservation::message_not_delivered(
        MID,
        MessageState::Rejected,
        Some(RejectReason::RunSealed),
    );
    o.message_id = Some("01M9 \u{1b}[2J".into());
    assert!(!o.is_valid());
    let mut o = DirectObservation::message_not_delivered(MID, MessageState::Rejected, None);
    o.message_state = Some("Rejected <b>".into());
    assert!(
        !o.is_valid(),
        "a state that is no plain word breaks the rules"
    );
}
