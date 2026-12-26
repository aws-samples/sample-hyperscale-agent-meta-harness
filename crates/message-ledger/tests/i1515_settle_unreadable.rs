//! Issue 1515: a stored message item that cannot be read costs its own message only, also in the history a later session reads and in the
//! outcome a worker posts for a message it claimed before the item went bad. The outcome settles the message; it does not fail at every try.
#![allow(clippy::unwrap_used)]

use crate::support;

use harness_protocol::messages::{MessageOutcome, MessageState, RejectReason, SealMode};
use harness_protocol::store::keys;
use message_ledger::{CloseReason, LedgerError, Refusal};
use serde_json::{Value, json};
use support::*;

/// What the bad item holds where a number belongs: serde's own error text would quote it.
const CONTENT: &str = "words-of-the-user";

fn raw(r: &Rig, n: u32) -> message_ledger::Item {
    let sk = keys::message_sk(&mid(n));
    r.table.item(&keys::run_pk(RUN), &sk).unwrap()
}

/// Replaces attribute `name` of the stored item of message `n`.
fn put(r: &Rig, n: u32, name: &str, v: Value) {
    let mut i = raw(r, n);
    i.insert(name.into(), v);
    r.table.put_raw(i);
}

/// Session `s1` that holds the claims of messages 1 and 2; the stored item of message 1 went bad after its claim.
async fn claimed_then_bad() -> Rig {
    let r = rig();
    r.session(1, "s1").await;
    for n in 1..=2 {
        r.admit(n, "m").await;
    }
    assert_eq!(claimed(r.claim(1, "s1", 2).await).len(), 2);
    put(&r, 1, "seq", json!(CONTENT));
    r
}

async fn post(r: &Rig, attempt: u32, o: &MessageOutcome) -> Result<MessageState, LedgerError> {
    let answer = r
        .ledger
        .outcome(RUN, &gen_(1), "s1", &mid(1), attempt, o)
        .await;
    answer.map(|a| a.state)
}

async fn listed(r: &Rig) -> (MessageState, Option<String>) {
    let page = r.ledger.list(RUN).await.unwrap();
    let m = page.messages.into_iter().find(|m| m.message_id == mid(1));
    let m = m.unwrap();
    (m.state, m.detail)
}

#[tokio::test]
async fn i1515_the_history_of_a_later_session_goes_on_without_a_bad_item() {
    let r = claimed_then_bad().await;
    let submitted = MessageOutcome::Submitted { turn: 2 };
    r.outcome(1, "s1", 2, 1, &submitted).await.unwrap();
    let told = r.ledger.delivered(RUN).await.expect("the history is read");
    let ids: Vec<String> = told.messages.into_iter().map(|m| m.message_id).collect();
    assert_eq!(ids, [mid(2)]);
    assert!(told.unconfirmed.is_empty());
}

#[tokio::test]
async fn i1515_the_outcome_of_a_claimed_message_that_went_bad_settles_it() {
    let detail = || "the engine ended".to_string();
    let refused = MessageOutcome::Rejected {
        reason: RejectReason::ContinuationLimit,
    };
    for (posted, state) in [
        (
            MessageOutcome::Submitted { turn: 2 },
            MessageState::Delivered,
        ),
        (
            MessageOutcome::Failed { detail: detail() },
            MessageState::Failed,
        ),
        (refused, MessageState::Rejected),
        // Nobody can send it again: its text cannot be read.
        (MessageOutcome::Released, MessageState::Failed),
    ] {
        let r = claimed_then_bad().await;
        assert_eq!(post(&r, 1, &posted).await, Ok(state), "{posted:?}");
        assert_eq!(listed(&r).await.0, state, "{posted:?}");
        // Asked again, it is answered and writes nothing.
        let wrote = r.table.stats().committed;
        assert_eq!(post(&r, 1, &posted).await, Ok(state), "{posted:?} again");
        assert_eq!(r.table.stats().committed, wrote);
        // The worker owes only the other message now, and the run's end changes nothing of this one.
        r.outcome(1, "s1", 2, 1, &MessageOutcome::Submitted { turn: 3 })
            .await
            .unwrap();
        let seal = SealMode::Normal;
        r.ledger.seal(RUN, &gen_(1), "s1", seal).await.unwrap();
        r.ledger.close(RUN, CloseReason::Finalize).await.unwrap();
        assert_eq!(listed(&r).await.0, state, "{posted:?} after the end");
        // What cannot be read stays as it was.
        assert_eq!(raw(&r, 1).get("seq"), Some(&json!(CONTENT)));
    }
}

/// A message the engine never read keeps that mark in the list.
#[tokio::test]
async fn i1515_a_bad_message_that_was_not_read_says_so() {
    let r = claimed_then_bad().await;
    post(&r, 1, &MessageOutcome::Submitted { turn: 2 })
        .await
        .unwrap();
    let unread = MessageOutcome::NotRead {
        detail: "the run ended before it".into(),
    };
    assert_eq!(post(&r, 1, &unread).await, Ok(MessageState::Delivered));
    let want = Some("the run ended before it".to_string());
    assert_eq!(listed(&r).await, (MessageState::Delivered, want));
}

/// The part that cannot be read is the state itself: the list of open messages says that the worker holds it.
#[tokio::test]
async fn i1515_a_message_without_a_legible_state_is_settled() {
    let r = claimed_then_bad().await;
    put(&r, 1, "state", json!(7));
    let submitted = MessageOutcome::Submitted { turn: 2 };
    assert_eq!(post(&r, 1, &submitted).await, Ok(MessageState::Delivered));
    assert_eq!(listed(&r).await.0, MessageState::Delivered);
}

