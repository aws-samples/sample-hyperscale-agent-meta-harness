//! Protocol 1.90.0 (issue 1393): the outcome `fetch-staged`. agentd posts it while it holds the claim of a message whose branch the repo-gateway
//! staged: `ready` when it placed the bundle, `failed` with the reason when it delivered the failure text. The ledger moves the stored
//! `fetchStage` of that message from pending to the state named, and the owner's view carries it. Only the incarnation that holds the claim, with
//! the claim's attempt; only a message that has a stage; only a state that is no longer pending; asking again is answered without a write.

#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::messages::{
    FetchStageState, MessageFetchStage, MessageOutcome, MessageState, stage_failure_text,
};
use message_ledger::LedgerError;
use support::*;

fn pending() -> MessageFetchStage {
    MessageFetchStage {
        branch: "feature".into(),
        key: format!("runs/{RUN}/input/fetch/m-{}.bundle", mid(1)),
        state: FetchStageState::Pending,
        detail: None,
    }
}

fn staged(state: FetchStageState, detail: Option<&str>) -> MessageOutcome {
    MessageOutcome::FetchStaged {
        state,
        detail: detail.map(str::to_string),
    }
}

/// Message 1, with a pending stage, claimed by incarnation 1 in session s1; returns the attempt.
async fn claimed_with_stage(r: &Rig) -> u32 {
    r.session(1, "s1").await;
    r.ledger
        .admit_with_stage(
            RUN,
            OWNER,
            &send(1, "merge origin/feature"),
            None,
            Some(pending()),
        )
        .await
        .unwrap();
    let got = claimed(r.claim(1, "s1", 1).await);
    assert_eq!(
        got[0].fetch_stage.as_ref().map(|s| s.state),
        Some(FetchStageState::Pending)
    );
    got[0].attempt
}

#[tokio::test]
async fn int_p190_566fixfix_a_placed_bundle_marks_the_stage_ready_and_the_view_shows_it() {
    let r = rig();
    let attempt = claimed_with_stage(&r).await;
    r.outcome(1, "s1", 1, attempt, &staged(FetchStageState::Ready, None))
        .await
        .unwrap();
    let v = r.view(1).await;
    assert_eq!(
        v.state,
        MessageState::Dispatching,
        "the message itself did not move"
    );
    assert_eq!(
        v.fetch_stage.as_ref().map(|s| s.state),
        Some(FetchStageState::Ready)
    );
    assert_eq!(v.fetch_stage.unwrap().detail, None);
    // Asking again is answered, and the delivery that follows keeps the mark.
    r.outcome(1, "s1", 1, attempt, &staged(FetchStageState::Ready, None))
        .await
        .unwrap();
    r.outcome(1, "s1", 1, attempt, &MessageOutcome::Submitted { turn: 2 })
        .await
        .unwrap();
    let v = r.view(1).await;
    assert_eq!(v.state, MessageState::Delivered);
    assert_eq!(v.fetch_stage.map(|s| s.state), Some(FetchStageState::Ready));
}

#[tokio::test]
async fn int_p190_566fixfix_a_delivered_failure_text_marks_the_stage_failed_with_the_reason() {
    let r = rig();
    let attempt = claimed_with_stage(&r).await;
    let why = stage_failure_text("feature does not exist in cc:x");
    assert!(why.starts_with("# hamh"));
    r.outcome(
        1,
        "s1",
        1,
        attempt,
        &staged(
            FetchStageState::Failed,
            Some("feature does not exist in cc:x"),
        ),
    )
    .await
    .unwrap();
    let s = r.view(1).await.fetch_stage.unwrap();
    assert_eq!(s.state, FetchStageState::Failed);
    assert_eq!(s.detail.as_deref(), Some("feature does not exist in cc:x"));
}

