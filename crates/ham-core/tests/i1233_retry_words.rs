//! Issue 1233: the words of a `--next` message that waits while the run's turn retries after a provider failure name the retry chain, and the
//! words with no retry under way are as they were, byte for byte.
#![allow(clippy::unwrap_used)]

use ham_core::messages::{status_line_during_retry, status_line_for};
use harness_protocol::messages::{MessageMode, MessageState, MessageView};

fn view(state: MessageState, mode: MessageMode) -> MessageView {
    MessageView {
        acting_principal_arn: None,
        check: None,
        message_id: "01M5A2R7K3C9XJ4D8E6FQ0WT1N".into(),
        seq: 2,
        mode,
        state,
        text: "Coordinator note: RV-INT2-03".into(),
        epoch: Some("sess-1".into()),
        epoch_no: 1,
        reason: None,
        detail: None,
        delivered_turn: None,
        confirms: None,
        superseded_by: None,
        accepted_at: "2026-12-08T13:12:08Z".into(),
        updated_at: "2026-12-08T13:12:08Z".into(),
        history: Vec::new(),
        fetch_stage: None,
    }
}

#[test]
fn i1233_a_next_message_that_waits_during_a_retry_names_the_retry_chain() {
    let m = view(MessageState::Pending, MessageMode::Next);
    assert_eq!(
        status_line_during_retry(Some("cline"), &m, 1, Some((2, 4))),
        "waiting for Cline to finish its turn; the turn retries after a provider failure (try 2 of 4), and the message goes out with the next try"
    );
    // The words begin with those of a message with no retry under way.
    assert!(
        status_line_during_retry(Some("cline"), &m, 1, Some((2, 4))).starts_with(&status_line_for(
            Some("cline"),
            &m,
            1
        ))
    );
}

#[test]
fn with_no_retry_and_in_every_other_state_the_words_are_as_before() {
    let next = view(MessageState::Pending, MessageMode::Next);
    assert_eq!(
        status_line_during_retry(Some("cline"), &next, 1, None),
        "waiting for Cline to finish its turn"
    );
    // A `now` message and every state but pending keep their words, retry or not.
    for (state, mode) in [
        (MessageState::Pending, MessageMode::Now),
        (MessageState::Dispatching, MessageMode::Next),
        (MessageState::Delivered, MessageMode::Next),
        (MessageState::Held, MessageMode::Next),
        (MessageState::Rejected, MessageMode::Next),
    ] {
        let m = view(state, mode);
        assert_eq!(
            status_line_during_retry(Some("cline"), &m, 1, Some((2, 4))),
            status_line_for(Some("cline"), &m, 1),
            "{state:?} {mode:?}"
        );
    }
}

/// Review of issue 1281, finding 6: a pending `--next` message that names a model never rides the next try of a retry chain (agentd keeps
/// it off the resume and sends it at the turn end as a turn of its own, on that model), so its words say it waits for the turn to end.
/// The words of a message that names no model stay those of issue 1233, byte for byte.
#[test]
fn dnew_r45bfixfixfix_a_model_message_during_a_retry_waits_for_the_turn_end() {
    use ham_core::messages::status_line_during_retry_for;
    let m = view(MessageState::Pending, MessageMode::Next);
    assert_eq!(
        status_line_during_retry_for(Some("cline"), &m, 1, Some((2, 4)), true),
        "waiting for Cline to finish its turn; the turn retries after a provider failure (try 2 of 4), and the message waits for the turn to end, then goes out as a turn of its own on the model it asks for"
    );
    assert_eq!(
        status_line_during_retry_for(Some("cline"), &m, 1, Some((2, 4)), false),
        status_line_during_retry(Some("cline"), &m, 1, Some((2, 4)))
    );
    // With no retry under way the words are those of any waiting message.
    assert_eq!(
        status_line_during_retry_for(Some("cline"), &m, 1, None, true),
        status_line_for(Some("cline"), &m, 1)
    );
}