/// The branch of such a message: the answer is no fault, and the claim stays for the outcome that follows.
#[tokio::test]
async fn i1515_the_stage_of_a_bad_message_is_no_fault() {
    let r = claimed_then_bad().await;
    let staged = MessageOutcome::FetchStaged {
        state: harness_protocol::messages::FetchStageState::Ready,
        detail: None,
    };
    assert_eq!(post(&r, 1, &staged).await, Ok(MessageState::Dispatching));
    let submitted = MessageOutcome::Submitted { turn: 2 };
    assert_eq!(post(&r, 1, &submitted).await, Ok(MessageState::Delivered));
}

/// The fence stays: an answer to another claim settles nothing, and neither does an outcome that cannot follow the stored one.
#[tokio::test]
async fn i1515_a_bad_message_keeps_its_fence() {
    let r = claimed_then_bad().await;
    let submitted = MessageOutcome::Submitted { turn: 2 };
    let stale = LedgerError::from(Refusal::StaleAttempt);
    assert_eq!(post(&r, 2, &submitted).await, Err(stale.clone()));
    put(&r, 1, "claimedBy", json!(gen_(9)));
    assert_eq!(post(&r, 1, &submitted).await, Err(stale));
    put(&r, 1, "claimedBy", json!(gen_(1)));
    post(&r, 1, &submitted).await.unwrap();
    let e = post(&r, 1, &MessageOutcome::Released).await.unwrap_err();
    let refused = matches!(e, LedgerError::Refused(Refusal::BadTransition(_)));
    assert!(refused, "{e:?}");
}

/// The part that cannot be read is the number of the claim: the steps of the message say how often it was claimed, so the late answer to an
/// earlier claim still settles nothing.
#[tokio::test]
async fn i1515_a_late_answer_to_an_earlier_claim_settles_no_bad_message() {
    let r = rig();
    r.session(1, "s1").await;
    r.admit(1, "m").await;
    claimed(r.claim(1, "s1", 1).await);
    post(&r, 1, &MessageOutcome::Released).await.unwrap();
    claimed(r.claim(1, "s1", 1).await);
    put(&r, 1, "attempt", json!(CONTENT));
    let stale = LedgerError::from(Refusal::StaleAttempt);
    assert_eq!(post(&r, 1, &MessageOutcome::Released).await, Err(stale));
    let submitted = MessageOutcome::Submitted { turn: 2 };
    assert_eq!(post(&r, 2, &submitted).await, Ok(MessageState::Delivered));
}

/// The release was applied, its answer was lost and the item went bad: asked again, it is answered as for an item that can be read.
#[tokio::test]
async fn i1515_a_release_that_was_applied_before_the_item_went_bad_is_answered_again() {
    let r = rig();
    r.session(1, "s1").await;
    r.admit(1, "m").await;
    claimed(r.claim(1, "s1", 1).await);
    let released = MessageOutcome::Released;
    let readable = post(&r, 1, &released).await;
    assert_eq!(readable, Ok(MessageState::Pending));
    put(&r, 1, "seq", json!(CONTENT));
    let wrote = r.table.stats().committed;
    assert_eq!(post(&r, 1, &released).await, readable);
    assert_eq!(r.table.stats().committed, wrote);
    // No claim, or one that was never made, was given back.
    for attempt in [0, 2] {
        let stale = LedgerError::from(Refusal::StaleAttempt);
        assert_eq!(post(&r, attempt, &released).await, Err(stale), "{attempt}");
    }
}

/// A step that cannot be read either may be the claim: the outcome of the current one is not refused for it.
#[tokio::test]
async fn i1515_a_step_that_cannot_be_read_does_not_refuse_the_current_claim() {
    let r = claimed_then_bad().await;
    put(&r, 1, "attempt", json!(CONTENT));
    let mut steps = raw(&r, 1).get("history").cloned().unwrap();
    steps.as_array_mut().unwrap().last_mut().unwrap()["state"] = json!(7);
    put(&r, 1, "history", steps);
    let submitted = MessageOutcome::Submitted { turn: 2 };
    assert_eq!(post(&r, 1, &submitted).await, Ok(MessageState::Delivered));
}

/// A message that left the list of open ones has its end, also when its item no longer says which: a late outcome writes nothing.
#[tokio::test]
async fn i1515_a_bad_message_that_is_settled_already_gets_no_second_end() {
    let r = claimed_then_bad().await;
    let submitted = MessageOutcome::Submitted { turn: 2 };
    post(&r, 1, &submitted).await.unwrap();
    put(&r, 1, "state", json!(7));
    let wrote = r.table.stats().committed;
    post(&r, 1, &MessageOutcome::Released).await.unwrap();
    assert_eq!(r.table.stats().committed, wrote);
    assert_eq!(raw(&r, 1).get("state"), Some(&json!(7)));
}

/// The child of the test below: what the history and an outcome print about a bad item.
#[tokio::test]
async fn i1515_child_a_history_and_an_outcome_meet_a_bad_item() {
    let r = claimed_then_bad().await;
    let _ = r.ledger.delivered(RUN).await;
    let _ = post(&r, 1, &MessageOutcome::Submitted { turn: 2 }).await;
}

#[test]
fn i1515_the_history_and_an_outcome_log_a_bad_item_by_its_key() {
    let name = "i1515_settle_unreadable::i1515_child_a_history_and_an_outcome_meet_a_bad_item";
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("1 passed"), "the child ran: {stdout}");
    let key = format!("{}/{}", keys::run_pk(RUN), keys::message_sk(&mid(1)));
    let logged: Vec<String> = stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(&l[l.find('{')?..]).ok())
        .filter(|v| v["warning"] == json!("message-item-unreadable") && v["key"] == json!(key))
        .map(|v| v["op"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(logged, ["history", "outcome"], "{stdout}");
    assert!(!stdout.contains(CONTENT), "{stdout}");
}
