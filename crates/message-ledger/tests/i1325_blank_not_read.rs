//! Issue 1325: the outcome `not-read` carries the run's sentence as `detail`, and that sentence is the mark: the ledger treats a delivered
//! message whose record holds a `detail` as marked, and the client shows such a message never sent only when the sentence holds a word
//! (`ham_core::messages::record_note`). A blank `detail` (empty, or only white space) would mark the record with nothing to show, so the
//! ledger refuses it with `bad-input` (400), as it refuses the other blank members it is sent, and the record stays as it was.

#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::messages::{MessageOutcome, MessageState};
use serde_json::json;
use support::*;

fn not_read(detail: &str) -> MessageOutcome {
    serde_json::from_value(json!({"kind": "not-read", "detail": detail}))
        .expect("the outcome not-read is a word of the wire")
}

#[tokio::test]
async fn i1325_a_blank_not_read_detail_is_refused_as_bad_input_and_marks_nothing() {
    for blank in ["", "   ", "\n\t "] {
        let r = rig();
        r.session(1, "s1").await;
        r.admit(1, "also update the README").await;
        let got = claimed(r.claim(1, "s1", 1).await);
        let attempt = got[0].attempt;
        r.outcome(1, "s1", 1, attempt, &MessageOutcome::Submitted { turn: 2 })
            .await
            .unwrap();
        let e = r
            .outcome(1, "s1", 1, attempt, &not_read(blank))
            .await
            .unwrap_err();
        assert!(
            matches!(refusal(e), message_ledger::Refusal::BadInput(_)),
            "a blank detail {blank:?} is refused as bad input"
        );
        let v = r.view(1).await;
        assert_eq!(
            (v.state, v.delivered_turn, v.detail),
            (MessageState::Delivered, Some(2), None),
            "the record stays as it was for {blank:?}"
        );
    }
}
