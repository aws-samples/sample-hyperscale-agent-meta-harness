//! Review of issue 1325 (finding 2): a message the engine took behind its own round and never reached reaches its record as never sent.
//! agentd's close posts the outcome `not-read` (protocol 1.87.0) for it: the ledger keeps the message `delivered` in the turn its prompt
//! went out in (that part is true) and stores the run's sentence as its `detail`, the mark every reader of the record (`ham watch`, `ham
//! runs --json`) reads as never sent. Only the incarnation that holds the claim may post it, with the claim's attempt; a message that is not delivered
//! cannot be called not read. A later session is still told the message, as one whose delivery is not confirmed.

#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::messages::{MessageOutcome, MessageState};
use message_ledger::LedgerError;
use serde_json::json;
use support::*;

const NOT_READ: &str = "not read; the run ended before this message was reached";

/// The outcome agentd posts for a message the run names not read, as the wire carries it.
fn not_read() -> MessageOutcome {
    serde_json::from_value(json!({"kind": "not-read", "detail": NOT_READ}))
        .expect("the outcome not-read is a word of the wire")
}

/// Message 1 is claimed by incarnation 1 in session s1 and its prompt went out in turn 2.
async fn delivered(r: &Rig) -> u32 {
    r.session(1, "s1").await;
    r.admit(1, "also update the README").await;
    let got = claimed(r.claim(1, "s1", 1).await);
    r.outcome(
        1,
        "s1",
        1,
        got[0].attempt,
        &MessageOutcome::Submitted { turn: 2 },
    )
    .await
    .unwrap();
    got[0].attempt
}

#[tokio::test]
async fn d1325bfix_a_delivered_message_the_run_names_not_read_keeps_its_turn_and_holds_the_runs_reason()
 {
    let r = rig();
    let attempt = delivered(&r).await;
    let got = r.outcome(1, "s1", 1, attempt, &not_read()).await.unwrap();
    assert_eq!(got.state, MessageState::Delivered);
    let v = r.view(1).await;
    assert_eq!(
        (v.state, v.delivered_turn, v.detail.as_deref()),
        (MessageState::Delivered, Some(2), Some(NOT_READ))
    );
    // The same outcome again is answered without a write.
    let before = r.table.stats().committed;
    let again = r.outcome(1, "s1", 1, attempt, &not_read()).await.unwrap();
    assert_eq!(again.state, MessageState::Delivered);
    assert_eq!(r.table.stats().committed, before);
    // A later session is still told what the user said, as a message whose delivery is not confirmed.
    let history = r.ledger.delivered(RUN).await.unwrap();
    assert!(history.messages.is_empty(), "{history:?}");
    assert_eq!(
        history
            .unconfirmed
            .iter()
            .map(|m| (m.message_id.clone(), m.text.clone()))
            .collect::<Vec<_>>(),
        [(mid(1), "also update the README".to_string())]
    );
}

#[tokio::test]
async fn d1325bfix_only_the_claims_holder_with_its_attempt_may_call_a_delivered_message_not_read() {
    let r = rig();
    let attempt = delivered(&r).await;
    // Another incarnation of agentd took over the run: it never held this claim.
    r.session(2, "s2").await;
    let e = r
        .outcome(2, "s2", 1, attempt, &not_read())
        .await
        .unwrap_err();
    assert!(matches!(e, LedgerError::Refused(_)), "{e:?}");
    let v = r.view(1).await;
    assert_eq!((v.state, v.detail), (MessageState::Delivered, None));
}

#[tokio::test]
async fn d1325bfix_a_message_that_is_not_delivered_cannot_be_called_not_read() {
    let r = rig();
    r.session(1, "s1").await;
    r.admit(1, "pending still").await;
    let e = r.outcome(1, "s1", 1, 0, &not_read()).await.unwrap_err();
    assert!(
        matches!(refusal(e), message_ledger::Refusal::BadTransition(_)),
        "a pending message is not read by nobody"
    );
    assert_eq!(r.state(1).await, MessageState::Pending);
}