#[tokio::test]
async fn int_p190_566fixfix_the_mark_is_refused_for_pending_a_missing_stage_a_stale_attempt_and_a_stranger()
 {
    let r = rig();
    let attempt = claimed_with_stage(&r).await;
    // `pending` is no result.
    let e = r
        .outcome(1, "s1", 1, attempt, &staged(FetchStageState::Pending, None))
        .await
        .unwrap_err();
    assert!(matches!(refusal(e), message_ledger::Refusal::BadInput(_)));
    // A stale attempt.
    let e = r
        .outcome(
            1,
            "s1",
            1,
            attempt + 1,
            &staged(FetchStageState::Ready, None),
        )
        .await
        .unwrap_err();
    assert!(matches!(e, LedgerError::Refused(_)), "{e:?}");
    // Another incarnation never held the claim.
    r.session(2, "s2").await;
    let e = r
        .outcome(2, "s2", 1, attempt, &staged(FetchStageState::Ready, None))
        .await
        .unwrap_err();
    assert!(matches!(e, LedgerError::Refused(_)), "{e:?}");
    assert_eq!(
        r.view(1).await.fetch_stage.map(|s| s.state),
        Some(FetchStageState::Pending),
        "the stage stays as it was"
    );
    // A message that brings in no branch has no stage to mark.
    let r = rig();
    r.session(1, "s1").await;
    r.admit(1, "plain").await;
    let got = claimed(r.claim(1, "s1", 1).await);
    let e = r
        .outcome(
            1,
            "s1",
            1,
            got[0].attempt,
            &staged(FetchStageState::Ready, None),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        refusal(e),
        message_ledger::Refusal::BadTransition(_)
    ));
}

/// Protocol 1.90.0 (issue 1393): the on-failure destination of the repo-gateway's asynchronous invoke ends in `Ledger::fail_stage`: control-api
/// moves a stage that is still pending to failed with the error, whoever holds the message (the gateway died on every try, so no agentd has
/// told the ledger anything). A stage that has a result keeps it, a message with no stage and an unknown message are left as they are.
#[tokio::test]
async fn int_p190_566fixfix_fail_stage_moves_a_pending_stage_to_failed_once() {
    let r = rig();
    r.session(1, "s1").await;
    r.ledger
        .admit_with_stage(
            RUN,
            OWNER,
            &send(1, "merge origin/feature"),
            None,
            Some(pending()),
        )
        .await
        .unwrap();
    r.admit(2, "plain").await;
    assert!(
        r.ledger
            .fail_stage(
                RUN,
                &mid(1),
                "the repo-gateway could not stage it (RetriesExhausted)"
            )
            .await
            .unwrap()
    );
    let s = r.view(1).await.fetch_stage.unwrap();
    assert_eq!(s.state, FetchStageState::Failed);
    assert_eq!(
        s.detail.as_deref(),
        Some("the repo-gateway could not stage it (RetriesExhausted)")
    );
    assert_eq!(
        r.state(1).await,
        MessageState::Pending,
        "the message itself did not move"
    );
    // The claim carries the failed stage, so agentd delivers the text with the sentence.
    let got = claimed(r.claim(1, "s1", 1).await);
    let c = got.iter().find(|c| c.message_id == mid(1)).unwrap();
    assert_eq!(
        c.fetch_stage.as_ref().map(|s| s.state),
        Some(FetchStageState::Failed)
    );
    // A second record changes nothing; a message with no stage and an unknown one are no stage to fail.
    assert!(!r.ledger.fail_stage(RUN, &mid(1), "again").await.unwrap());
    assert_eq!(
        r.view(1).await.fetch_stage.unwrap().detail.as_deref(),
        Some("the repo-gateway could not stage it (RetriesExhausted)")
    );
    assert!(!r.ledger.fail_stage(RUN, &mid(2), "no stage").await.unwrap());
    assert!(!r.ledger.fail_stage(RUN, &mid(9), "unknown").await.unwrap());
}

/// A stage that landed ready is never moved to failed by a late record.
#[tokio::test]
async fn int_p190_566fixfix_fail_stage_never_overwrites_a_result() {
    let r = rig();
    let attempt = claimed_with_stage(&r).await;
    r.outcome(1, "s1", 1, attempt, &staged(FetchStageState::Ready, None))
        .await
        .unwrap();
    assert!(!r.ledger.fail_stage(RUN, &mid(1), "too late").await.unwrap());
    assert_eq!(
        r.view(1).await.fetch_stage.map(|s| s.state),
        Some(FetchStageState::Ready)
    );
}
