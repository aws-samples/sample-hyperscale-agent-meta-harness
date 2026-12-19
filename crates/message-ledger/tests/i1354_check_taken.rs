//! Issue 1354 (protocol 1.90.0): a message that carries a check result. The ledger stores the result with the message, counts its JSON in the
//! run's budget, hands it out with the claim and takes the outcome `check-taken` from the incarnation that holds the claim, with the claim's
//! attempt: the message becomes `delivered` with no turn and no detail, so no reader takes it for unread (issue 1325) and a later session is
//! not told it. A message without a result is the message of 1.89.0.

#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::messages::{MessageOutcome, MessageState, SendMessageRequest};
use message_ledger::{LedgerError, Refusal};
use serde_json::json;
use support::*;

const HEAD: &str = "3b1f0c9d2e4a6b8c0d1e2f3a4b5c6d7e8f901234";

fn taken() -> MessageOutcome {
    serde_json::from_value(json!({"kind": "check-taken"})).unwrap()
}

/// Message `n`, a check result of `outcome` for the made-up head.
fn with_check(n: u32, outcome: &str) -> SendMessageRequest {
    let mut r = send(n, "Round R-17 on the head.");
    r.check = Some(
        serde_json::from_value(
            json!({"roundId": "R-17", "headSha": HEAD, "outcome": outcome,
            "failingTests": ["t::a"], "logRefs": ["log-17"]}),
        )
        .unwrap(),
    );
    r
}

/// Message 1, a passed result, claimed by incarnation 1 in session s1: its attempt.
async fn claimed_check(r: &Rig) -> u32 {
    r.session(1, "s1").await;
    r.ledger
        .admit(RUN, OWNER, &with_check(1, "passed"))
        .await
        .unwrap();
    let got = claimed(r.claim(1, "s1", 1).await);
    assert_eq!(
        got[0].check.as_ref().map(|c| c.head_sha.as_str()),
        Some(HEAD),
        "TRIGGER: the claim hands out the check result"
    );
    got[0].attempt
}

#[tokio::test]
async fn i1354_check_taken_leaves_the_message_delivered_with_no_turn_and_no_detail() {
    let r = rig();
    let attempt = claimed_check(&r).await;
    let got = r.outcome(1, "s1", 1, attempt, &taken()).await.unwrap();
    assert_eq!(got.state, MessageState::Delivered);
    let v = r.view(1).await;
    assert_eq!(
        (v.state, v.delivered_turn, v.detail.as_deref()),
        (MessageState::Delivered, None, None)
    );
    assert_eq!(v.check.as_ref().map(|c| c.round_id.as_str()), Some("R-17"));
    // The same outcome again is answered without a write.
    let before = r.table.stats().committed;
    let again = r.outcome(1, "s1", 1, attempt, &taken()).await.unwrap();
    assert_eq!(again.state, MessageState::Delivered);
    assert_eq!(r.table.stats().committed, before);
    // No engine read it: a later session is not told it, as delivered or as unconfirmed.
    let history = r.ledger.delivered(RUN).await.unwrap();
    assert!(
        history.messages.is_empty() && history.unconfirmed.is_empty(),
        "{history:?}"
    );
}

#[tokio::test]
async fn i1354_only_the_claims_holder_with_its_attempt_may_take_a_check_result() {
    let r = rig();
    let attempt = claimed_check(&r).await;
    // Another incarnation of agentd took over the run: it never held this claim.
    r.session(2, "s2").await;
    let e = r.outcome(2, "s2", 1, attempt, &taken()).await.unwrap_err();
    assert!(matches!(e, LedgerError::Refused(_)), "{e:?}");
    assert_eq!(r.state(1).await, MessageState::DeliveryUnknown);
}

#[tokio::test]
async fn i1354_a_stale_attempt_cannot_take_a_check_result() {
    let r = rig();
    let attempt = claimed_check(&r).await;
    let e = r
        .outcome(1, "s1", 1, attempt + 1, &taken())
        .await
        .unwrap_err();
    assert!(
        matches!(refusal(e), Refusal::StaleAttempt),
        "a later attempt than the claim's"
    );
    assert_eq!(r.state(1).await, MessageState::Dispatching);
}

#[tokio::test]
async fn i1354_a_message_without_a_check_result_cannot_be_taken_as_one() {
    let r = rig();
    r.session(1, "s1").await;
    r.admit(1, "just a message").await;
    let got = claimed(r.claim(1, "s1", 1).await);
    assert!(got[0].check.is_none());
    let e = r
        .outcome(1, "s1", 1, got[0].attempt, &taken())
        .await
        .unwrap_err();
    assert!(
        matches!(refusal(e), Refusal::BadTransition(_)),
        "a plain message is never taken"
    );
    assert_eq!(r.state(1).await, MessageState::Dispatching);
    // A failed result whose prompt went out is delivered in its turn and told to a later session.
    r.ledger
        .admit(RUN, OWNER, &with_check(2, "failed"))
        .await
        .unwrap();
    r.outcome(
        1,
        "s1",
        1,
        got[0].attempt,
        &MessageOutcome::Submitted { turn: 2 },
    )
    .await
    .unwrap();
    let next = claimed(r.claim(1, "s1", 1).await);
    r.outcome(
        1,
        "s1",
        2,
        next[0].attempt,
        &MessageOutcome::Submitted { turn: 3 },
    )
    .await
    .unwrap();
    let history = r.ledger.delivered(RUN).await.unwrap();
    assert_eq!(history.messages.len(), 2, "{history:?}");
}

#[tokio::test]
async fn i1354_the_check_result_counts_toward_the_runs_byte_budget() {
    let r = rig();
    r.ledger
        .admit(RUN, OWNER, &with_check(1, "failed"))
        .await
        .unwrap();
    let r2 = rig();
    r2.admit(1, "Round R-17 on the head.").await;
    let with = r.ledger.list(RUN).await.unwrap();
    let without = r2.ledger.list(RUN).await.unwrap();
    assert_eq!(
        with.messages[0].check.as_ref().unwrap().log_refs,
        ["log-17"]
    );
    assert!(without.messages[0].check.is_none());
    let ctl = |rig: &Rig| {
        let item = rig
            .table
            .item(
                &harness_protocol::store::keys::run_pk(RUN),
                harness_protocol::store::keys::MESSAGE_CTL,
            )
            .unwrap();
        item["bytesTotal"].as_u64().unwrap()
    };
    assert!(
        ctl(&r) > ctl(&r2),
        "TRIGGER: the check's JSON counts: {} vs {}",
        ctl(&r),
        ctl(&r2)
    );
}
